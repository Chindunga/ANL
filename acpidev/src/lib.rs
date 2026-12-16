//! ACPI power devices, read from the firmware's AML.
//!
//! The firmware describes batteries (`PNP0C0A`), AC adapters (`ACPI0003`), lids (`PNP0C0D`), fans
//! (`PNP0C0B`), power and sleep buttons (`PNP0C0C`, `PNP0C0E`) and thermal zones in its DSDT and SSDTs, as
//! AML: bytecode that has to be run to answer "how full is the battery" (`_BST`) or "how hot is it"
//! (`_TMP`). This crate loads the tables into the [`aml`] interpreter (rust-osdev), finds those devices and
//! evaluates their methods.
//!
//! It runs inside `acpid`, a ring-3 process that the kernel gives the tables and nothing else: no I/O
//! ports, no physical memory, no PCI configuration space. The interpreter's [`Handler`] therefore refuses
//! every hardware access (reads give 0, writes are dropped) and counts it. A reading whose methods touched
//! hardware is not trusted: on most laptops `_BST` reads the embedded controller, and those batteries show
//! as "needs the embedded controller" until acpid is given the EC ports. A method that keeps polling
//! hardware (a loop waiting for a status bit) ends the process once [`HARDWARE_LIMIT`] accesses are made,
//! and the kernel restarts it.
#![no_std]
extern crate alloc;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;
use aml::value::Args;
use aml::{AmlContext, AmlName, AmlValue, DebugVerbosity, Handler, LevelType};
use core::sync::atomic::{AtomicU32, Ordering};

/// Hardware accesses after which evaluation stops (a method waiting on hardware that will never answer).
pub const HARDWARE_LIMIT: u32 = 100_000;
/// Largest number of AML tables taken.
pub const MAX_TABLES: usize = 64;
/// Largest number of devices of all kinds reported.
pub const MAX_DEVICES: usize = 64;
/// ACPI's "unknown" for battery values.
const UNKNOWN: u64 = 0xFFFF_FFFF;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind { Battery, Adapter, Lid, Fan, PowerButton, SleepButton, Zone }

#[derive(Clone, Default, PartialEq, Eq, Debug)]
pub struct Battery {
    pub name: String,
    pub present: bool,
    /// True when capacities are in mWh and rates in mW; false for mAh and mA.
    pub watts: bool,
    pub design: Option<u32>,
    pub full: Option<u32>,
    pub remaining: Option<u32>,
    pub rate: Option<u32>,
    /// Present voltage in mV.
    pub voltage: Option<u32>,
    pub design_voltage: Option<u32>,
    /// `_BST` state bits: 1 discharging, 2 charging, 4 critical.
    pub state: u32,
}

impl Battery {
    /// Charge in percent of the last full charge (or of the design capacity).
    pub fn percent(&self) -> Option<u32> {
        let of = self.full.or(self.design).filter(|&f| f > 0)?;
        Some((self.remaining? as u64 * 100 / of as u64).min(100) as u32)
    }
    pub fn critical(&self) -> bool { self.state & 4 != 0 }
    /// Minutes until empty (discharging) or full (charging, `true`), from the present rate; None without a
    /// usable rate. Capped at 100 hours (a near-zero rate means "a long time", not a number).
    pub fn minutes_left(&self) -> Option<(u32, bool)> {
        let rate = self.energy(self.rate, self.voltage).filter(|&r| r > 0 && self.rate != Some(0xFFFF_FFFF))?;
        let left = self.energy(self.remaining, self.voltage)?;
        let (wh, full) = if self.state & 2 != 0 {
            (self.energy(self.full.or(self.design), self.voltage)?.saturating_sub(left), true)
        } else if self.state & 1 != 0 { (left, false) } else { return None };
        Some(((wh * 60 / rate).min(6000) as u32, full))
    }
    /// A value in mWh (or mW), converted from mAh with the voltage when needed.
    fn energy(&self, v: Option<u32>, volts: Option<u32>) -> Option<u64> {
        let v = v? as u64;
        if self.watts { Some(v) } else { Some(v * volts? as u64 / 1000) }
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Value<T> {
    Read(T),
    /// The methods touched hardware; the value is not trusted.
    NeedsHardware,
    /// The method is missing or failed.
    Failed,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Device<T> { pub name: String, pub value: Value<T> }

/// A thermal zone: temperatures in tenths of a kelvin.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Zone { pub temp: u32, pub passive: Option<u32>, pub critical: Option<u32> }

#[derive(Clone, Default, PartialEq, Eq, Debug)]
pub struct Readings {
    pub batteries: Vec<Device<Battery>>,
    /// AC adapters: true when on line power.
    pub adapters: Vec<Device<bool>>,
    /// Lids: true when open.
    pub lids: Vec<Device<bool>>,
    /// Fans: true when present (`_STA`).
    pub fans: Vec<Device<bool>>,
    pub zones: Vec<Device<Zone>>,
    pub power_buttons: u32,
    pub sleep_buttons: u32,
}

/// What the kernel should do about a change between two readings.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Action {
    /// Ask for sleep (the lid closed, or a battery reached its critical level while not charging).
    Sleep(String),
    /// Tell the user (the power source changed).
    Note(String),
    /// Take this many of every [`THROTTLE_STEPS`] ticks from applications (0: none); a thermal zone is above
    /// its passive cooling point, or back below it.
    Throttle(u32, String),
    /// A thermal zone reached its critical temperature: power off in order.
    Shutdown(String),
}

/// Thermal policy. Passive cooling takes CPU time from applications in steps of one tick in
/// `THROTTLE_STEPS`, from 1 at the passive point up to `THROTTLE_MAX` at the critical point (or
/// `DEFAULT_SPAN` above passive when the zone gives none). A zone comes off throttling only once it is
/// `HYSTERESIS` below its passive point, so the level does not flap at the line. The critical point means
/// power off. Active cooling (`_ACx` and fans) needs the fans' power resources switched, which takes hardware
/// access this daemon does not have: fans are reported, not driven.
pub const THROTTLE_STEPS: u32 = 8;
pub const THROTTLE_MAX: u32 = 6;
/// Tenths of a kelvin.
pub const HYSTERESIS: u32 = 30;
pub const DEFAULT_SPAN: u32 = 150;

#[derive(Clone, Default, PartialEq, Eq, Debug)]
pub struct Thermal { pub level: u32, pub critical: bool, pub why: String }

/// The thermal state after reading `now`, given the state before; and what to do about the change.
pub fn thermal(before: &Thermal, now: &Readings) -> (Thermal, Vec<Action>) {
    let mut next = Thermal::default();
    let mut worst: Option<(u32, String)> = None;
    for d in &now.zones {
        let Value::Read(z) = &d.value else { continue };
        if let Some(c) = z.critical.filter(|&c| c > 0 && z.temp >= c) {
            next.critical = true;
            next.why = format!("thermal {} {} C reached critical {} C", d.name, celsius(z.temp), celsius(c));
        }
        let Some(p) = z.passive.filter(|&p| p > 0) else { continue };
        let level = if z.temp >= p {
            let span = z.critical.filter(|&c| c > p).map_or(DEFAULT_SPAN, |c| c - p);
            (1 + (z.temp - p) as u64 * (THROTTLE_MAX - 1) as u64 / span as u64).min(THROTTLE_MAX as u64) as u32
        } else if before.level > 0 && z.temp + HYSTERESIS > p {
            1
        } else {
            0
        };
        if level > 0 && worst.as_ref().map_or(true, |w| level > w.0) {
            worst = Some((level, format!("thermal {} {} C, passive {} C", d.name, celsius(z.temp), celsius(p))));
        }
    }
    let mut out = Vec::new();
    if let Some((l, why)) = worst { next.level = l; if next.why.is_empty() { next.why = why; } }
    if next.critical && !before.critical { out.push(Action::Shutdown(next.why.clone())); }
    if next.level != before.level {
        let why = if next.level == 0 { String::from("every thermal zone is below its passive point") } else { next.why.clone() };
        out.push(Action::Throttle(next.level, why));
    }
    (next, out)
}

/// One line for `power status`: the thermal policy's state.
pub fn thermal_line(t: &Thermal, zones: usize) -> String {
    if zones == 0 { return String::from("policy no thermal zones; nothing to throttle"); }
    match (t.critical, t.level) {
        (true, _) => format!("policy critical: {}; powering off", t.why),
        (false, 0) => format!("policy thermal normal, applications not throttled; fans reported, not driven (no hardware access)"),
        (false, l) => format!("policy thermal throttle {} of {} for applications ({}); fans reported, not driven", l, THROTTLE_STEPS, t.why),
    }
}

struct NoHardware { touched: Arc<AtomicU32> }

impl NoHardware {
    fn touch(&self) {
        if self.touched.fetch_add(1, Ordering::Relaxed) + 1 >= HARDWARE_LIMIT {
            panic!("acpidev: AML kept polling hardware ({} accesses); stopping", HARDWARE_LIMIT);
        }
    }
}

impl Handler for NoHardware {
    fn read_u8(&self, _: usize) -> u8 { self.touch(); 0 }
    fn read_u16(&self, _: usize) -> u16 { self.touch(); 0 }
    fn read_u32(&self, _: usize) -> u32 { self.touch(); 0 }
    fn read_u64(&self, _: usize) -> u64 { self.touch(); 0 }
    fn write_u8(&mut self, _: usize, _: u8) { self.touch() }
    fn write_u16(&mut self, _: usize, _: u16) { self.touch() }
    fn write_u32(&mut self, _: usize, _: u32) { self.touch() }
    fn write_u64(&mut self, _: usize, _: u64) { self.touch() }
    fn read_io_u8(&self, _: u16) -> u8 { self.touch(); 0 }
    fn read_io_u16(&self, _: u16) -> u16 { self.touch(); 0 }
    fn read_io_u32(&self, _: u16) -> u32 { self.touch(); 0 }
    fn write_io_u8(&self, _: u16, _: u8) { self.touch() }
    fn write_io_u16(&self, _: u16, _: u16) { self.touch() }
    fn write_io_u32(&self, _: u16, _: u32) { self.touch() }
    fn read_pci_u8(&self, _: u16, _: u8, _: u8, _: u8, _: u16) -> u8 { self.touch(); 0 }
    fn read_pci_u16(&self, _: u16, _: u8, _: u8, _: u8, _: u16) -> u16 { self.touch(); 0 }
    fn read_pci_u32(&self, _: u16, _: u8, _: u8, _: u8, _: u16) -> u32 { self.touch(); 0 }
    fn write_pci_u8(&self, _: u16, _: u8, _: u8, _: u8, _: u16, _: u8) { self.touch() }
    fn write_pci_u16(&self, _: u16, _: u8, _: u8, _: u8, _: u16, _: u16) { self.touch() }
    fn write_pci_u32(&self, _: u16, _: u8, _: u8, _: u8, _: u16, _: u32) { self.touch() }
    fn handle_fatal_error(&self, _: u8, _: u32, _: u64) {}
}

/// The compressed EISA id of `PNP0C0A` and the like, as AML stores it.
pub fn eisa(id: &str) -> u64 {
    let b = id.as_bytes();
    if b.len() != 7 { return 0; }
    let c = |i: usize| (b[i].wrapping_sub(0x40) & 0x1F) as u32;
    let hex = u32::from_str_radix(&id[3..], 16).unwrap_or(0);
    (((c(0) << 26) | (c(1) << 21) | (c(2) << 16) | hex).swap_bytes()) as u64
}

fn kind_of_hid(v: &AmlValue) -> Option<Kind> {
    let id: String = match v {
        AmlValue::Integer(n) => {
            [("PNP0C0A", Kind::Battery), ("PNP0C0D", Kind::Lid), ("PNP0C0B", Kind::Fan), ("PNP0C0C", Kind::PowerButton), ("PNP0C0E", Kind::SleepButton)]
                .iter().find(|(s, _)| eisa(s) == *n).map(|(s, _)| s.to_string())?
        }
        AmlValue::String(s) => s.clone(),
        _ => return None,
    };
    match id.as_str() {
        "PNP0C0A" => Some(Kind::Battery),
        "ACPI0003" => Some(Kind::Adapter),
        "PNP0C0D" => Some(Kind::Lid),
        "PNP0C0B" => Some(Kind::Fan),
        "PNP0C0C" => Some(Kind::PowerButton),
        "PNP0C0E" => Some(Kind::SleepButton),
        _ => None,
    }
}

/// The last name segment of a path, without its padding (`\_SB_.BAT0` → `BAT0`).
fn short(path: &AmlName) -> String {
    let s = path.as_string();
    let last = s.rsplit('.').next().unwrap_or(&s).trim_start_matches('\\');
    let t = last.trim_end_matches('_');
    if t.is_empty() { last.to_string() } else { t.to_string() }
}

/// Checks an AML table's header (signature, length, checksum) and returns its body.
pub fn body(table: &[u8]) -> Result<&[u8], String> {
    if table.len() < 36 { return Err(String::from("shorter than a table header")); }
    let sig = &table[..4];
    if sig != b"DSDT" && sig != b"SSDT" { return Err(format!("not an AML table ({})", String::from_utf8_lossy(sig))); }
    let len = u32::from_le_bytes([table[4], table[5], table[6], table[7]]) as usize;
    if len != table.len() { return Err(format!("length {} but {} bytes given", len, table.len())); }
    if table.iter().fold(0u8, |a, &b| a.wrapping_add(b)) != 0 { return Err(String::from("bad checksum")); }
    Ok(&table[36..])
}

/// The firmware's AML, loaded and searched for power devices.
pub struct Acpi {
    ctx: AmlContext,
    touched: Arc<AtomicU32>,
    devices: Vec<(AmlName, Kind)>,
    /// Tables refused or that failed to load, with the reason.
    pub problems: Vec<String>,
    pub loaded: usize,
}

impl Acpi {
    /// Loads the DSDT and SSDTs (whole tables, headers included) and finds the power devices.
    pub fn load(tables: &[&[u8]]) -> Acpi {
        let touched = Arc::new(AtomicU32::new(0));
        let mut ctx = AmlContext::new(Box::new(NoHardware { touched: touched.clone() }), DebugVerbosity::None);
        let mut problems = Vec::new();
        let mut loaded = 0;
        for (i, t) in tables.iter().take(MAX_TABLES).enumerate() {
            match body(t) {
                Ok(b) => match ctx.parse_table(b) {
                    Ok(()) => loaded += 1,
                    Err(e) => problems.push(format!("table {}: {:?}", i, e)),
                },
                Err(e) => problems.push(format!("table {}: {}", i, e)),
            }
        }
        let mut found: Vec<(AmlName, Option<AmlName>, bool)> = Vec::new();
        let hid = AmlName::from_str("_HID").ok();
        let _ = ctx.namespace.clone().traverse(|path, level| {
            match level.typ {
                LevelType::Device => {
                    if found.len() < MAX_DEVICES * 2 {
                        let h = hid.as_ref().and_then(|h| h.resolve(path).ok());
                        found.push((path.clone(), h, false));
                    }
                    Ok(true)
                }
                LevelType::ThermalZone => { if found.len() < MAX_DEVICES * 2 { found.push((path.clone(), None, true)); } Ok(false) }
                _ => Ok(true),
            }
        });
        let mut devices = Vec::new();
        for (path, h, zone) in found {
            if devices.len() >= MAX_DEVICES { break; }
            if zone { devices.push((path, Kind::Zone)); continue; }
            let Some(h) = h else { continue };
            if ctx.namespace.get_by_path(&h).is_err() { continue; }
            if let Some(k) = ctx.invoke_method(&h, Args::EMPTY).ok().as_ref().and_then(kind_of_hid) { devices.push((path, k)); }
        }
        Acpi { ctx, touched, devices, problems, loaded }
    }

    pub fn devices(&self) -> &[(AmlName, Kind)] { &self.devices }

    fn call(&mut self, dev: &AmlName, method: &str) -> Option<AmlValue> {
        let p = AmlName::from_str(method).ok()?.resolve(dev).ok()?;
        self.ctx.namespace.get_by_path(&p).ok()?;
        self.ctx.invoke_method(&p, Args::EMPTY).ok()
    }

    fn int(&mut self, dev: &AmlName, method: &str) -> Option<u64> {
        let v = self.call(dev, method)?;
        v.as_integer(&self.ctx).ok()
    }

    fn ints(&mut self, dev: &AmlName, method: &str) -> Option<Vec<Option<u64>>> {
        match self.call(dev, method)? {
            AmlValue::Package(items) => Some(items.iter().map(|v| match v { AmlValue::Integer(n) => Some(*n), _ => None }).collect()),
            _ => None,
        }
    }

    /// `_STA`: present unless the device says otherwise.
    fn present(&mut self, dev: &AmlName) -> bool { self.int(dev, "_STA").map_or(true, |s| s & 1 != 0) }

    fn read<T>(&mut self, dev: &AmlName, f: impl FnOnce(&mut Self, &AmlName) -> Option<T>) -> Value<T> {
        let before = self.touched.load(Ordering::Relaxed);
        let v = f(self, dev);
        if self.touched.load(Ordering::Relaxed) != before { return Value::NeedsHardware; }
        v.map_or(Value::Failed, Value::Read)
    }

    /// Evaluates every power device found.
    pub fn readings(&mut self) -> Readings {
        let mut r = Readings::default();
        for (path, kind) in self.devices.clone() {
            let name = short(&path);
            match kind {
                Kind::Battery => {
                    let value = self.read(&path, |a, p| {
                        let mut b = Battery { present: a.present(p), ..Default::default() };
                        if !b.present { return Some(b); }
                        let known = |v: Option<&Option<u64>>| v.copied().flatten().filter(|&n| n != UNKNOWN && n <= u32::MAX as u64).map(|n| n as u32);
                        // _BIX has a revision first; _BIF does not.
                        if let Some(i) = a.ints(p, "_BIX") {
                            b.watts = known(i.get(1)) == Some(0);
                            (b.design, b.full, b.design_voltage) = (known(i.get(2)), known(i.get(3)), known(i.get(5)));
                        } else {
                            let i = a.ints(p, "_BIF")?;
                            b.watts = known(i.first()) == Some(0);
                            (b.design, b.full, b.design_voltage) = (known(i.get(1)), known(i.get(2)), known(i.get(4)));
                        }
                        let s = a.ints(p, "_BST")?;
                        b.state = known(s.first()).unwrap_or(0);
                        (b.rate, b.remaining, b.voltage) = (known(s.get(1)), known(s.get(2)), known(s.get(3)));
                        Some(b)
                    });
                    r.batteries.push(Device { name, value });
                }
                Kind::Adapter => { let value = self.read(&path, |a, p| a.int(p, "_PSR").map(|v| v != 0)); r.adapters.push(Device { name, value }); }
                Kind::Lid => { let value = self.read(&path, |a, p| a.int(p, "_LID").map(|v| v != 0)); r.lids.push(Device { name, value }); }
                Kind::Fan => { let value = self.read(&path, |a, p| Some(a.present(p))); r.fans.push(Device { name, value }); }
                Kind::PowerButton => r.power_buttons += 1,
                Kind::SleepButton => r.sleep_buttons += 1,
                Kind::Zone => {
                    let value = self.read(&path, |a, p| {
                        let temp = a.int(p, "_TMP").filter(|&t| t > 0 && t < 10_000)? as u32;
                        let ok = |t: Option<u64>| t.filter(|&t| t > 0 && t < 10_000).map(|t| t as u32);
                        Some(Zone { temp, passive: ok(a.int(p, "_PSV")), critical: ok(a.int(p, "_CRT")) })
                    });
                    r.zones.push(Device { name, value });
                }
            }
        }
        r
    }
}

/// Tenths of a kelvin as degrees Celsius with one decimal.
pub fn celsius(dk: u32) -> String {
    let c = dk as i64 - 2732;
    format!("{}{}.{}", if c < 0 { "-" } else { "" }, c.abs() / 10, c.abs() % 10)
}

fn kilo(v: u64) -> String { format!("{}.{}", v / 1000, (v % 1000) / 100) }

fn why<T>(v: &Value<T>) -> Option<&'static str> {
    match v { Value::Read(_) => None, Value::NeedsHardware => Some("needs the embedded controller (not read)"), Value::Failed => Some("could not be read") }
}

/// One line per device and a summary line, for `power status` (no serial numbers or model names).
pub fn lines(r: &Readings) -> Vec<String> {
    let mut out = Vec::new();
    for d in &r.batteries {
        out.push(match &d.value {
            Value::Read(b) if !b.present => format!("battery {} not present", d.name),
            Value::Read(b) => {
                let pct = b.percent().map_or(String::from("?%"), |p| format!("{}%", p));
                let st = if b.critical() { "critical" } else if b.state & 2 != 0 { "charging" } else if b.state & 1 != 0 { "discharging" } else { "idle" };
                let unit = if b.watts { "mWh" } else { "mAh" };
                let rate = b.energy(b.rate, b.voltage).map_or(String::new(), |mw| format!(", {} W", kilo(mw)));
                let cap = match (b.remaining, b.full) { (Some(x), Some(f)) => format!(", {}/{} {}", x, f, unit), _ => String::new() };
                let design = b.design.map_or(String::new(), |d| format!(" (design {})", d));
                let volts = b.voltage.map_or(String::new(), |v| format!(", {} V", kilo(v as u64)));
                let eta = b.minutes_left().map_or(String::new(), |(m, full)| format!(", about {} h {} min {}", m / 60, m % 60, if full { "to full" } else { "left" }));
                format!("battery {} {} {}{}{}{}{}{}", d.name, pct, st, rate, cap, design, volts, eta)
            }
            v => format!("battery {} {}", d.name, why(v).unwrap_or("")),
        });
    }
    for d in &r.adapters {
        out.push(match &d.value { Value::Read(on) => format!("ac {} {}", d.name, if *on { "online" } else { "offline" }), v => format!("ac {} {}", d.name, why(v).unwrap_or("")) });
    }
    for d in &r.lids {
        out.push(match &d.value { Value::Read(open) => format!("lid {} {}", d.name, if *open { "open" } else { "closed" }), v => format!("lid {} {}", d.name, why(v).unwrap_or("")) });
    }
    for d in &r.fans {
        out.push(match &d.value { Value::Read(p) => format!("fan {} {}", d.name, if *p { "present" } else { "not present" }), v => format!("fan {} {}", d.name, why(v).unwrap_or("")) });
    }
    for d in &r.zones {
        out.push(match &d.value {
            Value::Read(z) => {
                let mut extra = Vec::new();
                if let Some(p) = z.passive { extra.push(format!("passive {} C", celsius(p))); }
                if let Some(c) = z.critical { extra.push(format!("critical {} C", celsius(c))); }
                format!("thermal {} {} C{}", d.name, celsius(z.temp), if extra.is_empty() { String::new() } else { format!(" ({})", extra.join(", ")) })
            }
            v => format!("thermal {} {}", d.name, why(v).unwrap_or("")),
        });
    }
    let n = |c: usize, one: &str, many: &str| format!("{} {}", c, if c == 1 { one } else { many });
    out.push(format!("summary {}, {}, {}, {}, {}, {}",
        n(r.batteries.len(), "battery", "batteries"), n(r.adapters.len(), "AC adapter", "AC adapters"), n(r.lids.len(), "lid", "lids"),
        n(r.fans.len(), "fan", "fans"), n(r.zones.len(), "thermal zone", "thermal zones"),
        n((r.power_buttons + r.sleep_buttons) as usize, "button", "buttons")));
    out
}

fn on_line(r: &Readings) -> Option<bool> {
    let read: Vec<bool> = r.adapters.iter().filter_map(|d| if let Value::Read(v) = d.value { Some(v) } else { None }).collect();
    if read.is_empty() { None } else { Some(read.iter().any(|&v| v)) }
}

/// What changed between two readings that the system should act on. The first reading (`prev` None) only
/// acts on a battery that is already critical.
pub fn actions(prev: Option<&Readings>, now: &Readings) -> Vec<Action> {
    let mut out = Vec::new();
    let charging = on_line(now) == Some(true);
    for d in &now.batteries {
        let Value::Read(b) = &d.value else { continue };
        let was = prev.and_then(|p| p.batteries.iter().find(|x| x.name == d.name)).map_or(false, |x| matches!(&x.value, Value::Read(o) if o.critical()));
        if b.present && b.critical() && !was && !charging && b.state & 2 == 0 { out.push(Action::Sleep(format!("battery {} critical", d.name))); }
    }
    if let Some(p) = prev {
        for d in &now.lids {
            let Value::Read(open) = d.value else { continue };
            let was = p.lids.iter().find(|x| x.name == d.name).and_then(|x| if let Value::Read(v) = x.value { Some(v) } else { None });
            if was == Some(true) && !open { out.push(Action::Sleep(format!("lid {} closed", d.name))); }
        }
        if let (Some(a), Some(b)) = (on_line(p), on_line(now)) {
            if a != b { out.push(Action::Note(String::from(if b { "on AC power" } else { "on battery power" }))); }
        }
    }
    out
}

#[cfg(test)]
mod tests;
