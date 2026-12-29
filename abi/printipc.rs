//! The kernel and the print daemon (`printd`): printing to network printers.
//!
//! `printd` is the sole authority for printing to the network: it keeps the queue, talks to the printers (IPP over
//! HTTP, the `printproto` crate) and decides when a job is done, failed or tried again. initd starts it (its
//! `printd` unit); the kernel creates it under its own account (print, uid 909) with the console, memory,
//! messages and network connections only, and refuses to start it for anyone but initd. The kernel keeps the
//! list of printers (`/etc/aura/printers`) and reads the files to print with the asker's rights; `printd` sees
//! no file system.
//!
//! Start-up:
//!   1. The kernel sends `[MSG_START]`.
//!   2. `printd` maps the control block ([`Ctl`]) and the document buffer ([`BUF_BYTES`]) and prints
//!      `printd: ctl <hex address>` once.
//!
//! A request: the kernel writes the document (for a print) into the buffer, then `post_kind`, `post_len` and
//! `post_text`, then `post_seq` (one more than before), and sends `[MSG_POST]`. `printd` copies what it needs
//! and sets `taken_seq` to `post_seq`; the kernel posts nothing new before that. `post_text` is lines:
//!   * [`POST_PRINT`]: the printer's `ipp://` address, the job's name, the user, the document format, the certificate
//!     trusted for an `ipps://` printer (SHA-256, hex; empty for `ipp://`), what was chosen for the job (`printproto`'s
//!     `Options` as text, such as `copies=2 grey pages=1-3`; empty when nothing was). A document longer than the buffer stays
//!     where it is (`post_long` is 1): the kernel holds its file, as it was then, until the job's number is gone from
//!     `long_jobs`, and brings the parts `printd` wants (`want_*`), one at a time, to addresses in `printd`;
//!   * [`POST_CHECK`]: the printer's address, then the certificate trusted for it if there is one (asks it for its name, state and formats);
//!   * [`POST_CANCEL`]: the job number (a job still waiting; one being sent is finished);
//!   * [`POST_FIND`]: nothing (looks for printers on the network; what it finds goes into `status`).
//!
//! `printd` writes what it knows as text into `status` (jobs waiting and done, the printers it has heard from,
//! what those can do (`can <address> <printproto's Can as text>`),
//! and those the last search found: `found <n>: <name>  <model>  <address>`,
//! and the certificates `ipps://` printers showed: `certificate <address> <SHA-256, hex>`), then moves `status_gen`. It logs one line per job (number, printer, result), never the document.
pub const MSG_START: u8 = 1;
pub const MSG_POST: u8 = 2;
/// The part that was wanted is there.
pub const MSG_PART: u8 = 3;
pub const MAGIC: u32 = 0x5052_4e31; // "PRN1"
pub const VERSION: u32 = 5;

pub const POST_PRINT: u32 = 1;
pub const POST_CHECK: u32 = 2;
pub const POST_CANCEL: u32 = 3;
pub const POST_FIND: u32 = 4;

/// The document buffer: the largest document that a request carries itself.
pub const BUF_BYTES: u64 = 4 << 20;
/// Longer ones come in parts of at most this size, of which `printd` keeps the last few. So long can they be, and so many of
/// them can wait.
pub const PART_BYTES: usize = 256 << 10;
pub const PARTS: usize = 8;
pub const LONG_BYTES: u64 = 512 << 20;
pub const LONG_JOBS: usize = 16;
/// The daemon's heap: the jobs that wait, the one on its way, and the fonts while a text is drawn. The kernel lets it map
/// this, the document buffer and a little more.
pub const HEAP_BYTES: u64 = 32 << 20;
pub const POST_TEXT: usize = 1024;
pub const STATUS_BYTES: usize = 16384;

#[repr(C)]
pub struct Ctl {
    pub magic: u32,
    pub version: u32,
    /// The document buffer's address in `printd`.
    pub buf_addr: u64,
    /// The request (written by the kernel).
    pub post_seq: u32,
    pub post_kind: u32,
    pub post_len: u32,
    /// 1: the document is not in the buffer.
    pub post_long: u32,
    pub post_text_len: u32,
    pub post_text: [u8; POST_TEXT],
    /// The last request `printd` took.
    pub taken_seq: u32,
    /// Counts up each time `status` changes.
    pub status_gen: u32,
    pub status_len: u32,
    /// Jobs taken, printed (the printer accepted them) and failed, since start.
    pub jobs: u32,
    pub printed: u32,
    pub failed: u32,
    /// `want_len` bytes of the document of job `want_job` are wanted, from `want_at` on, at `want_addr`. The kernel sets
    /// `got_seq` to `want_seq` when they are there, or `got_bad` is 1 because the file cannot be read any more.
    pub want_seq: u32,
    pub want_job: u32,
    pub want_len: u32,
    pub want_at: u64,
    pub want_addr: u64,
    pub got_seq: u32,
    pub got_bad: u32,
    /// The jobs whose files the kernel holds for `printd` (0: none).
    pub long_jobs: [u32; LONG_JOBS],
    pub status: [u8; STATUS_BYTES],
}
