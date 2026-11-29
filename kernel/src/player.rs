//! Media playback in the kernel: decoding (aurora-media), the HD Audio
//! stream, and audio-clocked video presentation.
//!
//! Clock: with a sound card, the clock is the number of 48 kHz sample frames
//! the HDA stream has consumed (LPIB), so pictures follow what is actually
//! heard. Without one, the 100 Hz system timer stands in.
use crate::drivers::hda::Hda;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use media::sync::{samples_to_us, AvSync};
use media::{Media, RATE};

pub const BARS: usize = 32;

pub struct Playback {
    pub path: String,
    file: Vec<u8>,
    m: Media,
    sync: Option<AvSync>,
    cursor: usize,
    pub playing: bool,
    pub ended: bool,
    /// Timer clock (no sound card): accumulated microseconds and the tick it resumed at.
    t_acc_us: u64,
    t_from_ms: Option<u64>,
    uses_hda: bool,
    last_levels_ms: u64,
    pub log: Vec<String>,
    frame_buf: Vec<u32>,
    /// Start on the first step, i.e. once the Player window is on screen.
    pub armed: bool,
}

/// What the event loop hands to the desktop after one step.
pub struct Step { pub frame: Option<(Vec<u32>, usize, usize)>, pub pos_ms: u64, pub levels: Option<[f32; BARS]> }

fn khz(r: u32) -> String { if r % 1000 == 0 { format!("{} kHz", r / 1000) } else { format!("{}.{} kHz", r / 1000, (r % 1000) / 100) } }
fn chans(c: u16) -> &'static str { match c { 1 => "mono", 2 => "stereo", _ => "multichannel" } }

impl Playback {
    pub fn open(path: &str, file: Vec<u8>) -> Result<Playback, String> {
        let name = path.rsplit('/').next().unwrap_or(path);
        let m = Media::open(&file, name).map_err(|e| match e {
            media::Error::Format(s) => String::from(s),
            media::Error::Unsupported(s) => format!("not supported: {}", s),
            media::Error::Truncated => String::from("the file is cut short"),
        })?;
        let sync = m.video.as_ref().map(|v| AvSync::new(v.frame_us, v.frames.len()));
        Ok(Playback { path: String::from(path), file, m, sync, cursor: 0, playing: false, ended: false,
            t_acc_us: 0, t_from_ms: None, uses_hda: false, last_levels_ms: 0, log: Vec::new(), frame_buf: Vec::new(), armed: false })
    }

    pub fn duration_ms(&self) -> u64 { self.m.duration_ms() }

    pub fn video_text(&self) -> String {
        match &self.m.video {
            Some(v) => {
                let fps100 = if v.frame_us > 0 { 100_000_000 / v.frame_us } else { 0 };
                let fps = if fps100 % 100 == 0 { format!("{}", fps100 / 100) } else { format!("{}.{:02}", fps100 / 100, fps100 % 100) };
                format!("{} {}x{}, {} fps", v.codec_name(), v.width, v.height, fps)
            }
            None => String::new(),
        }
    }
    pub fn audio_text(&self) -> String {
        let (rate, ch, codec) = self.m.source;
        if self.m.audio.is_empty() { return String::from("No sound track"); }
        let conv = if rate == RATE && ch == 2 { String::new() } else { String::from(", played at 48 kHz stereo") };
        format!("{} {} {}{}", codec, khz(rate), chans(ch), conv)
    }

    /// Starts (or restarts after the end) playback.
    pub fn start(&mut self, hda: Option<&mut Hda>, now_ms: u64) {
        if self.ended { self.rewind(); }
        match hda {
            Some(h) if h.ready() => {
                self.uses_hda = true;
                self.fill(h);
                h.start();
            }
            _ => { self.uses_hda = false; self.t_from_ms = Some(now_ms); }
        }
        self.playing = true;
    }

    fn rewind(&mut self) {
        self.cursor = 0; self.ended = false; self.t_acc_us = 0; self.t_from_ms = None;
        if let Some(s) = self.sync.as_mut() { *s = AvSync::new(s.frame_us, s.frames); }
    }

    pub fn pause(&mut self, hda: Option<&mut Hda>, now_ms: u64) {
        if !self.playing { return; }
        if self.uses_hda { if let Some(h) = hda { h.pause(); } }
        else if let Some(t) = self.t_from_ms.take() { self.t_acc_us += now_ms.saturating_sub(t) * 1000; }
        self.playing = false;
    }

    pub fn toggle(&mut self, hda: Option<&mut Hda>, now_ms: u64) {
        if self.armed { self.armed = false; return; }
        if self.playing { self.pause(hda, now_ms) } else { self.start(hda, now_ms) }
    }

    /// Stops for good (window closed); the sound card is rewound.
    pub fn stop(&mut self, hda: Option<&mut Hda>) {
        if self.uses_hda { if let Some(h) = hda { h.stop(); } }
        self.playing = false;
    }

    fn fill(&mut self, h: &mut Hda) {
        let a = &self.m.audio;
        let cur = &mut self.cursor;
        h.feed(&mut |buf: &mut [i16]| {
            let n = buf.len().min(a.len().saturating_sub(*cur));
            buf[..n].copy_from_slice(&a[*cur..*cur + n]);
            *cur += n;
            n
        });
    }

    fn clock_us(&mut self, hda: Option<&mut Hda>, now_ms: u64) -> u64 {
        if self.uses_hda { return hda.map(|h| samples_to_us(h.played())).unwrap_or(0); }
        self.t_acc_us + self.t_from_ms.map(|t| now_ms.saturating_sub(t) * 1000).unwrap_or(0)
    }

    /// One event-loop step: keeps the DMA ring full, reads the clock and
    /// decodes the picture that is due.
    pub fn step(&mut self, mut hda: Option<&mut Hda>, now_ms: u64) -> Step {
        if self.armed { self.armed = false; self.start(hda.as_deref_mut(), now_ms); }
        if self.playing && self.uses_hda { if let Some(h) = hda.as_deref_mut() { self.fill(h); } }
        let clock = self.clock_us(hda.as_deref_mut(), now_ms);
        let dur_us = self.duration_ms() * 1000;
        let mut frame = None;
        if let (Some(s), Some(v)) = (self.sync.as_mut(), self.m.video.as_ref()) {
            if let Some(i) = s.due(clock.min(dur_us)) {
                match v.frame(&self.file, i) {
                    Ok(img) => {
                        self.frame_buf.clear();
                        self.frame_buf.extend_from_slice(&img.px);
                        frame = Some((core::mem::take(&mut self.frame_buf), img.w as usize, img.h as usize));
                    }
                    Err(e) => if self.log.len() < 4 { self.log.push(format!("player: frame {}: {:?}", i, e)); },
                }
            }
        }
        let mut levels = None;
        if self.m.video.is_none() && now_ms >= self.last_levels_ms + 40 {
            self.last_levels_ms = now_ms;
            let mut l = [0f32; BARS];
            let pos = (clock as u128 * RATE as u128 / 1_000_000) as usize; // frames
            let win = RATE as usize / 30;
            for (k, out) in l.iter_mut().enumerate() {
                let end = pos.saturating_sub((BARS - 1 - k) * win);
                let start = end.saturating_sub(win);
                let (a, b) = ((start * 2).min(self.m.audio.len()), (end * 2).min(self.m.audio.len()));
                if b > a {
                    let mut acc = 0f64;
                    for &x in self.m.audio[a..b].iter().step_by(4) { acc += (x as f64) * (x as f64); }
                    let rms = libm::sqrt(acc / ((b - a) / 4).max(1) as f64) / 32768.0;
                    *out = ((rms * 3.2) as f32).min(1.0);
                }
            }
            levels = Some(l);
        }
        if self.playing && clock >= dur_us {
            self.ended = true;
            let stats = self.sync.as_ref().map(|s| format!("{} frames presented, {} dropped, max A/V skew {} ms, ", s.presented, s.dropped, s.max_skew_us / 1000)).unwrap_or_default();
            let src = match (self.uses_hda, hda.as_deref()) {
                (true, Some(h)) => format!("HD Audio stream position, {} underruns", h.underruns),
                _ => String::from("system timer"),
            };
            self.log.push(format!("player: finished {}: {}clock {} ms ({})", self.path, stats, clock / 1000, src));
            self.stop(hda);
        }
        Step { frame, pos_ms: (clock / 1000).min(self.duration_ms()), levels }
    }

    pub fn stats(&self) -> (u64, u64) { self.sync.as_ref().map(|s| (s.presented, s.dropped)).unwrap_or((0, 0)) }
    pub fn recycle(&mut self, buf: Vec<u32>) { self.frame_buf = buf; }
}
