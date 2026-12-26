//! A sound track, whatever its codec, as what the sound card plays: 48 kHz stereo, 16 bits. It is decoded as it is read.
//!
//! Other rates are converted by linear interpolation in 32.32 fixed point.
use crate::source::Source;
use crate::{mp3::Mpeg, mp4audio::Aac, wav::Pcm, Error, Result, RATE};
use alloc::collections::VecDeque;
use alloc::vec::Vec;

pub enum Codec { Pcm(Pcm), Mpeg(Mpeg), Aac(Aac) }

impl Codec {
    fn more(&mut self, file: &dyn Source, out: &mut Vec<[i16; 2]>) -> Result<bool> {
        match self { Codec::Pcm(c) => c.more(file, out), Codec::Mpeg(c) => c.more(file, out), Codec::Aac(c) => c.more(file, out) }
    }
    fn seek(&mut self, sample: u64) { match self { Codec::Pcm(c) => c.seek(sample), Codec::Mpeg(c) => c.seek(sample), Codec::Aac(c) => c.seek(sample) } }
    fn total(&self) -> u64 { match self { Codec::Pcm(c) => c.total(), Codec::Mpeg(c) => c.total(), Codec::Aac(c) => c.total() } }
}

pub struct Sound {
    codec: Codec,
    rate: u32,
    channels: u16,
    name: &'static str,
    /// Silence before the track, in samples at 48 kHz (as all that follows but `have`).
    delay: u64,
    /// Samples of the track at its own rate; the first is number `base`. No more come once it is `over`.
    have: Vec<[i16; 2]>,
    base: u64,
    over: bool,
    /// What is decoded next, and where in the track that is: whole samples and a part of 2^32.
    out: u64,
    at: (u64, u64),
    /// What is read next. Up to `keep` samples (of one channel) before `out` can be read again.
    next: u64,
    back: VecDeque<[i16; 2]>,
    keep: usize,
    failed: bool,
}

impl Sound {
    /// `keep`: how much of what was read stays, for [`Sound::resume_at`] and [`Sound::loudness`].
    pub fn new(codec: Codec, delay: u64, keep: usize) -> Sound {
        let (rate, channels, name) = match &codec {
            Codec::Pcm(c) => (c.rate, c.channels, c.codec()),
            Codec::Mpeg(c) => (c.rate, c.channels, c.codec()),
            Codec::Aac(c) => (c.source().0, c.source().1, "AAC-LC"),
        };
        Sound { codec, rate, channels, name, delay, have: Vec::new(), base: 0, over: false, out: 0, at: (0, 0), next: 0, back: VecDeque::new(), keep, failed: false }
    }
    /// The track's own rate, how many channels it has, and what it is coded with.
    pub fn source(&self) -> (u32, u16, &'static str) { (self.rate, self.channels, self.name) }
    pub fn is_aac(&self) -> bool { matches!(self.codec, Codec::Aac(_)) }

    fn from_track(&self, n: u64) -> u64 { self.delay + (n as u128 * RATE as u128 / self.rate as u128) as u64 }
    /// How long the track is. For some files that is an estimate until the end was reached.
    pub fn frames(&self) -> u64 {
        if self.over { self.from_track(self.base + self.have.len() as u64).max(self.out) } else { self.from_track(self.codec.total()).max(self.out) }
    }
    pub fn duration_ms(&self) -> u64 { (self.frames() * 1000).div_ceil(RATE as u64) }
    /// All of it was read.
    pub fn done(&self) -> bool { self.over && self.next == self.out && self.out >= self.frames() }
    pub fn failed(&self) -> bool { self.failed }

    /// What is read next, in samples at 48 kHz.
    pub fn position(&self) -> u64 { self.next }
    /// Goes to a moment, in samples at 48 kHz.
    pub fn seek(&mut self, to: u64) {
        let to = to.min(self.frames());
        let pos = to.saturating_sub(self.delay) as u128 * self.rate as u128 / RATE as u128;
        self.at = (pos as u64, ((to.saturating_sub(self.delay) as u128 * self.rate as u128 % RATE as u128) << 32) as u64 / RATE as u64);
        self.codec.seek(self.at.0);
        self.have.clear();
        self.back.clear();
        (self.base, self.over, self.failed) = (self.at.0, false, false);
        (self.out, self.next) = (to, to);
    }
    /// Reads again from the last sample that the sound card really played. False if that is not there any more.
    pub fn resume_at(&mut self, sample: u64) -> bool {
        if self.failed || sample > self.out || sample < self.out - self.back.len() as u64 { return false; }
        self.next = sample;
        true
    }
    /// How loud it was between two moments (RMS, 1.0 is the loudest), as far as it was read and is kept.
    pub fn loudness(&self, from: u64, to: u64) -> f32 {
        let head = self.out - self.back.len() as u64;
        let (a, b) = (from.clamp(head, self.out) - head, to.clamp(head, self.out) - head);
        if b <= a { return 0.0; }
        let (mut sum, mut n) = (0f64, 0u32);
        for s in self.back.range(a as usize..b as usize).step_by(2) { sum += s[0] as f64 * s[0] as f64; n += 1; }
        (libm::sqrt(sum / n.max(1) as f64) / 32768.0) as f32
    }

    /// Fills `dst` with left and right samples in turn, and says how many of them there are: fewer at the end.
    pub fn read(&mut self, file: &dyn Source, dst: &mut [i16]) -> Result<usize> {
        if self.failed { return Err(Error::Format("the sound track could not be decoded")); }
        let mut n = 0;
        for pair in dst.chunks_exact_mut(2) {
            let s = if self.next < self.out { self.back[self.back.len() - (self.out - self.next) as usize] } else {
                let Some(s) = self.decode(file).inspect_err(|_| self.failed = true)? else { break };
                if self.back.len() >= self.keep { self.back.pop_front(); }
                self.back.push_back(s);
                self.out += 1;
                s
            };
            self.next += 1;
            pair.copy_from_slice(&s);
            n += 2;
        }
        Ok(n)
    }
    fn decode(&mut self, file: &dyn Source) -> Result<Option<[i16; 2]>> {
        if self.out < self.delay { return Ok(Some([0; 2])); }
        // This sample and the one after it.
        while !self.over && self.at.0 + 1 >= self.base + self.have.len() as u64 {
            let used = ((self.at.0 - self.base) as usize).min(self.have.len());
            self.have.drain(..used);
            self.base += used as u64;
            self.over = !self.codec.more(file, &mut self.have)?;
        }
        let i = (self.at.0 - self.base) as usize;
        let Some(&a) = self.have.get(i) else { return Ok(None) };
        // The last sample stands for no longer than the track is.
        if self.over && self.out >= self.from_track(self.base + self.have.len() as u64) { return Ok(None); }
        let b = self.have.get(i + 1).copied().unwrap_or(a);
        let mix = |x: i16, y: i16| (x as i64 + (((y as i64 - x as i64) * self.at.1 as i64) >> 32)) as i16;
        let s = [mix(a[0], b[0]), mix(a[1], b[1])];
        let step = ((self.rate as u64) << 32) / RATE as u64;
        let next = self.at.1 + step;
        self.at = (self.at.0 + (next >> 32), next & 0xFFFF_FFFF);
        Ok(Some(s))
    }
}
