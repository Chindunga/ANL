//! The kernel and the update daemon (`updaterd`): new versions of programs from a server.
//!
//! `updaterd` is the sole authority for updates: it decides when the server an administrator named is asked, checks its
//! signed list (`apppkg::updates`) and fetches what is newer than what is here. initd starts it (its `updaterd` unit);
//! the kernel creates it under its own account (update, uid 911) with the console, memory, messages and network
//! connections only, and refuses to start it for anyone but initd. The kernel keeps what was fetched
//! (`/Library/Updates`), and only if the list names it and the signature of the package itself is good: `updaterd` sees no
//! file system and is not believed. Nothing is installed by either; that is a person's to do. A new version of the
//! system itself goes straight to the boot partition, into the slot that is not in use.
//!
//! Start-up: the kernel sends `[MSG_START]`; `updaterd` maps the control block ([`Ctl`]) and the buffer for the facts
//! ([`FACTS_BYTES`]) and prints `updaterd: ctl <hex address>` once.
//!
//! The facts (`apppkg::updates::Facts` as text, then the certificate authorities of the trust store, each a `u32` length
//! and its DER): the kernel writes them into the buffer, then `facts_len` and `certs_len`, then `facts_seq` (one more than before),
//! and sends `[MSG_FACTS]`, at the start and whenever one of them changes. `updaterd` sets `taken_seq` to `facts_seq` once it
//! has read them; the kernel writes nothing new before that. The server is empty while the network is down.
//!
//! A file: `updaterd` puts its address, length and name (`list`, `revoked`, or as `apppkg::updates::Item::file` has it) into
//! `offer_*`, then moves `offer_seq`. A system comes in pieces of [`PIECE_BYTES`] at most, one after the other from the
//! front: `offer_at` is where the piece begins, `offer_total` how long all of it is. Any other file is one piece. The kernel looks at it, puts why it does not take it into `answer` (nothing: it took
//! it), sets `answer_seq` to `offer_seq` and sends `[MSG_ANSWER]`. `updaterd` leaves the bytes where they are until then.
//!
//! `updaterd` writes, a line each:
//!   * `updaterd: doing <what>`: what it does now, for people;
//!   * `updaterd: wait <milliseconds> <why>`: it is done, and the server is asked again after that; `why` says what went wrong,
//!     and is left out if nothing did.
//! Any other line is for the log.
pub const MSG_START: u8 = 1;
pub const MSG_FACTS: u8 = 2;
/// Ask the server now.
pub const MSG_CHECK: u8 = 3;
pub const MSG_ANSWER: u8 = 4;

pub const LINE_CTL: &str = "updaterd: ctl ";
pub const LINE_DOING: &str = "updaterd: doing ";
pub const LINE_WAIT: &str = "updaterd: wait ";

pub const MAGIC: u32 = 0x5550_4431; // "UPD1"
pub const VERSION: u32 = 2;
pub const FACTS_BYTES: usize = 1 << 20;
pub const NAME_BYTES: usize = 64;
pub const PIECE_BYTES: usize = 128 << 10;
pub const ANSWER_BYTES: usize = 160;

#[repr(C)]
pub struct Ctl {
    pub magic: u32,
    pub version: u32,
    /// The buffer's address in `updaterd`.
    pub facts_addr: u64,
    pub facts_seq: u32,
    pub facts_len: u32,
    pub certs_len: u32,
    pub taken_seq: u32,
    pub offer_addr: u64,
    pub offer_at: u64,
    pub offer_total: u64,
    pub offer_seq: u32,
    pub offer_len: u32,
    pub offer_name_len: u32,
    pub offer_name: [u8; NAME_BYTES],
    pub answer_seq: u32,
    pub answer_len: u32,
    pub answer: [u8; ANSWER_BYTES],
}
