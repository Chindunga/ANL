//! Intel VT-d DMA remapping: confines the devices of ring-3 drivers to their own DMA memory.
//!
//! When the ACPI DMAR table names a remapping unit for segment 0, the kernel installs a root table in which no
//! device may reach memory: a device gets access only with a domain of its own, when its ring-3 driver starts.
//! The one exception is display controllers no driver serves: they scan the firmware's picture out of memory,
//! so they keep pass-through (or, without hardware pass-through, an identity domain over all RAM) until then.
//! Ring-3 devices are confined only when INCLUDE_PCI_ALL, an explicit endpoint scope, or a validated bridge
//! sub-hierarchy scope proves that the unit translates their requester IDs. Each confined device gets an empty
//! domain; its DMA buffers and (for display drivers) the screen buffer are mapped with I/O virtual address =
//! physical address. When the driver ends, its context entry is cleared and DMA is blocked.
//!
//! Limits: one remapping unit for segment 0, the one that covers most (`dmar::choose`; no multi-DRHD routing); no interrupt remapping, no queued
//! invalidation (register-based invalidation only), no ATS/PASID (translated requests are refused by the unit).
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};
use crate::drivers::dmar::{self, Scope};
use crate::drivers::mmio;
use crate::klock::Mutex;
use crate::owned::Block;

const VER: u64 = 0x00;
const CAP: u64 = 0x08;
const ECAP: u64 = 0x10;
const GCMD: u64 = 0x18;
const GSTS: u64 = 0x1C;
const RTADDR: u64 = 0x20;
const CCMD: u64 = 0x28;
const FSTS: u64 = 0x34;
const TE: u32 = 1 << 31;
const SRTP: u32 = 1 << 30;
/// GSTS bits that are status of one-shot commands and must not be written back to GCMD.
const ONE_SHOT: u32 = 0x96FF_FFFF;

struct Unit {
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
    shape: Shape,
    /// Confined devices.
    domains: Vec<Domain>,
    scope: Scope,
    faults: u64,
}

static UNIT: Mutex<Option<Unit>> = Mutex::new(None);
/// A present DMAR table makes DMA isolation mandatory. If parsing or hardware setup fails,
/// ring-3 device drivers remain stopped rather than silently running without an IOMMU.
static REQUIRED: AtomicBool = AtomicBool::new(false);

fn r32(b: u64, o: u64) -> u32 { mmio::r32(b + o) }
fn w32(b: u64, o: u64, v: u32) { mmio::w32(b + o, v) }
fn r64(b: u64, o: u64) -> u64 { mmio::r64(b + o) }
fn w64(b: u64, o: u64, v: u64) { mmio::w64(b + o, v) }

/// A zeroed page for a table the unit walks.
fn page() -> Option<Block> { Block::new(4096, 4096) }

/// The second-level tables of one address space the unit walks: the first is the root. Dropping it frees them, so
/// that happens only once the unit can no longer walk them.
struct Tables { pages: Vec<Block>, shape: Shape }
impl Tables {
    fn new(shape: Shape) -> Option<Tables> { let p = page()?; flush(p.at(), 4096); Some(Tables { pages: alloc::vec![p], shape }) }
    fn root(&self) -> u64 { self.pages[0].at() }
}
/// How the unit's tables are shaped.
#[derive(Clone, Copy)]
struct Shape {
    levels: u8,
    /// Maximum physical address width advertised by the DMAR host-address-width field.
    host_bits: u8,
}

/// A device with a DMA domain of its own. It leaves the unit's list, and its tables are freed, only in `block`: after
/// its context entry was cleared and the unit confirmed the invalidation.
struct Domain { bdf: (u8, u8, u8), did: u16, tables: Tables }

/// The tables live in ordinary write-back memory; a unit that does not snoop needs them flushed.
fn flush(addr: u64, len: u64) {
    let mut a = addr & !63;
    // SAFETY: the lines of a table page this module allocated; flushing changes no contents.
    while a < addr + len { unsafe { core::arch::x86_64::_mm_clflush(a as *const u8) }; a += 64; }
    // SAFETY: a fence, which every x86-64 CPU has.
    unsafe { core::arch::x86_64::_mm_mfence() };
}

fn wait(mut done: impl FnMut() -> bool) -> bool {
    for _ in 0..10_000_000 { if done() { return true; } core::hint::spin_loop(); }
    false
}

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
    fn covers(&self, bdf: (u8, u8, u8)) -> bool { self.scope.covers(bdf) }

    fn sl_pass(&self) -> bool { self.ecap & (1 << 6) != 0 }

    fn command(&self, bit: u32) -> bool {
        let st = r32(self.base, GSTS) & ONE_SHOT;
        w32(self.base, GCMD, st | bit);
        wait(|| r32(self.base, GSTS) & bit != 0)
    }

    /// Domain ids the unit can tell apart (CAP.ND). Ids 0 and 1 are not given to devices: 0 is reserved in caching
    /// mode, 1 is the pass-through or identity domain.
    fn domain_ids(&self) -> u32 { 1 << (4 + 2 * (self.cap & 7).min(6)) }

    /// The lowest domain id no confined device uses. An id is free again only after its context entry was cleared
    /// and the global invalidation confirmed, so no translation tagged with it is left.
    fn free_did(&self) -> Option<u16> {
        (2..self.domain_ids().min(1 << 16)).map(|d| d as u16).find(|d| !self.domains.iter().any(|x| x.did == *d))
    }

    /// Global context-cache and IOTLB invalidation (register based). False if the unit did not confirm it.
    fn invalidate(&self) -> bool {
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

    /// A context entry: pass-through (or the identity domain), or a confined domain.
    fn entry(&self, slpt: Option<(u64, u16)>) -> (u64, u64) {
        match slpt {
            Some((root, did)) => (root | 1, self.aw() | (did as u64) << 8),
            None if self.sl_pass() => (2 << 2 | 1, self.aw() | 1 << 8),
            None => (self.identity | 1, self.aw() | 1 << 8),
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

    fn set_context(&mut self, bdf: (u8, u8, u8), e: Option<(u64, u64)>) -> bool { self.write_context(bdf, e) && self.invalidate() }

    fn write_context(&mut self, bdf: (u8, u8, u8), e: Option<(u64, u64)>) -> bool {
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

}

impl Tables {
    /// Clears leaf mappings for `[phys, phys + len)`. Intermediate tables are retained for reuse.
    fn unmap(&self, phys: u64, len: u64) -> bool {
        if len == 0 { return false; }
        let Some(raw_end) = phys.checked_add(len) else { return false; };
        if raw_end > (1u64 << 52) || (self.shape.host_bits < 64 && raw_end > (1u64 << self.shape.host_bits)) { return false; }
        let Some(end) = raw_end.checked_add(0xFFF).map(|v| v & !0xFFF) else { return false; };
        let mut a = phys & !0xFFF;
        while a < end {
            let mut t = self.root();
            let shifts: &[u64] = if self.shape.levels == 4 { &[39, 30, 21] } else { &[30, 21] };
            let mut present = true;
            for &sh in shifts {
                let e = t + ((a >> sh) & 511) * 8;
                let v = mmio::r64(e);
                if v & 3 == 0 { present = false; break; }
                t = v & 0x000F_FFFF_FFFF_F000;
            }
            if present {
                let e = t + ((a >> 12) & 511) * 8;
                mmio::w64(e, 0);
                flush(e, 8);
            }
            a += 4096;
        }
        true
    }

    /// Maps `[phys, phys + len)` at the same I/O address.
    fn map(&mut self, phys: u64, len: u64, write: bool) -> bool {
        if len == 0 { return false; }
        let Some(raw_end) = phys.checked_add(len) else { return false; };
        if self.shape.host_bits < 64 && raw_end > (1u64 << self.shape.host_bits) { return false; }
        let Some(end) = raw_end.checked_add(0xFFF).map(|v| v & !0xFFF) else { return false; };
        let mut a = phys & !0xFFF;
        while a < end {
            let mut t = self.root();
            let shifts: &[u64] = if self.shape.levels == 4 { &[39, 30, 21] } else { &[30, 21] };
            for &sh in shifts {
                let e = t + ((a >> sh) & 511) * 8;
                let v = mmio::r64(e);
                t = if v & 3 != 0 { v & 0x000F_FFFF_FFFF_F000 } else {
                    let Some(n) = page() else { return false };
                    let at = n.at();
                    mmio::w64(e, at | 3);
                    flush(e, 8);
                    self.pages.push(n);
                    at
                };
            }
            let e = t + ((a >> 12) & 511) * 8;
            mmio::w64(e, a | 1 | if write { 2 } else { 0 });
            flush(e, 8);
            a += 4096;
        }
        true
    }
}

/// Builds the tables and turns remapping on. Returns the boot log line.
/// `amd`: the firmware has an IVRS table (an AMD IOMMU), which this kernel has no driver for.
pub fn init(table: Option<&[u8]>, amd: bool, ram_top: u64) -> String {
    let Some(table) = table else { REQUIRED.store(false, Ordering::Release); if amd { return String::from("[warn] iommu: this machine has an AMD IOMMU, which AuroraOS cannot use yet; ring-3 drivers can reach all memory by DMA"); } return String::from("[info] iommu: no DMAR table; ring-3 drivers can reach all memory by DMA") };
    REQUIRED.store(true, Ordering::Release);
    let Some((base, host_bits, scope)) = dmar::choose(table, bridge_bus_range) else {
        let mut kinds = String::new();
        let mut o = 48;
        while o + 4 <= table.len() {
            let len = u16::from_le_bytes([table[o + 2], table[o + 3]]) as usize;
            kinds.push_str(&format!(" {}/{}/{:#x}", u16::from_le_bytes([table[o], table[o + 1]]), len, table.get(o + 4).copied().unwrap_or(0)));
            if len < 4 { break; }
            o += len;
        }
        return format!("[info] iommu: the DMAR table ({} bytes, structures{}) has no remapping unit for segment 0; DMA not confined", table.len(), kinds);
    };
    crate::paging::map_mmio(base, 4096);
    let (ver, cap, ecap) = (r32(base, VER), r64(base, CAP), r64(base, ECAP));
    let sagaw = (cap >> 8) & 0x1F;
    let levels = if sagaw & 4 != 0 { 4 } else if sagaw & 2 != 0 { 3 } else { return format!("[warn] iommu: unit at {:#x} supports neither 3- nor 4-level tables (SAGAW {:#x})", base, sagaw) };
    let (Some(root), Some(shared_ctx)) = (page(), page()) else { return String::from("[warn] iommu: no memory for tables") };
    let (root, shared_ctx) = (root.keep(), shared_ctx.keep());
    let mut u = Unit { base, cap, ecap, root, shared_ctx, bus_ctx: [0; 256], identity: 0, shape: Shape { levels, host_bits }, domains: Vec::new(), faults: 0, scope };
    if !u.sl_pass() {
        let Some(mut id) = Tables::new(u.shape) else { return String::from("[warn] iommu: no memory for tables") };
        let mapped = id.map(0, ram_top, true);
        u.identity = id.root();
        core::mem::forget(id); // kept for good: the unit may walk it whatever happens below
        if !mapped { return String::from("[warn] iommu: no memory for the identity domain"); }
    }
    // `shared_ctx` stays empty: a device without an entry of its own is blocked.
    for b in 0..256u64 { mmio::w64(root + b * 16, shared_ctx | 1); }
    flush(shared_ctx, 4096);
    flush(root, 4096);
    let open = crate::drivers::pci::scan().iter().filter(|d| d.class == 3).map(|d| (d.bus, d.dev, d.func)).collect::<Vec<_>>();
    for &bdf in &open {
        let e = u.entry(None);
        if !u.write_context(bdf, Some(e)) { return String::from("[warn] iommu: no memory for tables"); }
    }
    w64(base, RTADDR, root);
    if !u.command(SRTP) { return String::from("[warn] iommu: the unit did not take the root table"); }
    if !u.invalidate() { return String::from("[warn] iommu: the unit did not confirm an invalidation"); }
    if !u.command(TE) { return String::from("[warn] iommu: the unit did not turn translation on"); }
    let covered = if u.scope.all { match u.scope.elsewhere() { 0 => String::from("every PCI device"), n => format!("every PCI device but the {} of other units", n) } } else { format!("{} device(s), {} bridge(s)", u.scope.endpoints.len(), u.scope.bridges.len()) };
    let line = format!("[ ok ] iommu: VT-d {}.{} at {:#x} on ({}-level tables, {}-bit host addresses, covers {}); a device reaches only its driver's DMA memory, one without a driver none; {} display device(s) {}",
        ver >> 4 & 0xF, ver & 0xF, base, levels, host_bits, covered,
        open.len(), if u.sl_pass() { "in pass-through until a driver starts" } else { "in an identity domain over RAM until a driver starts" });
    *UNIT.lock() = Some(u);
    line
}

/// After S3 the unit has lost its registers: hand it the same tables again. If it does not come back, nothing
/// stands between the devices and memory any more: bus mastering of every confined device is turned off, and the
/// unit counts as failed, so no driver starts or gets DMA memory again (`required`).
pub fn resume() {
    let mut g = UNIT.lock();
    let Some(u) = g.as_ref() else { return };
    let ok = (0..2).any(|_| { w64(u.base, RTADDR, u.root); u.command(SRTP) && u.invalidate() && u.command(TE) });
    if !ok {
        for Domain { bdf: (b, d, f), .. } in &u.domains {
            let c = crate::drivers::pci::read32(*b, *d, *f, 0x04);
            crate::drivers::pci::write32(*b, *d, *f, 0x04, (c & 0xFFFF) & !0x4);
        }
        // Its tables stay allocated: nothing says the unit stopped walking them.
        core::mem::forget(g.take());
    }
    drop(g);
    crate::serial::write_line(if ok { "[ ok ] iommu: translation back on after sleep" } else { "[fail] iommu: the unit did not come back after sleep; its devices' DMA is turned off" });
}

pub fn active() -> bool { UNIT.lock().is_some() }
/// Whether firmware requires DMA remapping, including when advertised VT-d failed to initialize.
pub fn required() -> bool { REQUIRED.load(Ordering::Acquire) }
/// True if device `bdf` has its own IOMMU domain (its DMA reaches only what was mapped for it).
pub fn confines(bdf: (u8, u8, u8)) -> bool { UNIT.lock().as_ref().is_some_and(|u| u.domains.iter().any(|d| d.bdf == bdf)) }

/// Confines a device to an empty domain (call before its driver gets any DMA memory). None if the unit does
/// not translate that device's DMA.
pub fn confine(bdf: (u8, u8, u8)) -> Result<Option<u16>, String> {
    let mut g = UNIT.lock();
    let Some(u) = g.as_mut() else { return Err(String::from("no IOMMU")) };
    if !u.covers(bdf) { return Ok(None); }
    // The domain of a driver that ended is still there when the unit did not confirm its end (`block`). It maps the
    // old driver's memory, and the next successful `block` removes it: never a new driver's domain.
    if u.domains.iter().any(|d| d.bdf == bdf) { return Err(String::from("its previous driver's domain is not confirmed closed yet")); }
    let did = u.free_did().ok_or_else(|| format!("all {} DMA domains are in use", u.domain_ids()))?;
    let tables = Tables::new(u.shape).ok_or_else(|| String::from("no memory"))?;
    let e = u.entry(Some((tables.root(), did)));
    let ok = u.set_context(bdf, Some(e));
    // If not, the entry may or may not be in use, so its (empty) table and id stay taken; `block` may clear it later.
    u.domains.push(Domain { bdf, did, tables });
    if !ok { return Err(String::from("invalidation timed out")); }
    Ok(Some(did))
}

/// Lets a confined device reach `[phys, phys + len)`.
pub fn allow(bdf: (u8, u8, u8), phys: u64, len: u64, write: bool) -> bool {
    let mut g = UNIT.lock();
    let Some(u) = g.as_mut() else { return !REQUIRED.load(Ordering::Acquire) };
    let Some(d) = u.domains.iter_mut().find(|d| d.bdf == bdf) else { return !u.covers(bdf) };
    d.tables.map(phys, len, write) && u.invalidate()
}

/// Revokes a just-installed DMA range. The caller may release its backing memory only when this
/// returns true, which means both the leaf entries were cleared and the IOTLB invalidation completed.
pub fn deny(bdf: (u8, u8, u8), phys: u64, len: u64) -> bool {
    let g = UNIT.lock();
    let Some(u) = g.as_ref() else { return true };
    let Some(d) = u.domains.iter().find(|d| d.bdf == bdf) else { return !u.covers(bdf) };
    d.tables.unmap(phys, len) && u.invalidate()
}

/// Blocks a device's DMA altogether (its driver ended) and frees its domain's tables once that is confirmed.
/// False if the unit did not confirm the invalidation: the device may still reach its old mappings for a while,
/// so their memory must not be reused yet.
pub fn block(bdf: (u8, u8, u8)) -> bool {
    let mut g = UNIT.lock();
    let Some(u) = g.as_mut() else { return !REQUIRED.load(Ordering::Acquire) };
    let Some(at) = u.domains.iter().position(|d| d.bdf == bdf) else { return true };
    if !u.set_context(bdf, None) { return false; }
    drop(u.domains.swap_remove(at));
    true
}

/// Cuts a confined device off from all memory (`on`), or gives it its own domain back, keeping the domain's
/// mappings. For the IOMMU self-test, which checks that a blocked device really is blocked. False when the
/// device has no domain of its own.
pub fn hold(bdf: (u8, u8, u8), on: bool) -> bool {
    let mut g = UNIT.lock();
    let Some(u) = g.as_mut() else { return false };
    let Some((root, did)) = u.domains.iter().find(|d| d.bdf == bdf).map(|d| (d.tables.root(), d.did)) else { return false };
    let e = if on { None } else { Some(u.entry(Some((root, did)))) };
    u.set_context(bdf, e)
}

/// What the tables the unit walks say about each of `devs`: (blocked, confined to a domain of its own, open).
#[cfg(feature = "test-serial")]
pub fn posture(devs: &[(u8, u8, u8)]) -> Option<(usize, usize, Vec<(u8, u8, u8)>)> {
    let g = UNIT.lock();
    let u = g.as_ref()?;
    let (mut blocked, mut confined, mut open) = (0, 0, Vec::new());
    for &bdf in devs {
        let ctx = mmio::r64(u.root + bdf.0 as u64 * 16) & !0xFFF;
        let lo = mmio::r64(ctx + ((bdf.1 as u64) << 3 | bdf.2 as u64) * 16);
        if lo & 1 == 0 { blocked += 1; }
        else if u.domains.iter().any(|d| d.bdf == bdf && d.tables.root() == lo & !0xFFF) { confined += 1; }
        else { open.push(bdf); }
    }
    Some((blocked, confined, open))
}

/// Reads and clears recorded DMA faults.
pub fn faults() -> Vec<String> {
    let mut out = Vec::new();
    let mut g = UNIT.lock();
    let Some(u) = g.as_mut() else { return out };
    let fsts = r32(u.base, FSTS);
    if fsts & 0x3 == 0 { return out; }
    let fro = ((u.cap >> 24) & 0x3FF) * 16;
    let nfr = ((u.cap >> 40) & 0xFF) + 1;
    for i in 0..nfr {
        let at = fro + i * 16;
        let hi = r64(u.base, at + 8);
        if hi & (1 << 63) == 0 { continue; }
        let lo = r64(u.base, at);
        let sid = (hi & 0xFFFF) as u16;
        let reason = (hi >> 32) & 0xFF;
        let read = hi & (1 << 62) != 0;
        u.faults += 1;
        out.push(format!("iommu: blocked DMA {} by {:02x}:{:02x}.{} at {:#x} (fault reason {:#x})",
            if read { "read" } else { "write" }, sid >> 8, (sid >> 3) & 31, sid & 7, lo & !0xFFF, reason));
        w64(u.base, at + 8, 1 << 63);
    }
    w32(u.base, FSTS, fsts & 0x7F);
    out
}

pub fn report() -> Vec<String> {
    let g = UNIT.lock();
    let Some(u) = g.as_ref() else { return alloc::vec![String::from(if REQUIRED.load(Ordering::Acquire) { "  iommu    required but unavailable; PCI driver DMA is blocked" } else { "  iommu    off" })] };
    let mut v = alloc::vec![format!("  iommu    VT-d at {:#x}, {} confined device(s), {} blocked DMA access(es) so far", u.base, u.domains.len(), u.faults)];
    for Domain { bdf: (b, d, f), did, .. } in &u.domains { v.push(format!("           {:02x}:{:02x}.{} in domain {}", b, d, f, did)); }
    v
}
