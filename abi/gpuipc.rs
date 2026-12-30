//! A program and its GPU worker (`gpud`).
//!
//! What a program wants computed or drawn by the GPU is done in `gpud`, a ring-3 process with a system-call filter (console, memory and
//! messages only) under its own account, one for each program that asks. A program gets one with `helper_open` (`HELPER_GPU`):
//! the handle of a channel to it, and memory that both have mapped, [`BYTES`] long. Where the host offers its GPU the worker
//! has a Vulkan device of its own there; elsewhere it does the work on the processor. Both take the same shaders (SPIR-V, the
//! subset in docs/AGX.md), check them in the same way and give the same results. It ends when the program closes the channel.
//!
//! The kernel tells the worker with [`MSG_START`] which handle and memory it has. After that the kernel has no part in it.
//!
//! One request at a time: the program writes [`Ask`] into the channel, with bytes behind it where that is needed, and gets one
//! [`Answer`] with the same number. What is larger is in the shared memory. Things are named by the numbers the answers give;
//! a number is never given twice, and never 0. Neither side trusts the other: what is in the shared memory is copied before it is looked at.

pub const VERSION: u32 = 3;
pub const PAGES: u64 = DATA_BYTES as u64 / 4096;
pub const BYTES: usize = DATA_BYTES;
pub const DATA_BYTES: usize = 1 << 20;
/// The longest that goes with a request in the message itself: an entry point's name, or push constants.
pub const MORE_MAX: usize = 256;
/// Bindings of a group.
pub const BINDINGS: usize = 32;

/// Message from the kernel (first byte; then u32 each, little-endian): the shared memory's number, the channel's handle, how much
/// heap the worker may have (MiB), whether the steps are to be logged (a test image), and the numbers of the worker's box and
/// window (`abi/gpubox.rs`; 0: there is no GPU, or others have it).
pub const MSG_START: u8 = 1;

/// Where the work is done: `a` = [`ON_PROCESSOR`] or [`ON_DEVICE`], `b` bytes of buffers are allowed, or of images, if it was asked with
/// `a` = [`OF_IMAGES`]. (The worker looks for a device when it is first asked something.)
pub const ABOUT: u32 = 1;
pub const OF_IMAGES: u32 = 1;
/// [`ABOUT`] with `a` = this (version 3): what pipelines, images and work can be there. `a` words of 4 bytes are written into the shared memory
/// (`Abilities::words` in `gfx/src/agx/abilities.rs`). There may be more than the program knows.
pub const OF_ABILITIES: u32 = 2;
/// A buffer of `a` bytes, all zero, for `b` = [`UNIFORM`], [`STORAGE`], [`VERTEX`] or [`INDEX`]. Answer: `a` is its number.
pub const BUFFER: u32 = 2;
/// Lets go of the thing `a`. What still needs it keeps it.
pub const DROP: u32 = 3;
/// `c` bytes from byte `b` of buffer `a` on: from the shared memory, or into it.
pub const WRITE: u32 = 4;
pub const READ: u32 = 5;
/// A compute pipeline from the SPIR-V module of `a` bytes in the shared memory; behind the request: the entry point's name.
/// Answer: `a` is its number.
pub const COMPUTE: u32 = 6;
/// The buffers for pipeline `a`: `b` times set, binding, buffer (u32 each) in the shared memory. Answer: `a` is its number.
pub const GROUP: u32 = 7;
/// Runs the pipeline of group `a` for `b` x `c` x `d` workgroups; behind the request: the push constants. Answered when it is done.
pub const RUN: u32 = 8;

/// (From here on: version 2. How the longer descriptions are written is in `gfx/src/agx/compute/wire.rs`.)
/// An image of `a` x `b` pixels, clear or as far as can be, that holds `c` = [`RGBA`], [`BGRA`], [`HALVES`], [`DEPTH`] or [`DEPTH_MARKS`]. Answer: `a` is its number.
/// `d` above 1 (version 3): one of colours that is only a texture, in so many sizes, each half as large as the one before.
pub const IMAGE: u32 = 9;
/// The pixels of a part of image `a`, row after row, 4 bytes each (of one with [`HALVES`] 8): from the shared memory, or into it. The part begins at
/// column `b & 0xFFFF`, row `b >> 16`, and is `c & 0xFFFF` wide and `c >> 16` high. `d` (version 3): in which of its sizes; 0 is its own.
pub const UPLOAD: u32 = 10;
pub const DOWNLOAD: u32 = 11;
/// A pipeline that draws: in the shared memory the SPIR-V module for vertices, `a` bytes, that for pixels, `b` bytes, and what it
/// draws, `c` bytes. Behind the request: the names of the two entry points, with a zero byte between them. Answer: `a` is its number.
pub const RENDER: u32 = 12;
/// What pipeline `a` works with, images and samplers, too: `b` bytes in the shared memory. Answer: `a` is its number.
pub const GROUP_OF: u32 = 13;
/// Draws a pass, described in `a` bytes in the shared memory. Answered when it is done.
pub const PASS: u32 = 14;
/// Colours from a part of image `a` to a place in image `b`, another one that holds the same (version 3). Behind the request, u32 each: the size of `a` they are
/// taken from (0 is its own), column, row, width and height of the part; the size of `b` they go to, and column and row there.
pub const COPY: u32 = 15;
/// Like [`RUN`], for as many workgroups as three words say, from byte `c` of storage buffer `b` on (version 3).
pub const RUN_COUNTED: u32 = 16;
/// More memory, for whole pictures, that the kernel has made between the program and this worker (`helper_open` with `HELPER_MORE`; version 3): its number there is
/// `a`, and it is `b` bytes long, at most [`LENT_BYTES`]. Answer: `a` is its number here; [`DROP`] lets go of it. [`LIMIT`]: the worker cannot map it, or has [`LENT`] already.
pub const LEND: u32 = 17;
/// Like [`DOWNLOAD`], of an image's own size, into the lent memory `d`, from its beginning on. The worker only writes there, and only until it has answered.
pub const SHOW: u32 = 18;
pub const LENT: usize = 4;
/// A picture of 3840 x 2160.
pub const LENT_BYTES: usize = 32 << 20;

pub const UNIFORM: u32 = 1;
pub const STORAGE: u32 = 2;
pub const VERTEX: u32 = 3;
pub const INDEX: u32 = 4;
pub const RGBA: u32 = 1;
pub const BGRA: u32 = 2;
pub const DEPTH: u32 = 3;
/// The same with a mark of 8 bits for each pixel, all 0 at first (version 3; and in `RENDER` and `PASS` what is done with them).
pub const DEPTH_MARKS: u32 = 4;
/// Colours as four floats of 16 bits each, red first (version 3; and in `RENDER`).
pub const HALVES: u32 = 5;
pub const ON_PROCESSOR: u32 = 0;
pub const ON_DEVICE: u32 = 1;

pub const DONE: u32 = 0;
/// A request that makes no sense: nothing of this number, outside of a buffer or image, an image that a pipeline cannot draw on or
/// that is used in two ways at once.
pub const WRONG: u32 = 1;
/// More than a program may have, or the device can do.
pub const LIMIT: u32 = 2;
/// The shader is not valid, or uses what is not in the subset: `a` is the word it is about.
pub const SHADER: u32 = 3;
/// What is to be at set `a`, binding `b` is missing or unsuitable.
pub const BINDING: u32 = 4;
/// The work did not come to its end; it changed nothing.
pub const ENDLESS: u32 = 5;
/// The device is gone, with everything on it. Another worker has to be opened.
pub const LOST: u32 = 6;
/// The two shaders of a pipeline and what it draws do not go together; `a` is the location this is about, or [`NOWHERE`].
pub const PARTS: u32 = 7;
pub const NOWHERE: u32 = u32::MAX;

#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct Ask { pub op: u32, pub nr: u32, pub a: u32, pub b: u32, pub c: u32, pub d: u32 }
#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct Answer { pub nr: u32, pub state: u32, pub a: u32, pub b: u32 }

pub const ASK: usize = 24;
pub const ANSWER: usize = 16;
impl Ask {
    pub fn bytes(&self) -> [u8; ASK] { pack([self.op, self.nr, self.a, self.b, self.c, self.d]) }
    pub fn from(b: &[u8]) -> Option<Ask> { let w = words::<6>(b)?; Some(Ask { op: w[0], nr: w[1], a: w[2], b: w[3], c: w[4], d: w[5] }) }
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
pub fn words<const W: usize>(b: &[u8]) -> Option<[u32; W]> {
    if b.len() < W * 4 { return None; }
    let mut w = [0; W];
    for (w, b) in w.iter_mut().zip(b.chunks_exact(4)) { *w = u32::from_le_bytes([b[0], b[1], b[2], b[3]]); }
    Some(w)
}
