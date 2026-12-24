//! Playback: decoding, the sound stream and audio-clocked video presentation.
//!
//! Runs in the sandboxed `mediad` process (ring 3). The sound card stays in the kernel; this side sees it
//! through a [`Sink`], which queues whole 4 KiB pages of 48 kHz stereo samples and reports how many the
//! card has played.
//!
//! Clock: with a sound card, the clock is the number of 48 kHz sample frames the card has consumed, so
//! pictures follow what is actually heard. Without one, the millisecond clock stands in.
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use crate::sync::{samples_to_us, AvSync};
use crate::{Media, RATE};

/// The sound card as playback sees it. `feed` and `feed_pages` take samples from `src` a page (2048
/// samples) at a time, padding a short page with silence, until `pages` pages are queued; `src` returning 0
/// means silence from there on.
pub trait Sink {
    fn ready(&self) -> bool;
    fn start(&mut self);
    fn pause(&mut self);
    /// Stops and rewinds: the next `feed` starts a new clock.
    fn stop(&mut self);
    /// Sample frames played since the stream was set up.
    fn played(&mut self) -> u64;
    fn feed_pages(&mut self, pages: usize, src: &mut dyn FnMut(&mut [i16]) -> usize);
    fn feed(&mut self, src: &mut dyn FnMut(&mut [i16]) -> usize) { self.feed_pages(usize::MAX, src) }
    fn underruns(&self) -> u32;
}

pub const BARS: usize = 32;

pub struct Playback {
    pub path: String,
    file: &'static [u8],
    m: Media,
    sync: Option<AvSync>,
    cursor: usize,
    pub playing: bool,
    pub ended: bool,
    /// Timer clock (no sound card): accumulated microseconds and the tick it resumed at.
    t_acc_us: u64,
    t_from_ms: Option<u64>,
    uses_hda: bool,
    hda_base: u64,
    /// The sound card's position moves in steps (QEMU's HD Audio: about every 50 ms). Between steps the clock
    /// runs on the system timer from the last step, by at most `HDA_SLEW_MS`, and never goes back:
    /// (last position in microseconds, when it was first seen, the last clock given out).
    hda_seen: (u64, u64, u64),
    last_levels_ms: u64,
    pub log: Vec<String>,
    pub error: Option<String>,
    native_started: bool,
    pub audio_failed: bool,
    frame_buf: Vec<u32>,
    still_label: Option<String>,
    /// Start on the first step, i.e. once the Player window is on screen.
    pub armed: bool,
}

/// What the event loop hands to the desktop after one step.
pub struct Step { pub frame: Option<(Vec<u32>, usize, usize)>, pub pos_ms: u64, pub levels: Option<[f32; BARS]> }

/// How far the clock may run on the system timer past the sound card's last position step.
const HDA_SLEW_MS: u64 = 50;

/// A sound stream before its first reading: it has no step to run on from yet.
const NEW: (u64, u64, u64) = (0, u64::MAX, 0);

/// A stepped position `pos` (microseconds) read at `now_ms`, smoothed: between steps the clock runs on the
/// timer from when the step was first seen, by at most `HDA_SLEW_MS` (an underrun or the end of the sound
/// stops it there), and it never goes back. `seen` is (last position, when first seen, last clock given out).
fn smooth_clock(seen: &mut (u64, u64, u64), pos: u64, now_ms: u64, playing: bool) -> u64 {
    let (last, at, given) = *seen;
    let at = if pos != last || at == u64::MAX { now_ms } else { at };
    let ahead = if playing { now_ms.saturating_sub(at).min(HDA_SLEW_MS) * 1000 } else { 0 };
    let clock = (pos + ahead).max(given);
    *seen = (pos, at, clock);
    clock
}

fn khz(r: u32) -> String { if r % 1000 == 0 { format!("{} kHz", r / 1000) } else { format!("{}.{} kHz", r / 1000, (r % 1000) / 100) } }
fn chans(c: u16) -> &'static str { match c { 1 => "mono", 2 => "stereo", _ => "multichannel" } }

impl Playback {
    /// Opens `file`, which must stay in place for the whole playback (in `mediad` it is a mapping that lives
    /// as long as the process).
    pub fn open(path: &str, file: &'static [u8]) -> Result<Playback, String> {
        let name = path.rsplit('/').next().unwrap_or(path);
        let m = Media::open(file, name).map_err(|e| match e {
            crate::Error::Format(s) => String::from(s),
            crate::Error::Unsupported(s) => format!("not supported: {}", s),
            crate::Error::Truncated => String::from("the file is cut short"),
        })?;
        let sync = m.video.as_ref().map(|v| AvSync::new(v.frame_us, v.frames.len()));
        let still_label = m.still.as_ref().map(|i| format!("{} {}x{}", m.kind.label(), i.w, i.h));
        Ok(Playback { path: String::from(path), file, m, sync, cursor: 0, playing: false, ended: false,
            t_acc_us: 0, t_from_ms: None, uses_hda: false, hda_base: 0, hda_seen: NEW, last_levels_ms: 0, log: Vec::new(),
            error: None, native_started: false, audio_failed: false, frame_buf: Vec::new(), still_label, armed: false })
    }

    pub fn duration_ms(&self) -> u64 { self.m.duration_ms() }

    pub fn video_text(&self) -> String {
        if let Some(label) = &self.still_label { return label.clone(); }
        if let Some(video) = &self.m.native_video { return video.description(); }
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
        if self.audio_failed { return String::from("AAC track could not be decoded"); }
        if let Some(a) = self.m.native_video.as_ref().and_then(|v| v.audio.as_ref()) {
            let (rate, ch) = a.source();
            return format!("AAC-LC {} {}, played at 48 kHz stereo", khz(rate), chans(ch));
        }
        if self.m.native_video.as_ref().is_some_and(|v| v.has_muted_audio) {
            return String::from("MP4 audio track not decoded");
        }
        let (rate, ch, codec) = self.m.source;
        if self.m.audio.is_empty() { return String::from("No sound track"); }
        let conv = if rate == RATE && ch == 2 { String::new() } else { String::from(", played at 48 kHz stereo") };
        format!("{} {} {}{}", codec, khz(rate), chans(ch), conv)
    }

    pub fn native_video(&self) -> bool { self.m.native_video.is_some() }
    pub fn native_audio(&self) -> bool {
        self.m.native_video.as_ref().is_some_and(|v| v.audio.is_some())
    }

    /// Starts (or restarts after the end) playback.
    pub fn start(&mut self, hda: Option<&mut (dyn Sink + 'static)>, now_ms: u64) {
        if self.ended { self.rewind(); }
        // After a pause the clock goes on from the sound's next reading, not from when it stopped.
        self.hda_seen.1 = NEW.1;
        if self.native_video() {
            self.playing = true;
            if self.native_started {
                match hda {
                    Some(h) if self.uses_hda => { self.fill_native(h, now_ms); if self.uses_hda { h.start(); } }
                    _ => { self.uses_hda = false; self.t_from_ms = Some(now_ms); }
                }
            }
            return;
        }
        match hda {
            Some(h) if h.ready() && !self.m.audio.is_empty() => {
                self.uses_hda = true;
                self.fill(h);
                h.start();
            }
            _ => {
                self.uses_hda = false;
                if !self.native_video() || self.native_started { self.t_from_ms = Some(now_ms); }
            }
        }
        self.playing = true;
    }

    fn rewind(&mut self) {
        self.cursor = 0; self.ended = false; self.t_acc_us = 0; self.t_from_ms = None; self.hda_base = 0; self.hda_seen = NEW;
        if let Some(s) = self.sync.as_mut() { *s = AvSync::new(s.frame_us, s.frames); }
        if let Some(v) = self.m.native_video.as_mut() {
            v.rewind();
            if let Some(a) = v.audio.as_mut() { a.rewind(); }
            self.native_started = false;
            self.audio_failed = false;
            self.uses_hda = false;
        }
    }

    pub fn pause(&mut self, hda: Option<&mut (dyn Sink + 'static)>, now_ms: u64) {
        if !self.playing { return; }
        if self.uses_hda {
            if let Some(h) = hda {
                h.pause();
                self.hda_base += h.played();
                h.stop();
                self.t_acc_us = samples_to_us(self.hda_base);
                // Paused: the clock is where the sound is, without the timer's share.
                self.hda_seen = (self.t_acc_us, now_ms, self.t_acc_us);
                if let Some(a) = self.m.native_video.as_mut().and_then(|v| v.audio.as_mut()) {
                    if !a.resume_at(self.hda_base) {
                        self.uses_hda = false;
                        self.audio_failed = true;
                    }
                } else {
                    self.cursor = (self.hda_base as usize * 2).min(self.m.audio.len());
                }
            }
            self.t_from_ms = None;
        } else if let Some(t) = self.t_from_ms.take() { self.t_acc_us += now_ms.saturating_sub(t) * 1000; }
        self.playing = false;
    }

    pub fn toggle(&mut self, hda: Option<&mut (dyn Sink + 'static)>, now_ms: u64) {
        if self.still_label.is_some() || self.error.is_some() { return; }
        if self.armed { self.armed = false; return; }
        if self.playing { self.pause(hda, now_ms) } else { self.start(hda, now_ms) }
    }

    /// Stops for good (window closed); the sound card is rewound.
    pub fn stop(&mut self, hda: Option<&mut (dyn Sink + 'static)>) {
        if self.uses_hda { if let Some(h) = hda { h.stop(); } }
        self.playing = false;
    }

    fn fill(&mut self, h: &mut dyn Sink) {
        let a = &self.m.audio;
        let cur = &mut self.cursor;
        h.feed(&mut |buf: &mut [i16]| {
            let n = buf.len().min(a.len().saturating_sub(*cur));
            buf[..n].copy_from_slice(&a[*cur..*cur + n]);
            *cur += n;
            n
        });
    }

    fn clock_us(&mut self, hda: Option<&mut (dyn Sink + 'static)>, now_ms: u64) -> u64 {
        if self.uses_hda {
            let pos = samples_to_us(self.hda_base + hda.map_or(0, |h| h.played()));
            return self.hda_clock(pos, now_ms);
        }
        self.t_acc_us + self.t_from_ms.map(|t| now_ms.saturating_sub(t) * 1000).unwrap_or(0)
    }

    /// The sound card's position `pos` (microseconds) at `now_ms`, smoothed between its steps (see `hda_seen`).
    fn hda_clock(&mut self, pos: u64, now_ms: u64) -> u64 { smooth_clock(&mut self.hda_seen, pos, now_ms, self.playing) }

    fn fill_native(&mut self, h: &mut dyn Sink, now_ms: u64) {
        let a = self.m.native_video.as_mut().unwrap().audio.as_mut().unwrap();
        let mut failure = false;
        h.feed_pages(crate::mp4audio::QUEUE_PAGES, &mut |buf| {
            if failure { return 0; }
            match a.read(&self.file, buf) {
                Ok(n) => n,
                Err(_) => { failure = true; 0 }
            }
        });
        if failure {
            self.t_acc_us = samples_to_us(self.hda_base + h.played());
            h.stop();
            self.uses_hda = false;
            self.audio_failed = true;
            self.t_from_ms = Some(now_ms);
            self.log.push(format!("player: AAC track failed {}; continuing with system timer", self.path));
        }
    }

    /// One event-loop step: keeps the DMA ring full, reads the clock and
    /// decodes the picture that is due.
    pub fn step(&mut self, mut hda: Option<&mut (dyn Sink + 'static)>, now_ms: u64) -> Step {
        if self.still_label.is_some() {
            self.armed = false;
            let frame = self.m.still.take().map(|i| (i.px, i.w as usize, i.h as usize));
            return Step { frame, pos_ms: 0, levels: None };
        }
        if self.armed { self.armed = false; self.start(hda.as_deref_mut(), now_ms); }
        if self.native_video() { return self.step_native(hda, now_ms); }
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
                (true, Some(h)) => format!("HD Audio stream position, {} underruns", h.underruns()),
                _ => String::from("system timer"),
            };
            self.log.push(format!("player: finished {}: {}clock {} ms ({})", self.path, stats, clock / 1000, src));
            self.stop(hda);
        }
        Step { frame, pos_ms: (clock / 1000).min(self.duration_ms()), levels }
    }

    fn step_native(&mut self, mut hda: Option<&mut (dyn Sink + 'static)>, now_ms: u64) -> Step {
        let mut frame = None;
        let mut position = 0;
        let duration = self.duration_ms();
        if self.playing {
            let result = (|| {
                let v = self.m.native_video.as_mut().unwrap();
                // Decoding waits until a due picture is shown, unless there is none to show yet.
                if !v.ready() { v.pump(&self.file)?; }
                if v.ready() && !self.native_started {
                    self.native_started = true;
                    self.t_from_ms = Some(now_ms);
                    if let Some(h) = hda.as_deref_mut().filter(|h| h.ready() && v.audio.is_some()) {
                        self.uses_hda = true;
                        self.fill_native(h, now_ms);
                        if self.uses_hda { h.start(); }
                    }
                }
                let clock = self.clock_us(hda.as_deref_mut(), now_ms);
                let v = self.m.native_video.as_mut().unwrap();
                if v.due(clock) {
                    frame = v.present(clock, core::mem::take(&mut self.frame_buf))?
                        .map(|i| (i.px, i.w as usize, i.h as usize));
                }
                v.pump(&self.file)?;
                // Sound after the picture: the card has pages queued, a due picture has none.
                if self.uses_hda && self.native_started { if let Some(h) = hda.as_deref_mut() { self.fill_native(h, now_ms); } }
                Ok(clock)
            })();
            match result {
                Err(e) => {
                    let detail = match e {
                        crate::Error::Format(s) => String::from(s),
                        crate::Error::Unsupported(s) => s,
                        crate::Error::Truncated => String::from("the file is cut short"),
                    };
                    self.log.push(format!("player: failed {}: {detail}", self.path));
                    self.error = Some(detail);
                    self.stop(hda.as_deref_mut());
                }
                Ok(clock) => {
                    position = clock;
                    let v = self.m.native_video.as_ref().unwrap();
                    if v.finished() && clock >= duration * 1000 {
                        let src = match (self.uses_hda, hda.as_deref()) {
                            (true, Some(h)) => format!("HD Audio stream position, {} underruns", h.underruns()),
                            _ => String::from("system timer"),
                        };
                        self.log.push(format!("player: finished {}: {} frames presented, {} dropped, max presentation delay {} ms, clock {} ms ({})",
                            self.path, v.presented, v.dropped, v.max_skew_us / 1000, clock / 1000, src));
                        if v.max_skew_us > 50_000 {
                            self.log.push(format!("av: the latest picture was frame {} of {}, {} ms late", v.latest_frame, v.presented + v.dropped, v.max_skew_us / 1000));
                        }
                        self.stop(hda.as_deref_mut());
                        self.ended = true;
                    }
                }
            }
        } else { position = self.clock_us(hda, now_ms); }
        let pos_ms = if self.ended { duration } else { (position / 1000).min(duration) };
        Step { frame, pos_ms, levels: None }
    }

    pub fn stats(&self) -> (u64, u64) {
        if self.still_label.is_some() { return (u64::from(self.m.still.is_none()), 0); }
        if let Some(v) = &self.m.native_video { return (v.presented, v.dropped); }
        self.sync.as_ref().map(|s| (s.presented, s.dropped)).unwrap_or((0, 0))
    }
    pub fn recycle(&mut self, buf: Vec<u32>) {
        if self.still_label.is_none() { self.frame_buf = buf; }
    }
}

#[cfg(test)]
mod clock_tests {
    use super::*;

    #[test]
    fn a_stepped_sound_position_is_smoothed_by_the_timer() {
        let mut seen = (0, 0, 0);
        // Steps of 50 ms, read every 10 ms: the clock moves every read instead of every fifth.
        let mut last = 0;
        for t in 0..200u64 {
            let pos = (t / 50) * 50_000;
            let c = smooth_clock(&mut seen, pos, t, true);
            assert!(c >= last, "never back: {} after {}", c, last);
            assert!(c >= pos && c <= pos + HDA_SLEW_MS * 1000, "within one step of the sound: {} at {}", c, pos);
            last = c;
        }
        // Just before a step the clock is close to the real time (10 ms reads), not 50 ms behind.
        let mut seen = (0, 0, 0);
        smooth_clock(&mut seen, 800_000, 800, true);
        assert_eq!(smooth_clock(&mut seen, 800_000, 845, true), 845_000);
    }

    /// The first reading of a new stream used to be 50 ms ahead (it was "first seen" at time 0), which dropped a
    /// picture at the start of every film with sound.
    #[test]
    fn a_new_sound_stream_starts_at_zero() {
        let mut seen = NEW;
        assert_eq!(smooth_clock(&mut seen, 0, 70_000, true), 0);
        assert_eq!(smooth_clock(&mut seen, 0, 70_020, true), 20_000);
        assert_eq!(smooth_clock(&mut seen, 30_000, 70_030, true), 30_000);
    }

    #[test]
    fn a_stalled_or_paused_sound_stops_the_clock() {
        let mut seen = (0, 0, 0);
        smooth_clock(&mut seen, 100_000, 100, true);
        // The sound stops (underrun or its end): at most one step ahead, then still.
        assert_eq!(smooth_clock(&mut seen, 100_000, 400, true), 150_000);
        assert_eq!(smooth_clock(&mut seen, 100_000, 900, true), 150_000);
        // Paused: no timer share, and the clock does not go back.
        let mut seen = (0, 0, 0);
        smooth_clock(&mut seen, 200_000, 200, false);
        assert_eq!(smooth_clock(&mut seen, 200_000, 260, false), 200_000);
        // The sound catching up after running ahead: the clock waits for it rather than jumping back.
        let mut seen = (0, 0, 0);
        smooth_clock(&mut seen, 0, 0, true);
        assert_eq!(smooth_clock(&mut seen, 0, 40, true), 40_000);
        assert_eq!(smooth_clock(&mut seen, 30_000, 41, true), 40_000);
        assert_eq!(smooth_clock(&mut seen, 30_000, 55, true), 44_000);
    }
}
