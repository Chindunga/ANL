//! Audio-clocked A/V sync.
//!
//! The master clock is the audio device: the number of sample frames it has
//! actually played (from the HD Audio stream position, LPIB). Each video
//! frame has a presentation time `pts = index x frame duration`. On every
//! tick the player asks which frame belongs on screen now:
//!
//! * the newest frame with `pts <= clock` is shown;
//! * frames that became due and were overtaken before they could be shown
//!   are dropped (counted), so video never drifts behind audio;
//! * a frame is never shown early, so video never runs ahead.
//!
//! Without an audio track the clock is the system timer instead.

#[derive(Clone, Debug, Default)]
pub struct AvSync {
    pub frame_us: u64,
    pub frames: usize,
    shown: Option<usize>,
    pub presented: u64,
    pub dropped: u64,
    /// Largest |clock - pts| seen at presentation, in microseconds.
    pub max_skew_us: u64,
}

impl AvSync {
    pub fn new(frame_us: u64, frames: usize) -> Self { AvSync { frame_us: frame_us.max(1), frames, ..Default::default() } }
    pub fn pts_us(&self, i: usize) -> u64 { i as u64 * self.frame_us }
    /// The frame due at `clock_us`, if it is not already on screen.
    pub fn due(&mut self, clock_us: u64) -> Option<usize> {
        if self.frames == 0 { return None; }
        let target = ((clock_us / self.frame_us) as usize).min(self.frames - 1);
        let next = self.shown.map(|s| s + 1).unwrap_or(0);
        if target < next { return None; }
        self.dropped += (target - next) as u64;
        self.presented += 1;
        self.shown = Some(target);
        self.max_skew_us = self.max_skew_us.max(clock_us.saturating_sub(self.pts_us(target)));
        Some(target)
    }
    pub fn shown(&self) -> Option<usize> { self.shown }
    pub fn finished(&self, clock_us: u64) -> bool { clock_us >= self.frames as u64 * self.frame_us }
    /// Seeking: the frame of that moment is shown next, and none is counted as dropped. Says when it is due.
    pub fn seek(&mut self, to_us: u64) -> u64 {
        let i = ((to_us / self.frame_us) as usize).min(self.frames.saturating_sub(1));
        self.shown = i.checked_sub(1);
        self.pts_us(i)
    }
}

/// Audio sample frames at 48 kHz -> microseconds.
pub fn samples_to_us(frames: u64) -> u64 { frames * 1_000_000 / crate::RATE as u64 }
