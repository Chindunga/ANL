//! Runtime power management of PCI devices (PCI Power Management, D0 and D3hot).
//!
//! The decisions are powerd's (power protocol 3, `OUT_DEVICE`): which unclaimed device goes to D3hot, how long
//! the HD Audio controller may stay quiet before it is suspended. The kernel carries them out, refuses what
//! would break a device (suspending one a driver uses, a bridge, a display or a host part), reads the power
//! state back and answers (`EV_DEVICE_ACK`).
//!
//! Fallback, only while no protocol-3 powerd decides (none started within [`FALLBACK_AFTER_MS`] of boot, a
//! protocol 1 or 2 powerd, or powerd lost): the built-in rules - unclaimed devices (not bridges, displays or
//! host parts) to D3hot, the HD Audio controller after [`HDA_IDLE_MS`] without sound. It comes back to D0
//! (with the controller and codec set up again) when the Player opens a file, whoever decided.
//!
//! CPU idle: every CPU halts (`hlt`, C1) when it has nothing to run, all but CPU 0 without a timer; deeper
//! C-states need MWAIT hints from the ACPI `_CST` objects, which take an AML interpreter.
use crate::drivers::pci::Dev;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use crate::klock::Mutex;

pub const HDA_IDLE_MS: u64 = 30_000;
/// The fallback rules start this long after boot if no protocol-3 powerd decided by then.
pub const FALLBACK_AFTER_MS: u64 = 30_000;

/// How long the HD Audio controller may be quiet before it is suspended (u64::MAX: never). powerd sets it.
static HDA_IDLE: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(HDA_IDLE_MS);
/// Who decides: false until powerd's first device decision; the fallback rules have run since the last gap.
static POWERD_DECIDES: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
static FALLBACK_DONE: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// powerd's runtime-PM switch (the `kernel-devices` provider). Off: idle devices are not suspended; a
/// suspended one comes back as before, the next time it is used.
static ENABLED: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(true);
pub fn set_enabled(on: bool) { ENABLED.store(on, core::sync::atomic::Ordering::Relaxed); }
pub fn enabled() -> bool { ENABLED.load(core::sync::atomic::Ordering::Relaxed) }

/// A device the kernel announced to powerd: id, (bus, dev, func), unclaimed, class, subclass, PM capability.
#[derive(Clone, Copy)]
struct Known { id: u32, bdf: (u8, u8, u8), unclaimed: bool, class: u8, sub: u8, cap: Option<u8> }

struct State { suspended: Vec<String>, hda_since: u64, hda_off: bool, hda_pm: Option<(u8, u8, u8, u8)>, hda_cycles: u32, known: Vec<Known>, decisions: u64, refused: u64 }
static STATE: Mutex<State> = Mutex::new(State { suspended: Vec::new(), hda_since: 0, hda_off: false, hda_pm: None, hda_cycles: 0, known: Vec::new(), decisions: 0, refused: 0 });

/// A device without a driver (the strings `hw` and `udrv` leave in `Dev::driver`).
pub fn is_unclaimed(driver: &str) -> bool { driver.is_empty() || driver.ends_with("unused)") || driver == "no driver package" || driver == "none (D3hot)" }

/// Devices powerd may never suspend: bridges, displays, host and ISA parts, SMBus.
fn keep_on(class: u8, sub: u8) -> bool { crate::drivers::pci::host_part(class, sub) || (class, sub) == (0x0C, 0x05) }

/// The topology was sent to powerd: remember what each device is, to check its decisions.
pub fn register(d: &Dev, id: u32) {
    let mut st = STATE.lock();
    let k = Known { id, bdf: (d.bus, d.dev, d.func), unclaimed: is_unclaimed(d.driver), class: d.class, sub: d.subclass, cap: pm_cap(d) };
    match st.known.iter_mut().find(|x| x.id == id) { Some(x) => *x = k, None => st.known.push(k) }
}

/// True once a protocol-3 powerd made device decisions (and has not been lost since).
pub fn powerd_decides() -> bool { POWERD_DECIDES.load(core::sync::atomic::Ordering::Relaxed) }

/// powerd is gone or speaks an older protocol: the fallback rules may run again.
pub fn authority_lost() {
    POWERD_DECIDES.store(false, core::sync::atomic::Ordering::Relaxed);
    FALLBACK_DONE.store(false, core::sync::atomic::Ordering::Relaxed);
    HDA_IDLE.store(HDA_IDLE_MS, core::sync::atomic::Ordering::Relaxed);
}

/// When the fallback rules should run now: no protocol-3 powerd decides, `deciding` (a protocol-3 powerd is
/// connected) is false, and boot is far enough behind.
pub fn fallback_due(deciding: bool) -> bool {
    !deciding && !powerd_decides() && now_ms() >= FALLBACK_AFTER_MS && !FALLBACK_DONE.swap(true, core::sync::atomic::Ordering::Relaxed)
}

/// True once the fallback rules ran in the current gap (a device losing its driver then gets them at once).
pub fn fallback_ran() -> bool { FALLBACK_DONE.load(core::sync::atomic::Ordering::Relaxed) && !powerd_decides() }

fn observed(k: &Known) -> u64 {
    let mut f = 0;
    if let Some(cap) = k.cap {
        f |= crate::pwrport::ipc::DS_PM;
        if crate::drivers::pci::read32(k.bdf.0, k.bdf.1, k.bdf.2, cap + 4) & 3 == 3 { f |= crate::pwrport::ipc::DS_SUSPENDED; }
    }
    if k.unclaimed { f |= crate::pwrport::ipc::DS_UNCLAIMED; }
    f | crate::pwrport::ipc::ds_class_bits(k.class, k.sub)
}

/// powerd's decision for device `id`: carried out if safe, read back. Returns (`PROV_*`, observed `DS_*` flags,
/// a log line).
pub fn apply(id: u32, action: u64, arg: u64) -> (u64, u64, String) {
    use crate::pwrport::ipc as w;
    POWERD_DECIDES.store(true, core::sync::atomic::Ordering::Relaxed);
    let mut st = STATE.lock();
    st.decisions += 1;
    let Some(k) = st.known.iter().find(|x| x.id == id).copied() else { st.refused += 1; return (w::PROV_INVALID, 0, format!("[deny] pm: powerd named device {:06x}, which the kernel did not announce", id)) };
    let slot = format!("{:02x}:{:02x}.{}", k.bdf.0, k.bdf.1, k.bdf.2);
    let name = format!("{} (class {:02x}{:02x})", slot, k.class, k.sub);
    let refuse = |st: &mut State, why: &str| { st.refused += 1; (w::PROV_INVALID, observed(&k), format!("[deny] pm: powerd asked to {} {}: refused, {}", match action { w::DEV_SUSPEND => "suspend", w::DEV_RESUME => "resume", _ => "idle-suspend" }, name, why)) };
    match action {
        w::DEV_SUSPEND | w::DEV_RESUME => {
            if keep_on(k.class, k.sub) { return refuse(&mut st, "bridges, displays and host parts stay on"); }
            if !k.unclaimed { return refuse(&mut st, "a driver uses it"); }
            let Some(cap) = k.cap else { return (w::PROV_UNSUPPORTED, observed(&k), format!("[info] pm: {} has no PCI power management; it stays on", name)) };
            let d3 = action == w::DEV_SUSPEND;
            if d3 {
                let c = crate::drivers::pci::read32(k.bdf.0, k.bdf.1, k.bdf.2, 0x04);
                crate::drivers::pci::write32(k.bdf.0, k.bdf.1, k.bdf.2, 0x04, (c & 0xFFFF) & !0x7);
            }
            drop(st);
            let ok = set_state(k.bdf.0, k.bdf.1, k.bdf.2, cap, d3);
            let mut st = STATE.lock();
            st.suspended.retain(|x| x != &name);
            if ok && d3 { st.suspended.push(name.clone()); }
            if ok {
                let life = if d3 { aurora_drvpack::life::Life::Suspended } else { aurora_drvpack::life::Life::Discovered };
                crate::devlife::set(k.bdf, life, if d3 { "device with no driver (D3hot, powerd)" } else { "device with no driver (D0, powerd)" });
            }
            let line = if !ok { format!("[warn] pm: {} did not reach {} (its power state is fixed)", name, if d3 { "D3hot" } else { "D0" }) }
                else if d3 { format!("[ ok ] pm: {} has no driver: put in D3hot by powerd", name) }
                else { format!("[ ok ] pm: {} back in D0 (powerd: runtime power management off)", name) };
            (if ok { w::PROV_OK } else { w::PROV_VERIFY }, observed(&k), line)
        }
        w::DEV_IDLE => {
            let is_hda = st.hda_pm.is_some_and(|(b, d, f, _)| (b, d, f) == k.bdf);
            if !is_hda { return (w::PROV_UNSUPPORTED, observed(&k), format!("[info] pm: powerd asked for an idle timeout on {}: only the HD Audio controller has an idle tracker", name)); }
            if arg > w::DEV_IDLE_MAX_MS { return refuse(&mut st, "timeout out of range"); }
            HDA_IDLE.store(if arg == 0 { u64::MAX } else { arg }, core::sync::atomic::Ordering::Relaxed);
            st.hda_since = now_ms();
            let line = if arg == 0 { format!("[ ok ] pm: HD Audio {}: never suspended (powerd)", slot) } else { format!("[ ok ] pm: HD Audio {}: suspended after {} s without sound (powerd)", slot, arg / 1000) };
            (w::PROV_OK, observed(&k), line)
        }
        _ => refuse(&mut st, "unknown action"),
    }
}

/// Offset of the PCI Power Management capability.
pub fn pm_cap(d: &Dev) -> Option<u8> {
    if d.read(0x04) & (1 << 20) == 0 { return None; }
    let mut at = (d.read(0x34) as u8) & !3;
    for _ in 0..48 {
        if at < 0x40 { return None; }
        let cap = d.read(at);
        if cap as u8 == 0x01 { return Some(at); }
        at = ((cap >> 8) as u8) & !3;
    }
    None
}

fn set_state(bus: u8, dev: u8, func: u8, cap: u8, d3: bool) -> bool {
    let pmcsr = crate::drivers::pci::read32(bus, dev, func, cap + 4);
    let v = (pmcsr & !0x3 & !(1 << 15)) | if d3 { 3 } else { 0 };
    crate::drivers::pci::write32(bus, dev, func, cap + 4, v);
    // D3hot -> D0 needs 10 ms before the device may be touched (PCI PM 1.2, 5.6.1).
    if !d3 { let t0 = now_ms(); while now_ms() < t0 + 20 { core::hint::spin_loop(); } }
    crate::drivers::pci::read32(bus, dev, func, cap + 4) & 3 == if d3 { 3 } else { 0 }
}

fn now_ms() -> u64 { crate::arch::idt::TICKS.load(core::sync::atomic::Ordering::Relaxed) * 10 }

/// Boot: unclaimed devices to D3hot. Returns log lines.
pub fn suspend_unclaimed(devs: &mut [Dev]) -> Vec<String> {
    let mut out = Vec::new();
    let mut st = STATE.lock();
    for d in devs.iter_mut() {
        let unclaimed = is_unclaimed(d.driver);
        // Bridges, displays and host/ISA parts keep running: the firmware, the screen and the chipset need them.
        if !unclaimed || keep_on(d.class, d.subclass) { continue; }
        let Some(cap) = pm_cap(d) else {
            out.push(format!("[info] pm: {} (class {:02x}{:02x}) has no driver and no PCI power management; it stays on", d.slot(), d.class, d.subclass));
            continue
        };
        let c = d.read(0x04);
        d.write(0x04, (c & 0xFFFF) & !0x7);
        if set_state(d.bus, d.dev, d.func, cap, true) {
            let name = format!("{} (class {:02x}{:02x})", d.slot(), d.class, d.subclass);
            out.push(format!("[ ok ] pm: {} has no driver: put in D3hot (kernel fallback: no powerd decides)", name));
            st.suspended.retain(|x| x != &name);
            st.suspended.push(name);
            crate::devlife::set((d.bus, d.dev, d.func), aurora_drvpack::life::Life::Suspended, "device with no driver (D3hot)");
            if d.driver.is_empty() { d.driver = "none (D3hot)"; }
        } else {
            out.push(format!("[info] pm: {} (class {:02x}{:02x}) has no driver but did not enter D3hot (its power state is fixed)", d.slot(), d.class, d.subclass));
        }
    }
    out
}

/// Remembers the HD Audio controller, if it can be suspended.
pub fn track_hda(d: &Dev) -> String {
    match pm_cap(d) {
        Some(cap) => {
            let mut st = STATE.lock();
            st.hda_pm = Some((d.bus, d.dev, d.func, cap));
            st.hda_since = now_ms();
            format!("[ ok ] pm: HD Audio {} can be suspended when quiet (powerd decides how long; {} s by the kernel's fallback)", d.slot(), HDA_IDLE_MS / 1000)
        }
        None => format!("[info] pm: HD Audio {} has no PCI power management capability; it stays on", d.slot()),
    }
}

/// Called every pass of the desktop loop: `busy` while a stream runs or the Player is open.
pub fn hda_tick(busy: bool) -> Option<String> {
    if !enabled() { return None; }
    let mut st = STATE.lock();
    let (bus, dev, func, cap) = st.hda_pm?;
    let now = now_ms();
    if busy || st.hda_off { if busy { st.hda_since = now; } return None; }
    let idle = HDA_IDLE.load(core::sync::atomic::Ordering::Relaxed);
    if idle == u64::MAX || now < st.hda_since + idle { return None; }
    if !set_state(bus, dev, func, cap, true) { st.hda_since = now; return Some(String::from("[warn] pm: HD Audio did not enter D3hot")); }
    st.hda_off = true;
    st.hda_cycles += 1;
    Some(format!("[ ok ] pm: HD Audio {:02x}:{:02x}.{} suspended (D3hot) after {} s without sound", bus, dev, func, idle / 1000))
}

/// Before the sound card is used: back to D0 and set up again. Returns a log line when it was suspended.
pub fn hda_wake(h: &mut crate::usnd::Hda) -> Option<String> {
    let mut st = STATE.lock();
    st.hda_since = now_ms();
    if !st.hda_off { return None; }
    let (bus, dev, func, cap) = st.hda_pm?;
    st.hda_off = false;
    drop(st);
    let d0 = set_state(bus, dev, func, cap, false);
    // Memory space and bus mastering survive D3hot on most devices; set them again in case.
    let c = crate::drivers::pci::read32(bus, dev, func, 0x04);
    crate::drivers::pci::write32(bus, dev, func, 0x04, (c & 0xFFFF) | 0x6);
    let ok = d0 && h.resume();
    Some(format!("{} pm: HD Audio {:02x}:{:02x}.{} resumed (D0), controller and codec {}", if ok { "[ ok ]" } else { "[fail]" }, bus, dev, func, if ok { "set up again" } else { "did not come back" }))
}

/// Whether the sound card is suspended: it takes no commands then.
pub fn hda_asleep() -> bool { STATE.lock().hda_off }

pub fn report() -> Vec<String> {
    let st = STATE.lock();
    let mut v = Vec::new();
    v.push(String::from("  idle     hlt (C1) on every CPU with nothing to run; no deeper C-states (they need ACPI _CST)"));
    let idle = HDA_IDLE.load(core::sync::atomic::Ordering::Relaxed);
    let who = if powerd_decides() { "decided by powerd" } else { "the kernel's fallback rules" };
    v.push(format!("  devpm    device runtime power management: {}; {} decision(s) from powerd, {} refused", who, st.decisions, st.refused));
    match st.hda_pm {
        Some((b, d, f, _)) => v.push(format!("  audio    HD Audio {:02x}:{:02x}.{} {}, suspended {} time(s); {}",
            b, d, f, if st.hda_off { "in D3hot" } else { "in D0" }, st.hda_cycles, if idle == u64::MAX { String::from("never suspended") } else { format!("off after {} s without sound", idle / 1000) })),
        None => v.push(String::from("  audio    no runtime suspend (no controller with PCI power management)")),
    }
    if st.suspended.is_empty() { v.push(String::from("  devices  no unclaimed device could be put in D3hot")); }
    for s in &st.suspended { v.push(format!("  devices  {} in D3hot (no driver)", s)); }
    v
}
