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
/// Version 2 adds telemetry ([`EV_TELEMETRY`]), mechanism providers ([`EV_PROVIDER`], [`OUT_POLICY`],
/// [`EV_PROVIDER_ACK`]), emergency power-off ([`OUT_SHUTDOWN`]), user notices ([`OUT_NOTE`]), device topology
/// ([`EV_DEVICE`]) and wake sources. A version 1 `powerd` still works: the kernel sends it none of these and
/// keeps its own safety fallbacks (see `docs/POWER.md`).
/// Version 3 adds per-device runtime power management ([`OUT_DEVICE`], [`EV_DEVICE_ACK`], `DS_UNCLAIMED` and
/// the class in [`EV_DEVICE`]): powerd decides which device sleeps; below version 3 the kernel's built-in
/// device rules stay in force.
pub const VERSION: u32 = 3;
/// The oldest `powerd` protocol the kernel accepts.
pub const MIN_VERSION: u32 = 1;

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
/// (v2) One validated sensor reading: token = the kernel's reading-set sequence; a = `TELE_*` kind | index << 8
/// | flags (`TF_*`) << 16; b = when it was sampled (kernel uptime, ms); name = the payload ([`Telemetry`]).
/// A set ends with a `TELE_END` record whose index is the number of records in the set.
pub const EV_TELEMETRY: u32 = 12;
/// (v2) A mechanism provider is available: client = provider id, a = mechanisms it supports (`MECH_*` bits),
/// b = its protocol version | step size of its CPU cap in tenths of a percent << 16; name = its name.
pub const EV_PROVIDER: u32 = 13;
/// (v2) A provider's answer to [`OUT_POLICY`]: client = provider id, token = request id, a = generation,
/// b = result (`PROV_*`) | applied mechanisms << 8 | unsupported << 16 | failed << 24; name = the observed
/// state read back after the attempt ([`Observed`]). A mechanism in none of the three masks is unknown.
pub const EV_PROVIDER_ACK: u32 = 14;
/// (v2) A provider went away (its process ended, or the kernel withdrew it): client = provider id.
pub const EV_PROVIDER_LOST: u32 = 15;
/// (v2) A device in the kernel's topology: client = device id (`segment << 16 | bus << 8 | dev << 3 | func`),
/// a = parent device id (`DEVICE_ROOT`: on the root complex), b = `DS_*` flags; name = its slot and driver.
pub const EV_DEVICE: u32 = 16;
/// (v3) The kernel's answer to [`OUT_DEVICE`]: client = device id, token = request id, a = result (`PROV_*`),
/// b = the device's `DS_*` flags read back after the attempt.
pub const EV_DEVICE_ACK: u32 = 17;

// ---- out (powerd to kernel)
pub const OUT_ALLOW: u32 = 1;
pub const OUT_DENY: u32 = 2;
/// Please sleep: a = reason, b = seconds until the RTC alarm (0: none), text = why.
pub const OUT_SLEEP: u32 = 3;
/// Tell `client` about a phase: a = `PHASE_*`, b = sequence number (echoed by the client's acknowledgement).
pub const OUT_NOTIFY: u32 = 4;
/// Answer to a request: token = ticket, client = pid, a = 0 or an errno code (positive), b = value.
pub const OUT_REPLY: u32 = 5;
/// (v2) Apply a policy generation: client = provider id, token = request id (never reused), a = generation,
/// b = mechanisms requested (`MECH_*`); text = the requested values ([`Observed`] layout).
pub const OUT_POLICY: u32 = 6;
/// (v2) Power off in order now (an emergency): a = `SHUTDOWN_*`, text = why.
pub const OUT_SHUTDOWN: u32 = 7;
/// (v2) Show the person a notice (a low battery, a hot machine): a = `NOTE_*` code, b = its number (seconds
/// for [`NOTE_THERMAL_CRITICAL`]), text = the subject ("the battery", "TZ01"; printable ASCII). The kernel
/// writes the sentence itself with [`note_render`], so a notice is never cut short and never free text.
pub const OUT_NOTE: u32 = 8;
/// (v3) powerd's decision for one device: client = device id, token = request id (never reused), a = `DEV_*`,
/// b = for `DEV_IDLE`, ms without use before it is suspended (0: never).
pub const OUT_DEVICE: u32 = 9;
pub const DEV_SUSPEND: u64 = 1;
pub const DEV_RESUME: u64 = 2;
pub const DEV_IDLE: u64 = 3;
/// Longest idle timeout powerd may ask for (one day).
pub const DEV_IDLE_MAX_MS: u64 = 86_400_000;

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

pub const BUTTON_POWER: u8 = 1;
pub const BUTTON_SLEEP: u8 = 2;
pub const REASON_IDLE: u64 = 0;
pub const REASON_LID: u64 = 1;
pub const REASON_BUTTON: u64 = 2;
pub const REASON_BATTERY: u64 = 3;
pub const REASON_DARK_WAKE: u64 = 4;
pub const REASON_REQUESTED: u64 = 5;

pub const WAKE_FULL: u64 = 0;
pub const WAKE_DARK: u64 = 1;
/// (v2) `EV_HAS_POWERED_ON` b: what woke the machine, as far as the kernel can tell.
pub const WAKE_SRC_UNKNOWN: u64 = 0;
pub const WAKE_SRC_RTC: u64 = 1;
pub const WAKE_SRC_BUTTON: u64 = 2;
pub const WAKE_SRC_INPUT: u64 = 3;
pub const WAKE_SRC_NOT_SLEPT: u64 = 4;

pub fn wake_source_text(w: u64) -> &'static str {
    match w {
        WAKE_SRC_RTC => "RTC alarm",
        WAKE_SRC_BUTTON => "power button",
        WAKE_SRC_INPUT => "keyboard or pointer",
        WAKE_SRC_NOT_SLEPT => "the sleep did not happen",
        _ => "unknown",
    }
}

// ---- telemetry (v2)
pub const TELE_AC: u64 = 1;
pub const TELE_BATTERY: u64 = 2;
pub const TELE_THERMAL: u64 = 3;
pub const TELE_FAN: u64 = 4;
pub const TELE_LID: u64 = 5;
pub const TELE_BUTTON: u64 = 6;
pub const TELE_END: u64 = 7;
/// The reading was made up for a test (`power inject`, test images only), not read from the firmware.
pub const TF_INJECTED: u64 = 1;
/// The device is there but its value could not be read (its methods need the embedded controller, say).
pub const TF_UNREADABLE: u64 = 2;
/// Most records in one set; more are dropped by the kernel.
pub const TELE_SET_MAX: usize = 24;
/// Telemetry older than this is stale: `powerd` acts on none of it (two refreshes and a margin).
pub const TELE_FRESH_MS: u64 = 75_000;

pub const BAT_UNKNOWN: u8 = 0;
pub const BAT_DISCHARGING: u8 = 1;
pub const BAT_CHARGING: u8 = 2;
pub const BAT_FULL: u8 = 3;
pub const BAT_IDLE: u8 = 4;
/// "Not known" in a u8, u16 or u32 field, and an absent temperature.
pub const NONE_U8: u8 = 0xFF;
pub const NONE_U16: u16 = 0xFFFF;
pub const NONE_U32: u32 = 0xFFFF_FFFF;
pub const NONE_MC: i32 = i32::MIN;
/// Temperatures outside this range (milli-degrees Celsius) are not readings.
pub const MC_MIN: i32 = -40_000;
pub const MC_MAX: i32 = 200_000;

/// A sensor reading, decoded and checked. Any record that fails the checks decodes to `None`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Telemetry {
    Ac { online: bool },
    /// percent 0..=100; `critical` is the firmware's own flag; health = full charge in percent of design.
    Battery { percent: u8, state: u8, critical: bool, health: Option<u8>, minutes: Option<u16> },
    /// Milli-degrees Celsius; the firmware's passive and critical trip points when it gives them.
    Thermal { temp_mc: i32, passive_mc: Option<i32>, critical_mc: Option<i32> },
    /// `present` from `_STA`; rpm only where the firmware reports a speed (`_FST`).
    Fan { present: bool, rpm: Option<u32> },
    Lid { open: bool },
    /// 1: power button, 2: sleep button.
    /// A button was pressed ([`BUTTON_POWER`], [`BUTTON_SLEEP`]). An event: it is in one set only.
    Button { which: u8 },
    /// End of a set of `count` records.
    End { count: u8 },
}

fn le_i32(b: &[u8], o: usize) -> i32 { i32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]) }
fn le_u32(b: &[u8], o: usize) -> u32 { u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]) }
fn mc_ok(v: i32) -> bool { (MC_MIN..=MC_MAX).contains(&v) }
fn opt_mc(v: i32) -> Result<Option<i32>, ()> { if v == NONE_MC { Ok(None) } else if mc_ok(v) { Ok(Some(v)) } else { Err(()) } }

impl Telemetry {
    pub fn kind(&self) -> u64 {
        match self {
            Telemetry::Ac { .. } => TELE_AC, Telemetry::Battery { .. } => TELE_BATTERY, Telemetry::Thermal { .. } => TELE_THERMAL,
            Telemetry::Fan { .. } => TELE_FAN, Telemetry::Lid { .. } => TELE_LID, Telemetry::Button { .. } => TELE_BUTTON,
            Telemetry::End { .. } => TELE_END,
        }
    }
    /// The 32-byte payload.
    pub fn encode(&self) -> [u8; NAME] {
        let mut b = [0u8; NAME];
        match *self {
            Telemetry::Ac { online } => b[0] = online as u8,
            Telemetry::Battery { percent, state, critical, health, minutes } => {
                b[0] = percent; b[1] = state; b[2] = critical as u8; b[3] = health.unwrap_or(NONE_U8);
                b[4..6].copy_from_slice(&minutes.unwrap_or(NONE_U16).to_le_bytes());
            }
            Telemetry::Thermal { temp_mc, passive_mc, critical_mc } => {
                b[0..4].copy_from_slice(&temp_mc.to_le_bytes());
                b[4..8].copy_from_slice(&passive_mc.unwrap_or(NONE_MC).to_le_bytes());
                b[8..12].copy_from_slice(&critical_mc.unwrap_or(NONE_MC).to_le_bytes());
            }
            Telemetry::Fan { present, rpm } => { b[0] = present as u8; b[4..8].copy_from_slice(&rpm.unwrap_or(NONE_U32).to_le_bytes()); }
            Telemetry::Lid { open } => b[0] = open as u8,
            Telemetry::Button { which } => b[0] = which,
            Telemetry::End { count } => b[0] = count,
        }
        b
    }
    /// Decodes and checks a payload of `kind`. Booleans must be 0 or 1, percentages at most 100,
    /// temperatures within [`MC_MIN`]..=[`MC_MAX`] with passive below critical; anything else is refused.
    pub fn decode(kind: u64, b: &[u8; NAME]) -> Option<Telemetry> {
        let flag = |v: u8| match v { 0 => Some(false), 1 => Some(true), _ => None };
        Some(match kind {
            TELE_AC => Telemetry::Ac { online: flag(b[0])? },
            TELE_BATTERY => {
                if b[0] > 100 || b[1] > BAT_IDLE || (b[3] != NONE_U8 && b[3] > 150) { return None; }
                let m = u16::from_le_bytes([b[4], b[5]]);
                Telemetry::Battery { percent: b[0], state: b[1], critical: flag(b[2])?, health: (b[3] != NONE_U8).then_some(b[3]), minutes: (m != NONE_U16).then_some(m) }
            }
            TELE_THERMAL => {
                let t = le_i32(b, 0);
                if !mc_ok(t) { return None; }
                let (p, c) = (opt_mc(le_i32(b, 4)).ok()?, opt_mc(le_i32(b, 8)).ok()?);
                if let (Some(p), Some(c)) = (p, c) { if p >= c { return None; } }
                Telemetry::Thermal { temp_mc: t, passive_mc: p, critical_mc: c }
            }
            TELE_FAN => { let r = le_u32(b, 4); Telemetry::Fan { present: flag(b[0])?, rpm: (r != NONE_U32 && r <= 100_000).then_some(r) } }
            TELE_LID => Telemetry::Lid { open: flag(b[0])? },
            TELE_BUTTON if (1..=2).contains(&b[0]) => Telemetry::Button { which: b[0] },
            TELE_END if b[0] as usize <= TELE_SET_MAX => Telemetry::End { count: b[0] },
            _ => return None,
        })
    }
}

// ---- mechanism providers (v2)
/// CPU performance cap: the most CPU time ordinary applications may use, in percent.
pub const MECH_CPU_CAP: u64 = 1;
/// Runtime power management of idle devices (on or off).
pub const MECH_RUNTIME_PM: u64 = 2;
/// The display: its idle timeout (blanking), and whether the desktop draws sparingly.
pub const MECH_DISPLAY: u64 = 4;
/// Fan control.
pub const MECH_FAN: u64 = 8;
/// The kernel's thermal shutdown safety net.
pub const MECH_THERMAL_SHUTDOWN: u64 = 16;
pub const MECH_ALL: u64 = 31;
pub const MECH_NAMES: [(u64, &str); 5] = [(MECH_CPU_CAP, "cpu-cap"), (MECH_RUNTIME_PM, "runtime-pm"), (MECH_DISPLAY, "display"), (MECH_FAN, "fan"), (MECH_THERMAL_SHUTDOWN, "thermal-shutdown")];

pub const PROV_OK: u64 = 0;
/// Some mechanisms were applied, others not (see the masks).
pub const PROV_PARTIAL: u64 = 1;
pub const PROV_UNSUPPORTED: u64 = 2;
pub const PROV_BUSY: u64 = 3;
pub const PROV_INVALID: u64 = 4;
pub const PROV_HARDWARE: u64 = 5;
/// The operation completed but the state read back does not match the request.
pub const PROV_VERIFY: u64 = 6;
/// The request's generation is older than one the provider already applied.
pub const PROV_STALE: u64 = 7;
pub const PROVIDER_VERSION: u64 = 1;
/// How long a provider has to answer a policy request before `powerd` sends it again.
pub const PROVIDER_DEADLINE_MS: u64 = 3_000;
/// Attempts before a mechanism is marked failed.
pub const PROVIDER_TRIES: u32 = 3;
/// When a request answered [`PROV_BUSY`] goes out again: the kernel counts afresh every second ([`Rate`]).
pub const BUSY_RETRY_MS: u64 = 1_000;
/// Most providers the kernel announces.
pub const PROVIDERS_MAX: usize = 8;

pub const FAN_FIRMWARE: u8 = 0;
pub const FAN_QUIET: u8 = 1;
pub const FAN_AGGRESSIVE: u8 = 2;
pub const FAN_EMERGENCY: u8 = 3;

/// Requested or observed mechanism values; `None` is "not requested" or "not observable".
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Observed {
    pub cpu_cap: Option<u8>,
    pub runtime_pm: Option<bool>,
    /// 0: never blank.
    pub display_idle_ms: Option<u32>,
    pub fan: Option<u8>,
    pub shutdown_armed: Option<bool>,
    /// (observed only) the display is blanked right now.
    pub display_blanked: Option<bool>,
    /// The desktop saves power: fewer frames in a second, and nothing moves by itself. (A side that does not know it says false.)
    pub display_sparing: Option<bool>,
}

impl Observed {
    pub fn encode(&self) -> [u8; NAME] {
        let mut b = [0u8; NAME];
        b[0] = self.cpu_cap.unwrap_or(NONE_U8);
        b[1] = self.runtime_pm.map_or(NONE_U8, |v| v as u8);
        b[2..6].copy_from_slice(&self.display_idle_ms.unwrap_or(NONE_U32).to_le_bytes());
        b[6] = self.fan.unwrap_or(NONE_U8);
        b[7] = self.shutdown_armed.map_or(NONE_U8, |v| v as u8);
        b[8] = self.display_blanked.map_or(NONE_U8, |v| v as u8);
        b[9] = self.display_sparing.map_or(NONE_U8, |v| v as u8);
        b
    }
    /// Refuses out-of-range values (a cap above 100, a flag other than 0, 1 or none).
    pub fn decode(b: &[u8; NAME]) -> Option<Observed> {
        let flag = |v: u8| match v { 0 => Some(Some(false)), 1 => Some(Some(true)), NONE_U8 => Some(None), _ => None };
        if b[0] != NONE_U8 && b[0] > 100 { return None; }
        if b[6] != NONE_U8 && b[6] > FAN_EMERGENCY { return None; }
        let d = le_u32(b, 2);
        if d != NONE_U32 && d > 86_400_000 { return None; }
        Some(Observed {
            cpu_cap: (b[0] != NONE_U8).then_some(b[0]), runtime_pm: flag(b[1])?, display_idle_ms: (d != NONE_U32).then_some(d),
            fan: (b[6] != NONE_U8).then_some(b[6]), shutdown_armed: flag(b[7])?, display_blanked: flag(b[8])?, display_sparing: flag(b[9])?,
        })
    }
}

pub const SHUTDOWN_THERMAL: u64 = 1;
pub const SHUTDOWN_BATTERY: u64 = 2;
/// The kernel powers off by itself this long after a critical temperature reading if `powerd` has not asked.
pub const EMERGENCY_DEADLINE_MS: u64 = 15_000;

pub const NOTE_BATTERY_LOW: u64 = 1;
pub const NOTE_BATTERY_CRITICAL: u64 = 2;
pub const NOTE_THERMAL_CRITICAL: u64 = 3;
pub const NOTE_THERMAL_COOLED: u64 = 4;

/// True for the notices shown as warnings.
pub fn note_warns(code: u64) -> bool { matches!(code, NOTE_BATTERY_LOW | NOTE_BATTERY_CRITICAL | NOTE_THERMAL_CRITICAL) }

/// Writes the sentence for notice `code` about `subject`; false (nothing written) for an unknown code, an
/// empty subject, a subject that is not printable ASCII, or a number out of range.
pub fn note_render(code: u64, arg: u64, subject: &str, out: &mut impl core::fmt::Write) -> bool {
    if subject.is_empty() || !subject.bytes().all(|c| (0x20..0x7f).contains(&c)) { return false; }
    let r = match code {
        NOTE_BATTERY_LOW => write!(out, "{} is low; connect the charger", subject),
        NOTE_BATTERY_CRITICAL => write!(out, "{} is critically low; going to sleep", subject),
        NOTE_THERMAL_CRITICAL if arg <= 3600 => write!(out, "{} is at its critical temperature; shutting down in {} s", subject, arg),
        NOTE_THERMAL_COOLED => write!(out, "{} cooled down; shutdown cancelled", subject),
        _ => return false,
    };
    r.is_ok()
}

// ---- device topology (v2)
pub const DEVICE_ROOT: u32 = 0xFFFF_FFFF;
/// PCI power management (D3hot).
pub const DS_PM: u64 = 1;
pub const DS_D1: u64 = 2;
pub const DS_D2: u64 = 4;
/// Can signal a wake (PME) from D3hot.
pub const DS_WAKE: u64 = 8;
/// Its driver follows the suspend and resume contract (`drv_pm`).
pub const DS_CONTRACT: u64 = 16;
/// In D3hot now.
pub const DS_SUSPENDED: u64 = 32;
pub const DS_BRIDGE: u64 = 64;
/// (v3) No driver claimed it.
pub const DS_UNCLAIMED: u64 = 128;
/// (v3) The PCI class and subclass travel in bits 40..48 and 32..40 of the flags.
pub const fn ds_class_bits(class: u8, subclass: u8) -> u64 { (class as u64) << 40 | (subclass as u64) << 32 }
pub const fn ds_class(flags: u64) -> (u8, u8) { ((flags >> 40) as u8, (flags >> 32) as u8) }
pub const DEVICES_MAX: usize = 64;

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
    ("displaysleep", 0, 86_400, "seconds without input before the display is blanked (0: never)"),
    ("acmode", 0, 2, "power mode on AC: 0 performance, 1 balanced, 2 power saver"),
    ("batterymode", 0, 2, "power mode on battery: 0 performance, 1 balanced, 2 power saver"),
    ("lowbattery", 2, 50, "battery percent that shows a warning"),
    ("criticalbattery", 1, 40, "battery percent that puts the machine to sleep (below lowbattery)"),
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

/// The control block and each buffer must have independent, non-overflowing ranges.
/// The kernel separately checks that the ranges lie in user space and that the
/// pages are mapped each time it copies. Their addresses never change after attach.
pub fn layout_ranges(at: u64, c: &Ctl) -> Option<[(u64, u64); 4]> {
    let starts = [at, c.ev_addr, c.out_addr, c.status_addr];
    let sizes = [core::mem::size_of::<Ctl>() as u64, (SLOTS * EVENT_BYTES) as u64,
        (SLOTS * OUT_BYTES) as u64, STATUS_MAX as u64];
    let mut spans = [(0, 0); 4];
    for i in 0..4 {
        if starts[i] == 0 || starts[i] % 8 != 0 { return None; }
        spans[i] = (starts[i], starts[i].checked_add(sizes[i])?);
        if spans[..i].iter().any(|&(lo, hi)| spans[i].0 < hi && lo < spans[i].1) { return None; }
    }
    Some(spans)
}

/// Both outstanding tickets and uncollected replies consume the same budget.
pub fn ticket_room(pending: usize, results: usize, max: usize) -> bool {
    pending.saturating_add(results) < max
}

#[cfg(test)]
mod transport_tests {
    use super::*;
    fn ctl() -> Ctl {
        Ctl { magic: MAGIC, version: VERSION, state: STATE_READY, _pad: 0,
            ev_addr: 0x2000, out_addr: 0x3000, status_addr: 0x4000,
            ev_rd: 0, out_wr: 0, status_seq: 0, status_len: 0, ev_wr: 0, out_rd: 0 }
    }
    #[test]
    fn independent_ranges() {
        let mut c = ctl();
        assert!(layout_ranges(0x1000, &c).is_some());
        c.out_addr = 0x2800;
        assert!(layout_ranges(0x1000, &c).is_none());
        c.out_addr = 0x3000;
        assert!(layout_ranges(0x4000, &c).is_none());
        c.status_addr = u64::MAX - 7;
        assert!(layout_ranges(0x1000, &c).is_none());
        c.status_addr = 0x4001;
        assert!(layout_ranges(0x1000, &c).is_none());
    }
    #[test]
    fn replies_count_against_ticket_limit() {
        assert!(ticket_room(2, 13, 16));
        assert!(!ticket_room(0, 16, 16));
        assert!(!ticket_room(8, 8, 16));
        assert!(!ticket_room(usize::MAX, 1, 16));
    }
}

/// Copies `s` into a zero-padded name field (cut at a character boundary).
pub fn set_name(dst: &mut [u8; NAME], s: &str) {
    *dst = [0; NAME];
    let mut n = s.len().min(NAME - 1);
    while !s.is_char_boundary(n) { n -= 1; }
    dst[..n].copy_from_slice(&s.as_bytes()[..n]);
}

/// The text of a name field: empty unless every character of it is one a line of a log or status text may hold.
pub fn name_text(n: &[u8; NAME]) -> &str {
    let end = n.iter().position(|&b| b == 0).unwrap_or(NAME);
    let s = core::str::from_utf8(&n[..end]).unwrap_or("");
    if s.chars().any(hidden) { "" } else { s }
}

/// Control characters, and those that end a line, turn its direction or take no room: a client's words with one
/// could look like another line, or like other words.
pub fn hidden(c: char) -> bool {
    c.is_control() || matches!(c, '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{61c}')
}

// ---- the kernel's reading of what powerd sends

/// Longest time a sleep may last before the RTC alarm: a week.
pub const SLEEP_MAX_SECS: u64 = 86_400 * 7;

/// What one [`Out`] record asks of the kernel, every field checked. The kernel acts on nothing else of it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Order<'a> {
    /// The sleep of this token may go ahead. `refused`: powerd said no, which a sleep notice does not ask.
    Answer { token: u64, refused: bool },
    Sleep { secs: u64, reason: u64, why: &'a str },
    Notify { client: u32, phase: u8, seq: u64 },
    /// `value` as the caller sees it: an error code (positive), or a value that is not an error.
    Reply { client: u32, ticket: u64, value: Result<u64, u16> },
    /// `want` is `None` when the values or the mechanisms make no sense: answered [`PROV_INVALID`].
    Policy { provider: u32, request: u64, generation: u64, mechanisms: u64, want: Option<Observed> },
    Device { device: u32, request: u64, action: u64, arg: u64 },
    Shutdown { thermal: bool, why: &'a str },
    /// The sentence is [`note_render`]'s; `None` when it has none for this.
    Note { code: u64, arg: u64, subject: &'a str },
}

impl<'a> Order<'a> {
    /// `None`: nothing to do (an unknown kind, one this version does not have, or a field out of range).
    pub fn read(o: &'a Out, version: u32) -> Option<Order<'a>> {
        let or = |other| match name_text(&o.text) { "" => other, w => w };
        Some(match o.kind {
            OUT_ALLOW | OUT_DENY => Order::Answer { token: o.token, refused: o.kind == OUT_DENY },
            OUT_SLEEP => Order::Sleep { secs: o.b.min(SLEEP_MAX_SECS), reason: o.a.min(REASON_REQUESTED), why: or(reason_text(o.a)) },
            OUT_NOTIFY if (PHASE_WILL_SLEEP as u64..=PHASE_POWERED_ON_DARK as u64).contains(&o.a) => Order::Notify { client: o.client, phase: o.a as u8, seq: o.b },
            // Errors are the last 4095 values of a register: a "value" among them is not one.
            OUT_REPLY => Order::Reply { client: o.client, ticket: o.token, value: if o.a != 0 { Err(o.a.min(4095) as u16) } else if o.b > u64::MAX - 4095 { Err(EINVAL) } else { Ok(o.b) } },
            OUT_POLICY if version >= 2 => Order::Policy { provider: o.client, request: o.token, generation: o.a, mechanisms: o.b & MECH_ALL,
                want: Observed::decode(&o.text).filter(|_| o.b & !MECH_ALL == 0) },
            OUT_SHUTDOWN if version >= 2 && o.a == SHUTDOWN_THERMAL => Order::Shutdown { thermal: true, why: or("critical temperature") },
            OUT_SHUTDOWN if version >= 2 && o.a == SHUTDOWN_BATTERY => Order::Shutdown { thermal: false, why: or("battery critically low") },
            OUT_NOTE if version >= 2 => Order::Note { code: o.a, arg: o.b, subject: name_text(&o.text) },
            OUT_DEVICE if version >= 3 => Order::Device { device: o.client, request: o.token, action: o.a, arg: o.b },
            _ => return None,
        })
    }
}
/// "Invalid argument" (`sysabi::Errno::Inval`).
pub const EINVAL: u16 = 22;

/// How much of what powerd asks for the kernel does in a second. The rest is answered [`PROV_BUSY`] (powerd asks
/// again, see [`BUSY_RETRY_MS`]) or dropped, and the kernel's log says so once a second at most.
pub struct Rate { from: u64, work: u32, notes: u32 }
pub const WORK_PER_SEC: u32 = 16;
pub const NOTES_PER_SEC: u32 = 2;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Turn { Go, Busy { first: bool } }

impl Rate {
    pub const fn new() -> Rate { Rate { from: 0, work: 0, notes: 0 } }
    fn at(&mut self, now: u64) { if now.saturating_sub(self.from) >= 1000 { *self = Rate { from: now, work: 0, notes: 0 }; } }
    /// Before each [`Order::Policy`] and [`Order::Device`].
    pub fn work(&mut self, now: u64) -> Turn {
        self.at(now);
        self.work = self.work.saturating_add(1);
        if self.work <= WORK_PER_SEC { Turn::Go } else { Turn::Busy { first: self.work == WORK_PER_SEC + 1 } }
    }
    pub fn note(&mut self, now: u64) -> bool {
        self.at(now);
        self.notes = self.notes.saturating_add(1);
        self.notes <= NOTES_PER_SEC
    }
}

pub fn reason_text(r: u64) -> &'static str {
    match r {
        REASON_IDLE => "idle",
        REASON_LID => "lid closed",
        REASON_BUTTON => "sleep button",
        REASON_BATTERY => "low battery",
        REASON_DARK_WAKE => "maintenance wake over",
        _ => "requested",
    }
}
