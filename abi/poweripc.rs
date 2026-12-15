//! The kernel's power port and the power daemon (`powerd`).
//!
//! `powerd` owns the sleep and wake policy: it decides when the machine sleeps (on request, at the scheduled
//! minute, after the idle time set with `pmset`), tells registered processes that sleep is coming and waits for
//! their acknowledgements, and keeps the assertions that hold sleep off. The kernel keeps the mechanism: ACPI S3
//! entry and resume, the RTC alarm, and the devices. Only the `powerd` the kernel started may use the port:
//! the control block lives in that process and the kernel finds it from that process's first line, so nothing
//! else can claim it.
//!
//! Every platform change the kernel asks about carries an ack token; `powerd` answers it with [`OUT_ALLOW`] or
//! [`OUT_DENY`]. The kernel enforces its own deadline on each token ([`SLEEP_DEADLINE_MS`],
//! [`QUERY_DEADLINE_MS`]): a `powerd` that does not answer in time cannot keep the machine awake or hold up
//! the sleep, and a token it answers late is ignored.
//!
//! Start-up: the kernel starts `powerd` and sends [`MSG_START`]. `powerd` maps the control block [`Ctl`] and its
//! rings, fills in their addresses, sets `magic` and prints `powerd: ctl <hex address>` once. The kernel reads
//! and writes the block from then on and sends [`MSG_WAKE`] after it adds events. Each field is written by one
//! side only. Counters only grow, wrapping; a slot is the counter modulo the slot count.
//!
//! Processes reach `powerd` through the `power` system call: the kernel stamps every request with the caller's
//! pid (the caller cannot choose it), queues it as an [`EV_REQUEST`] event and hands back a ticket; the answer
//! ([`OUT_REPLY`]) is collected with `POWER_RESULT`. A lifecycle notice for a client ([`OUT_NOTIFY`]) reaches
//! it as a message from pid 0: [`NOTE_TAG`], the phase, then the sequence number (u64).

pub const MAGIC: u32 = 0x4452_5750; // "PWRD"
pub const VERSION: u32 = 1;

/// Messages from the kernel (the first byte; sender pid 0).
pub const MSG_START: u8 = 1;
pub const MSG_WAKE: u8 = 2;

/// Kernel deadlines for a token: a sleep notice (above `powerd`'s own hook deadline, so it answers first) and
/// an idle-sleep query.
pub const SLEEP_DEADLINE_MS: u64 = 25_000;
pub const QUERY_DEADLINE_MS: u64 = 1_000;

pub const SLOTS: usize = 64;
pub const NAME: usize = 32;
pub const STATUS_MAX: usize = 8192;

/// Kernel to `powerd`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Event {
    pub kind: u32,
    /// The client's pid ([`EV_REQUEST`], [`EV_DIED`]).
    pub client: u32,
    pub token: u64,
    pub a: u64,
    pub b: u64,
    pub name: [u8; NAME],
}

/// `powerd` to the kernel.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Out {
    pub kind: u32,
    pub client: u32,
    pub token: u64,
    pub a: u64,
    pub b: u64,
    pub text: [u8; NAME],
}

pub const EVENT_BYTES: usize = core::mem::size_of::<Event>();
pub const OUT_BYTES: usize = core::mem::size_of::<Out>();
const _: () = assert!(EVENT_BYTES == 64 && OUT_BYTES == 64);

// ---- events (kernel to powerd)
/// Sleep is about to happen: token; a = reason (`REASON_*`), b = seconds until the RTC alarm (0: none); name =
/// why, as text. Answer with `OUT_ALLOW` once the clients have quiesced.
pub const EV_WILL_SLEEP: u32 = 1;
/// May the machine sleep now (idle)? token. Answer `OUT_ALLOW` or `OUT_DENY`.
pub const EV_CAN_SLEEP: u32 = 2;
pub const EV_WILL_POWER_ON: u32 = 3;
/// a = `WAKE_FULL` or `WAKE_DARK`.
pub const EV_HAS_POWERED_ON: u32 = 4;
/// Keyboard or pointer input since the last one (at most once a second).
pub const EV_ACTIVITY: u32 = 5;
/// a = 0 on AC power, 1 on battery.
pub const EV_SOURCE: u32 = 6;
/// The local minute changed: a = minute of the day, b = Unix time in minutes.
pub const EV_CLOCK: u32 = 7;
/// The daily schedule: a = sleep minute, b = wake minute; a = `NO_SCHEDULE` for none.
pub const EV_SCHEDULE: u32 = 8;
/// A setting, at start-up (from `/etc/aura/pmset`) and whenever the admin changes one: name = key, a = value.
pub const EV_SETTING: u32 = 9;
/// A client request: client = pid, token = ticket, a = op (`REQ_*`) | argument << 8, b = argument, name = text.
pub const EV_REQUEST: u32 = 10;
/// A client ended: client = pid.
pub const EV_DIED: u32 = 11;

// ---- out (powerd to kernel)
pub const OUT_ALLOW: u32 = 1;
pub const OUT_DENY: u32 = 2;
/// Please sleep: a = reason, b = seconds until the RTC alarm (0: none), text = why.
pub const OUT_SLEEP: u32 = 3;
/// Tell `client` about a phase: a = `PHASE_*`, b = sequence number (echoed by the client's acknowledgement).
pub const OUT_NOTIFY: u32 = 4;
/// Answer to a request: token = ticket, client = pid, a = 0 or an errno code (positive), b = value.
pub const OUT_REPLY: u32 = 5;

// ---- requests (EV_REQUEST op, the `power` call's op)
/// argument = kind (`KIND_*`), b = timeout in ms (0: none), name = the assertion's name. Value: its id.
pub const REQ_ASSERT: u64 = 1;
/// b = assertion id.
pub const REQ_RELEASE: u64 = 2;
/// b = 1 to register for sleep and wake notices, 0 to stop.
pub const REQ_HOOK: u64 = 3;
/// b = sequence number of the notice acknowledged.
pub const REQ_ACK: u64 = 4;
/// Admin only. The kernel handles it itself: it checks the key and range against [`SETTINGS`], stores the
/// value in `/etc/aura/pmset` and passes it on as an [`EV_SETTING`] event.
pub const REQ_SET: u64 = 5;
/// Admin only (the kernel checks): sleep now; b = seconds until the RTC alarm.
pub const REQ_SLEEP: u64 = 6;

pub const KIND_IDLE: u64 = 0; // PreventUserIdleSystemSleep
pub const KIND_SYSTEM: u64 = 1; // PreventSystemSleep
pub const KIND_DISPLAY: u64 = 2; // PreventDisplaySleep

pub const REASON_IDLE: u64 = 0;
pub const REASON_LID: u64 = 1;
pub const REASON_BUTTON: u64 = 2;
pub const REASON_BATTERY: u64 = 3;
pub const REASON_DARK_WAKE: u64 = 4;
pub const REASON_REQUESTED: u64 = 5;

pub const WAKE_FULL: u64 = 0;
pub const WAKE_DARK: u64 = 1;

pub const PHASE_WILL_SLEEP: u8 = 1;
pub const PHASE_WILL_POWER_ON: u8 = 2;
pub const PHASE_POWERED_ON: u8 = 3;
pub const PHASE_POWERED_ON_DARK: u8 = 4;
/// First byte of a notice message to a client.
pub const NOTE_TAG: u8 = b'P';

pub const NO_SCHEDULE: u64 = u64::MAX;

pub const STATE_STARTING: u32 = 0;
pub const STATE_READY: u32 = 1;

/// Settings `powerd` knows, with their limits (value range).
pub const SETTINGS: &[(&str, u64, u64, &str)] = &[
    ("sleep", 0, 1440, "minutes without input before idle sleep (0: never)"),
    ("idlewake", 0, 86_400, "seconds an idle sleep lasts before the RTC alarm (0: until a wake event)"),
    ("hookdeadline", 1, 20, "seconds clients get to acknowledge a sleep notice"),
    ("assertionmax", 0, 86_400, "seconds before a client's assertion is released by force (0: never)"),
];

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Ctl {
    pub magic: u32,
    pub version: u32,
    // ---- powerd
    pub state: u32,
    pub _pad: u32,
    pub ev_addr: u64,
    pub out_addr: u64,
    pub status_addr: u64,
    pub ev_rd: u32,
    pub out_wr: u32,
    /// Grows each time the status text changes; `status_len` bytes at `status_addr`.
    pub status_seq: u32,
    pub status_len: u32,
    // ---- kernel
    pub ev_wr: u32,
    pub out_rd: u32,
}

/// Copies `s` into a zero-padded name field (cut at a character boundary).
pub fn set_name(dst: &mut [u8; NAME], s: &str) {
    *dst = [0; NAME];
    let mut n = s.len().min(NAME - 1);
    while !s.is_char_boundary(n) { n -= 1; }
    dst[..n].copy_from_slice(&s.as_bytes()[..n]);
}

/// The text of a name field (printable characters only).
pub fn name_text(n: &[u8; NAME]) -> &str {
    let end = n.iter().position(|&b| b == 0).unwrap_or(NAME);
    let s = core::str::from_utf8(&n[..end]).unwrap_or("");
    if s.chars().all(|c| !c.is_control()) { s } else { "" }
}

pub fn reason_text(r: u64) -> &'static str {
    match r {
        REASON_IDLE => "idle",
        REASON_LID => "lid closed",
        REASON_BUTTON => "power button",
        REASON_BATTERY => "low battery",
        REASON_DARK_WAKE => "maintenance wake over",
        _ => "requested",
    }
}
