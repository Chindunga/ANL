//! ACPI power devices, read from the firmware's AML.
//!
//! The firmware describes batteries (`PNP0C0A`), AC adapters (`ACPI0003`), lids (`PNP0C0D`), fans
//! (`PNP0C0B`), power and sleep buttons (`PNP0C0C`, `PNP0C0E`) and thermal zones in its DSDT and SSDTs, as
//! AML: bytecode that has to be run to answer "how full is the battery" (`_BST`) or "how hot is it"
//! (`_TMP`). This crate loads the tables into its interpreter ([`aml`]), finds those devices and evaluates
//! their methods.
//!
//! It runs inside `acpid`, a ring-3 process without physical memory, PCI configuration space or I/O ports, the
//! embedded controller's two excepted ([`ec`]), and the kernel lets it only read that one. Every other hardware
//! access is refused, which ends the evaluation that made it: that device shows as "needs hardware acpid may not
//! use", the others still read.
//!
//! The firmware tells of changes with general-purpose events. The kernel sees them; [`Acpi::event`] runs the
//! firmware's method for one, and that calls `Notify` for the lid or battery that changed.
#![no_std]
extern crate alloc;

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use aml::{Aml, Hardware, Id, Name};
use ec::{Ec, Ports};

pub mod aml;
pub mod ec;

#[path = "../../abi/poweripc.rs"]
#[allow(dead_code)]
pub mod wire;

/// Work (`Aml::refill`) for loading the tables, and for reading every device once. A table of 500 KB takes some
/// 300,000; the limit keeps what tables can allocate within acpid's heap.
const LOAD_WORK: u64 = 5_000_000;
const READ_WORK: u64 = 2_000_000;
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
    /// Buttons pressed since the last readings: `BUTTON_POWER`, `BUTTON_SLEEP`. Each at most once.
    pub pressed: Vec<u8>,
}

/// The address space of the embedded controller's registers.
const EC_SPACE: u8 = 3;
/// Most events taken from the embedded controller at once.
const EC_EVENTS: u32 = 16;

/// What the firmware's code may reach: the embedded controller's registers, to read, once there is one.
struct Reach<P> { ec: Option<Ec<P>> }
impl<P: Ports> Hardware for Reach<P> {
    fn read(&mut self, space: u8, address: u64, bits: u32) -> Option<u64> {
        let ec = self.ec.as_mut().filter(|_| space == EC_SPACE)?;
        (0..bits as u64 / 8).try_fold(0, |v, i| Some(v | (ec.read(u8::try_from(address.checked_add(i)?).ok()?)? as u64) << (i * 8)))
    }
    fn write(&mut self, _: u8, _: u64, _: u32, _: u64) -> Option<()> { None }
}

/// For an `Acpi` without an embedded controller.
pub struct NoPorts;
impl Ports for NoPorts {
    fn status(&mut self) -> u8 { 0xFF }
    fn command(&mut self, _: u8) {}
    fn data(&mut self) -> u8 { 0xFF }
    fn send(&mut self, _: u8) {}
    fn pause(&mut self, _: u32) {}
}

/// The embedded controller as the firmware describes it: its ports, and the event it raises.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Controller { pub data: u16, pub command: u16, pub gpe: Option<u8> }

/// The I/O ports of a resource list (`_CRS`): the first port of each I/O descriptor.
fn ports(crs: &[u8]) -> Vec<u16> {
    let mut out = Vec::new();
    let mut at = 0;
    while let Some(&tag) = crs.get(at) {
        let len = if tag & 0x80 != 0 {
            let Some(l) = crs.get(at + 1..at + 3) else { break };
            3 + u16::from_le_bytes([l[0], l[1]]) as usize
        } else { 1 + (tag & 7) as usize };
        let Some(d) = crs.get(at..at + len) else { break };
        match d { [0x47, _, lo, hi, _, _, _, _] | [0x4B, lo, hi, _] => out.push(u16::from_le_bytes([*lo, *hi])), [0x78 | 0x79, ..] => break, _ => {} }
        at += len;
    }
    out
}

/// The compressed EISA id of `PNP0C0A` and the like, as AML stores it.
pub fn eisa(id: &str) -> u64 {
    let b = id.as_bytes();
    if b.len() != 7 { return 0; }
    let c = |i: usize| (b[i].wrapping_sub(0x40) & 0x1F) as u32;
    let hex = u32::from_str_radix(&id[3..], 16).unwrap_or(0);
    (((c(0) << 26) | (c(1) << 21) | (c(2) << 16) | hex).swap_bytes()) as u64
}

fn kind_of_hid(v: &aml::Value) -> Option<Kind> {
    let id: String = match v {
        aml::Value::Int(n) => {
            [("PNP0C0A", Kind::Battery), ("PNP0C0D", Kind::Lid), ("PNP0C0B", Kind::Fan), ("PNP0C0C", Kind::PowerButton), ("PNP0C0E", Kind::SleepButton)]
                .iter().find(|(s, _)| eisa(s) == *n).map(|(s, _)| s.to_string())?
        }
        v => v.as_str()?,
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

/// `_L17`, `_E17`, `_Q17`.
fn seg(kind: u8, n: u8) -> aml::Seg { let hex = b"0123456789ABCDEF"; [b'_', kind, hex[n as usize >> 4], hex[n as usize & 15]] }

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
pub struct Acpi<P: Ports = NoPorts> {
    aml: Aml<Reach<P>>,
    devices: Vec<(Id, Kind)>,
    /// Tables refused, and what could not be read of the others, with the reason.
    pub problems: Vec<String>,
    /// Tables read to their end.
    pub loaded: usize,
    controller: Option<(Id, Controller)>,
    pressed: Vec<u8>,
}

impl<P: Ports> Acpi<P> {
    /// Loads the DSDT and SSDTs (whole tables, headers included) and finds the power devices.
    pub fn load(tables: &[&[u8]]) -> Acpi<P> {
        let mut aml = Aml::new(Reach { ec: None });
        let mut problems = Vec::new();
        let mut loaded = 0;
        aml.refill(LOAD_WORK);
        for (i, t) in tables.iter().take(MAX_TABLES).enumerate() {
            match body(t) {
                Ok(b) => {
                    if aml.load(t[8], i == 0, b).is_ok() { loaded += 1; }
                    problems.extend(aml.notes.drain(..).map(|n| format!("table {}: {}", i, n)));
                }
                Err(e) => problems.push(format!("table {}: {}", i, e)),
            }
        }
        aml.refill(READ_WORK);
        // What the firmware wants done first; as a rule it notes which system runs. As far as it goes without hardware.
        for n in ["\\_INI", "\\_SB._INI"] { if let Some(id) = aml.find(aml::ROOT, &Name::new(n)) { let _ = aml.eval(id, &[]); } }
        let mut devices = Vec::new();
        let mut controller = None;
        let mut todo = Vec::from([aml::ROOT]);
        while let Some(id) = todo.pop() {
            if devices.len() >= MAX_DEVICES { break; }
            match aml.kind(id) {
                aml::Kind::Zone => { devices.push((id, Kind::Zone)); continue; }
                aml::Kind::Device => {
                    let hid = aml.child(id, b"_HID").and_then(|h| aml.eval(h, &[]).ok());
                    if let Some(k) = hid.as_ref().and_then(kind_of_hid) { devices.push((id, k)); }
                    let ec = |v: aml::Value| v.as_int() == Some(eisa("PNP0C09")) || v.as_str().as_deref() == Some("PNP0C09");
                    if controller.is_none() && hid.is_some_and(ec) { controller = Self::describe(&mut aml, id).map(|c| (id, c)); }
                }
                aml::Kind::Scope => {}
                aml::Kind::Other => continue,
            }
            todo.extend(aml.children(id).into_iter().rev());
        }
        Acpi { aml, devices, problems, loaded, controller, pressed: Vec::new() }
    }

    /// The ports and event of the embedded controller `id`. One that shares its registers with the firmware's own
    /// code under the global lock is left alone: acpid cannot take that lock.
    fn describe(aml: &mut Aml<Reach<P>>, id: Id) -> Option<Controller> {
        let mut int = |seg| aml.child(id, seg).and_then(|m| aml.eval(m, &[]).ok()).and_then(|v| v.as_int());
        if int(b"_GLK").is_some_and(|v| v != 0) || int(b"_STA").is_some_and(|v| v & 1 == 0) { return None; }
        let gpe = int(b"_GPE").and_then(|n| u8::try_from(n).ok());
        let crs = aml.eval(aml.child(id, b"_CRS")?, &[]).ok()?;
        let [data, command, ..] = ports(&crs.as_bytes()?)[..] else { return None };
        Some(Controller { data, command, gpe })
    }

    /// The embedded controller the firmware describes, if there is one.
    pub fn controller(&self) -> Option<Controller> { self.controller.map(|(_, c)| c) }

    /// Lets the firmware's code read the embedded controller through `ports`, and tells it so (`_REG`).
    pub fn connect(&mut self, ports: P) {
        self.aml.hardware().ec = Some(Ec::new(ports));
        self.aml.refill(READ_WORK);
        let mut at = self.aml.with_region(EC_SPACE);
        at.extend(self.controller.map(|(id, _)| id).filter(|id| !at.contains(id)));
        for id in at {
            if let Some(reg) = self.aml.child(id, b"_REG") { let _ = self.aml.eval(reg, &[aml::Value::Int(EC_SPACE as u64), aml::Value::Int(1)]); }
        }
    }

    /// The method for general-purpose event `n`: `_Lxx` (it lasts until dealt with) or `_Exx` (it is a moment).
    fn handler(&self, n: u8) -> Option<Id> {
        let gpe = self.aml.find(aml::ROOT, &Name::new("\\_GPE"))?;
        [b'L', b'E'].iter().find_map(|&k| self.aml.child(gpe, &seg(k, n)))
    }

    /// The general-purpose events to listen for: those with a method, and the embedded controller's. Those that are
    /// there to wake the machine (`_PRW`) are left out.
    pub fn events(&mut self) -> Vec<u8> {
        self.aml.refill(READ_WORK);
        let mut wake = Vec::new();
        let mut todo = Vec::from([aml::ROOT]);
        while let Some(id) = todo.pop() {
            if let Some(p) = self.aml.child(id, b"_PRW") {
                if let Some(n) = self.aml.eval(p, &[]).ok().and_then(|v| v.items()).and_then(|v| v.first()?.as_int()) { wake.push(n); }
            }
            todo.extend(self.aml.children(id));
        }
        let own = self.controller().filter(|_| self.aml.hardware().ec.is_some()).and_then(|c| c.gpe);
        (0..=255u8).filter(|&n| own == Some(n) || (self.handler(n).is_some() && !wake.contains(&(n as u64)))).collect()
    }

    /// Runs what the firmware has for general-purpose event `n`. False when that is nothing, or needs hardware that
    /// is refused: the event would come back at once.
    pub fn event(&mut self, n: u8) -> bool {
        self.aml.refill(READ_WORK);
        let id = match self.controller {
            Some((id, c)) if c.gpe == Some(n) && self.aml.hardware().ec.is_some() => id,
            _ => return self.handler(n).is_some_and(|m| self.aml.eval(m, &[]).is_ok()),
        };
        for _ in 0..EC_EVENTS {
            let ec = self.aml.hardware().ec.as_mut().unwrap();
            ec.round();
            let Some(q) = ec.event() else { return ec.fine() };
            // An event without a method, or whose method wants more than it may, is over all the same.
            if let Some(m) = self.aml.child(id, &seg(b'Q', q)) { let _ = self.aml.eval(m, &[]); }
        }
        true
    }

    /// The devices `Notify` named since the last call, with what it said of them: `LID0 0x80`. A button it names as
    /// pressed is in the next readings.
    pub fn told(&mut self) -> Vec<String> {
        let told = core::mem::take(&mut self.aml.notified);
        for &(id, what) in &told {
            // 0x80: pressed. 0x02 is that it woke the machine.
            let button = match self.devices.iter().find(|d| d.0 == id) { Some((_, Kind::PowerButton)) => wire::BUTTON_POWER, Some((_, Kind::SleepButton)) => wire::BUTTON_SLEEP, _ => continue };
            if what == 0x80 && !self.pressed.contains(&button) { self.pressed.push(button); }
        }
        told.iter().map(|&(id, what)| format!("{} {:#x}", self.aml.name(id).trim_end_matches('_'), what)).collect()
    }

    pub fn devices(&self) -> &[(Id, Kind)] { &self.devices }

    fn call(&mut self, dev: Id, method: &str) -> Option<aml::Value> {
        let id = self.aml.child(dev, method.as_bytes().try_into().ok()?)?;
        self.aml.eval(id, &[]).ok()
    }
    fn int(&mut self, dev: Id, method: &str) -> Option<u64> { self.call(dev, method)?.as_int() }
    fn ints(&mut self, dev: Id, method: &str) -> Option<Vec<Option<u64>>> { Some(self.call(dev, method)?.items()?.iter().map(aml::Value::as_int).collect()) }

    /// `_STA`: present unless the device says otherwise.
    fn present(&mut self, dev: Id) -> bool { self.int(dev, "_STA").map_or(true, |s| s & 1 != 0) }

    fn read<T>(&mut self, dev: Id, f: impl FnOnce(&mut Self, Id) -> Option<T>) -> Value<T> {
        let before = self.aml.refused;
        let v = f(self, dev);
        if self.aml.refused != before { return Value::NeedsHardware; }
        v.map_or(Value::Failed, Value::Read)
    }

    /// Evaluates every power device found.
    pub fn readings(&mut self) -> Readings {
        let mut r = Readings { pressed: core::mem::take(&mut self.pressed), ..Readings::default() };
        self.aml.refill(READ_WORK);
        if let Some(ec) = &mut self.aml.hardware().ec { ec.round(); }
        for (path, kind) in self.devices.clone() {
            let name = self.aml.name(path).trim_end_matches('_').to_string();
            match kind {
                Kind::Battery => {
                    let value = self.read(path, |a, p| {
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
                Kind::Adapter => { let value = self.read(path, |a, p| a.int(p, "_PSR").map(|v| v != 0)); r.adapters.push(Device { name, value }); }
                Kind::Lid => { let value = self.read(path, |a, p| a.int(p, "_LID").map(|v| v != 0)); r.lids.push(Device { name, value }); }
                Kind::Fan => { let value = self.read(path, |a, p| Some(a.present(p))); r.fans.push(Device { name, value }); }
                Kind::PowerButton => r.power_buttons += 1,
                Kind::SleepButton => r.sleep_buttons += 1,
                Kind::Zone => {
                    let value = self.read(path, |a, p| {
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
    match v { Value::Read(_) => None, Value::NeedsHardware => Some("needs hardware acpid may not use (not read)"), Value::Failed => Some("could not be read") }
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

/// The readings as power-port telemetry records (`abi/poweripc.rs`), for the kernel to check and pass to
/// `powerd`, which owns every decision made from them. A device whose methods needed hardware access or
/// failed is a record flagged unreadable, so it shows as present but unknown rather than as a made-up value.
/// Ends with the `TELE_END` record. No names, models or serial numbers: the index is the device's position.
pub fn telemetry(r: &Readings) -> Vec<(u64, u8, u64, [u8; wire::NAME])> {
    use wire::Telemetry as T;
    let mut out: Vec<(u64, u8, u64, [u8; wire::NAME])> = Vec::new();
    let mut push = |t: T, i: usize, flags: u64| { if out.len() < wire::TELE_SET_MAX { out.push((t.kind(), i.min(255) as u8, flags, t.encode())); } };
    let mc = |dk: u32| ((dk as i64 - 2732) * 100).clamp(wire::MC_MIN as i64, wire::MC_MAX as i64) as i32;
    for &which in &r.pressed { push(T::Button { which }, 0, 0); }
    for (i, d) in r.adapters.iter().enumerate() {
        match d.value { Value::Read(online) => push(T::Ac { online }, i, 0), _ => push(T::Ac { online: false }, i, wire::TF_UNREADABLE) }
    }
    for (i, d) in r.batteries.iter().enumerate() {
        match &d.value {
            Value::Read(b) if b.present => {
                let percent = b.percent();
                let state = if b.state & 2 != 0 { wire::BAT_CHARGING } else if b.state & 1 != 0 { wire::BAT_DISCHARGING }
                    else if percent == Some(100) { wire::BAT_FULL } else { wire::BAT_IDLE };
                let health = match (b.full, b.design) { (Some(f), Some(d)) if d > 0 => Some((f as u64 * 100 / d as u64).min(150) as u8), _ => None };
                let minutes = b.minutes_left().filter(|m| !m.1).map(|m| m.0.min(u16::MAX as u32 - 1) as u16);
                match percent {
                    Some(p) => push(T::Battery { percent: p as u8, state, critical: b.critical(), health, minutes }, i, 0),
                    None => push(T::Battery { percent: 0, state: wire::BAT_UNKNOWN, critical: false, health: None, minutes: None }, i, wire::TF_UNREADABLE),
                }
            }
            Value::Read(_) => {}
            _ => push(T::Battery { percent: 0, state: wire::BAT_UNKNOWN, critical: false, health: None, minutes: None }, i, wire::TF_UNREADABLE),
        }
    }
    for (i, d) in r.zones.iter().enumerate() {
        match &d.value {
            Value::Read(z) => {
                let (p, c) = (z.passive.filter(|&v| v > 0).map(mc), z.critical.filter(|&v| v > 0).map(mc));
                // Trip points out of order are the firmware's mistake: drop the passive point, keep critical.
                let p = match (p, c) { (Some(a), Some(b)) if a >= b => None, _ => p };
                push(T::Thermal { temp_mc: mc(z.temp), passive_mc: p, critical_mc: c }, i, 0)
            }
            _ => push(T::Thermal { temp_mc: 0, passive_mc: None, critical_mc: None }, i, wire::TF_UNREADABLE),
        }
    }
    for (i, d) in r.fans.iter().enumerate() {
        match d.value { Value::Read(present) => push(T::Fan { present, rpm: None }, i, 0), _ => push(T::Fan { present: false, rpm: None }, i, wire::TF_UNREADABLE) }
    }
    for (i, d) in r.lids.iter().enumerate() {
        match d.value { Value::Read(open) => push(T::Lid { open }, i, 0), _ => push(T::Lid { open: true }, i, wire::TF_UNREADABLE) }
    }
    let n = out.len().min(wire::TELE_SET_MAX - 1);
    out.truncate(n);
    out.push((wire::TELE_END, 0, 0, T::End { count: n as u8 }.encode()));
    out
}

/// One `acpid: tele` line: kind, index, flags and the payload in hex.
pub fn tele_line(rec: &(u64, u8, u64, [u8; wire::NAME])) -> String {
    let mut s = format!("tele {} {} {} ", rec.0, rec.1, rec.2);
    for b in rec.3 { s.push_str(&format!("{:02x}", b)); }
    s
}

#[cfg(test)]
mod tests;
