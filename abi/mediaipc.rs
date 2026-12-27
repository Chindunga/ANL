//! The kernel and the media decoder process (`mediad`).
//!
//! Files are parsed and decoded in `mediad`, a ring-3 process with a system-call filter (console, memory and
//! messages only) under its own account. The kernel keeps the sound card and the screen. They share one
//! control block, [`Ctl`], which lives in `mediad`'s memory; the kernel reads and writes it there.
//!
//! Start-up: the kernel starts `mediad` and sends it [`MSG_OPEN`] (file length, then the file name).
//! `mediad` maps a buffer for the file and the control block, fills in `file_addr` and `file_cap`, and prints
//! `mediad: ctl <hex address>` once. The kernel copies the file in and sends [`MSG_GO`]; `mediad` parses it and
//! sets `state` to [`STATE_OPENED`] or [`STATE_FAILED`].
//!
//! Playback: `mediad` runs the player every few milliseconds. Each field below is written by one side only.
//! Pictures go through two slots: picture `n` is written to slot `n % 2` and published by `frame_seq = n`;
//! it is written only once the kernel has taken picture `n - 2` (`frame_taken`). Sound goes through a ring
//! of whole 4 KiB pages of 48 kHz stereo samples (`ring_wr` and `ring_rd` count bytes since the start).
//! Sound-card operations (start, pause, stop) are requests (`sink_seq`, `sink_op`) the kernel carries out
//! and acknowledges (`sink_ack`), with the samples played published in `clock`.
//! Commands from the Player window (play or pause, close) go the other way (`cmd_seq`, `cmd`, `cmd_ack`).
//!
//! A picture for the wallpaper starts with [`MSG_STILL`] in place of [`MSG_OPEN`]; the file is brought the same way. In
//! state [`STATE_OPENED`] the picture is in `slot_addr[0]`, `frame_w` x `frame_h` pixels: the kernel copies it and ends
//! `mediad`.

pub const MAGIC: u32 = 0x4D45_4449; // "MEDI"
pub const VERSION: u32 = 3;
pub const TEXT: usize = 160;
pub const LOGS: usize = 4;
pub const BARS: usize = 32;
/// Sound ring: as large as the card's own buffer.
pub const RING_BYTES: u64 = 128 * 4096;
/// Largest file the kernel hands over, and the largest picture it takes back.
pub const FILE_MAX: u64 = 32 << 20;
pub const PICTURE_MAX_SIDE: u32 = 4096;
pub const PICTURE_MAX_PIXELS: u64 = 4096 * 2304;
/// The largest side of a screen a wallpaper is made for.
pub const STILL_MAX_SIDE: u32 = 7680;

/// Messages from the kernel (the first byte; sender pid 0).
pub const MSG_OPEN: u8 = 1;
pub const MSG_GO: u8 = 2;
/// Something for `mediad` to look at: a command or a sound-card acknowledgement.
pub const MSG_WAKE: u8 = 3;
/// A picture is to cover so many pixels: file length (u64), then width and height (u32), little-endian.
pub const MSG_STILL: u8 = 4;

pub const STATE_STARTING: u32 = 0;
pub const STATE_BUFFER: u32 = 1;
pub const STATE_OPENED: u32 = 2;
pub const STATE_FAILED: u32 = 3;

pub const FLAG_NATIVE_VIDEO: u32 = 1;
pub const FLAG_NATIVE_AUDIO: u32 = 2;

pub const SINK_START: u32 = 1;
pub const SINK_PAUSE: u32 = 2;
pub const SINK_STOP: u32 = 3;

pub const CMD_TOGGLE: u32 = 1;

#[repr(C)]
pub struct Ctl {
    pub magic: u32,
    pub version: u32,
    // Written by mediad.
    pub state: u32,
    pub flags: u32,
    pub file_addr: u64,
    pub file_cap: u64,
    pub dur_ms: u64,
    pub video_text: [u8; TEXT],
    pub audio_text: [u8; TEXT],
    pub error: [u8; TEXT],
    pub pos_ms: u64,
    pub presented: u64,
    pub dropped: u64,
    pub playing: u32,
    pub ended: u32,
    pub audio_failed: u32,
    pub has_error: u32,
    pub levels_seq: u32,
    pub cmd_ack: u32,
    pub levels: [f32; BARS],
    pub log_seq: u32,
    pub sink_seq: u32,
    pub log: [[u8; TEXT]; LOGS],
    pub frame_seq: u32,
    pub frame_w: u32,
    pub frame_h: u32,
    pub sink_op: u32,
    pub slot_addr: [u64; 2],
    pub ring_addr: u64,
    pub ring_wr: u64,
    // Written by the kernel.
    pub ring_rd: u64,
    /// The card's position: sample frames played, when that was read (the clock page's ms; 0 while the card stands
    /// still), and both combined with XOR. The kernel reads it once per desktop pass, 100 ms and more apart while the
    /// desktop draws, so `mediad` counts on from the time. The third value tells a half-written pair.
    pub clock: [u64; 3],
    pub frame_taken: u32,
    pub sink_ack: u32,
    pub hda_ready: u32,
    pub underruns: u32,
    pub cmd_seq: u32,
    pub cmd: u32,
    pub log_taken: u32,
    pub _pad: u32,
}

/// A text field: the bytes up to the first zero.
pub fn text(b: &[u8; TEXT]) -> &str {
    let n = b.iter().position(|&c| c == 0).unwrap_or(TEXT);
    core::str::from_utf8(&b[..n]).unwrap_or("")
}

/// Fills a text field, cut at a character boundary.
pub fn set_text(b: &mut [u8; TEXT], s: &str) {
    let mut n = s.len().min(TEXT - 1);
    while !s.is_char_boundary(n) { n -= 1; }
    b[..n].copy_from_slice(&s.as_bytes()[..n]);
    for c in b[n..].iter_mut() { *c = 0; }
}

/// Validate both dimensions and the total number of pixels before a copy or allocation.
pub fn frame_pixels(w: u32, h: u32, side_limit: u32) -> Option<usize> {
    if w == 0 || h == 0 || w > side_limit || h > side_limit { return None; }
    let n = u64::from(w).checked_mul(u64::from(h))?;
    if n > PICTURE_MAX_PIXELS { return None; }
    usize::try_from(n).ok()
}

pub fn aligned_ring_position(pos: u64) -> bool { pos % 4096 == 0 }

pub fn valid_sink_op(op: u32) -> bool { matches!(op, SINK_START | SINK_PAUSE | SINK_STOP) }

/// The decoder publishes normalized amplitudes, not arbitrary float payloads.
pub fn clean_levels(mut levels: [f32; BARS]) -> [f32; BARS] {
    for x in &mut levels { *x = if x.is_finite() { (*x).clamp(0.0, 1.0) } else { 0.0 }; }
    levels
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn validates_picture_and_ring_bounds() {
        assert_eq!(frame_pixels(4096, 2304, PICTURE_MAX_SIDE), Some(9_437_184));
        assert_eq!(frame_pixels(7680, 1080, STILL_MAX_SIDE), Some(8_294_400));
        assert_eq!(frame_pixels(7680, 7680, STILL_MAX_SIDE), None);
        assert_eq!(frame_pixels(4097, 1, PICTURE_MAX_SIDE), None);
        assert_eq!(frame_pixels(0, 1, PICTURE_MAX_SIDE), None);
        assert_eq!(frame_pixels(u32::MAX, u32::MAX, u32::MAX), None);
        assert!(aligned_ring_position(0));
        assert!(aligned_ring_position(RING_BYTES));
        assert!(!aligned_ring_position(1));
        assert!(!aligned_ring_position(u64::MAX));
        assert!(valid_sink_op(SINK_STOP));
        assert!(!valid_sink_op(0));
    }
    #[test]
    fn sanitizes_visualizer_levels() {
        let mut l = [0.5; BARS];
        l[0] = f32::NAN; l[1] = f32::INFINITY; l[2] = -1.0; l[3] = 2.0;
        let l = clean_levels(l);
        assert_eq!(&l[..5], &[0.0, 0.0, 0.0, 1.0, 0.5]);
    }
}
