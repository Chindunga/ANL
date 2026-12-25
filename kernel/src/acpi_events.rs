//! ACPI events: the fixed power and sleep buttons, and general-purpose events (GPEs).
//!
//! The kernel puts the chipset in ACPI mode (the SMI command, if the firmware left it in legacy mode), enables
//! the power and sleep button events in PM1, and reads the PM1 and GPE0 status registers on every pass of the
//! desktop loop. It does not take the SCI as an interrupt: the kernel programs no I/O APIC, so events are
//! polled, which bounds their latency by one pass of the loop (tens of milliseconds).
//!
//! The methods the firmware has for GPEs run in `acpid` (`acpisvc`). A GPE that fires is disabled here, so one that
//! lasts cannot fire for ever, and enabled again once its method has run ([`enable`]). One without a method stays
//! disabled.
use crate::drivers::acpi::Acpi;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use crate::klock::Mutex;
use crate::arch::cpu::{in16, in8, out16, out8};

const PWRBTN: u16 = 1 << 8;
const SLPBTN: u16 = 1 << 9;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Event { PowerButton, SleepButton, Gpe(u16) }

struct Regs { sts: u16, gpe: u16, gpe_half: u16, buttons: u16 }

static REGS: Mutex<Option<Regs>> = Mutex::new(None);
static SEEN: Mutex<Vec<String>> = Mutex::new(Vec::new());


/// Switches to ACPI mode and enables the fixed button events. Returns the boot log line.
pub fn init(a: &Acpi) -> String {
    if a.pm1a_evt == 0 || a.pm1a_cnt == 0 || a.pm1_evt_len < 4 { return String::from("[info] acpi: no PM1 event block; power button not available"); }
    let mut mode = "already in ACPI mode";
    if in16(a.pm1a_cnt) & 1 == 0 {
        if a.smi_cmd == 0 || a.acpi_enable == 0 || a.smi_cmd > 0xFFFF { return String::from("[warn] acpi: the chipset is in legacy mode and the FADT gives no way out; no ACPI events"); }
        out8(a.smi_cmd as u16, a.acpi_enable);
        // Port reads take about a microsecond each: this waits up to a few seconds without needing the timer.
        let mut tries = 0u32;
        while in16(a.pm1a_cnt) & 1 == 0 {
            tries += 1;
            if tries > 3_000_000 { return String::from("[warn] acpi: SCI_EN did not come on after the ACPI enable command; no ACPI events"); }
            core::hint::spin_loop();
        }
        mode = "switched to ACPI mode";
    }
    let (sts, en) = (a.pm1a_evt, a.pm1a_evt + a.pm1_evt_len as u16 / 2);
    // A button that is a control-method device (FADT flags 4 and 5) signals through a GPE instead.
    let mut buttons = 0;
    if a.fadt_flags & (1 << 4) == 0 { buttons |= PWRBTN; }
    if a.fadt_flags & (1 << 5) == 0 { buttons |= SLPBTN; }
    out16(sts, buttons);
    out16(en, in16(en) | buttons);
    let (gpe, gpe_half) = if a.gpe0_blk != 0 && a.gpe0_len >= 2 { (a.gpe0_blk, a.gpe0_len as u16 / 2) } else { (0, 0) };
    let enabled_gpes: u32 = (0..gpe_half).map(|i| in8(gpe + gpe_half + i).count_ones()).sum();
    *REGS.lock() = Some(Regs { sts, gpe, gpe_half, buttons });
    format!("[ ok ] acpi: events on (SCI {} polled, {}): {}{}; GPE0 {} ({} enabled by the firmware)",
        a.sci_int, mode,
        if buttons & PWRBTN != 0 { "power button" } else { "power button is a control-method device (through acpid)" },
        if buttons & SLPBTN != 0 { ", sleep button" } else { "" },
        if gpe != 0 { format!("{} bits at {:#x}", gpe_half * 8, gpe) } else { String::from("absent") }, enabled_gpes)
}

/// Reads and clears pending events.
pub fn poll() -> Vec<Event> {
    let mut out = Vec::new();
    let g = REGS.lock();
    let Some(r) = g.as_ref() else { return out };
    let st = in16(r.sts) & r.buttons;
    if st != 0 {
        out16(r.sts, st);
        if st & PWRBTN != 0 { out.push(Event::PowerButton); }
        if st & SLPBTN != 0 { out.push(Event::SleepButton); }
    }
    for i in 0..r.gpe_half {
        let en = in8(r.gpe + r.gpe_half + i);
        let hit = in8(r.gpe + i) & en;
        if hit == 0 { continue; }
        // Disabled until its method has run.
        out8(r.gpe + r.gpe_half + i, en & !hit);
        out8(r.gpe + i, hit);
        for b in 0..8 { if hit & (1 << b) != 0 { out.push(Event::Gpe(i * 8 + b)); } }
    }
    out
}

/// Enables GPE `n`. What it has to tell since it was disabled is still there, and comes with the next [`poll`].
/// False when there is no such GPE.
pub fn enable(n: u8) -> bool {
    let g = REGS.lock();
    let Some(r) = g.as_ref().filter(|r| (n as u16) < r.gpe_half * 8) else { return false };
    let port = r.gpe + r.gpe_half + n as u16 / 8;
    out8(port, in8(port) | 1 << (n % 8));
    true
}

/// Thermal zones, batteries and the like the firmware declares, for the boot log and `power`.
pub fn describe(a: &Acpi) -> String {
    let d = &a.devices;
    let part = |n: u32, one: &str, many: &str| match n { 0 => format!("no {}", many), 1 => format!("1 {}", one), n => format!("{} {}", n, many) };
    format!("{}, {}, {}, {}, {}, {} declared in the DSDT/SSDTs",
        part(d.thermal_zones, "thermal zone", "thermal zones"), part(d.batteries, "battery", "batteries"),
        part(d.ac_adapters, "AC adapter", "AC adapters"), part(d.lids, "lid", "lids"), part(d.fans, "fan", "fans"),
        part(d.power_buttons, "power button device", "power button devices"))
}

/// Remembers a line about an event for `power`.
pub fn note(l: String) { let mut s = SEEN.lock(); if s.len() >= 8 { s.remove(0); } s.push(l); }
pub fn recent() -> Vec<String> { SEEN.lock().clone() }
