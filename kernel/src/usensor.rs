//! Field-replaceable server parts seen through the BMC: redundant power supplies and cooling fans. The ring-3
//! platform-management driver (`userland/src/bin/ipmi.rs`) reads the BMC's sensors over the IPMI system interface
//! and keeps a table in its `sysabi::sensor` mailbox. The kernel compares that table with what it knew. A part that
//! arrived is offered to devd, which names the role it takes (`psu`, `fan`) or none. A part that left, failed or lost
//! its input is reported, and so is what that does to the server's redundancy (how many power supplies still
//! deliver power, how many fans still turn).

use crate::proc::sysabi::sensor::*;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

#[derive(Clone, PartialEq, Eq)]
pub struct Part { pub kind: u8, pub state: u8, pub value: u32, pub name: String }

pub struct Bmc {
    pub bdf: (u8, u8, u8),
    changes: u32,
    pid: u32,
    /// Parts known, as last read.
    pub parts: Vec<Part>,
    /// Parts that arrived and wait for devd's answer: (name, when devd was asked, in ms).
    waiting: Vec<(String, u64)>,
}

pub fn kind_name(kind: u8) -> &'static str { if kind == KIND_PSU { "power supply" } else { "fan" } }
fn state_name(state: u8) -> &'static str {
    match state { ST_ABSENT => "absent", ST_OK => "working", ST_FAILED => "failed", _ => "without input power" }
}

impl Bmc {
    pub fn new(bdf: (u8, u8, u8)) -> Self {
        let mut b = Bmc { bdf, changes: 0, pid: 0, parts: Vec::new(), waiting: Vec::new() };
        if let Some((c, pid, parts)) = b.read() { b.changes = c; b.pid = pid; b.parts = parts; }
        b
    }

    /// The driver's table: (change counter, driver pid, parts).
    fn read(&self) -> Option<(u32, u32, Vec<Part>)> {
        crate::udrv::sensor_with(self.bdf, |b, pid| {
            let rd32 = |o: u64| unsafe { core::ptr::read_volatile((b + o) as *const u32) };
            let rd8 = |o: u64| unsafe { core::ptr::read_volatile((b + o) as *const u8) };
            let n = (rd32(O_COUNT as u64) as usize).min(MAX);
            let mut parts = Vec::new();
            for i in 0..n {
                let e = (TABLE_AT + i * ENTRY_BYTES) as u64;
                let (kind, state) = (rd8(e + E_KIND as u64), rd8(e + E_STATE as u64));
                if !matches!(kind, KIND_PSU | KIND_FAN) || state > ST_NO_INPUT { continue; }
                let mut name = String::new();
                for j in 0..NAME_BYTES as u64 {
                    let c = rd8(e + E_NAME as u64 + j);
                    if c == 0 { break; }
                    if c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.') { name.push(c as char); }
                }
                if name.is_empty() || parts.iter().any(|p: &Part| p.name == name) { continue; }
                parts.push(Part { kind, state, value: rd32(e + E_VALUE as u64).min(1_000_000), name });
            }
            (rd32(O_CHANGES as u64), pid, parts)
        })
    }

    /// What changed since the last call: log lines, and the messages for devd about parts that arrived.
    pub fn sync(&mut self, devd: Option<u32>, now_ms: u64, log: &mut dyn FnMut(String)) {
        let Some((c, pid, now)) = self.read() else { return };
        if c != self.changes || pid != self.pid {
            self.changes = c;
            self.pid = pid;
            let mut touched = [false; 2];
            for p in &now {
                let before = self.parts.iter().find(|q| q.name == p.name).map(|q| q.state).unwrap_or(ST_ABSENT);
                if before == p.state { continue; }
                touched[(p.kind == KIND_FAN) as usize] = true;
                let what = kind_name(p.kind);
                if before == ST_ABSENT {
                    log(format!("[ ok ] bmc: {} {} was put in ({})", what, p.name, state_name(p.state)));
                    let msg = format!("part {} {} {}", p.name, if p.kind == KIND_PSU { "psu" } else { "fan" }, state_name(p.state).split(' ').next().unwrap_or(""));
                    if devd.is_some_and(|d| crate::proc::kernel_send(d, msg.as_bytes())) {
                        self.waiting.push((p.name.clone(), now_ms));
                    } else {
                        log(format!("[ ok ] bmc: {} {} takes the {} role (chosen by the kernel; devd is not running)", what, p.name, if p.kind == KIND_PSU { "psu" } else { "fan" }));
                    }
                } else if p.state == ST_ABSENT {
                    self.waiting.retain(|w| w.0 != p.name);
                    log(format!("[warn] bmc: {} {} was pulled out", what, p.name));
                } else if p.state == ST_OK {
                    log(format!("[ ok ] bmc: {} {} is working again{}", what, p.name, if p.kind == KIND_FAN { format!(" ({} RPM)", p.value) } else { String::new() }));
                } else if p.state == ST_FAILED && p.kind == KIND_FAN {
                    log(format!("[warn] bmc: fan {} stopped (0 RPM)", p.name));
                } else if p.state == ST_FAILED {
                    log(format!("[warn] bmc: power supply {} has failed", p.name));
                } else {
                    log(format!("[warn] bmc: power supply {} has no input power (cord pulled or feed down)", p.name));
                }
            }
            for q in &self.parts {
                if q.state != ST_ABSENT && !now.iter().any(|p| p.name == q.name) {
                    touched[(q.kind == KIND_FAN) as usize] = true;
                    log(format!("[warn] bmc: {} {} no longer reported by the BMC", kind_name(q.kind), q.name));
                }
            }
            self.parts = now;
            if touched[0] { log(self.redundancy(KIND_PSU)); }
            if touched[1] { log(self.redundancy(KIND_FAN)); }
        }
        // devd's answers for parts that arrived.
        let mut keep = Vec::new();
        for (name, asked) in core::mem::take(&mut self.waiting) {
            let Some(kind) = self.parts.iter().find(|p| p.name == name).map(|p| p.kind) else { continue };
            let role = if kind == KIND_PSU { "psu" } else { "fan" };
            match crate::udrv::take_match(&name) {
                Some(Some(n)) if n == role => log(format!("[ ok ] bmc: {} {} takes the {} role (chosen by devd)", kind_name(kind), name, role)),
                Some(Some(n)) => log(format!("[deny] bmc: devd named {} for {} {}, which does not fit it", n, kind_name(kind), name)),
                Some(None) => log(format!("[ ok ] bmc: devd gave {} {} no role", kind_name(kind), name)),
                None if now_ms.saturating_sub(asked) < crate::udrv::devd_wait_ms() => keep.push((name, asked)),
                None => log(format!("[ ok ] bmc: {} {} takes the {} role (chosen by the kernel; devd did not answer)", kind_name(kind), name, role)),
            }
        }
        self.waiting = keep;
    }

    /// One line on how many parts of a kind still work, out of those in their bays or slots.
    pub fn redundancy(&self, kind: u8) -> String {
        let all: Vec<&Part> = self.parts.iter().filter(|p| p.kind == kind).collect();
        let working = all.iter().filter(|p| p.state == ST_OK).count();
        let total = all.len();
        if kind == KIND_PSU {
            match working {
                0 => format!("[warn] power: no power supply of {} delivers power", total),
                1 if total > 1 => format!("[warn] power: 1 of {} power supplies working; redundancy lost, the server runs on one", total),
                1 => String::from("[ ok ] power: 1 of 1 power supply working (not redundant)"),
                n => format!("[ ok ] power: {} of {} power supplies working; redundant", n, total),
            }
        } else {
            let rpm: Vec<String> = all.iter().filter(|p| p.state == ST_OK).map(|p| format!("{} {} RPM", p.name, p.value)).collect();
            if working == total {
                format!("[ ok ] cooling: {} of {} fans turning ({})", working, total, rpm.join(", "))
            } else {
                format!("[warn] cooling: {} of {} fans turning ({})", working, total, if rpm.is_empty() { String::from("none") } else { rpm.join(", ") })
            }
        }
    }
}
