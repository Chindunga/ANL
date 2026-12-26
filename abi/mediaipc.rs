//! The kernel and the media decoder process (`mediad`).
//!
//! Files are parsed and decoded in `mediad`, a ring-3 process with a system-call filter (console, memory and
//! messages only) under its own account. The kernel keeps the sound card and the screen. They share one
//! control block, [`Ctl`], which lives in `mediad`'s memory; the kernel reads and writes it there.
//!
//! Start-up: the kernel starts `mediad` and sends it [`MSG_OPEN`] (file length, then the file name).
//! `mediad` maps the control block, fills it in and prints `mediad: ctl <hex address>` once. It then reads the file as
//! described below, and sets `state` to [`STATE_OPENED`] or [`STATE_FAILED`].
//!
//! The file: `mediad` never has all of it (and it may be longer than the machine has memory). It asks for parts: number `n`
//! is in `wants[n % WANTS]`, and `want_seq` counts them. The kernel copies them to where they are wanted, one after the
//! other, sets the part's bit in `got_bad` if it could not, counts them in `got_seq`, and sends [`MSG_WAKE`].
//!
//! Playback: `mediad` runs the player every few milliseconds. Each field below is written by one side only.
//! Pictures go through two slots: picture `n` is written to slot `n % 2` and published by `frame_seq = n`;
//! it is written only once the kernel has taken picture `n - 2` (`frame_taken`). Sound goes through a ring
//! of whole 4 KiB pages of 48 kHz stereo samples (`ring_wr` and `ring_rd` count bytes since the start).
//! Sound-card operations (start, pause, stop) are requests (`sink_seq`, `sink_op`) the kernel carries out
//! and acknowledges (`sink_ack`), with the samples played published in `clock`.
//! Commands from the Player window (play or pause, go to a moment) go the other way (`cmd_seq`, `cmd`, `cmd_arg`, `cmd_ack`).
//!
//! A picture for the wallpaper starts with [`MSG_STILL`] in place of [`MSG_OPEN`]; the file is read the same way. In
//! state [`STATE_OPENED`] the picture is in `slot_addr[0]`, `frame_w` x `frame_h` pixels: the kernel copies it and ends
//! `mediad`.

pub const MAGIC: u32 = 0x4D45_4449; // "MEDI"
pub const VERSION: u32 = 4;
pub const TEXT: usize = 160;
pub const LOGS: usize = 4;
pub const BARS: usize = 32;
/// Sound ring: as large as the card's own buffer.
pub const RING_BYTES: u64 = 128 * 4096;
/// Parts of the file on their way at once, and how long one is at most.
pub const WANTS: usize = 4;
pub const PART_MAX: u32 = 256 << 10;
/// The largest file with a single picture, which is read whole, and the largest picture the kernel takes back.
pub const STILL_FILE_MAX: u64 = 32 << 20;
pub const PICTURE_MAX_SIDE: u32 = 4096;
pub const PICTURE_MAX_PIXELS: u64 = 4096 * 2304;
/// The largest side of a screen a wallpaper is made for.
pub const STILL_MAX_SIDE: u32 = 7680;

/// Messages from the kernel (the first byte; sender pid 0).
pub const MSG_OPEN: u8 = 1;
/// Something for `mediad` to look at: a part of the file, a command or a sound-card acknowledgement.
pub const MSG_WAKE: u8 = 3;
/// A picture is to cover so many pixels: file length (u64), then width and height (u32), little-endian.
pub const MSG_STILL: u8 = 4;

pub const STATE_STARTING: u32 = 0;
/// The control block is filled in, and the file is being read.
pub const STATE_READING: u32 = 1;
pub const STATE_OPENED: u32 = 2;
pub const STATE_FAILED: u32 = 3;

pub const FLAG_NATIVE_VIDEO: u32 = 1;
pub const FLAG_NATIVE_AUDIO: u32 = 2;

pub const SINK_START: u32 = 1;
pub const SINK_PAUSE: u32 = 2;
pub const SINK_STOP: u32 = 3;

pub const CMD_TOGGLE: u32 = 1;
/// Goes to the moment `cmd_arg` (ms).
pub const CMD_SEEK: u32 = 2;

/// A part of the file that is wanted: `len` bytes from `at`, to the address `addr` in `mediad`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Want { pub at: u64, pub addr: u64, pub len: u32, pub _pad: u32 }

#[repr(C)]
pub struct Ctl {
    pub magic: u32,
    pub version: u32,
    // Written by mediad.
    pub state: u32,
    pub flags: u32,
    pub wants: [Want; WANTS],
    pub want_seq: u32,
    pub _pad: u32,
    /// How long it plays. For some sound files that is an estimate, which gets better.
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
    pub cmd_arg: u64,
    pub log_taken: u32,
    pub got_seq: u32,
    pub got_bad: u32,
    pub _pad2: u32,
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
