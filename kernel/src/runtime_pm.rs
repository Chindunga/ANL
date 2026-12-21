//! Runtime power management of PCI devices (PCI Power Management, D0 and D3hot).
//!
//! Policy:
//! - a device no driver claimed (and that is not a bridge, display or host part) goes to D3hot at boot;
//! - the HD Audio controller goes to D3hot after `HDA_IDLE_MS` with no stream running, and comes back to D0
//!   (with the controller and codec set up again) when the Player opens a file.
//!
//! CPU idle: every CPU halts (`hlt`, C1) when it has nothing to run; deeper C-states need MWAIT hints from the
//! ACPI `_CST` objects, which take an AML interpreter.
use crate::drivers::pci::Dev;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use crate::klock::Mutex;

pub const HDA_IDLE_MS: u64 = 30_000;

/// powerd's runtime-PM switch (the `kernel-devices` provider). Off: idle devices are not suspended; a
/// suspended one comes back as before, the next time it is used.
static ENABLED: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(true);
pub fn set_enabled(on: bool) { ENABLED.store(on, core::sync::atomic::Ordering::Relaxed); }
pub fn enabled() -> bool { ENABLED.load(core::sync::atomic::Ordering::Relaxed) }

struct State { suspended: Vec<String>, hda_since: u64, hda_off: bool, hda_pm: Option<(u8, u8, u8, u8)>, hda_cycles: u32 }
static STATE: Mutex<State> = Mutex::new(State { suspended: Vec::new(), hda_since: 0, hda_off: false, hda_pm: None, hda_cycles: 0 });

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
        let unclaimed = d.driver.is_empty() || d.driver.ends_with("unused)");
        // Bridges, displays and host/ISA parts keep running: the firmware, the screen and the chipset need them.
        if !unclaimed || matches!(d.class, 0x03 | 0x06) || (d.class, d.subclass) == (0x0C, 0x05) { continue; }
        let Some(cap) = pm_cap(d) else {
            out.push(format!("[info] pm: {} (class {:02x}{:02x}) has no driver and no PCI power management; it stays on", d.slot(), d.class, d.subclass));
            continue
        };
        let c = d.read(0x04);
        d.write(0x04, (c & 0xFFFF) & !0x7);
        if set_state(d.bus, d.dev, d.func, cap, true) {
            let name = format!("{} (class {:02x}{:02x})", d.slot(), d.class, d.subclass);
            out.push(format!("[ ok ] pm: {} has no driver: put in D3hot", name));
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
            format!("[ ok ] pm: HD Audio {} is suspended after {} s without sound", d.slot(), HDA_IDLE_MS / 1000)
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
    if now < st.hda_since + HDA_IDLE_MS { return None; }
    if !set_state(bus, dev, func, cap, true) { st.hda_since = now; return Some(String::from("[warn] pm: HD Audio did not enter D3hot")); }
    st.hda_off = true;
    st.hda_cycles += 1;
    Some(format!("[ ok ] pm: HD Audio {:02x}:{:02x}.{} suspended (D3hot) after {} s without sound", bus, dev, func, HDA_IDLE_MS / 1000))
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

pub fn report() -> Vec<String> {
    let st = STATE.lock();
    let mut v = Vec::new();
    v.push(String::from("  idle     hlt (C1) on every CPU with nothing to run; no deeper C-states (they need ACPI _CST)"));
    match st.hda_pm {
        Some((b, d, f, _)) => v.push(format!("  audio    HD Audio {:02x}:{:02x}.{} {}, suspended {} time(s); off after {} s without sound",
            b, d, f, if st.hda_off { "in D3hot" } else { "in D0" }, st.hda_cycles, HDA_IDLE_MS / 1000)),
        None => v.push(String::from("  audio    no runtime suspend (no controller with PCI power management)")),
    }
    if st.suspended.is_empty() { v.push(String::from("  devices  no unclaimed device could be put in D3hot")); }
    for s in &st.suspended { v.push(format!("  devices  {} in D3hot (no driver)", s)); }
    v
}
