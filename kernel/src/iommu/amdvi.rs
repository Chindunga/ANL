//! AMD-Vi: the units of the ACPI IVRS table. One device table serves them all, with an entry for every number a device
//! can have; whoever has no domain of its own points at an empty page table, so its DMA is refused and reported.
//! Changes are told to every unit through its command buffer, and a completion word in memory confirms them.
//! A device's interrupt messages go through a table of its own, or are refused. Devices may not keep translations of
//! their own (no ATS).
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use super::{flush, page, wait, Bdf, Message, Route, Shape, BLOCKED_DID, IRQS, OPEN_DID};
use crate::drivers::ivrs::{self, Units};
use crate::drivers::mmio;
use crate::owned::Block;

const DEV_TABLE: u64 = 0x00;
const CMD_BASE: u64 = 0x08;
const EVT_BASE: u64 = 0x10;
const CONTROL: u64 = 0x18;
const CMD_HEAD: u64 = 0x2000;
const CMD_TAIL: u64 = 0x2008;
const EVT_HEAD: u64 = 0x2010;
const EVT_TAIL: u64 = 0x2018;
const STATUS: u64 = 0x2020;
/// Entries of 32 bytes for 65536 devices.
const TABLE: usize = 2 << 20;
/// Both rings: a page, 256 entries of 16 bytes.
const RING: u64 = 4096;
const RING_CODE: u64 = 8 << 56;
/// Control bits: translation, the event log, and the command buffer.
const ON: u64 = 1;
const EVENTS: u64 = 1 << 2;
const COMMANDS: u64 = 1 << 12;
const COHERENT: u64 = 1 << 10;
/// A table entry that is valid, with a valid translation part.
const VALID: u64 = 3;
const READ: u64 = 1 << 61;
const WRITE: u64 = 1 << 62;
const ADDR: u64 = 0x000F_FFFF_FFFF_F000;

/// One unit. Its rings are kept for good: it reads and writes them whenever it likes.
struct Unit { base: u64, control: u64, commands: u64, events: u64, done: u64, tail: u64, seq: u64, /// Commands put since the unit last said it was done.
    waiting: u64 }

pub struct Vi {
    units: Vec<Unit>,
    table: u64,
    /// The page table of everything that is blocked: no entry is present.
    empty: u64,
    scope: Units,
    /// Interrupt tables of 32 entries (128 bytes), one for each vector devices can get, and whose each is.
    irqs: u64,
    irq_of: [Option<u16>; IRQS],
    pub shape: Shape,
}

impl Unit {
    /// Puts one command in the ring; the unit sees it with `finish`. False if the ring is full because the unit has
    /// not carried out what is in it.
    fn put(&mut self, lo: u64, hi: u64) -> bool {
        // A `finish` that timed out may have been answered since.
        if self.waiting >= RING / 16 - 2 && mmio::r64(self.done) >= self.seq { self.waiting = 0; }
        if self.waiting >= RING / 16 - 1 { return false; }
        mmio::w64(self.commands + self.tail, lo);
        mmio::w64(self.commands + self.tail + 8, hi);
        flush(self.commands + self.tail, 16);
        self.tail = (self.tail + 16) % RING;
        self.waiting += 1;
        true
    }

    /// Hands the commands to the unit and waits until it has carried them all out.
    fn finish(&mut self) -> bool {
        let (done, seq) = (self.done, self.seq + 1);
        // COMPLETION_WAIT: store `seq` at `done`.
        if !self.put(1 << 60 | done | 1, seq) { return false; }
        self.seq = seq;
        mmio::w64(self.base + CMD_TAIL, self.tail);
        if !wait(|| mmio::r64(done) >= seq) { return false; }
        self.waiting = 0;
        true
    }

    fn start(&mut self, table: u64) -> bool {
        // The firmware may have left it on. Its rings may only change while it is off.
        mmio::w64(self.base + CONTROL, 0);
        let base = self.base;
        // Bits 3 and 4 of the status: the event log and the command buffer run.
        if !wait(|| mmio::r64(base + STATUS) & 0x18 == 0) { return false; }
        mmio::w64(self.base + DEV_TABLE, table | (TABLE as u64 / 4096 - 1));
        mmio::w64(self.base + CMD_BASE, self.commands | RING_CODE);
        mmio::w64(self.base + EVT_BASE, self.events | RING_CODE);
        for r in [CMD_HEAD, CMD_TAIL, EVT_HEAD, EVT_TAIL] { mmio::w64(self.base + r, 0); }
        (self.tail, self.waiting) = (0, 0);
        mmio::w64(self.base + STATUS, 0x7); // written 1 to clear: overflow, event and completion interrupts
        mmio::w64(self.base + CONTROL, self.control | ON | EVENTS | COMMANDS);
        // Nothing of an earlier table may be left. (A command for everything exists, but not on every unit.)
        for n in 0..=0xFFFFu64 {
            if !(self.put(2 << 60 | n, 0) && self.put(3 << 60 | n << 32, EVERY_PAGE)) { return false; }
            if n % 100 == 99 && !self.finish() { return false; }
        }
        self.finish()
    }
}

/// The operand of INVALIDATE_IOMMU_PAGES for a whole domain, with the tables' upper levels.
const EVERY_PAGE: u64 = 0x7FFF_FFFF_FFFF_F000 | 3;

/// The bits of a device's entry the firmware asks for: which legacy interrupts and system management messages pass.
fn setting(s: u8) -> (u64, u64) {
    let s = u64::from(s);
    ((s >> 4 & 3) << 40, (s & 7) << 56 | (s >> 6 & 3) << 62)
}

impl Vi {
    /// Builds the tables and turns the units on, with `open` in pass-through. Err: the boot log line that says why not.
    pub fn new(table: &[u8], open: &[Bdf]) -> Result<(Vi, String), String> {
        let Some(scope) = ivrs::parse(table) else { return Err(format!("[warn] iommu: the IVRS table ({} bytes) is malformed or names no unit for segment 0", table.len())) };
        let shape = Shape { levels: 4, host_bits: scope.host_bits, amd: true };
        let none = || String::from("[warn] iommu: no memory for tables");
        let mut units = Vec::new();
        for u in &scope.units {
            let (Some(c), Some(e), Some(d)) = (page(), page(), page()) else { return Err(none()) };
            crate::paging::map_mmio(u.base, 0x4000);
            if mmio::r64(u.base + CONTROL) == u64::MAX { return Err(format!("[warn] iommu: no unit answers at {:#x}", u.base)); }
            // HtTunEn, PassPW, ResPassPW and Isoc have their places in the control register; the walks snoop caches.
            let f = u64::from(u.flags);
            let control = (f & 1) << 1 | (f >> 1 & 3) << 8 | (f >> 3 & 1) << 11 | COHERENT;
            units.push(Unit { base: u.base, control, commands: c.keep(), events: e.keep(), done: d.keep(), tail: 0, seq: 0, waiting: 0 });
        }
        let (Some(t), Some(empty), Some(irqs)) = (Block::new(TABLE, 4096), page(), page()) else { return Err(none()) };
        flush(empty.at(), 4096);
        flush(irqs.at(), 4096);
        let mut vi = Vi { units, table: t.keep(), empty: empty.keep(), scope, irqs: irqs.keep(), irq_of: [None; IRQS], shape };
        for id in 0..=0xFFFF { vi.write(id, Route::Blocked); }
        for &b in open { vi.write(ivrs::id(b), Route::Open); }
        flush(vi.table, TABLE as u64);
        for i in 0..vi.units.len() {
            if !vi.units[i].start(vi.table) {
                // Its tables stay: nothing says it stopped reading them.
                mmio::w64(vi.units[i].base + CONTROL, 0);
                return Err(format!("[warn] iommu: the unit at {:#x} did not carry out its first commands", vi.units[i].base));
            }
        }
        let line = format!("AMD-Vi, {} unit(s), the first at {:#x}, on (4-level tables, {}-bit host addresses; interrupts checked)", vi.units.len(), vi.units[0].base, vi.shape.host_bits);
        Ok((vi, line))
    }

    pub fn covers(&self, b: Bdf) -> bool { self.scope.covers(b) }
    pub fn at(&self) -> u64 { self.units[0].base }

    fn write(&self, id: u16, r: Route) {
        let (mut mid, mut high) = (0, 0);
        for &(first, last, s) in &self.scope.settings {
            if (first..=last).contains(&id) { let (m, h) = setting(s); mid |= m; high |= h; }
        }
        let (low, did) = match r {
            Route::Blocked => (self.empty | 4 << 9 | VALID, BLOCKED_DID),
            Route::Open => (VALID | READ | WRITE, OPEN_DID),
            Route::Domain(root, did) => (root | 4 << 9 | VALID | READ | WRITE, did),
        };
        let at = self.table + u64::from(id) * 32;
        // The parts change one after the other, so the entry blocks in between.
        mmio::w64(at, self.empty | 4 << 9 | VALID);
        flush(at, 32);
        mmio::w64(at + 8, mid | u64::from(did));
        // Interrupts: always checked (the valid bit), and refused unless the device has a table.
        let irq = match self.irq_of.iter().position(|o| *o == Some(id)) { Some(i) => self.irq_table(i) | 5 << 1 | 2 << 60, None => 0 };
        mmio::w64(at + 16, high | irq | 1);
        mmio::w64(at + 24, 0);
        flush(at, 32);
        mmio::w64(at, low);
        flush(at, 32);
    }

    /// Changes what a device reaches. `was`: the domain whose translations must be gone when this returns true.
    pub fn set(&mut self, b: Bdf, r: Route, was: u16) -> bool {
        let id = ivrs::id(b);
        self.write(id, r);
        let mut ok = true;
        for u in &mut self.units {
            ok &= u.put(2 << 60 | u64::from(id), 0) && u.put(3 << 60 | u64::from(was) << 32, EVERY_PAGE) && u.finish();
        }
        ok
    }

    fn irq_table(&self, i: usize) -> u64 { self.irqs + i as u64 * 128 }

    /// Lets a device raise one vector on one CPU through table `i`, or (None) nothing. The message the device sends.
    pub fn interrupt(&mut self, b: Bdf, i: usize, to: Option<(u8, u8)>) -> Option<Message> {
        if i >= IRQS { return None; }
        let (id, t) = (ivrs::id(b), self.irq_table(i));
        mmio::w32(t, to.map_or(0, |(vector, cpu)| u32::from(vector) << 16 | u32::from(cpu) << 8 | 1));
        flush(t, 4);
        self.irq_of[i] = to.map(|_| id);
        let (route, did) = self.route(b);
        self.write(id, route);
        let mut ok = true;
        // The device's entry and its interrupt table; what it reaches in memory is as before, but was cut for a moment.
        for u in &mut self.units {
            ok &= u.put(2 << 60 | u64::from(id), 0) && u.put(5 << 60 | u64::from(id), 0) && u.put(3 << 60 | u64::from(did) << 32, EVERY_PAGE) && u.finish();
        }
        ok.then_some(Message { address: 0xFEE0_0000, data: 0 })
    }

    /// Drops every translation of a domain. False if a unit did not confirm it.
    pub fn invalidate(&mut self, did: u16) -> bool {
        let mut ok = true;
        for u in &mut self.units { ok &= u.put(3 << 60 | u64::from(did) << 32, EVERY_PAGE) && u.finish(); }
        ok
    }

    /// After S3: the units have lost their registers.
    pub fn resume(&mut self) -> bool { let t = self.table; self.units.iter_mut().all(|u| u.start(t)) }

    /// What the device table says about a device's memory, and the domain id in it.
    pub fn route(&self, b: Bdf) -> (Route, u16) {
        let at = self.table + u64::from(ivrs::id(b)) * 32;
        let (low, did) = (mmio::r64(at), mmio::r64(at + 8) as u16);
        let r = if low >> 9 & 7 == 0 { Route::Open }
        else if low & ADDR == self.empty { Route::Blocked }
        else { Route::Domain(low & ADDR, did) };
        (r, did)
    }

    /// Reads and clears the event logs.
    pub fn faults(&mut self) -> Vec<String> {
        let mut out = Vec::new();
        for u in &mut self.units {
            let tail = mmio::r64(u.base + EVT_TAIL) & (RING - 1);
            let mut head = mmio::r64(u.base + EVT_HEAD) & (RING - 1);
            while head != tail {
                let at = u.events + head;
                let (lo, hi) = (mmio::r64(at), mmio::r64(at + 8));
                let kind = lo >> 60;
                // The entry may arrive after the pointer that announces it.
                if kind == 0 { break; }
                let (bus, dev, func) = (lo >> 8 & 0xFF, lo >> 3 & 31, lo & 7);
                out.push(if kind == 2 {
                    // Read or write is only said when the page was there.
                    let what = if lo & 1 << 52 == 0 { "access" } else if lo & 1 << 53 != 0 { "write" } else { "read" };
                    format!("iommu: blocked DMA {} by {:02x}:{:02x}.{} at {:#x}", what, bus, dev, func, hi & !0xFFF)
                } else { format!("iommu: event {} from the unit at {:#x} ({:#x} {:#x})", kind, u.base, lo, hi) });
                mmio::w64(at, 0);
                mmio::w64(at + 8, 0);
                head = (head + 16) % RING;
                mmio::w64(u.base + EVT_HEAD, head);
            }
            // After an overflow the log stands still until it is restarted.
            if mmio::r64(u.base + STATUS) & 1 != 0 {
                let c = mmio::r64(u.base + CONTROL);
                mmio::w64(u.base + CONTROL, c & !EVENTS);
                let base = u.base;
                let _ = wait(|| mmio::r64(base + STATUS) & 8 == 0);
                mmio::w64(u.base + EVT_HEAD, 0);
                mmio::w64(u.base + EVT_TAIL, 0);
                mmio::w64(u.base + STATUS, 1);
                mmio::w64(u.base + CONTROL, c);
                out.push(String::from("iommu: blocked DMA overran the unit's log; some of it is not listed"));
            }
        }
        out
    }
}

/// How this kind of unit writes page table entries.
pub fn leaf(phys: u64, write: bool) -> u64 { phys | 1 | 1 << 60 | READ | if write { WRITE } else { 0 } }
/// `level`: that of the table at `at`.
pub fn inner(at: u64, level: u64) -> u64 { at | 1 | level << 9 | READ | WRITE }
