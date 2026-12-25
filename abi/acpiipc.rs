//! The kernel and the ACPI power-device daemon (`acpid`).
//!
//! `acpid` reads batteries, AC adapters, lids, fans and thermal zones by running the firmware's AML (the
//! `acpidev` crate). The kernel starts it under its own account with the console, memory and messages only.
//! It never gets physical memory or PCI configuration space, and of the I/O ports only the embedded controller's
//! two, to read from it; the interpreter refuses the AML every other access.
//!
//! Start-up:
//!   1. The kernel starts `acpid` and sends `[MSG_START, len: u32 LE]`. `len` is the size of the table blob.
//!   2. `acpid` maps a buffer of `len` bytes and prints `acpid: buf <hex address>` once.
//!   3. The kernel copies the blob there and sends `[MSG_LOAD]`. The blob is `count: u32 LE`, then `count`
//!      lengths (u32 LE), then the tables, whole (DSDT first, then the SSDTs).
//!   4. `acpid` loads the tables and prints one `acpid: problem <text>` per table it refused. Then it prints
//!      its readings, one `acpid: <reading>` line each, and `acpid: done <count>`.
//!   5. When the tables describe an embedded controller, `acpid` first prints `acpid: ec <data port> <command port>`
//!      (hexadecimal) and waits for `[MSG_EC, yes]`. The kernel says yes to the standard ports ([`EC_DATA`],
//!      [`EC_COMMAND`]) only. From then on `acpid` may use them with the `pio` call: it can read the status and
//!      data, and give the two commands that read, [`EC_READ`] and [`EC_QUERY`]. Every other command is refused.
//!   6. It prints `acpid: events <n> ...`: the general-purpose events the firmware has methods for, which the
//!      kernel then enables.
//!
//! When one of those events comes, the kernel disables it and sends `[MSG_GPE, n]`. `acpid` runs the firmware's
//! method and prints `acpid: event <n> ok <what Notify told>`, or `acpid: event <n> refused` when the method needs
//! hardware it may not use, and then its readings as for a refresh. The kernel enables the event again after `ok`.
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
pub const MSG_EC: u8 = 4;
pub const MSG_GPE: u8 = 5;
/// The embedded controller's ports on a PC, and its commands that change nothing: read a register, and ask which
/// event waits (ACPI 6.5, 12.3).
pub const EC_DATA: u16 = 0x62;
pub const EC_COMMAND: u16 = 0x66;
pub const EC_READ: u8 = 0x80;
pub const EC_QUERY: u8 = 0x84;

/// What a one-byte write by `acpid` to `port` comes to. `register`: the last command was `EC_READ`, and its register
/// has not been given yet. None: refused. Otherwise what `register` is after it.
pub fn ec_write(register: bool, port: u16, v: u8) -> Option<bool> {
    match (port, v) {
        (EC_COMMAND, EC_READ) => Some(true),
        (EC_COMMAND, EC_QUERY) => Some(false),
        (EC_DATA, _) if register => Some(false),
        _ => None,
    }
}
/// Largest table blob sent (the DSDT and every SSDT together).
pub const MAX_BLOB: usize = 4 << 20;
/// How often the readings are refreshed.
pub const REFRESH_MS: u64 = 30_000;
/// How long `acpid` has to answer a load or a refresh.
pub const ANSWER_MS: u64 = 10_000;
