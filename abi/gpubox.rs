//! Vulkan calls on their way to the host's GPU: the display driver (`virtio-gpu`), the kernel, and the GPU workers (`gpud`).
//!
//! The driver has DMA memory of [`BYTES`], and the host's device a window: memory both the host and this machine see. Both are
//! divided into [`SLOTS`]. A worker gets one slot of each (its box and its window), which no other process can map, and has it
//! as long as it lives. So whatever one worker does, the others and the screen do not notice.
//!
//! The first page, [`Row`] for each slot, is between the kernel and the driver alone. The kernel writes a new number into
//! `wanted` when a worker gets the slot, and 0 when that worker has ended; the driver then ends what it had for it on the
//! device and writes the number into `held`. A slot is given to nobody else before `held` is 0, too, and before nobody has
//! the worker's window mapped any more.
//!
//! A box is a page with [`Control`], then room for a message. The worker writes what it wants (`op`, `a`), then the next number
//! into `ask`, and wakes the driver (`gpu_kick`). The driver does it, writes the answer (`how`, `r`), then the number into
//! `done`, and wakes the worker. One thing at a time. The driver believes nothing of what is in a box: it copies what it needs
//! once and checks that. What the messages say is between the worker and the host, which keeps a process for each context.

pub const SLOTS: usize = 4;
/// The longest message: Vulkan calls as Venus writes them, in whole words.
pub const STREAM_BYTES: usize = 256 << 10;
pub const STREAM_AT: usize = 4096;
pub const SLOT_BYTES: usize = STREAM_AT + STREAM_BYTES;
pub const TABLE_BYTES: usize = 4096;
pub const BYTES: usize = TABLE_BYTES + SLOTS * SLOT_BYTES;
/// A slot's part of the window.
pub const WINDOW_BYTES: u64 = 64 << 20;
/// Pieces of device memory a worker can have in its window.
pub const SHARED: usize = 256;

#[repr(C)]
pub struct Row { pub wanted: u32, pub held: u32 }

#[repr(C)]
pub struct Control {
    /// The worker's.
    pub ask: u32, pub op: u32, pub a: [u32; 6],
    /// The driver's.
    pub done: u32, pub how: u32, pub r: [u32; 2],
    /// Not 0: the device was reset, or stopped answering. Nothing will come of what was asked, nor of anything else.
    pub lost: u32,
}

/// Makes the worker's context on the device. First of all, and once.
pub const OPEN: u32 = 1;
/// Sends `a[0]` bytes of the room for a message. `a[1]`: the timeline whose work is to be done before the answer comes, or
/// [`AT_ONCE`], when the answer only says that the device has the message.
pub const SEND: u32 = 2;
/// Puts device memory into the window: `a[0]` | `a[1]` << 32 is its name in the messages (0: memory for the device's answers),
/// `a[2]` | `a[3]` << 32 where in the window, `a[4]` how many pages. Answer: `r[0]` is the number the messages call it by.
pub const SHARE: u32 = 3;
/// Takes `a[0]` (such a number) out of the window again.
pub const UNSHARE: u32 = 4;
pub const AT_ONCE: u32 = u32::MAX;

pub const FINE: u32 = 0;
/// The device said no.
/// (`r` is the device's answer.)
pub const REFUSED: u32 = 1;
/// It makes no sense, or it is more than there can be.
pub const WRONG: u32 = 2;
/// See `lost`.
pub const LOST: u32 = 3;

/// The byte where slot `i` begins.
pub const fn slot_at(i: usize) -> usize { TABLE_BYTES + i * SLOT_BYTES }
