//! The kernel's power mechanism providers, and its safety net.
//!
//! `powerd` owns power policy. The kernel provides mechanisms and reports what they actually did:
//! - provider 1 `kernel-cpu`: the CPU performance cap for applications (scheduler ticks withheld, in steps
//!   of 12.5%; the step is rounded so the cap is never exceeded) and the thermal shutdown safety net;
//! - provider 2 `kernel-devices`: runtime power management of idle devices (PCI D3hot);
//! - provider 3 `kernel-display`: the display idle timeout (blanking), and whether the desktop draws sparingly.
//! No provider controls fans: fan speed needs the embedded controller, which nothing here drives, so fan
//! control is reported unsupported (firmware-managed) rather than pretended.
//!
//! Every request is answered with what was applied, what is unsupported and what failed, plus the state
//! read back afterwards; a request for an older generation than one already applied is refused as stale.
//!
//! Safety net (always on): a thermal zone at its critical point that `powerd` has not shut down for within
//! `EMERGENCY_DEADLINE_MS` powers the machine off in order. Fallback (only while no `powerd` speaks protocol
//! 2): the kernel runs the same policy resolver (`powerd::policy`) itself, so there is never more than one
//! policy in force and never none.
use crate::pwrport::ipc::{self as wire, Observed};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use powercore::policy::{self, PolicyConfig, PolicyInput};
use powercore::telemetry::{Store, Summary};
use powercore::PowerSource;

/// Emergency power-offs, one line each, kept for the next boot.
pub const EMERGENCY_LOG: &str = "/var/log/power-emergency.log";

pub const CPU: u32 = 1;
pub const DEVICES: u32 = 2;
pub const DISPLAY: u32 = 3;

/// (id, name, mechanisms, CPU cap step in tenths of a percent)
pub const PROVIDERS: [(u32, &str, u64, u64); 3] = [
    (CPU, "kernel-cpu", wire::MECH_CPU_CAP | wire::MECH_THERMAL_SHUTDOWN, 125),
    (DEVICES, "kernel-devices", wire::MECH_RUNTIME_PM, 0),
    (DISPLAY, "kernel-display", wire::MECH_DISPLAY, 0),
];

fn now_ms() -> u64 { crate::arch::idt::TICKS.load(Ordering::Relaxed) * 10 }

pub struct Ack { pub result: u64, pub applied: u64, pub unsupported: u64, pub failed: u64, pub observed: Observed }

struct State {
    /// Highest generation each provider applied.
    applied_gen: [u64; 4],
    armed: bool,
    requests: u64,
    refused: u64,
    /// The kernel's own view of the telemetry (safety net and fallback).
    store: Store,
    critical_since: Option<u64>,
    /// Fallback: last decision applied, lid and battery edges.
    fb_last: Option<policy::PolicyDecision>,
    fb_battery_sleep: bool,
    emergency: Option<String>,
    last_emergency: String,
}

static STATE: crate::klock::Mutex<State> = crate::klock::Mutex::new(State {
    applied_gen: [0; 4], armed: false, requests: 0, refused: 0, store: Store::EMPTY, critical_since: None,
    fb_last: None, fb_battery_sleep: false, emergency: None, last_emergency: String::new(),
});

// ---- display mechanism (state shared with the main loop)
static DISPLAY_TIMEOUT_MS: AtomicU64 = AtomicU64::new(0);
static BLANKED: AtomicBool = AtomicBool::new(false);
static BLANKS: AtomicU64 = AtomicU64::new(0);
static SPARING: AtomicBool = AtomicBool::new(false);
/// The desktop saves power: it is told (`Machine::saver`), and gets fewer frames in a second.
pub fn sparing() -> bool { SPARING.load(Ordering::Relaxed) }
fn set_sparing(on: bool) {
    SPARING.store(on, Ordering::Relaxed);
    crate::video::pace::spare(on);
}

/// CPU cap to scheduler steps withheld (rounded up, so the cap is never exceeded), and back.
pub fn cap_to_steps(cap: u8) -> u32 {
    let withheld = (100 - cap.min(100) as u32) * crate::proc::THROTTLE_STEPS as u32;
    withheld.div_ceil(100).min(crate::proc::THROTTLE_MAX)
}
pub fn steps_to_cap(steps: u32) -> u8 { (100 - (steps * 1000 / crate::proc::THROTTLE_STEPS as u32).div_ceil(10)) as u8 }

/// Carries out a policy request for `provider` and reads the result back.
pub fn apply(provider: u32, generation: u64, mech: u64, req: &Observed) -> Ack {
    let mut st = STATE.lock();
    st.requests += 1;
    let caps = PROVIDERS.iter().find(|p| p.0 == provider).map_or(0, |p| p.2);
    let mut a = Ack { result: wire::PROV_OK, applied: 0, unsupported: 0, failed: 0, observed: Observed::default() };
    if caps == 0 || mech & !wire::MECH_ALL != 0 { st.refused += 1; a.result = wire::PROV_INVALID; return a; }
    let slot = provider as usize;
    if generation < st.applied_gen[slot] { st.refused += 1; a.result = wire::PROV_STALE; return a; }
    a.unsupported = mech & !caps;
    let todo = mech & caps;
    if todo & wire::MECH_CPU_CAP != 0 {
        match req.cpu_cap {
            Some(cap) => {
                let want = cap_to_steps(cap);
                let set = crate::proc::set_throttle(want);
                let back = crate::proc::throttle();
                a.observed.cpu_cap = Some(steps_to_cap(back));
                if back == want && set == want { a.applied |= wire::MECH_CPU_CAP; } else { a.failed |= wire::MECH_CPU_CAP; }
            }
            None => a.failed |= wire::MECH_CPU_CAP,
        }
    }
    if todo & wire::MECH_THERMAL_SHUTDOWN != 0 {
        st.armed = req.shutdown_armed.unwrap_or(true);
        a.observed.shutdown_armed = Some(st.armed);
        a.applied |= wire::MECH_THERMAL_SHUTDOWN;
    }
    if todo & wire::MECH_RUNTIME_PM != 0 {
        match req.runtime_pm {
            Some(on) => {
                crate::runtime_pm::set_enabled(on);
                let back = crate::runtime_pm::enabled();
                a.observed.runtime_pm = Some(back);
                if back == on { a.applied |= wire::MECH_RUNTIME_PM; } else { a.failed |= wire::MECH_RUNTIME_PM; }
            }
            None => a.failed |= wire::MECH_RUNTIME_PM,
        }
    }
    if todo & wire::MECH_DISPLAY != 0 {
        match req.display_idle_ms {
            Some(ms) => {
                DISPLAY_TIMEOUT_MS.store(ms as u64, Ordering::Relaxed);
                let back = DISPLAY_TIMEOUT_MS.load(Ordering::Relaxed);
                a.observed.display_idle_ms = Some(back as u32);
                a.observed.display_blanked = Some(BLANKED.load(Ordering::Relaxed));
                if let Some(on) = req.display_sparing { set_sparing(on); a.observed.display_sparing = Some(sparing()); }
                if back == ms as u64 { a.applied |= wire::MECH_DISPLAY; } else { a.failed |= wire::MECH_DISPLAY; }
            }
            None => a.failed |= wire::MECH_DISPLAY,
        }
    }
    if a.failed != 0 { a.result = wire::PROV_VERIFY; } else if a.unsupported != 0 { a.result = wire::PROV_PARTIAL; }
    st.applied_gen[slot] = generation;
    a
}

/// A provider forgets the generations it applied (powerd started again: its generations start afresh).
pub fn reset_generations() { STATE.lock().applied_gen = [0; 4]; }

// ---- telemetry seen by the kernel: safety net and fallback

/// A new telemetry set (from acpisvc). `fallback` is true while no protocol-2 powerd decides.
/// Returns a sleep reason when the fallback policy wants sleep.
pub fn telemetry(seq: u64, recs: &[(u64, u8, u64, [u8; wire::NAME])], at: u64, fallback: bool) -> Option<String> {
    let now = now_ms();
    let mut st = STATE.lock();
    for r in recs { let _ = st.store.record(seq, r.0, r.1, r.2, at, &r.3, now); }
    let cfg = PolicyConfig::default();
    let sum = st.store.summary(now, &cfg);
    // Safety net: a zone at its critical line.
    let critical = sum.temp_mc.is_some_and(|t| t >= policy::thresholds(&cfg, sum.passive_mc, sum.critical_mc).2);
    if critical { if st.critical_since.is_none() { st.critical_since = Some(now); } } else { st.critical_since = None; }
    // powerd acts on a lid that closed and on buttons; kept here, they would be acted on again when it is lost.
    if !fallback { st.fb_last = None; st.store.take_lid_closed(); st.store.take_buttons(); return None; }
    fallback_apply(&mut st, &sum, now)
}

fn fallback_apply(st: &mut State, sum: &Summary, now: u64) -> Option<String> {
    let cfg = PolicyConfig::default();
    let mut input = PolicyInput::new(sum.source.unwrap_or(PowerSource::Ac));
    input.battery_percent = sum.battery_percent;
    input.battery_critical_flag = sum.battery_critical;
    input.battery_charging = sum.battery_charging;
    input.temperature_millicelsius = sum.temp_mc;
    input.passive_millicelsius = sum.passive_mc;
    input.critical_trip_millicelsius = sum.critical_mc;
    input.previous_thermal = st.fb_last.map_or(policy::ThermalState::Normal, |d| d.thermal);
    let d = policy::resolve(&cfg, input);
    if st.fb_last != Some(d) {
        let steps = cap_to_steps(d.cpu_performance_cap);
        crate::proc::set_throttle(steps);
        crate::runtime_pm::set_enabled(d.runtime_device_pm);
        DISPLAY_TIMEOUT_MS.store(d.display_idle_ms, Ordering::Relaxed);
        set_sparing(d.mode == policy::PowerMode::PowerSaver);
        crate::serial::write_line(&format!("[ ok ] power: fallback policy (no powerd): {} {}, applications capped at {}% ({} of {} ticks withheld)",
            d.mode.name(), d.thermal.name(), steps_to_cap(steps), steps, crate::proc::THROTTLE_STEPS));
    }
    st.fb_last = Some(d);
    let _ = now;
    if d.thermal_shutdown_required && st.emergency.is_none() {
        st.emergency = Some(String::from("critical temperature (kernel fallback policy, no powerd)"));
    }
    let lid = st.store.take_lid_closed();
    if d.request_low_battery_sleep && !st.fb_battery_sleep { st.fb_battery_sleep = true; return Some(String::from("battery critically low (kernel fallback policy)")); }
    if !d.request_low_battery_sleep { st.fb_battery_sleep = false; }
    if lid { return Some(String::from("lid closed (kernel fallback policy)")); }
    None
}

/// At boot: the last emergency power-off recorded, if any.
pub fn previous_emergency(line: Option<String>) { if let Some(l) = line { STATE.lock().last_emergency = format!("before this boot: {}", l); } }

/// powerd asked for an emergency power-off. False: one is on its way already.
pub fn shutdown_requested(why: String) -> bool {
    let mut st = STATE.lock();
    let new = st.emergency.is_none();
    if new { st.emergency = Some(why); }
    new
}

/// Called from the main loop: a reason to power off now (powerd's request, the fallback's, or the safety
/// net's when powerd did not act on a critical temperature in time).
pub fn take_emergency() -> Option<String> {
    let now = now_ms();
    let mut st = STATE.lock();
    if st.emergency.is_none() {
        if let Some(since) = st.critical_since {
            if now.saturating_sub(since) >= wire::EMERGENCY_DEADLINE_MS {
                st.emergency = Some(format!("critical temperature for {} s and powerd did not power off (kernel safety net)", wire::EMERGENCY_DEADLINE_MS / 1000));
            }
        }
    }
    let e = st.emergency.take();
    if let Some(w) = &e { st.last_emergency = w.clone(); st.critical_since = None; }
    e
}

/// The safety net's view for a protocol-1 powerd (or none): the fallback is in force.
pub fn fallback_after_loss() {
    let now = now_ms();
    let mut st = STATE.lock();
    st.fb_last = None;
    let sum = st.store.summary(now, &PolicyConfig::default());
    if !sum.stale || sum.temp_mc.is_some() { let _ = fallback_apply(&mut st, &sum, now); }
}

// ---- display: run by the main loop

/// One pass: blanks the display after the timeout without activity, wakes it on activity. Returns a log
/// line on a change and whether the screen must be drawn again in full.
pub fn display_tick(now: u64, last_activity: u64, fb: &crate::video::Framebuffer) -> Option<(String, bool)> {
    let timeout = DISPLAY_TIMEOUT_MS.load(Ordering::Relaxed);
    let blanked = BLANKED.load(Ordering::Relaxed);
    let idle = now.saturating_sub(last_activity);
    if blanked && (idle < 1000 || timeout == 0) {
        BLANKED.store(false, Ordering::Relaxed);
        return Some((String::from(if timeout == 0 { "display: on again (blanking turned off)" } else { "display: woke on input" }), true));
    }
    if !blanked && timeout > 0 && idle >= timeout {
        fb.fill_black();
        // Read back: the screen buffer must now be black where sampled.
        let ok = fb.is_black();
        BLANKED.store(true, Ordering::Relaxed);
        BLANKS.fetch_add(1, Ordering::Relaxed);
        return Some((format!("display: blanked after {} s without input (screen buffer cleared{}; no panel power control on this display)",
            timeout / 1000, if ok { ", read back black" } else { ", READ-BACK FAILED" }), false));
    }
    None
}

pub fn display_blanked() -> bool { BLANKED.load(Ordering::Relaxed) }

/// Lines for `power status`.
pub fn report() -> Vec<String> {
    let st = STATE.lock();
    let mut v = Vec::new();
    let steps = crate::proc::throttle();
    v.push(format!("  cpu      applications may use {}% of the CPU ({} of {} ticks withheld; system servers, real-time tasks and the kernel are never limited)",
        steps_to_cap(steps), steps, crate::proc::THROTTLE_STEPS));
    let t = DISPLAY_TIMEOUT_MS.load(Ordering::Relaxed);
    v.push(format!("  display  {}; idle timeout {}; blanked {} time(s) since boot{}",
        if BLANKED.load(Ordering::Relaxed) { "blanked" } else { "on" }, if t == 0 { String::from("never") } else { format!("{} s", t / 1000) }, BLANKS.load(Ordering::Relaxed),
        if sparing() { "; the desktop draws sparingly" } else { "" }));
    v.push(format!("  devices  runtime power management {}", if crate::runtime_pm::enabled() { "on" } else { "off" }));
    v.push(String::from("  fans     firmware-managed: no fan control provider (it needs the embedded controller); speed reported where the firmware gives it"));
    v.push(format!("  safety   thermal shutdown net {}; {} provider request(s), {} refused{}", if st.armed { "armed by powerd" } else { "on (kernel default)" },
        st.requests, st.refused, if st.fb_last.is_some() { "; FALLBACK POLICY IN FORCE (no powerd)" } else { "" }));
    if let Some(since) = st.critical_since { v.push(format!("  safety   CRITICAL temperature for {} s; power-off at {} s", now_ms().saturating_sub(since) / 1000, wire::EMERGENCY_DEADLINE_MS / 1000)); }
    if !st.last_emergency.is_empty() { v.push(format!("  safety   last emergency: {}", st.last_emergency)); }
    v
}

// ---- device topology for powerd's power tree

/// The PCI devices with their real parents: a device on bus N hangs off the PCI-to-PCI bridge whose
/// secondary..=subordinate bus range is the narrowest one holding N (read from the bridge's own registers);
/// a device on bus 0, or on a bus no bridge claims, is on the root complex. Nothing is guessed from names.
/// (id, parent id, `DS_*` flags, "slot driver").
pub fn topology(pci: &[crate::drivers::pci::Dev]) -> Vec<(u32, u32, u64, String)> {
    let id = |d: &crate::drivers::pci::Dev| (d.bus as u32) << 8 | (d.dev as u32) << 3 | d.func as u32;
    let bridges: Vec<(u32, u8, u8)> = pci.iter().filter(|d| (d.class, d.subclass) == (0x06, 0x04)).map(|d| {
        let r = d.read(0x18);
        (id(d), (r >> 8) as u8, (r >> 16) as u8)
    }).collect();
    let mut out = Vec::new();
    for d in pci {
        let me = id(d);
        let parent = if d.bus == 0 { wire::DEVICE_ROOT } else {
            bridges.iter().filter(|b| b.0 != me && b.1 <= d.bus && d.bus <= b.2).min_by_key(|b| b.2 - b.1).map_or(wire::DEVICE_ROOT, |b| b.0)
        };
        let mut flags = 0;
        if (d.class, d.subclass) == (0x06, 0x04) { flags |= wire::DS_BRIDGE; }
        if let Some(cap) = crate::runtime_pm::pm_cap(d) {
            let pmc = d.read(cap) >> 16;
            flags |= wire::DS_PM;
            if pmc & (1 << 9) != 0 { flags |= wire::DS_D1; }
            if pmc & (1 << 10) != 0 { flags |= wire::DS_D2; }
            if pmc & (1 << 14) != 0 { flags |= wire::DS_WAKE; }
            if d.read(cap + 4) & 3 == 3 { flags |= wire::DS_SUSPENDED; }
        }
        if crate::udrv::pm_contract((d.bus, d.dev, d.func)) { flags |= wire::DS_CONTRACT; }
        if crate::runtime_pm::is_unclaimed(d.driver) { flags |= wire::DS_UNCLAIMED; }
        flags |= wire::ds_class_bits(d.class, d.subclass);
        crate::runtime_pm::register(d, me);
        let name = format!("{} {}", d.slot(), if crate::runtime_pm::is_unclaimed(d.driver) { "unclaimed" } else { d.driver.split(' ').next().unwrap_or("") });
        out.push((me, parent, flags, name));
    }
    out
}
