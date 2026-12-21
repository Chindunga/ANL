//! The kernel and the ACPI power-device daemon (`acpid`).
//!
//! `acpid` reads batteries, AC adapters, lids, fans and thermal zones by running the firmware's AML (the
//! `acpidev` crate). The kernel starts it under its own account with the console, memory and messages only.
//! It never gets I/O ports, physical memory or PCI configuration space, and the AML it runs cannot reach
//! hardware either: the interpreter refuses every access.
//!
//! Start-up:
//!   1. The kernel starts `acpid` and sends `[MSG_START, len: u32 LE]`. `len` is the size of the table blob.
//!   2. `acpid` maps a buffer of `len` bytes and prints `acpid: buf <hex address>` once.
//!   3. The kernel copies the blob there and sends `[MSG_LOAD]`. The blob is `count: u32 LE`, then `count`
//!      lengths (u32 LE), then the tables, whole (DSDT first, then the SSDTs).
//!   4. `acpid` loads the tables and prints one `acpid: problem <text>` per table it refused. Then it prints
//!      its readings, one `acpid: <reading>` line each, and `acpid: done <count>`.
//!
//! After that the kernel sends `[MSG_REFRESH]` from time to time (every [`REFRESH_MS`], and after a wake).
//! Each time `acpid` evaluates the devices again and prints readings and `done` again. With the readings it
//! prints one `acpid: tele <kind> <index> <flags> <64 hex digits>` line per device (the `Telemetry` layout in
//! `poweripc.rs`; flags only `TF_UNREADABLE`), then a counted `End` record. The kernel validates each record,
//! checks the count, and passes the set to `powerd`, which decides. `acpid` makes no decisions: an old acpid's
//! `acpid: action ...` lines are ignored and counted as refused.
//!
//! The kernel ends `acpid` if `done` does not come within [`ANSWER_MS`]. AML in a loop that never ends must
//! not hold anything up.
pub const MSG_START: u8 = 1;
pub const MSG_LOAD: u8 = 2;
pub const MSG_REFRESH: u8 = 3;
/// Largest table blob sent (the DSDT and every SSDT together).
pub const MAX_BLOB: usize = 4 << 20;
/// How often the readings are refreshed.
pub const REFRESH_MS: u64 = 30_000;
/// How long `acpid` has to answer a load or a refresh.
pub const ANSWER_MS: u64 = 10_000;
