//! The kernel and the clock's daemon (`timed`): what time it is.
//!
//! `timed` is the sole authority for the time of day: it asks a server on the network for it (NTP, the `netproto`
//! crate) while an administrator has that switched on, and takes the time an administrator sets by hand. initd starts
//! it (its `timed` unit); the kernel creates it under its own account (time, uid 910) with the console, memory, messages
//! and network connections only, and refuses to start it for anyone but initd. The kernel keeps the clock and the
//! machine's clock chip, and sets both only by what `timed` says, within limits of its own.
//!
//! The kernel sends (messages from pid 0, the first byte says what):
//!   * [`MSG_SERVER`], then the server's name or address, with a port if it is not 123: this one is asked from now on. Nothing after it: none is.
//!     The kernel names a server only while the network is up.
//!   * [`MSG_ASK`]: ask the server now (someone wants it, or the machine slept);
//!   * [`MSG_SET`], then a time in seconds since 1970 and the machine's milliseconds at which that was the time (two
//!     `u64`, little-endian): an administrator set the clock.
//!
//! `timed` writes, a line each:
//!   * `timed: set <start> <error> <who>`: `start` is the time, in milliseconds since 1970, at which the machine's count of
//!     milliseconds was 0; `error` is how many milliseconds it may be wrong by; `who` is the server, or [`BY_HAND`];
//!   * `timed: wait <milliseconds> <why>`: the server is asked again after that; `why` says what went wrong, and is left
//!     out if nothing did.
//! Any other line is for the log.
pub const MSG_SERVER: u8 = 1;
pub const MSG_ASK: u8 = 2;
pub const MSG_SET: u8 = 3;

pub const LINE_SET: &str = "timed: set ";
pub const LINE_WAIT: &str = "timed: wait ";
/// Not a server's name: those have no spaces, and none is only this.
pub const BY_HAND: &str = "-";
