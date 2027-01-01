//! DMA remapping: confines the devices of ring-3 drivers to their own DMA memory.
//!
//! When the firmware's tables name a remapping unit for PCI segment 0 (Intel VT-d, `vtd`; AMD-Vi, `amdvi`), the kernel
//! installs tables in which no device may reach memory: a device gets access only with a domain of its own, when its
//! ring-3 driver starts. The one exception is display controllers no driver serves: they scan the firmware's picture
//! out of memory, so they keep pass-through (or, without hardware pass-through, an identity domain over all RAM) until
//! then. Ring-3 devices are confined only when the firmware's table proves that a unit translates their requester IDs.
//! Each confined device gets an empty domain; its DMA buffers and (for display drivers) the screen buffer are mapped
//! with I/O virtual address = physical address. When the driver ends, its entry is cleared and DMA is blocked.
//!
//! Where the hardware can, interrupts are held to the same rule: a device raises only the vector it was given.
//!
//! This file holds the policy and the domains; the two submodules know the hardware.
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};
use crate::drivers::mmio;
use crate::klock::Mutex;
use crate::owned::Block;
use crate::driver_guard::DmaDomainState;

mod amdvi;
mod vtd;

type Bdf = (u8, u8, u8);

/// Domain ids no device gets: of blocked devices (reserved in VT-d's caching mode), and of those that reach all memory.
const BLOCKED_DID: u16 = 0;
const OPEN_DID: u16 = 1;

/// Interrupt vectors devices can have at one time.
const IRQS: usize = crate::uirq::COUNT;
/// An interrupt message as a device sends it: a 32-bit write of `data` to `address`.
pub struct Message { pub address: u32, pub data: u32 }

/// What a device reaches: nothing, all memory, or a domain (its table's root, its id).
#[derive(Clone, Copy)]
enum Route { Blocked, Open, Domain(u64, u16) }

// One of either exists, for good, and it is only ever borrowed.
#[allow(clippy::large_enum_variant)]
enum Hw { Vtd(vtd::Unit), Amd(amdvi::Vi) }

impl Hw {
    fn covers(&self, b: Bdf) -> bool { match self { Hw::Vtd(u) => u.covers(b), Hw::Amd(v) => v.covers(b) } }
    fn domain_ids(&self) -> u32 { match self { Hw::Vtd(u) => u.domain_ids(), Hw::Amd(_) => 1 << 16 } }
    fn shape(&self) -> Shape { match self { Hw::Vtd(u) => u.shape, Hw::Amd(v) => v.shape } }
    fn name(&self) -> (&'static str, u64) { match self { Hw::Vtd(u) => ("VT-d", u.at()), Hw::Amd(v) => ("AMD-Vi", v.at()) } }
    /// Changes what a device reaches. True once the unit confirmed that nothing of domain `was` is left in its caches.
    fn set(&mut self, b: Bdf, r: Route, was: u16) -> bool { match self { Hw::Vtd(u) => u.set(b, r), Hw::Amd(v) => v.set(b, r, was) } }
    /// Drops the cached translations of a domain (VT-d: of all). False if the unit did not confirm it.
    fn invalidate(&mut self, did: u16) -> bool { match self { Hw::Vtd(u) => u.invalidate(), Hw::Amd(v) => v.invalidate(did) } }
    fn checks_interrupts(&self) -> bool { match self { Hw::Vtd(u) => u.checks_interrupts(), Hw::Amd(_) => true } }
    fn interrupt(&mut self, b: Bdf, i: usize, to: Option<(u8, u8)>) -> Option<Message> { match self { Hw::Vtd(u) => u.interrupt(b, i, to), Hw::Amd(v) => v.interrupt(b, i, to) } }
    fn resume(&mut self) -> bool { match self { Hw::Vtd(u) => u.resume(), Hw::Amd(v) => v.resume() } }
    fn faults(&mut self) -> Vec<String> { match self { Hw::Vtd(u) => u.faults(), Hw::Amd(v) => v.faults() } }
    #[cfg(feature = "test-serial")]
    fn route(&self, b: Bdf) -> Route { match self { Hw::Vtd(u) => u.route(b), Hw::Amd(v) => v.route(b).0 } }
}

struct Unit {
    hw: Hw,
    /// Confined devices.
    domains: Vec<Domain>,
    faults: u64,
}

impl Unit {
    /// The lowest domain id no confined device uses. An id is free again only after its device was blocked and the
    /// invalidation confirmed, so no translation tagged with it is left.
    fn free_did(&self) -> Option<u16> {
        (2..self.hw.domain_ids().min(1 << 16)).map(|d| d as u16).find(|d| !self.domains.iter().any(|x| x.did == *d))
    }
}

static UNIT: Mutex<Option<Unit>> = Mutex::new(None);
/// A table that names remapping hardware makes DMA isolation mandatory. If parsing or hardware setup fails,
/// ring-3 device drivers remain stopped rather than silently running without an IOMMU.
static REQUIRED: AtomicBool = AtomicBool::new(false);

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
    /// Maximum physical address width the firmware's table gives.
    host_bits: u8,
    /// Entries as AMD-Vi has them (else VT-d); the levels and their indexes are the same.
    amd: bool,
}
impl Shape {
    /// The first address that is too high: for the machine, or for tables of this many levels.
    fn limit(&self) -> u64 { 1 << self.host_bits.min(12 + 9 * self.levels).min(52) }
    fn leaf(&self, phys: u64, write: bool) -> u64 { if self.amd { amdvi::leaf(phys, write) } else { phys | 1 | if write { 2 } else { 0 } } }
    fn inner(&self, at: u64, level: u64) -> u64 { if self.amd { amdvi::inner(at, level) } else { at | 3 } }
}

/// A device with a DMA domain of its own. It leaves the unit's list, and its tables are freed, only in `block`: after
/// its entry was cleared and the unit confirmed the invalidation.
struct Domain { bdf: Bdf, did: u16, tables: Tables, state: DmaDomainState }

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

impl Tables {
    /// Clears leaf mappings for `[phys, phys + len)`. Intermediate tables are retained for reuse.
    fn unmap(&self, phys: u64, len: u64) -> bool {
        if len == 0 { return false; }
        let Some(raw_end) = phys.checked_add(len) else { return false; };
        if raw_end > self.shape.limit() { return false; }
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
        if raw_end > self.shape.limit() { return false; }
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
                    mmio::w64(e, self.shape.inner(at, (sh - 12) / 9));
                    flush(e, 8);
                    self.pages.push(n);
                    at
                };
            }
            let e = t + ((a >> 12) & 511) * 8;
            mmio::w64(e, self.shape.leaf(a, write));
            flush(e, 8);
            a += 4096;
        }
        true
    }
}

/// Builds the tables and turns remapping on. Returns the boot log line. `dmar`, `ivrs`: the firmware's tables, if it
/// has them (a machine has one or none).
pub fn init(dmar: Option<&[u8]>, ivrs: Option<&[u8]>, ram_top: u64) -> String {
    REQUIRED.store(dmar.is_some() || ivrs.is_some(), Ordering::Release);
    let open: Vec<Bdf> = crate::drivers::pci::scan().iter().filter(|d| d.class == 3).map(|d| (d.bus, d.dev, d.func)).collect();
    let made = match (dmar, ivrs) {
        (Some(t), _) => vtd::Unit::new(t, &open, ram_top).map(|(u, l)| (Hw::Vtd(u), l)),
        (_, Some(t)) => amdvi::Vi::new(t, &open).map(|(v, l)| (Hw::Amd(v), l)),
        _ => return String::from("[info] iommu: no DMAR or IVRS table; ring-3 drivers can reach all memory by DMA"),
    };
    let (hw, line) = match made { Ok(m) => m, Err(l) => return l };
    let how = match &hw { Hw::Vtd(u) if !u.sl_pass() => "in an identity domain over RAM", _ => "in pass-through" };
    *UNIT.lock() = Some(Unit { hw, domains: Vec::new(), faults: 0 });
    format!("[ ok ] iommu: {}; a device reaches only its driver's DMA memory, one without a driver none; {} display device(s) {} until a driver starts", line, open.len(), how)
}

/// After S3 the unit has lost its registers: hand it the same tables again, while the devices' bus mastering is still off.
/// Whether they may have it back: if the unit does not return, nothing stands between them and memory any more, so it
/// stays off, and the unit counts as failed, so no driver starts or gets DMA memory again (`required`).
pub fn resume() -> bool {
    let mut g = UNIT.lock();
    // A previous resume/setup failure must not become a success merely because UNIT is now empty.
    let Some(u) = g.as_mut() else { return !required() };
    let ok = (0..2).any(|_| u.hw.resume());
    // Its tables stay allocated: nothing says the unit stopped walking them.
    if !ok { core::mem::forget(g.take()); }
    drop(g);
    crate::serial::write_line(if ok { "[ ok ] iommu: translation back on after sleep" } else { "[fail] iommu: the unit did not come back after sleep; devices keep their DMA turned off" });
    ok
}

pub fn active() -> bool { UNIT.lock().is_some() }
/// Whether there is a unit that everything `bdf` reads and writes goes through.
pub fn covers(bdf: Bdf) -> bool { UNIT.lock().as_ref().is_some_and(|u| u.hw.covers(bdf)) }
/// Whether firmware requires DMA remapping, including when the advertised unit failed to initialize.
pub fn required() -> bool { REQUIRED.load(Ordering::Acquire) }
/// True only for a hardware-confirmed active domain, never for a retained
/// record after a failed installation, invalidation or temporary hold.
pub fn confines(bdf: Bdf) -> bool {
    UNIT.lock().as_ref().is_some_and(|u| u.domains.iter().any(|d| d.bdf == bdf && d.state.permits_mapping()))
}
/// A domain's allocation is retained until block is confirmed. Used for
/// cleanup, not as evidence of isolation.
pub fn has_domain(bdf: Bdf) -> bool {
    UNIT.lock().as_ref().is_some_and(|u| u.domains.iter().any(|d| d.bdf == bdf))
}

/// Confines a device to an empty domain (call before its driver gets any DMA memory). None if the unit does
/// not translate that device's DMA.
pub fn confine(bdf: Bdf) -> Result<Option<u16>, String> {
    let mut g = UNIT.lock();
    let Some(u) = g.as_mut() else { return Err(String::from("no IOMMU")) };
    if !u.hw.covers(bdf) { return Ok(None); }
    // The domain of a driver that ended is still there when the unit did not confirm its end (`block`). It maps the
    // old driver's memory, and the next successful `block` removes it: never a new driver's domain.
    if u.domains.iter().any(|d| d.bdf == bdf) { return Err(String::from("its previous driver's domain is not confirmed closed yet")); }
    let did = u.free_did().ok_or_else(|| format!("all {} DMA domains are in use", u.hw.domain_ids()))?;
    let tables = Tables::new(u.hw.shape()).ok_or_else(|| String::from("no memory"))?;
    // Without an allocated domain the function could still be in the
    // firmware display OPEN route. Invalidate that old tag (not the fresh
    // DID) when switching. A previously blocked route has no usable leaves.
    let ok = u.hw.set(bdf, Route::Domain(tables.root(), did), OPEN_DID);
    // If not, the entry may or may not be in use, so its (empty) table and id stay taken; `block` may clear it later.
    u.domains.push(Domain { bdf, did, tables, state: DmaDomainState::installed(ok) });
    if !ok { return Err(String::from("invalidation timed out")); }
    Ok(Some(did))
}

/// Lets a confined device reach `[phys, phys + len)`.
pub fn allow(bdf: Bdf, phys: u64, len: u64, write: bool) -> bool {
    let mut g = UNIT.lock();
    let Some(u) = g.as_mut() else { return !REQUIRED.load(Ordering::Acquire) };
    let Some(d) = u.domains.iter_mut().find(|d| d.bdf == bdf) else { return !u.hw.covers(bdf) };
    if !d.state.permits_mapping() { return false; }
    let did = d.did;
    let ok = d.tables.map(phys, len, write) && u.hw.invalidate(did);
    d.state.acknowledge_mapping(ok);
    ok
}

/// Revokes a just-installed DMA range. The caller may release its backing memory only when this
/// returns true, which means both the leaf entries were cleared and the IOTLB invalidation completed.
pub fn deny(bdf: Bdf, phys: u64, len: u64) -> bool {
    let mut g = UNIT.lock();
    // If advertised hardware was lost, stale translations cannot be ruled out.
    let Some(u) = g.as_mut() else { return !required() };
    let Some(d) = u.domains.iter_mut().find(|d| d.bdf == bdf) else { return !u.hw.covers(bdf) };
    let did = d.did;
    let ok = d.tables.unmap(phys, len) && u.hw.invalidate(did);
    // Still attempt range revocation after a partial grant. A previously
    // uncertain route may have stale OPEN translations, so the caller
    // must keep the allocation pinned until full block is confirmed.
    d.state.acknowledge_revocation(ok)
}

/// Blocks a device's DMA altogether (its driver ended) and frees its domain's tables once that is confirmed.
/// False if the unit did not confirm the invalidation: the device may still reach its old mappings for a while,
/// so their memory must not be reused yet.
pub fn block(bdf: Bdf) -> bool {
    let mut g = UNIT.lock();
    let Some(u) = g.as_mut() else { return !REQUIRED.load(Ordering::Acquire) };
    let Some(at) = u.domains.iter().position(|d| d.bdf == bdf) else {
        // No allocated domain does not imply a blocked device: firmware
        // display functions may still be open. For an uncovered function
        // the caller must independently confirm PCI bus mastering off.
        return !u.hw.covers(bdf) || u.hw.set(bdf, Route::Blocked, OPEN_DID);
    };
    let did = u.domains[at].did;
    let uncertain = u.domains[at].state == DmaDomainState::Uncertain;
    // A failed initial transition may have left either old OPEN
    // translations or fresh-domain translations cached. Retire both
    // before freeing the pinned domain tables or making its DID reusable.
    let ok = u.hw.set(bdf, Route::Blocked, did) &&
        (!uncertain || u.hw.invalidate(OPEN_DID));
    if !ok {
        u.domains[at].state = DmaDomainState::Uncertain;
        return false;
    }
    drop(u.domains.swap_remove(at));
    true
}

/// Whether devices can raise only the interrupts the kernel gave them (`interrupt`), however they write a message.
pub fn checks_interrupts() -> bool { UNIT.lock().as_ref().is_some_and(|u| u.hw.checks_interrupts()) }

/// Lets a device raise `vector` on the CPU with APIC id `cpu`, as the `i`th interrupt in use, and returns the message it
/// must send for that. None if the unit did not take it. Only where interrupts are checked.
pub fn interrupt(bdf: Bdf, i: usize, vector: u8, cpu: u8) -> Option<Message> { UNIT.lock().as_mut()?.hw.interrupt(bdf, i, Some((vector, cpu))) }

/// Takes the `i`th interrupt back from a device. False if the unit did not confirm it.
pub fn no_interrupt(bdf: Bdf, i: usize) -> bool {
    let mut g = UNIT.lock();
    let Some(u) = g.as_mut() else { return !required() };
    !u.hw.checks_interrupts() || u.hw.interrupt(bdf, i, None).is_some()
}

/// Cuts a confined device off from all memory (`on`), or gives it its own domain back, keeping the domain's
/// mappings. For the IOMMU self-test, which checks that a blocked device really is blocked. False when the
/// device has no domain of its own.
pub fn hold(bdf: Bdf, on: bool) -> bool {
    let mut g = UNIT.lock();
    let Some(u) = g.as_mut() else { return false };
    let Some(d) = u.domains.iter_mut().find(|d| d.bdf == bdf) else { return false };
    if !d.state.may_hold(on) { return false; }
    let ok = u.hw.set(bdf, if on { Route::Blocked } else { Route::Domain(d.tables.root(), d.did) }, d.did);
    d.state.acknowledge_hold(on, ok);
    ok
}

/// What the tables the unit walks say about each of `devs`: (blocked, confined to a domain of its own, open).
#[cfg(feature = "test-serial")]
pub fn posture(devs: &[Bdf]) -> Option<(usize, usize, Vec<Bdf>)> {
    let g = UNIT.lock();
    let u = g.as_ref()?;
    let (mut blocked, mut confined, mut open) = (0, 0, Vec::new());
    for &bdf in devs {
        if u.domains.iter().any(|d| d.bdf == bdf && d.state == DmaDomainState::Uncertain) {
            open.push(bdf);
            continue;
        }
        match u.hw.route(bdf) {
            Route::Blocked => blocked += 1,
            Route::Domain(root, did) if u.domains.iter().any(|d| d.bdf == bdf && d.did == did && d.tables.root() == root && d.state.permits_mapping()) => confined += 1,
            _ => open.push(bdf),
        }
    }
    Some((blocked, confined, open))
}

/// Reads and clears recorded DMA faults.
pub fn faults() -> Vec<String> {
    let mut g = UNIT.lock();
    let Some(u) = g.as_mut() else { return Vec::new() };
    let v = u.hw.faults();
    u.faults += v.len() as u64;
    v
}

pub fn report() -> Vec<String> {
    let g = UNIT.lock();
    let Some(u) = g.as_ref() else { return alloc::vec![String::from(if REQUIRED.load(Ordering::Acquire) { "  iommu    required but unavailable; PCI driver DMA is blocked" } else { "  iommu    off" })] };
    let (name, at) = u.hw.name();
    let mut v = alloc::vec![format!("  iommu    {} at {:#x}, {} confined device(s), {} blocked DMA access(es) so far", name, at, u.domains.iter().filter(|d| d.state.permits_mapping()).count(), u.faults)];
    for Domain { bdf: (b, d, f), did, state, .. } in &u.domains {
        v.push(format!("           {:02x}:{:02x}.{} in domain {} ({:?})", b, d, f, did, state));
    }
    v
}
