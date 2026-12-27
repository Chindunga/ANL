//! The kernel and the speech daemon (`speechd`): the screen reader's voice.
//!
//! `speechd` is the sole authority for speech. initd starts it (its `speechd` unit); the kernel creates it
//! under its own account (speech, uid 908) with the console, memory and messages only, and refuses to start
//! it for anyone but initd. It turns text into sound with the `speech` crate and hands the sound to the kernel,
//! which plays it on the HD Audio card between clips of the Player (the Player comes first).
//!
//! Start-up:
//!   1. The kernel sends `[MSG_START]`.
//!   2. `speechd` maps the control block ([`Ctl`]) and the sound ring ([`RING_BYTES`]) and prints
//!      `speechd: ctl <hex address>` once.
//!
//! Then, for each thing to say, the kernel sends `[MSG_SAY, seq: u32 LE, text...]` (UTF-8, at most
//! [`TEXT_MAX`] bytes; `seq` counts up from 1). A new message replaces whatever is still being said: `speechd`
//! stops making the old sound, sets `say_at` to the ring position where the new sound starts and then
//! `say_seq` to its `seq` under the version-2 `say_gen` sequence counter, and writes the new sound from there. The kernel drops everything before `say_at`
//! once it sees the `seq` it sent. `speechd` writes whole pages of 48 kHz 16-bit stereo, the last one padded
//! with silence, and moves `ring_wr` after each. It writes only while `ring_wr - ring_rd` leaves a page free;
//! the kernel sends `[MSG_WAKE]` after it took pages. `idle` is 1 once everything sent has been written.
//! `MSG_STOP` drops what is left (the Player started, or the reader was turned off).
//!
//! `speechd` makes no decision about what is said: the kernel passes on the screen reader's announcements.
pub const MSG_START: u8 = 1;
pub const MSG_SAY: u8 = 2;
pub const MSG_WAKE: u8 = 3;
pub const MSG_STOP: u8 = 4;
pub const MAGIC: u32 = 0x5350_4b31; // "SPK1"
pub const VERSION: u32 = 2;
pub const PAGE_BYTES: u64 = 4096;
/// The sound ring: 256 KiB, about 1.4 s of 48 kHz stereo.
pub const RING_BYTES: u64 = 256 * 1024;
/// Longest text in one message.
pub const TEXT_MAX: usize = 200;

#[repr(C)]
pub struct Ctl {
    pub magic: u32,
    pub version: u32,
    /// The ring's address in `speechd`.
    pub ring_addr: u64,
    /// Bytes written to the ring since start (counts up; the ring position is this modulo `RING_BYTES`).
    pub ring_wr: u64,
    /// Bytes the kernel has taken (written by the kernel).
    pub ring_rd: u64,
    /// The last `seq` whose sound has started (written after `say_at`).
    pub say_seq: u32,
    /// 1 when everything sent has been turned into sound and written.
    pub idle: u32,
    /// Where the sound of `say_seq` starts in the ring (a `ring_wr` value).
    pub say_at: u64,
    /// Things said since start, and milliseconds of sound made (for `services` and the tests).
    pub said: u32,
    pub said_ms: u32,
    /// Version 2: odd while a new announcement's at/seq pair is being published.
    pub say_gen: u32,
    pub _pad: u32,
}

/// The daemon writes whole PCM pages. Every published cursor must represent
/// a valid window of the ring, including when the ring is empty.
pub fn ring_window(rd: u64, wr: u64) -> Option<u64> {
    if rd % PAGE_BYTES != 0 || wr % PAGE_BYTES != 0 { return None; }
    let bytes = wr.checked_sub(rd)?;
    (bytes <= RING_BYTES).then_some(bytes)
}

pub fn layout_valid(ctl: u64, ring: u64) -> bool {
    let Some(ctl_end) = ctl.checked_add(core::mem::size_of::<Ctl>() as u64) else { return false };
    let Some(ring_end) = ring.checked_add(RING_BYTES) else { return false };
    ctl != 0 && ring != 0 && ctl % 8 == 0 && ring % PAGE_BYTES == 0 &&
        (ctl_end <= ring || ring_end <= ctl)
}

#[cfg(test)]
mod transport_tests {
    use super::*;
    #[test]
    fn rejects_broken_audio_windows() {
        assert_eq!(ring_window(4096, 8192), Some(4096));
        assert_eq!(ring_window(4096, 4096 + RING_BYTES), Some(RING_BYTES));
        assert_eq!(ring_window(4096, 0), None);
        assert_eq!(ring_window(0, RING_BYTES + 4096), None);
        assert_eq!(ring_window(1, 4096), None);
        assert_eq!(ring_window(0, 4097), None);
    }
    #[test]
    fn rejects_overlapping_and_wrapping_layout() {
        assert!(layout_valid(0x1000, 0x2000));
        assert!(!layout_valid(0x2000, 0x2000));
        assert!(!layout_valid(0x1000, 0x2001));
        assert!(!layout_valid(0x1000, u64::MAX & !4095));
    }
}
