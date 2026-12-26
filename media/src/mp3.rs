//! MPEG audio (MP3, MP2, MP1) through nanomp3, a safe pure-Rust port of
//! minimp3 (MIT OR Apache-2.0, https://github.com/robbie01/nanomp3), a frame at a time.
//!
//! How long a track is and where a moment of it lies is known exactly if every frame is as long as the others, which most
//! files' are. Otherwise the encoder's note in the first frame (Xing, Info, VBRI) says how long it is, and its table where a
//! moment is, to about a hundredth. Without a note both are estimated, and the end is where the file ends.
use crate::source::{Pieces, Source};
use crate::{Error, Result};
use alloc::boxed::Box;
use alloc::vec::Vec;
use nanomp3::{Decoder, VbrTag, MAX_SAMPLES_PER_FRAME};

/// Given to the decoder at a time: it knows a frame by the ones after it.
const WINDOW: usize = 32 << 10;
/// Looked through for the first frame, and at a few places for how long frames are.
const LOOK: usize = 64 << 10;
/// Tags before the sound (pictures among them) may be this long together.
const TAGS_MAX: u64 = 64 << 20;
/// With this much in the middle that is no sound, the track is over.
const JUNK_MAX: u64 = 16 << 20;

pub struct Mpeg {
    track: Pieces,
    /// The first frame of sound, and where tags at the end begin.
    start: u64,
    end: u64,
    pub rate: u32,
    pub channels: u16,
    pub layer: u8,
    /// Samples (of one channel) that a frame has.
    per_frame: u32,
    /// All of it, or as far as can be told, without what the encoder added.
    total: u64,
    /// `total` is what the encoder wrote down, so that what it added at the end can be left out.
    noted: bool,
    /// Samples the encoder and the decoder put before the sound.
    delay: u32,
    /// Every frame has this bitrate (kbit/s), or this many on average.
    kbps: u32,
    even: bool,
    /// The encoder's table: where each hundredth of the time begins, in 256ths of the bytes from `noted_at`.
    table: Option<[u8; 100]>,
    noted_at: u64,

    dec: Box<Decoder>,
    /// What `buf[used..]` has begins here in the track.
    at: u64,
    buf: Vec<u8>,
    used: usize,
    /// Samples not to be given out, and how many may be after that.
    skip: u64,
    left: u64,
}

impl Mpeg {
    pub fn open(file: &dyn Source, track: Pieces) -> Result<Mpeg> {
        let none = || Error::Format("no MPEG audio frames");
        let window = |at: u64, n: usize| -> Result<Vec<u8>> {
            let mut b = alloc::vec![0; n.min(track.len().saturating_sub(at) as usize)];
            let n = track.read(file, at, &mut b)?;
            b.truncate(n);
            Ok(b)
        };
        // Tags first; there can be several.
        let mut at = 0;
        let mut b = window(0, LOOK)?;
        loop {
            let n = nanomp3::id3v2_len(&b) as u64;
            if n == 0 { break; }
            at += n;
            if at >= track.len().min(TAGS_MAX) { return Err(none()); }
            b = window(at, LOOK)?;
        }
        let first = nanomp3::frames(&b).next().ok_or_else(none)?;
        if first.sample_rate == 0 || first.samples == 0 { return Err(none()); }
        let (rate, channels, layer, per_frame, kbps) = (first.sample_rate, first.channels.num() as u16, first.layer, first.samples as u32, first.bitrate_kbps);
        let mut start = at + first.offset as u64;
        let noted_at = start;
        let end = {
            let from = track.len().saturating_sub(LOOK as u64).max(start);
            let last = window(from, LOOK)?;
            from + nanomp3::strip_trailing_tags(&last).len() as u64
        };
        let note = VbrTag::parse(first.data);
        let vbri = first.data.get(36..40) == Some(b"VBRI");
        if note.is_some() || vbri { start += first.data.len() as u64; }
        let mut m = Mpeg { track, start, end: end.max(start), rate, channels, layer, per_frame, total: 0, noted: false, delay: 0, kbps, even: false,
            table: None, noted_at, dec: Box::new(Decoder::new()), at: start, buf: Vec::new(), used: 0, skip: 0, left: u64::MAX };
        let frames = match note {
            Some(n) => {
                if let Some((delay, padding)) = n.encoder_delay_padding {
                    // The decoder is 529 samples late.
                    m.delay = delay as u32 + 529;
                    m.total = (padding as u64).saturating_sub(529);
                }
                m.table = table(first.data);
                n.frames
            }
            None if vbri => first.data.get(50..54).map(|b| u32::from_be_bytes(b.try_into().unwrap())),
            None => None,
        };
        // How long frames are, at a few places. (The frame with the note does not count.)
        let (mut sum, mut seen) = (0u64, 0u64);
        m.even = true;
        for k in 0..4 {
            let b = m.window(file, m.start + (m.end - m.start) / 4 * k, LOOK / 4)?;
            for f in nanomp3::frames(&b).filter(|f| f.sample_rate == rate && f.layer == layer) {
                sum += f.bitrate_kbps as u64;
                seen += 1;
                m.even &= f.bitrate_kbps as u64 * seen == sum;
            }
        }
        if let Some(mean) = sum.checked_div(seen) { m.kbps = mean as u32; }
        m.even &= m.kbps > 0;
        match frames.filter(|&n| n > 0) {
            Some(n) => {
                m.total = (n as u64 * per_frame as u64).saturating_sub(m.delay as u64 + m.total);
                m.noted = true;
            }
            None => {
                let bits = (m.end - m.start) * 8;
                let n = if m.kbps > 0 { bits * rate as u64 / (m.kbps as u64 * 1000) } else { 0 };
                m.total = (n / per_frame as u64 * per_frame as u64).saturating_sub(m.delay as u64);
            }
        }
        m.restart();
        Ok(m)
    }
    fn window(&self, file: &dyn Source, at: u64, n: usize) -> Result<Vec<u8>> {
        let mut b = alloc::vec![0; n.min(self.end.saturating_sub(at) as usize)];
        let n = self.track.read(file, at, &mut b)?;
        b.truncate(n);
        Ok(b)
    }
    fn restart(&mut self) {
        self.go(self.start, self.delay as u64);
        self.left = if self.noted { self.total } else { u64::MAX };
    }
    fn go(&mut self, at: u64, skip: u64) {
        *self.dec = Decoder::new();
        self.buf.clear();
        (self.at, self.used, self.skip) = (at, 0, skip);
    }

    pub fn codec(&self) -> &'static str { match self.layer { 1 => "MP1", 2 => "MP2", _ => "MP3" } }
    pub fn total(&self) -> u64 { self.total }

    /// Goes to a moment of the track (in samples of one channel).
    pub fn seek(&mut self, sample: u64) {
        let sample = sample.min(self.total);
        let (before, per) = (sample + self.delay as u64, self.per_frame as u64);
        let bytes_of = |frames: u64| frames * per * self.kbps as u64 * 125 / self.rate as u64;
        // Some frames earlier: a frame may use up to 511 bytes of the ones before it.
        let run_up = 2 + 511 / bytes_of(1).max(1);
        let frame = (before / per).saturating_sub(run_up);
        if frame == 0 { self.restart(); self.skip += sample; self.left = self.left.saturating_sub(sample); return; }
        let at = if self.even {
            // A little before: frames are a byte longer now and then, and what stands before the frame is passed over.
            self.start + bytes_of(frame) - 4
        } else {
            let bytes = self.end - self.noted_at;
            let all = (self.total + self.delay as u64).max(1);
            let share = (frame * per) as f64 / all as f64;
            match &self.table {
                Some(t) => {
                    let p = share * 100.0;
                    let k = (p as usize).min(99);
                    let (a, b) = (t[k] as f64, t.get(k + 1).map_or(256.0, |&b| b as f64));
                    self.noted_at + ((a + (b - a) * (p - k as f64)) / 256.0 * bytes as f64) as u64
                }
                None => self.start + (share * (self.end - self.start) as f64) as u64,
            }.max(self.start)
        };
        self.go(at.min(self.end), before - frame * per);
        self.left = if self.noted && self.even { self.total - sample } else { u64::MAX };
    }

    /// Adds the next samples to `out`, left and right; false at the end.
    pub fn more(&mut self, file: &dyn Source, out: &mut Vec<[i16; 2]>) -> Result<bool> {
        let mut pcm = [0i16; MAX_SAMPLES_PER_FRAME];
        let from = self.at;
        loop {
            if self.left == 0 || self.at - from > JUNK_MAX { return Ok(false); }
            if self.buf.len() - self.used < WINDOW / 2 {
                let have = self.at + (self.buf.len() - self.used) as u64;
                if have < self.end {
                    let more = self.window(file, have, WINDOW - (self.buf.len() - self.used))?;
                    self.buf.drain(..self.used);
                    self.used = 0;
                    self.buf.extend_from_slice(&more);
                }
            }
            let (n, r) = self.dec.decode(&self.buf[self.used..], &mut pcm);
            if n == 0 { return Ok(false); }
            self.used += n;
            self.at += n as u64;
            let (count, channels, rate) = match &r {
                Ok(i) => (i.samples_produced, i.channels.num() as usize, i.sample_rate),
                // A frame that cannot be decoded is silent, for as long as it would sound.
                Err(e) => match e.frame_info() { Some(i) => { pcm.fill(0); (self.per_frame as usize, 1, i.sample_rate) } None => continue },
            };
            // Something else that looks like a frame.
            if rate != self.rate || channels == 0 { continue; }
            let skip = self.skip.min(count as u64) as usize;
            self.skip -= skip as u64;
            let give = ((count - skip) as u64).min(self.left) as usize;
            self.left = if self.left == u64::MAX { u64::MAX } else { self.left - give as u64 };
            if give == 0 { continue; }
            out.extend(pcm[skip * channels..(skip + give) * channels].chunks_exact(channels).map(|c| [c[0], c[channels - 1]]));
            return Ok(true);
        }
    }
}

/// The table of a Xing or Info note, if it has one.
fn table(frame: &[u8]) -> Option<[u8; 100]> {
    let at = frame.windows(4).take(64).position(|w| w == b"Xing" || w == b"Info")?;
    let flags = *frame.get(at + 7)?;
    if flags & 4 == 0 { return None; }
    let at = at + 8 + if flags & 1 != 0 { 4 } else { 0 } + if flags & 2 != 0 { 4 } else { 0 };
    let t: [u8; 100] = frame.get(at..at + 100)?.try_into().ok()?;
    t.is_sorted().then_some(t)
}
