//! The kernel and the clock's daemon (`timed`): what time it is.
//!
//! `timed` is the sole authority for the time of day: it asks a server on the network for it (NTP, the `netproto`
//! crate) while an administrator has that switched on, and takes the time an administrator sets by hand. initd starts
//! it (its `timed` unit); the kernel creates it under its own account (time, uid 910) with the console, memory, messages
//! and network connections only, and refuses to start it for anyone but initd. The kernel keeps the clock and the
//! machine's clock chip, and sets both only by what `timed` says, within limits of its own.
//!
//! The kernel sends (messages from pid 0, the first byte says what):
//!   * [`MSG_SERVER`], then a nonzero little-endian u64 configuration generation, then the server's name or address (with an optional port). An empty name disables network time.
//!     The kernel names a server only while the network is up.
//!   * [`MSG_ASK`]: ask the server now (someone wants it, or the machine slept);
//!   * [`MSG_SET`], then a time in seconds since 1970 and the machine's milliseconds at which that was the time (two
//!     `u64`, little-endian): an administrator set the clock.
//!
//! `timed` writes, a line each:
//!   * `timed: set <gen> <start> <error> <who>`: `start` is the time, in milliseconds since 1970, at which the machine's count of
//!     milliseconds was 0; `error` is how many milliseconds it may be wrong by; `who` is the server, or [`BY_HAND`]; `gen` is the server configuration generation, or 0 for manual time;
//!   * `timed: wait <gen> <milliseconds> <why>`: the server is asked again after that; `why` says what went wrong, and is left
//!     out if nothing did.
//! Any other line is for the log.
pub const MSG_SERVER: u8 = 1;
pub const MSG_ASK: u8 = 2;
pub const MSG_SET: u8 = 3;

pub const LINE_SET: &str = "timed: set ";
pub const LINE_WAIT: &str = "timed: wait ";
/// Not a server's name: those have no spaces, and none is only this.
pub const BY_HAND: &str = "-";

/// Clock samples with larger uncertainty are never committed to the RTC.
pub const MAX_NETWORK_ERROR_MS: u64 = 1500;
/// A manual request is a one-shot authorization for an exact boot epoch.
pub const MANUAL_DEADLINE_MS: u64 = 30_000;

pub fn manual_matches(expected_start: u64, deadline: u64, now: u64, start: u64, error: u64) -> bool {
    now <= deadline && start == expected_start && error == 1000
}

pub fn current_server(generation: u64, sent: u64, desired: &str, who: &str, received: u64) -> bool {
    received != 0 && received == generation && received == sent && !desired.is_empty() && who == desired
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stale_authorizations_are_rejected() {
        assert!(manual_matches(100, 500, 499, 100, 1000));
        assert!(!manual_matches(100, 500, 501, 100, 1000));
        assert!(!manual_matches(100, 500, 499, 101, 1000));
        assert!(!manual_matches(100, 500, 499, 100, 999));
        assert!(current_server(2, 2, "time.example", "time.example", 2));
        assert!(!current_server(2, 1, "time.example", "time.example", 1));
        assert!(!current_server(2, 2, "time.example", "time.example", 1));
        assert!(!current_server(2, 2, "", "", 2));
    }
}
