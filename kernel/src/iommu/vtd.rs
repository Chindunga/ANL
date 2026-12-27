//! Intel VT-d: the remapping unit of the ACPI DMAR table for segment 0, the one that covers most (`dmar::choose`; no
//! multi-DRHD routing). Devices count as covered only when INCLUDE_PCI_ALL, an explicit endpoint scope, or a validated
//! bridge sub-hierarchy scope proves that the unit translates their requester IDs. A unit with queued invalidation is
//! driven through its queue, which interrupt remapping needs; an older one through its registers. No ATS/PASID
//! (translated requests are refused by the unit).
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use super::{flush, page, wait, Bdf, Message, Route, Shape, Tables, IRQS, OPEN_DID};
use crate::drivers::dmar::{self, Scope};
use crate::drivers::mmio;

const VER: u64 = 0x00;
const CAP: u64 = 0x08;
const ECAP: u64 = 0x10;
const GCMD: u64 = 0x18;
const GSTS: u64 = 0x1C;
const RTADDR: u64 = 0x20;
const CCMD: u64 = 0x28;
const FSTS: u64 = 0x34;
const IQT: u64 = 0x88;
const IQA: u64 = 0x90;
const IRTA: u64 = 0xB8;
const TE: u32 = 1 << 31;
const SRTP: u32 = 1 << 30;
/// Queued invalidation; the interrupt table's address taken; interrupt remapping. (Compatibility-format messages, which
/// would go around the table, stay refused: that bit is never set.)
const QIE: u32 = 1 << 26;
const SIRTP: u32 = 1 << 24;
const IRE: u32 = 1 << 25;
/// GSTS bits that are status of one-shot commands and must not be written back to GCMD.
const ONE_SHOT: u32 = 0x96FF_FFFF;

pub struct Unit {
    base: u64,
    cap: u64,
    ecap: u64,
    root: u64,
    /// Context table shared by every bus with no device that may reach memory (all entries not present: blocked).
    shared_ctx: u64,
    /// Per-bus context tables, made when a device on that bus is confined.
    bus_ctx: [u64; 256],
    /// Identity domain (when the unit has no pass-through).
    identity: u64,
    pub shape: Shape,
    scope: Scope,
    /// The invalidation queue, if the unit has one: kept for good, as the unit reads it whenever it likes.
    queue: Option<Queue>,
    /// The interrupt table: `IRQS` entries are used of 256. None: the unit cannot remap interrupts.
    irqs: Option<u64>,
}

/// One page of 16-byte commands, and the word in which the unit says how far it is.
struct Queue { at: u64, done: u64, tail: u64, seq: u32 }

/// What the caches of the unit must forget.
#[derive(Clone, Copy)]
enum Stale { Translations, Interrupts }

fn r32(b: u64, o: u64) -> u32 { mmio::r32(b + o) }
fn w32(b: u64, o: u64, v: u32) { mmio::w32(b + o, v) }
fn r64(b: u64, o: u64) -> u64 { mmio::r64(b + o) }
fn w64(b: u64, o: u64, v: u64) { mmio::w64(b + o, v) }

/// Returns a validated PCI-to-PCI bridge's downstream bus interval.
fn bridge_bus_range(bdf: (u8, u8, u8)) -> Option<(u8, u8)> {
    let class = crate::drivers::pci::read32(bdf.0, bdf.1, bdf.2, 0x08);
    if (class >> 24) != 0x06 || ((class >> 16) & 0xFF) != 0x04 { return None; }
    let buses = crate::drivers::pci::read32(bdf.0, bdf.1, bdf.2, 0x18);
    let primary = buses as u8;
    let secondary = (buses >> 8) as u8;
    let subordinate = (buses >> 16) as u8;
    if primary != bdf.0 || secondary <= primary || subordinate < secondary {
        return None;
    }
    Some((secondary, subordinate))
}

impl Unit {
    /// Whether the unit is proven to translate this device's DMA (`dmar`).
    pub fn covers(&self, bdf: Bdf) -> bool { self.scope.covers(bdf) }

    pub fn sl_pass(&self) -> bool { self.ecap & (1 << 6) != 0 }

    fn command(&self, bit: u32) -> bool {
        let st = r32(self.base, GSTS) & ONE_SHOT;
        w32(self.base, GCMD, st | bit);
        wait(|| r32(self.base, GSTS) & bit != 0)
    }

    /// Domain ids the unit can tell apart (CAP.ND).
    pub fn domain_ids(&self) -> u32 { 1 << (4 + 2 * (self.cap & 7).min(6)) }

    /// Drops every cached context entry and translation. False if the unit did not confirm it.
    pub fn invalidate(&mut self) -> bool { self.forget(Stale::Translations) }

    fn forget(&mut self, what: Stale) -> bool {
        let base = self.base;
        let Some(q) = self.queue.as_mut() else { return matches!(what, Stale::Translations) && self.invalidate_registers() };
        // The last batch was carried out before this one is written; if it is stuck, nothing more is asked of the unit.
        if q.seq != 0 && mmio::r32(q.done) != q.seq && !wait(|| mmio::r32(q.done) == q.seq) { return false; }
        q.seq = q.seq.wrapping_add(1).max(1);
        let commands: [(u64, u64); 3] = match what {
            // The context cache, then the IOTLB with pending reads and writes drained; everything of each.
            Stale::Translations => [(1 | 1 << 4, 0), (2 | 1 << 4 | 1 << 6 | 1 << 7, 0), (0, 0)],
            // The interrupt entry cache, all of it.
            Stale::Interrupts => [(4, 0), (0, 0), (0, 0)],
        };
        // Then a wait command that stores `seq`.
        for (lo, hi) in commands.into_iter().filter(|c| c.0 != 0).chain([(5 | 1 << 5 | u64::from(q.seq) << 32, q.done)]) {
            mmio::w64(q.at + q.tail, lo);
            mmio::w64(q.at + q.tail + 8, hi);
            flush(q.at + q.tail, 16);
            q.tail = (q.tail + 16) % 4096;
        }
        w64(base, IQT, q.tail);
        wait(|| mmio::r32(q.done) == q.seq)
    }

    /// The same through the registers, for units without a queue.
    fn invalidate_registers(&self) -> bool {
        // Units that hold writes back (CAP.RWBF) are told to let go of the table changes first.
        if self.cap & (1 << 4) != 0 {
            w32(self.base, GCMD, r32(self.base, GSTS) & ONE_SHOT | 1 << 27);
            if !wait(|| r32(self.base, GSTS) & (1 << 27) == 0) { return false; }
        }
        // An earlier request that timed out may still be under way; a second one on top of it is undefined.
        if !wait(|| r64(self.base, CCMD) & (1 << 63) == 0) { return false; }
        w64(self.base, CCMD, 1 << 63 | 1 << 61);
        let a = wait(|| r64(self.base, CCMD) & (1 << 63) == 0);
        let iro = ((self.ecap >> 8) & 0x3FF) * 16;
        if !a || !wait(|| r64(self.base, iro + 8) & (1 << 63) == 0) { return false; }
        w64(self.base, iro + 8, 1 << 63 | 1 << 60 | 1 << 49 | 1 << 48);
        wait(|| r64(self.base, iro + 8) & (1 << 63) == 0)
    }

    fn aw(&self) -> u64 { if self.shape.levels == 4 { 2 } else { 1 } }

    /// The context entry for a route; None is the empty entry, which blocks. Open is pass-through or, for a unit
    /// without it, the identity domain.
    fn entry(&self, r: Route) -> Option<(u64, u64)> {
        let open = self.aw() | u64::from(OPEN_DID) << 8;
        match r {
            Route::Blocked => None,
            Route::Domain(root, did) => Some((root | 1, self.aw() | u64::from(did) << 8)),
            Route::Open if self.sl_pass() => Some((2 << 2 | 1, open)),
            Route::Open => Some((self.identity | 1, open)),
        }
    }

    fn ctx_for_bus(&mut self, bus: u8) -> Option<u64> {
        if self.bus_ctx[bus as usize] == 0 {
            let t = page()?.keep(); // context tables are kept for good
            for i in 0..512 { mmio::w64(t + i * 8, mmio::r64(self.shared_ctx + i * 8)); }
            flush(t, 4096);
            self.bus_ctx[bus as usize] = t;
            mmio::w64(self.root + bus as u64 * 16, t | 1);
            flush(self.root + bus as u64 * 16, 16);
        }
        Some(self.bus_ctx[bus as usize])
    }

    /// Changes what a device reaches; false if the unit did not confirm it.
    pub fn set(&mut self, bdf: Bdf, r: Route) -> bool { self.write_context(bdf, r) && self.invalidate() }

    fn write_context(&mut self, bdf: Bdf, r: Route) -> bool {
        let e = self.entry(r);
        let Some(t) = self.ctx_for_bus(bdf.0) else { return false };
        let at = t + ((bdf.1 as u64) << 3 | bdf.2 as u64) * 16;
        // Clear present first, so the unit never sees half an entry.
        mmio::w64(at, 0);
        flush(at, 16);
        if let Some((lo, hi)) = e {
            mmio::w64(at + 8, hi);
            flush(at, 16);
            mmio::w64(at, lo);
        }
        flush(at, 16);
        true
    }

    /// Builds the tables and turns remapping on, with `open` in pass-through. Err: the boot log line that says why not.
    pub fn new(table: &[u8], open: &[Bdf], ram_top: u64) -> Result<(Unit, String), String> {
        let Some((base, host_bits, scope)) = dmar::choose(table, bridge_bus_range) else {
            let mut kinds = String::new();
            let mut o = 48;
            while o + 4 <= table.len() {
                let len = u16::from_le_bytes([table[o + 2], table[o + 3]]) as usize;
                kinds.push_str(&format!(" {}/{}/{:#x}", u16::from_le_bytes([table[o], table[o + 1]]), len, table.get(o + 4).copied().unwrap_or(0)));
                if len < 4 { break; }
                o += len;
            }
            return Err(format!("[info] iommu: the DMAR table ({} bytes, structures{}) has no remapping unit for segment 0; DMA not confined", table.len(), kinds));
        };
        crate::paging::map_mmio(base, 4096);
        let (ver, cap, ecap) = (r32(base, VER), r64(base, CAP), r64(base, ECAP));
        let sagaw = (cap >> 8) & 0x1F;
        let levels = if sagaw & 4 != 0 { 4 } else if sagaw & 2 != 0 { 3 } else { return Err(format!("[warn] iommu: unit at {:#x} supports neither 3- nor 4-level tables (SAGAW {:#x})", base, sagaw)) };
        let (Some(root), Some(shared_ctx)) = (page(), page()) else { return Err(String::from("[warn] iommu: no memory for tables")) };
        let (root, shared_ctx) = (root.keep(), shared_ctx.keep());
        let mut u = Unit { base, cap, ecap, root, shared_ctx, bus_ctx: [0; 256], identity: 0, shape: Shape { levels, host_bits, amd: false }, scope, queue: None, irqs: None };
        // Extended capabilities: queued invalidation, and interrupt remapping, which cannot do without it.
        if ecap & 2 != 0 {
            if let (Some(q), Some(d)) = (page(), page()) { u.queue = Some(Queue { at: q.keep(), done: d.keep(), tail: 0, seq: 0 }); }
            if ecap & 8 != 0 && u.queue.is_some() { if let Some(t) = page() { flush(t.at(), 4096); u.irqs = Some(t.keep()); } }
        }
        if !u.sl_pass() {
            let Some(mut id) = Tables::new(u.shape) else { return Err(String::from("[warn] iommu: no memory for tables")) };
            let mapped = id.map(0, ram_top, true);
            u.identity = id.root();
            core::mem::forget(id); // kept for good: the unit may walk it whatever happens below
            if !mapped { return Err(String::from("[warn] iommu: no memory for the identity domain")); }
        }
        // `shared_ctx` stays empty: a device without an entry of its own is blocked.
        for b in 0..256u64 { mmio::w64(root + b * 16, shared_ctx | 1); }
        flush(shared_ctx, 4096);
        flush(root, 4096);
        for &bdf in open {
            if !u.write_context(bdf, Route::Open) { return Err(String::from("[warn] iommu: no memory for tables")); }
        }
        u.start().map_err(|what| format!("[warn] iommu: the unit did not {}", what))?;
        let covered = if u.scope.all { match u.scope.elsewhere() { 0 => String::from("every PCI device"), n => format!("every PCI device but the {} of other units", n) } } else { format!("{} device(s), {} bridge(s)", u.scope.endpoints.len(), u.scope.bridges.len()) };
        let line = format!("VT-d {}.{} at {:#x} on ({}-level tables, {}-bit host addresses, covers {}; {})", ver >> 4 & 0xF, ver & 0xF, base, levels, host_bits, covered, if u.irqs.is_some() { "interrupts checked" } else { "interrupts not checked" });
        Ok((u, line))
    }

    pub fn at(&self) -> u64 { self.base }

    /// After S3 the unit has lost its registers: hands it the same tables again.
    pub fn resume(&mut self) -> bool { self.start().is_ok() }

    /// Hands the unit its tables and turns it on. Err: what it did not do.
    fn start(&mut self) -> Result<(), &'static str> {
        if let Some(q) = self.queue.as_mut() {
            // The firmware may have used it; a queue may only be exchanged while it is off.
            let (base, at) = (self.base, q.at);
            (q.tail, q.seq) = (0, 0);
            mmio::w32(q.done, 0);
            let st = r32(base, GSTS) & ONE_SHOT;
            if st & QIE != 0 { w32(base, GCMD, st & !QIE); if !wait(|| r32(base, GSTS) & QIE == 0) { return Err("let go of its old queue"); } }
            w64(base, IQT, 0);
            w64(base, IQA, at);
            if !self.command(QIE) { return Err("take the invalidation queue"); }
        }
        w64(self.base, RTADDR, self.root);
        if !self.command(SRTP) { return Err("take the root table"); }
        if !self.invalidate() { return Err("confirm an invalidation"); }
        if let Some(t) = self.irqs {
            // 2^(7 + 1) entries; the interrupt controllers of the CPUs are in xAPIC mode.
            w64(self.base, IRTA, t | 7);
            if !self.command(SIRTP) || !self.forget(Stale::Interrupts) || !self.command(IRE) { return Err("turn interrupt remapping on"); }
        }
        if self.command(TE) { Ok(()) } else { Err("turn translation on") }
    }

    pub fn checks_interrupts(&self) -> bool { self.irqs.is_some() }

    /// Lets a device raise one vector on one CPU through entry `i`, or (None) nothing. The message the device sends.
    pub fn interrupt(&mut self, bdf: Bdf, i: usize, to: Option<(u8, u8)>) -> Option<Message> {
        let at = self.irqs.filter(|_| i < IRQS)? + i as u64 * 16;
        let sid = u64::from(bdf.0) << 8 | u64::from(bdf.1) << 3 | u64::from(bdf.2);
        mmio::w64(at, 0);
        flush(at, 16);
        if let Some((vector, cpu)) = to {
            // Only messages that carry this device's own number (SVT 1).
            mmio::w64(at + 8, 1 << 18 | sid);
            flush(at, 16);
            mmio::w64(at, u64::from(cpu) << 40 | u64::from(vector) << 16 | 1);
            flush(at, 16);
        }
        // The remappable format: the entry's number in the address, no data.
        self.forget(Stale::Interrupts).then_some(Message { address: 0xFEE0_0010 | (i as u32) << 5, data: 0 })
    }

    /// What the tables the unit walks say about a device.
    #[cfg(feature = "test-serial")]
    pub fn route(&self, bdf: Bdf) -> Route {
        let ctx = mmio::r64(self.root + bdf.0 as u64 * 16) & !0xFFF;
        let at = ctx + ((bdf.1 as u64) << 3 | bdf.2 as u64) * 16;
        let (lo, hi) = (mmio::r64(at), mmio::r64(at + 8));
        let did = (hi >> 8) as u16;
        if lo & 1 == 0 { Route::Blocked } else if did == OPEN_DID { Route::Open } else { Route::Domain(lo & !0xFFF, did) }
    }

    /// Reads and clears recorded DMA faults.
    pub fn faults(&mut self) -> Vec<String> {
        let mut out = Vec::new();
        let fsts = r32(self.base, FSTS);
        if fsts & 0x3 == 0 { return out; }
        let fro = ((self.cap >> 24) & 0x3FF) * 16;
        let nfr = ((self.cap >> 40) & 0xFF) + 1;
        for i in 0..nfr {
            let at = fro + i * 16;
            let hi = r64(self.base, at + 8);
            if hi & (1 << 63) == 0 { continue; }
            let lo = r64(self.base, at);
            let sid = (hi & 0xFFFF) as u16;
            let reason = (hi >> 32) & 0xFF;
            let read = hi & (1 << 62) != 0;
            // Reasons from 0x20 on are about interrupts; the entry's number stands where the address does.
            if reason & 0xE0 == 0x20 {
                out.push(format!("iommu: blocked interrupt by {:02x}:{:02x}.{}, entry {} (fault reason {:#x})", sid >> 8, (sid >> 3) & 31, sid & 7, lo >> 48, reason));
                w64(self.base, at + 8, 1 << 63);
                continue;
            }
            out.push(format!("iommu: blocked DMA {} by {:02x}:{:02x}.{} at {:#x} (fault reason {:#x})",
                if read { "read" } else { "write" }, sid >> 8, (sid >> 3) & 31, sid & 7, lo & !0xFFF, reason));
            w64(self.base, at + 8, 1 << 63);
        }
        // PFO is set when the unit has no free fault record. The DMA is still denied,
        // but a fault address may have been lost; make this visible in the audit log.
        let final_status = r32(self.base, FSTS);
        if (fsts | final_status) & 1 != 0 {
            out.push(String::from("iommu: VT-d primary fault log overflow (some denied access records were lost)"));
        }
        w32(self.base, FSTS, (fsts | (final_status & 1)) & 0x7F);
        out
    }
}
