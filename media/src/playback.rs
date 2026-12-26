//! Playback: decoding, the sound stream and audio-clocked video presentation.
//!
//! Runs in the sandboxed `mediad` process (ring 3). The sound card stays in the kernel; this side sees it
//! through a [`Sink`], which queues whole 4 KiB pages of 48 kHz stereo samples and reports how many the
//! card has played.
//!
//! Clock: with a sound card, the clock is the number of 48 kHz sample frames the card has consumed, so
//! pictures follow what is actually heard. Without one, the millisecond clock stands in.
//!
//! Nothing is decoded before it is due: sound as the card needs it, pictures one ahead.
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use crate::source::Source;
use crate::sync::{samples_to_us, AvSync};
use crate::{Error, Media, RATE};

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

/// Sound kept after it was read, in samples: what the card's ring holds at most, which is read again after a pause, and what
/// the level meter shows of the past.
pub const KEEP: usize = 4 * RATE as usize;
/// Pages kept queued for AAC, whose decoding is slow here: half a second. (Others fill the card's ring.)
const AAC_PAGES: usize = 24;
/// Sound that is only read for the level meter goes on by this much a step at most.
const UNHEARD: usize = 8192;

pub struct Playback {
    pub path: String,
    file: &'static dyn Source,
    m: Media,
    sync: Option<AvSync>,
    pub playing: bool,
    pub ended: bool,
    /// Where playing goes on, in samples at 48 kHz: the clock runs from here once it is `running`.
    at: u64,
    running: bool,
    /// Timer clock (no sound card): when it began to run.
    from_ms: u64,
    uses_hda: bool,
    /// The sound card's position moves in steps (QEMU's HD Audio: about every 50 ms). Between steps the clock
    /// runs on the system timer from the last step, by at most `HDA_SLEW_MS`, and never goes back:
    /// (last position in microseconds, when it was first seen, the last clock given out).
    hda_seen: (u64, u64, u64),
    last_levels_ms: u64,
    /// After a jump while it stands still: the picture there is still to be shown.
    look: bool,
    pub log: Vec<String>,
    pub error: Option<String>,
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

/// Milliseconds as samples.
const MS: u64 = RATE as u64 / 1000;

impl Playback {
    /// Opens `file`, which is read as it plays.
    pub fn open(path: &str, file: &'static dyn Source) -> Result<Playback, String> {
        let name = path.rsplit('/').next().unwrap_or(path);
        let m = Media::open(file, name).map_err(|e| match e { Error::Unsupported(s) => format!("not supported: {}", s), e => e.text() })?;
        let sync = m.video.as_ref().map(|v| AvSync::new(v.frame_us, v.frames.len()));
        let still_label = m.still.as_ref().map(|i| format!("{} {}x{}", m.kind.label(), i.w, i.h));
        Ok(Playback { path: String::from(path), file, m, sync, playing: false, ended: false, at: 0, running: false, from_ms: 0, uses_hda: false,
            hda_seen: NEW, last_levels_ms: 0, look: false, log: Vec::new(), error: None, audio_failed: false, frame_buf: Vec::new(), still_label, armed: false })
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
        if self.m.mute { return format!("{} audio track not decoded", if self.m.kind == crate::Kind::Avi { "AVI" } else { "MP4" }); }
        let Some(s) = &self.m.sound else { return String::from("No sound track") };
        if self.audio_failed { return if s.is_aac() { String::from("AAC track could not be decoded") } else { String::from("The sound could not be read") }; }
        let (rate, ch, codec) = s.source();
        let conv = if rate == RATE && ch == 2 && !s.is_aac() { "" } else { ", played at 48 kHz stereo" };
        format!("{} {} {}{}", codec, khz(rate), chans(ch), conv)
    }

    pub fn native_video(&self) -> bool { self.m.native_video.is_some() }
    pub fn native_audio(&self) -> bool { self.native_video() && self.m.sound.is_some() }
    fn sound_only(&self) -> bool { self.m.video.is_none() && self.m.native_video.is_none() }

    /// Starts (or restarts after the end) playback: the clock runs from the next step at which there is something to show.
    pub fn start(&mut self) {
        if self.ended { self.rewind(); }
        self.playing = true;
    }
    fn rewind(&mut self) {
        (self.at, self.running, self.ended, self.audio_failed) = (0, false, false, false);
        if let Some(s) = self.sync.as_mut() { *s = AvSync::new(s.frame_us, s.frames); }
        if let Some(v) = self.m.native_video.as_mut() { v.rewind(); }
    }

    /// The clock begins to run, and the sound with it, if there is a card for it.
    fn run(&mut self, hda: Option<&mut (dyn Sink + 'static)>, now_ms: u64) {
        (self.running, self.from_ms, self.uses_hda) = (true, now_ms, false);
        // It goes on from the sound's first reading, not from when it stopped.
        self.hda_seen = (0, NEW.1, samples_to_us(self.at));
        if self.audio_failed { return; }
        let Some(s) = self.m.sound.as_mut() else { return };
        if !s.resume_at(self.at) { s.seek(self.at); }
        if let Some(h) = hda.filter(|h| h.ready()) {
            self.uses_hda = true;
            self.fill(h, now_ms);
            if self.uses_hda { h.start(); }
        }
    }
    /// The clock stands still where it is, and the sound card has nothing more of this.
    fn halt(&mut self, hda: Option<&mut (dyn Sink + 'static)>, now_ms: u64) {
        if !core::mem::take(&mut self.running) { return; }
        match hda {
            Some(h) if self.uses_hda => { h.pause(); self.at += h.played(); h.stop(); }
            _ if self.uses_hda => {}
            _ => self.at += now_ms.saturating_sub(self.from_ms) * MS,
        }
        self.uses_hda = false;
    }

    pub fn pause(&mut self, hda: Option<&mut (dyn Sink + 'static)>, now_ms: u64) {
        if !self.playing { return; }
        self.halt(hda, now_ms);
        (self.playing, self.last_levels_ms) = (false, 0);
    }

    pub fn toggle(&mut self, hda: Option<&mut (dyn Sink + 'static)>, now_ms: u64) {
        if self.still_label.is_some() || self.error.is_some() { return; }
        if self.armed { self.armed = false; return; }
        if self.playing { self.pause(hda, now_ms) } else { self.start() }
    }

    /// Goes to another moment. A film goes on from a picture that needs no others: the last before that moment, or the first
    /// after it if that would not be a step forward. After the end, playing goes on.
    pub fn seek(&mut self, mut hda: Option<&mut (dyn Sink + 'static)>, to_ms: u64, now_ms: u64) {
        if self.still_label.is_some() || self.error.is_some() { return; }
        let now = self.clock_us(hda.as_deref_mut(), now_ms).min(self.duration_ms() * 1000);
        self.halt(hda, now_ms);
        let mut to = to_ms.min(self.duration_ms()) * 1000;
        if let Some(v) = self.m.native_video.as_mut() {
            // Past the last picture there may still be sound; the picture stays.
            match v.seek(self.file, to, now) { Ok(Some(us)) => to = us, Ok(None) => return, Err(e) => { self.fail(e); return; } }
        }
        if let Some(s) = self.sync.as_mut() { let shown = s.seek(to); if to < s.pts_us(s.frames) { to = shown; } }
        if core::mem::take(&mut self.ended) { self.playing = true; }
        self.at = (to * MS).div_ceil(1000);
        self.look = !self.playing;
        self.last_levels_ms = 0;
        self.log.push(format!("player: at {} ms of {}", to / 1000, self.duration_ms()));
    }

    /// Stops for good (window closed); the sound card is rewound.
    pub fn stop(&mut self, hda: Option<&mut (dyn Sink + 'static)>) {
        if self.uses_hda { if let Some(h) = hda { h.stop(); } }
        (self.playing, self.running, self.uses_hda) = (false, false, false);
    }
    fn fail(&mut self, e: Error) {
        let why = e.text();
        self.log.push(format!("player: failed {}: {}", self.path, why));
        self.error = Some(why);
    }

    fn clock_us(&mut self, hda: Option<&mut (dyn Sink + 'static)>, now_ms: u64) -> u64 {
        if !self.running { return samples_to_us(self.at); }
        if self.uses_hda {
            let pos = samples_to_us(self.at + hda.map_or(0, |h| h.played()));
            return smooth_clock(&mut self.hda_seen, pos, now_ms, self.playing);
        }
        samples_to_us(self.at) + now_ms.saturating_sub(self.from_ms) * 1000
    }

    /// Keeps the card supplied.
    fn fill(&mut self, h: &mut dyn Sink, now_ms: u64) {
        let Some(s) = self.m.sound.as_mut() else { return };
        let (file, mut failure) = (self.file, None);
        let pages = if s.is_aac() { AAC_PAGES } else { usize::MAX };
        h.feed_pages(pages, &mut |buf| {
            if failure.is_some() { return 0; }
            s.read(file, buf).unwrap_or_else(|e| { failure = Some(e); 0 })
        });
        if let Some(e) = failure {
            self.at += h.played();
            h.stop();
            (self.uses_hda, self.from_ms) = (false, now_ms);
            self.silent(e);
        }
    }
    /// The sound cannot be read any further. A film goes on without it.
    fn silent(&mut self, e: Error) {
        let aac = self.m.sound.as_ref().is_some_and(|s| s.is_aac());
        self.audio_failed = true;
        if self.sound_only() || e == Error::Gone { return self.fail(e); }
        self.log.push(format!("player: {} track failed {}; continuing with system timer", if aac { "AAC" } else { "sound" }, self.path));
    }

    /// One event-loop step: keeps the DMA ring full, reads the clock and
    /// decodes the picture that is due.
    pub fn step(&mut self, mut hda: Option<&mut (dyn Sink + 'static)>, now_ms: u64) -> Step {
        if self.still_label.is_some() {
            self.armed = false;
            let frame = self.m.still.take().map(|i| (i.px, i.w as usize, i.h as usize));
            return Step { frame, pos_ms: 0, levels: None };
        }
        if core::mem::take(&mut self.armed) { self.start(); }
        let (mut frame, mut levels) = (None, None);
        let mut clock = samples_to_us(self.at);
        if self.error.is_none() {
            match self.go_on(hda.as_deref_mut(), now_ms, &mut frame) { Ok(us) => clock = us, Err(e) => self.fail(e) }
            // (Once more after it stopped.)
            if self.sound_only() && now_ms >= self.last_levels_ms + 40 && (self.running || self.last_levels_ms == 0) {
                self.last_levels_ms = now_ms;
                levels = Some(self.levels(clock));
            }
        }
        if self.error.is_some() { self.stop(hda); return Step { frame, pos_ms: clock / 1000, levels: None }; }
        if self.over(clock) {
            let src = match (self.uses_hda, hda.as_deref()) {
                (true, Some(h)) => format!("HD Audio stream position, {} underruns", h.underruns()),
                _ => String::from("system timer"),
            };
            let mut stats = self.sync.as_ref().map(|s| format!("{} frames presented, {} dropped, max A/V skew {} ms, ", s.presented, s.dropped, s.max_skew_us / 1000)).unwrap_or_default();
            if let Some(v) = &self.m.native_video { stats = format!("{} frames presented, {} dropped, max presentation delay {} ms, ", v.presented, v.dropped, v.max_skew_us / 1000); }
            self.log.push(format!("player: finished {}: {}clock {} ms ({})", self.path, stats, clock / 1000, src));
            if let Some(v) = self.m.native_video.as_ref().filter(|v| v.max_skew_us > 50_000) {
                self.log.push(format!("av: the latest picture was frame {} of {}, {} ms late", v.latest_frame, v.presented + v.dropped, v.max_skew_us / 1000));
            }
            self.halt(hda.as_deref_mut(), now_ms);
            self.stop(hda);
            (self.at, self.ended) = ((self.duration_ms() * MS), true);
            clock = self.duration_ms() * 1000;
        }
        Step { frame, pos_ms: (clock / 1000).min(self.duration_ms()), levels }
    }
    /// Decodes, shows and feeds what is due, and says what the time is.
    fn go_on(&mut self, mut hda: Option<&mut (dyn Sink + 'static)>, now_ms: u64, frame: &mut Option<(Vec<u32>, usize, usize)>) -> crate::Result<u64> {
        let file = self.file;
        if !self.playing && !self.look { return Ok(self.clock_us(hda, now_ms)); }
        // Decoding waits until a due picture is shown, unless there is none to show yet.
        if let Some(v) = self.m.native_video.as_mut() { if !v.ready() { v.pump(file)?; } }
        let ready = self.m.native_video.as_ref().is_none_or(|v| v.ready() || v.finished());
        if self.playing && !self.running && ready { self.run(hda.as_deref_mut(), now_ms); }
        let clock = self.clock_us(hda.as_deref_mut(), now_ms);
        if let Some(v) = self.m.native_video.as_mut() {
            if v.due(clock) { *frame = v.present(clock, core::mem::take(&mut self.frame_buf))?.map(|i| (i.px, i.w as usize, i.h as usize)); }
            if self.playing { v.pump(file)?; }
        }
        if let (Some(s), Some(v)) = (self.sync.as_mut(), self.m.video.as_ref()) {
            if let Some(i) = s.due(clock) {
                match v.frame(file, i) {
                    Ok(img) => {
                        self.frame_buf.clear();
                        self.frame_buf.extend_from_slice(&img.px);
                        *frame = Some((core::mem::take(&mut self.frame_buf), img.w as usize, img.h as usize));
                    }
                    Err(Error::Gone) => return Err(Error::Gone),
                    Err(e) => if self.log.len() < 4 { self.log.push(format!("player: frame {}: {:?}", i, e)); },
                }
            }
        }
        if ready { self.look = false; }
        // Sound after the picture: the card has pages queued, a due picture has none.
        if self.running && self.uses_hda { if let Some(h) = hda { self.fill(h, now_ms); } }
        Ok(clock)
    }
    /// Everything was shown and heard.
    fn over(&self, clock: u64) -> bool {
        let sound = self.m.sound.as_ref().filter(|_| !self.audio_failed && (self.uses_hda || self.sound_only()));
        self.playing && self.running && self.m.native_video.as_ref().is_none_or(|v| v.finished()) && sound.is_none_or(|s| s.done())
            && clock >= self.duration_ms() * 1000
    }
    /// How loud it was lately. Without a card nobody else reads the sound.
    fn levels(&mut self, clock: u64) -> [f32; BARS] {
        let mut l = [0f32; BARS];
        let Some(s) = self.m.sound.as_mut() else { return l };
        let now = (clock as u128 * RATE as u128 / 1_000_000) as u64;
        if self.running && !self.uses_hda {
            let mut unheard = alloc::vec![0i16; 2 * (now + 1).saturating_sub(s.position()).min(UNHEARD as u64) as usize];
            if let Err(e) = s.read(self.file, &mut unheard) { self.silent(e); return l; }
        }
        let win = RATE as u64 / 30;
        for (k, out) in l.iter_mut().enumerate() {
            let end = now.saturating_sub((BARS - 1 - k) as u64 * win);
            *out = (s.loudness(end.saturating_sub(win), end) * 3.2).min(1.0);
        }
        l
    }

    /// Nothing will happen by itself.
    pub fn at_rest(&self) -> bool { !self.playing && !self.armed && !self.look && self.m.still.is_none() }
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
