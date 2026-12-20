//! Intel VT-d DMA remapping: confines the devices of ring-3 drivers to their own DMA memory.
//!
//! When the ACPI DMAR table names a remapping unit that covers every PCI device (INCLUDE_PCI_ALL), the kernel
//! installs a root table in which every device is in pass-through (or, without hardware pass-through, in an
//! identity domain over all RAM), so the in-kernel drivers work as before. A device the kernel hands to a ring-3
//! driver moves to a domain of its own that maps nothing; each DMA buffer the driver gets (`dma`) and, for display
//! drivers, the screen buffer are added to it with I/O virtual address = physical address, so drivers need no
//! change. When the driver ends, the device's entry is cleared: any DMA it still attempts is blocked and
//! reported as a fault. Faults are read from the fault recording registers on every pass of the desktop loop.
//!
//! Limits: one remapping unit (segment 0, INCLUDE_PCI_ALL); no interrupt remapping, no queued invalidation
//! (register-based invalidation only), no ATS/PASID; in-kernel drivers keep full access.
use alloc::alloc::{alloc_zeroed, Layout};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{AtomicBool, Ordering};
use crate::klock::Mutex;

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
    /// Context table shared by every bus with no confined device (all entries pass-through or identity).
    shared_ctx: u64,
    /// Per-bus context tables, made when a device on that bus is confined.
    bus_ctx: [u64; 256],
    /// Identity domain (when the unit has no pass-through).
    identity: u64,
    levels: u8,
    /// Maximum physical address width advertised by the DMAR host-address-width field.
    host_bits: u8,
    /// Confined devices: (bus, dev, func) -> second-level root table and domain id.
    domains: Vec<((u8, u8, u8), u64, u16)>,
    scope: Scope,
    next_did: u16,
    faults: u64,
}

static UNIT: Mutex<Option<Unit>> = Mutex::new(None);
/// A present DMAR table makes DMA isolation mandatory. If parsing or hardware setup fails,
/// ring-3 device drivers remain stopped rather than silently running without an IOMMU.
static REQUIRED: AtomicBool = AtomicBool::new(false);

fn r32(b: u64, o: u64) -> u32 { unsafe { read_volatile((b + o) as *const u32) } }
fn w32(b: u64, o: u64, v: u32) { unsafe { write_volatile((b + o) as *mut u32, v) } }
fn r64(b: u64, o: u64) -> u64 { unsafe { read_volatile((b + o) as *const u64) } }
fn w64(b: u64, o: u64, v: u64) { unsafe { write_volatile((b + o) as *mut u64, v) } }

fn page() -> Option<u64> {
    let p = unsafe { alloc_zeroed(Layout::from_size_align(4096, 4096).ok()?) } as u64;
    (p != 0).then_some(p)
}

/// The tables live in ordinary write-back memory; a unit that does not snoop needs them flushed.
fn flush(addr: u64, len: u64) {
    let mut a = addr & !63;
    while a < addr + len { unsafe { core::arch::x86_64::_mm_clflush(a as *const u8) }; a += 64; }
    unsafe { core::arch::x86_64::_mm_mfence() };
}

fn wait(mut done: impl FnMut() -> bool) -> bool {
    for _ in 0..10_000_000 { if done() { return true; } core::hint::spin_loop(); }
    false
}

/// Which devices of segment 0 a remapping unit translates.
struct Scope { all: bool, endpoints: Vec<(u8, u8, u8)>, bridges: Vec<(u8, u8, u8)>, bus_ranges: Vec<(u8, u8)> }


/// Returns a validated PCI-to-PCI bridge's downstream bus interval.
fn bridge_bus_range(bdf: (u8, u8, u8)) -> Option<(u8, u8)> {
    let class = crate::drivers::pci::read32(bdf.0, bdf.1, bdf.2, 0x08);
    let header = crate::drivers::pci::read32(bdf.0, bdf.1, bdf.2, 0x0C);
    if (class >> 24) != 0x06 || ((class >> 16) & 0xFF) != 0x04 || ((header >> 16) as u8 & 0x7F) != 1 {
        return None;
    }
    let buses = crate::drivers::pci::read32(bdf.0, bdf.1, bdf.2, 0x18);
    let primary = buses as u8;
    let secondary = (buses >> 8) as u8;
    let subordinate = (buses >> 16) as u8;
    if primary != bdf.0 || secondary <= primary || subordinate < secondary {
        return None;
    }
    Some((secondary, subordinate))
}

/// Resolves a DMAR PCI path using live bridge bus-number registers. A path is
/// accepted only when every intermediate hop is a bridge whose primary bus
/// matches the bus reached by the preceding hop.
fn resolve_scope_path(
    kind: u8,
    start_bus: u8,
    path: &[u8],
    mut bridge_range: impl FnMut((u8, u8, u8)) -> Option<(u8, u8)>,
    scope: &mut Scope,
) -> Option<()> {
    if path.is_empty() || path.len() % 2 != 0 || (kind != 1 && kind != 2) { return None; }
    let hops = path.len() / 2;
    let mut bus = start_bus;
    let mut parent_subordinate: Option<u8> = None;
    for (index, pair) in path.chunks_exact(2).enumerate() {
        let dev = pair[0];
        let func = pair[1];
        if dev > 31 || func > 7 { return None; }
        let bdf = (bus, dev, func);
        let final_hop = index + 1 == hops;
        if kind == 2 || !final_hop {
            let (secondary, subordinate) = bridge_range(bdf)?;
            if parent_subordinate.is_some_and(|limit| bus > limit || subordinate > limit) { return None; }
            // A type-1 endpoint scope uses intermediate bridges only as path components.
            // A type-2 bridge scope covers the final bridge and its downstream bus interval.
            if kind == 2 && final_hop {
                scope.bridges.push(bdf);
                scope.bus_ranges.push((secondary, subordinate));
            }
            parent_subordinate = Some(subordinate);
            bus = secondary;
        } else {
            if parent_subordinate.is_some_and(|limit| bus > limit) { return None; }
            scope.endpoints.push(bdf);
        }
    }
    Some(())
}

/// The first remapping unit of segment 0 in the DMAR table, and what it covers.
fn first_unit(dmar: &[u8]) -> Option<(u64, u8, Scope)> {
    if dmar.len() < 48 || &dmar[..4] != b"DMAR" { return None; }
    let host_bits = dmar[36].checked_add(1)?;
    if host_bits < 32 { return None; }
    let mut o = 48;
    while o + 4 <= dmar.len() {
        let ty = u16::from_le_bytes([dmar[o], dmar[o + 1]]);
        let len = u16::from_le_bytes([dmar[o + 2], dmar[o + 3]]) as usize;
        if len < 4 || o + len > dmar.len() { return None; }
        if ty == 0 && len >= 16 && u16::from_le_bytes([dmar[o + 6], dmar[o + 7]]) == 0 {
            let base = u64::from_le_bytes(dmar[o + 8..o + 16].try_into().ok()?);
            if base == 0 || base & 0xFFF != 0 || (host_bits < 64 && base >= (1u64 << host_bits)) { return None; }
            let mut sc = Scope { all: dmar[o + 4] & 1 != 0, endpoints: Vec::new(), bridges: Vec::new(), bus_ranges: Vec::new() };
            // Device scopes: type, length, reserved (2), enumeration id, start bus, then
            // (device, function) path elements. Every bridge hop is checked against live PCI
            // primary/secondary/subordinate bus registers before its endpoint or subtree is trusted.
            let mut p = o.checked_add(16)?;
            let end = o.checked_add(len)?;
            while p < end {
                if end.checked_sub(p)? < 6 { return None; }
                let (kind, slen) = (dmar[p], dmar[p + 1] as usize);
                if slen < 6 || (slen - 6) % 2 != 0 { return None; }
                let next = p.checked_add(slen)?;
                if next > end { return None; }
                if kind == 1 || kind == 2 {
                    // Resolve the path against live PCI bridge bus registers; never guess from bus != 0.
                    resolve_scope_path(kind, dmar[p + 5], &dmar[p + 6..next], bridge_bus_range, &mut sc)?;
                }
                p = next;
            }
            return Some((base, host_bits, sc));
        }
        o += len;
    }
    None
}

impl Unit {
    /// Whether the unit is proven to translate this device's DMA. Bridge ranges come only from
    /// validated DMAR paths whose live PCI bridge bus registers form a consistent ancestry chain.
    fn covers(&self, bdf: (u8, u8, u8)) -> bool {
        self.scope.all || self.scope.endpoints.contains(&bdf) || self.scope.bridges.contains(&bdf)
            || self.scope.bus_ranges.iter().any(|&(first, last)| (first..=last).contains(&bdf.0))
    }

    fn sl_pass(&self) -> bool { self.ecap & (1 << 6) != 0 }

    fn command(&self, bit: u32) -> bool {
        let st = r32(self.base, GSTS) & ONE_SHOT;
        w32(self.base, GCMD, st | bit);
        wait(|| r32(self.base, GSTS) & bit != 0)
    }

    /// Global context-cache and IOTLB invalidation (register based).
    fn invalidate(&self) -> bool {
        w64(self.base, CCMD, 1 << 63 | 1 << 61);
        let a = wait(|| r64(self.base, CCMD) & (1 << 63) == 0);
        let iro = ((self.ecap >> 8) & 0x3FF) * 16;
        w64(self.base, iro + 8, 1 << 63 | 1 << 60 | 1 << 49 | 1 << 48);
        let b = wait(|| r64(self.base, iro + 8) & (1 << 63) == 0);
        a && b
    }

    fn aw(&self) -> u64 { if self.levels == 4 { 2 } else { 1 } }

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
            let t = page()?;
            unsafe { core::ptr::copy_nonoverlapping(self.shared_ctx as *const u8, t as *mut u8, 4096) };
            flush(t, 4096);
            self.bus_ctx[bus as usize] = t;
            unsafe { write_volatile((self.root + bus as u64 * 16) as *mut u64, t | 1) };
            flush(self.root + bus as u64 * 16, 16);
        }
        Some(self.bus_ctx[bus as usize])
    }

    fn set_context(&mut self, bdf: (u8, u8, u8), e: Option<(u64, u64)>) -> bool {
        let Some(t) = self.ctx_for_bus(bdf.0) else { return false };
        let at = t + ((bdf.1 as u64) << 3 | bdf.2 as u64) * 16;
        unsafe {
            // Clear present first, so the unit never sees half an entry.
            write_volatile(at as *mut u64, 0);
            flush(at, 16);
            if let Some((lo, hi)) = e {
                write_volatile((at + 8) as *mut u64, hi);
                flush(at, 16);
                write_volatile(at as *mut u64, lo);
            }
            flush(at, 16);
        }
        self.invalidate()
    }

    /// Clears leaf mappings for `[phys, phys + len)`. Intermediate tables are retained for reuse.
    fn unmap(&self, root: u64, phys: u64, len: u64) -> bool {
        if len == 0 { return false; }
        let Some(raw_end) = phys.checked_add(len) else { return false; };
        if self.host_bits < 64 && raw_end > (1u64 << self.host_bits) { return false; }
        let Some(end) = raw_end.checked_add(0xFFF).map(|v| v & !0xFFF) else { return false; };
        let mut a = phys & !0xFFF;
        while a < end {
            let mut t = root;
            let shifts: &[u64] = if self.levels == 4 { &[39, 30, 21] } else { &[30, 21] };
            let mut present = true;
            for &sh in shifts {
                let e = t + ((a >> sh) & 511) * 8;
                let v = unsafe { read_volatile(e as *const u64) };
                if v & 3 == 0 { present = false; break; }
                t = v & 0x000F_FFFF_FFFF_F000;
            }
            if present {
                let e = t + ((a >> 12) & 511) * 8;
                unsafe { write_volatile(e as *mut u64, 0); }
                flush(e, 8);
            }
            a += 4096;
        }
        true
    }

    /// Maps `[phys, phys + len)` at the same I/O address in the second-level table `root`.
    fn map(&self, root: u64, phys: u64, len: u64, write: bool) -> bool {
        if len == 0 { return false; }
        let Some(raw_end) = phys.checked_add(len) else { return false; };
        if self.host_bits < 64 && raw_end > (1u64 << self.host_bits) { return false; }
        let Some(end) = raw_end.checked_add(0xFFF).map(|v| v & !0xFFF) else { return false; };
        let mut a = phys & !0xFFF;
        while a < end {
            let mut t = root;
            let shifts: &[u64] = if self.levels == 4 { &[39, 30, 21] } else { &[30, 21] };
            for &sh in shifts {
                let e = t + ((a >> sh) & 511) * 8;
                let v = unsafe { read_volatile(e as *const u64) };
                t = if v & 3 != 0 { v & 0x000F_FFFF_FFFF_F000 } else {
                    let Some(n) = page() else { return false };
                    unsafe { write_volatile(e as *mut u64, n | 3) };
                    flush(e, 8);
                    n
                };
            }
            let e = t + ((a >> 12) & 511) * 8;
            unsafe { write_volatile(e as *mut u64, a | 1 | if write { 2 } else { 0 }) };
            flush(e, 8);
            a += 4096;
        }
        true
    }
}

/// Builds the tables and turns remapping on. Returns the boot log line.
pub fn init(dmar: Option<&[u8]>, ram_top: u64) -> String {
    let Some(dmar) = dmar else { REQUIRED.store(false, Ordering::Release); return String::from("[info] iommu: no DMAR table; ring-3 drivers can reach all memory by DMA") };
    REQUIRED.store(true, Ordering::Release);
    let Some((base, host_bits, scope)) = first_unit(dmar) else {
        let mut kinds = String::new();
        let mut o = 48;
        while o + 4 <= dmar.len() {
            let len = u16::from_le_bytes([dmar[o + 2], dmar[o + 3]]) as usize;
            kinds.push_str(&format!(" {}/{}/{:#x}", u16::from_le_bytes([dmar[o], dmar[o + 1]]), len, dmar.get(o + 4).copied().unwrap_or(0)));
            if len < 4 { break; }
            o += len;
        }
        return format!("[info] iommu: the DMAR table ({} bytes, structures{}) has no remapping unit for segment 0; DMA not confined", dmar.len(), kinds);
    };
    crate::paging::map_mmio(base, 4096);
    let (ver, cap, ecap) = (r32(base, VER), r64(base, CAP), r64(base, ECAP));
    let sagaw = (cap >> 8) & 0x1F;
    let levels = if sagaw & 4 != 0 { 4 } else if sagaw & 2 != 0 { 3 } else { return format!("[warn] iommu: unit at {:#x} supports neither 3- nor 4-level tables (SAGAW {:#x})", base, sagaw) };
    let (Some(root), Some(shared_ctx)) = (page(), page()) else { return String::from("[warn] iommu: no memory for tables") };
    let mut u = Unit { base, cap, ecap, root, shared_ctx, bus_ctx: [0; 256], identity: 0, levels, host_bits, domains: Vec::new(), next_did: 2, faults: 0, scope };
    if !u.sl_pass() {
        let Some(id) = page() else { return String::from("[warn] iommu: no memory for tables") };
        u.identity = id;
        if !u.map(id, 0, ram_top, true) { return String::from("[warn] iommu: no memory for the identity domain"); }
    }
    let (lo, hi) = u.entry(None);
    for i in 0..256u64 {
        unsafe { write_volatile((shared_ctx + i * 16 + 8) as *mut u64, hi); write_volatile((shared_ctx + i * 16) as *mut u64, lo); }
    }
    for b in 0..256u64 { unsafe { write_volatile((root + b * 16) as *mut u64, shared_ctx | 1) }; }
    flush(shared_ctx, 4096);
    flush(root, 4096);
    w64(base, RTADDR, root);
    if !u.command(SRTP) { return String::from("[warn] iommu: the unit did not take the root table"); }
    u.invalidate();
    if !u.command(TE) { return String::from("[warn] iommu: the unit did not turn translation on"); }
    let covered = if u.scope.all { String::from("every PCI device") } else { format!("{} device(s), {} bridge(s)", u.scope.endpoints.len(), u.scope.bridges.len()) };
    let line = format!("[ ok ] iommu: VT-d {}.{} at {:#x} on ({}-level tables, {}-bit host addresses, covers {}, {}); ring-3 drivers' devices get their own domains",
        ver >> 4 & 0xF, ver & 0xF, base, levels, host_bits, covered,
        if u.sl_pass() { "kernel devices in pass-through" } else { "kernel devices in an identity domain over RAM" });
    *UNIT.lock() = Some(u);
    line
}

/// After S3 the unit has lost its registers: hand it the same tables again.
pub fn resume() {
    let g = UNIT.lock();
    let Some(u) = g.as_ref() else { return };
    w64(u.base, RTADDR, u.root);
    let ok = u.command(SRTP) && u.invalidate() && u.command(TE);
    crate::serial::write_line(if ok { "[ ok ] iommu: translation back on after sleep" } else { "[fail] iommu: the unit did not come back after sleep" });
}

pub fn active() -> bool { UNIT.lock().is_some() }
/// True when firmware supplied a DMAR table but no usable VT-d unit was brought online.
pub fn unavailable() -> bool { REQUIRED.load(Ordering::Acquire) && UNIT.lock().is_none() }
/// True if device `bdf` has its own IOMMU domain (its DMA reaches only what was mapped for it).
pub fn confines(bdf: (u8, u8, u8)) -> bool { UNIT.lock().as_ref().is_some_and(|u| u.domains.iter().any(|(b, _, _)| *b == bdf)) }

/// Confines a device to an empty domain (call before its driver gets any DMA memory). None if the unit does
/// not translate that device's DMA.
pub fn confine(bdf: (u8, u8, u8)) -> Result<Option<u16>, String> {
    let mut g = UNIT.lock();
    let Some(u) = g.as_mut() else { return Err(String::from("no IOMMU")) };
    if !u.covers(bdf) { return Ok(None); }
    if let Some(d) = u.domains.iter().find(|d| d.0 == bdf) { return Ok(Some(d.2)); }
    let root = page().ok_or_else(|| String::from("no memory"))?;
    let did = u.next_did;
    u.next_did = u.next_did.wrapping_add(1).max(2);
    let e = u.entry(Some((root, did)));
    if !u.set_context(bdf, Some(e)) { return Err(String::from("invalidation timed out")); }
    u.domains.push((bdf, root, did));
    Ok(Some(did))
}

/// Lets a confined device reach `[phys, phys + len)`.
pub fn allow(bdf: (u8, u8, u8), phys: u64, len: u64, write: bool) -> bool {
    let g = UNIT.lock();
    let Some(u) = g.as_ref() else { return !REQUIRED.load(Ordering::Acquire) };
    let Some(&(_, root, _)) = u.domains.iter().find(|d| d.0 == bdf) else { return !u.covers(bdf) };
    u.map(root, phys, len, write) && u.invalidate()
}

/// Revokes a just-installed DMA range. The caller may release its backing memory only when this
/// returns true, which means both the leaf entries were cleared and the IOTLB invalidation completed.
pub fn deny(bdf: (u8, u8, u8), phys: u64, len: u64) -> bool {
    let g = UNIT.lock();
    let Some(u) = g.as_ref() else { return true };
    let Some(&(_, root, _)) = u.domains.iter().find(|d| d.0 == bdf) else { return !u.covers(bdf) };
    u.unmap(root, phys, len) && u.invalidate()
}

/// Blocks a device's DMA altogether (its driver ended). Its domain's tables are kept; they map only freed
/// memory, which the cleared context entry no longer lets the device reach.
/// False if the unit did not confirm the invalidation: the device may still reach its old mappings for a while,
/// so their memory must not be reused yet.
pub fn block(bdf: (u8, u8, u8)) -> bool {
    let mut g = UNIT.lock();
    let Some(u) = g.as_mut() else { return !REQUIRED.load(Ordering::Acquire) };
    if !u.domains.iter().any(|d| d.0 == bdf) { return true; }
    let ok = u.set_context(bdf, None);
    if ok { u.domains.retain(|d| d.0 != bdf); }
    ok
}

/// Cuts a confined device off from all memory (`on`), or gives it its own domain back, keeping the domain's
/// mappings. For the IOMMU self-test, which checks that a blocked device really is blocked. False when the
/// device has no domain of its own.
pub fn hold(bdf: (u8, u8, u8), on: bool) -> bool {
    let mut g = UNIT.lock();
    let Some(u) = g.as_mut() else { return false };
    let Some(&(_, root, did)) = u.domains.iter().find(|d| d.0 == bdf) else { return false };
    let e = if on { None } else { Some(u.entry(Some((root, did)))) };
    u.set_context(bdf, e)
}

/// Puts a device back to the kernel's default entry (pass-through or identity).
pub fn release(bdf: (u8, u8, u8)) {
    let mut g = UNIT.lock();
    let Some(u) = g.as_mut() else { return };
    let e = u.entry(None);
    u.set_context(bdf, Some(e));
    u.domains.retain(|d| d.0 != bdf);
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
    let Some(u) = g.as_ref() else { return alloc::vec![String::from("  iommu    off")] };
    let mut v = alloc::vec![format!("  iommu    VT-d at {:#x}, {} confined device(s), {} blocked DMA access(es) so far", u.base, u.domains.len(), u.faults)];
    for ((b, d, f), _, did) in &u.domains { v.push(format!("           {:02x}:{:02x}.{} in domain {}", b, d, f, did)); }
    v
}
