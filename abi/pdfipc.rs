//! A program and its document worker (`pdfd`).
//!
//! PDF documents are read and drawn in `pdfd`, a ring-3 process with a system-call filter (console, memory and messages only)
//! under its own account, one for each open document. A program gets one with `helper_open` (`HELPER_PDF`): the handle of a
//! channel to it, and memory that both have mapped, [`BYTES`] long. The worker is not told whose document it is or what it is
//! called; it gets the bytes, and gives back pictures and words. It ends when the program closes the channel.
//!
//! The kernel tells the worker with [`MSG_START`] which handle and which memory it has. After that the kernel has no part in it.
//!
//! One request at a time: the program writes [`Ask`] into the channel, with text behind it where that is needed, and gets one
//! [`Answer`] with the same number. What is larger is in the shared memory from [`DATA_AT`] on: the program puts a part of the
//! file there, the worker the pixels, letters, links and entries. A program that no longer wants the answer it waits for writes
//! its number into `stop`; the answer comes all the same, as [`STOPPED`] or with what was finished.
//!
//! Neither side trusts the other: lengths and numbers are checked where they are used, and what is in the shared memory is
//! copied before it is looked at.

pub const VERSION: u32 = 1;
/// The shared memory: a page for [`Shared`], and room for the pixels of half a window of the largest size.
pub const PAGES: u64 = 1 + DATA_BYTES as u64 / 4096;
pub const BYTES: usize = PAGES as usize * 4096;
pub const DATA_AT: usize = 4096;
pub const DATA_BYTES: usize = 2 << 20;
/// The longest document that is taken.
pub const FILE_MAX: u64 = 64 << 20;
/// The largest side a page can have, in pixels, and the longest text that goes with a request.
pub const SIDE_MAX: i32 = 1 << 20;
pub const TEXT_MAX: usize = 1024;

/// Message from the kernel (first byte; then u32 each, little-endian): the shared memory's number, the channel's handle, how much
/// heap the worker may have (MiB), and whether the steps are to be logged (a test image).
pub const MSG_START: u8 = 1;

/// The document has `a` | `b` << 32 bytes; they follow with `PART`. First of all.
pub const NEW: u32 = 1;
/// `c` bytes of it from `a` | `b` << 32 on are in the shared memory.
pub const PART: u32 = 2;
/// Opens it, all parts being there. Text: the password, if one is needed. Answer: `a` pages; text: its title.
pub const OPEN: u32 = 3;
/// The sizes of pages from `a` on: `a` of them, two f32 each (points).
pub const SIZES: u32 = 4;
/// Draws a part of page `a`: `x`, `y`, `w`, `h` of the picture it has with `b`, `c` (f32 bits) pixels for each point, in red,
/// green, blue: 0x00RRGGBB. `d` = `AHEAD`: nothing is given back, it is only drawn so that it is there when it is wanted.
pub const DRAW: u32 = 5;
/// The letters of page `a`: `a` of them ([`LETTER`] bytes each).
pub const TEXT: u32 = 6;
/// Where the text is found on page `a`: `a` places, each from letter to letter (two u32).
pub const FIND: u32 = 7;
/// The table of contents ([`ENTRY`]), and the links of page `a` ([`LINK`]): `a` of them, `b` bytes.
pub const CONTENTS: u32 = 8;
pub const LINKS: u32 = 9;

pub const AHEAD: u32 = 1;

pub const DONE: u32 = 0;
/// It was given up as the program wished.
pub const STOPPED: u32 = 1;
/// It needs a password, or another one.
pub const LOCKED: u32 = 2;
/// Not a document, or too damaged; locked in a way that is not known here; too long; no such page, or a request that makes no sense.
pub const DAMAGED: u32 = 3;
pub const UNKNOWN_LOCK: u32 = 4;
pub const TOO_LONG: u32 = 5;
pub const WRONG: u32 = 6;

/// How many pixels a side of so many points has at `k` pixels for each point; None if that is none or too many.
pub fn side(points: f32, k: f32) -> Option<i32> {
    let n = points as f64 * k as f64;
    (n > 0.0 && n <= SIDE_MAX as f64).then(|| (n + 0.999) as i32)
}

#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct Ask { pub op: u32, pub nr: u32, pub a: u32, pub b: u32, pub c: u32, pub d: u32, pub x: i32, pub y: i32, pub w: i32, pub h: i32 }
#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct Answer { pub nr: u32, pub state: u32, pub a: u32, pub b: u32 }

/// The start of the shared memory, written by the program: the number of the request it gives up (that and all before it), and
/// of the last one it made (written before the request goes out, so that the worker can leave off what it does of itself).
#[repr(C)]
pub struct Shared { pub stop: u32, pub asked: u32 }

pub const ASK: usize = 40;
pub const ANSWER: usize = 16;
impl Ask {
    pub fn bytes(&self) -> [u8; ASK] { pack([self.op, self.nr, self.a, self.b, self.c, self.d, self.x as u32, self.y as u32, self.w as u32, self.h as u32]) }
    pub fn from(b: &[u8]) -> Option<Ask> { let w = words::<10>(b)?; Some(Ask { op: w[0], nr: w[1], a: w[2], b: w[3], c: w[4], d: w[5], x: w[6] as i32, y: w[7] as i32, w: w[8] as i32, h: w[9] as i32 }) }
}
impl Answer {
    pub fn bytes(&self) -> [u8; ANSWER] { pack([self.nr, self.state, self.a, self.b]) }
    pub fn from(b: &[u8]) -> Option<Answer> { let w = words::<4>(b)?; Some(Answer { nr: w[0], state: w[1], a: w[2], b: w[3] }) }
}
fn pack<const W: usize, const N: usize>(w: [u32; W]) -> [u8; N] {
    let mut b = [0; N];
    for (to, w) in b.chunks_exact_mut(4).zip(w) { to.copy_from_slice(&w.to_le_bytes()); }
    b
}
fn words<const W: usize>(b: &[u8]) -> Option<[u32; W]> {
    if b.len() < W * 4 { return None; }
    let mut w = [0; W];
    for (w, b) in w.iter_mut().zip(b.chunks_exact(4)) { *w = u32::from_le_bytes([b[0], b[1], b[2], b[3]]); }
    Some(w)
}

/// A letter: the character, and its place (left, top, right, bottom; f32, points from the page's upper left corner).
pub const LETTER: usize = 20;
/// An entry of the table of contents: level, page (`NOWHERE`: none), how far down it (f32), the title's length; then the title.
pub const ENTRY: usize = 16;
/// A link: its place (as a letter's), page (`NOWHERE`: a web address), how far down it (f32), the address's length; then the address.
pub const LINK: usize = 28;
pub const NOWHERE: u32 = u32::MAX;
