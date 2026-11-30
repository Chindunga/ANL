//! User-mode drivers.
//!
//! Drivers are ordinary signed ring-3 programs that ship with the userland on
//! the installation media (`/aurora/drivers`). At boot the kernel verifies
//! and stages packages, then binds a match from the driver store.
//! A driver gets exactly one device:
//!
//! * its ids and BARs (`dev`), its own configuration registers (`cfg`, BARs
//!   read-only), and its memory BARs mapped uncached into its address space
//!   (`map`);
//! * physically contiguous DMA memory (`dma`, at most 16 MiB) and the
//!   physical address of it (`phys`);
//! * for display drivers, the RAM screen buffer the desktop draws into and
//!   the area drawn since it last asked (`screen`).
//!
//! It gets no console, no files and no Aura calls. If it ends or crashes,
//! bus mastering is switched off before its memory is freed, and the kernel
//! starts it again (three times at most).
use crate::drivers::pci;
use crate::paging;
use crate::proc::{self, DEV_BASE, DMA_BASE, SCREEN_BASE};
use crate::video::SCREEN;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use x86_64::instructions::interrupts::without_interrupts;

/// Folder on the installation media and on the installed system.
pub const MEDIA_DIR: &str = "/aurora/drivers";
pub const SYSTEM_DIR: &str = "/system/drivers/store";
const DMA_LIMIT: usize = 16 << 20;
const MAX_RESTARTS: u32 = 3;
const NATIVE_PROBE_NAME: &str = "intel-hsw-probe";
/// Drivers run as this account; it owns no files.
pub const DRIVER_UID: u32 = 900;

#[derive(Clone)]
pub struct Entry {
    pub name: String, pub file: String, pub id: aurora_drvpack::Id,
    pub version: u32, pub probe: bool, pub desc: String,
}

/// What a running driver may touch.
pub struct Grant {
    pub pid: u32, pub bus: u8, pub dev: u8, pub func: u8, pub vendor: u16, pub device: u16, pub irq: u8,
    pub bars: [(u64, u64, bool); 6], pub display: bool,
    probe_base: Option<u64>,
}
static GRANTS: spin::Mutex<Vec<Grant>> = spin::Mutex::new(Vec::new());
static VCS: spin::Mutex<crate::intel_media::Broker> = spin::Mutex::new(crate::intel_media::Broker::new());

/// Called from the syscall gate (scheduler lock held, interrupts off).
pub fn granted(pid: u32) -> bool { GRANTS.lock().iter().any(|g| g.pid == pid) }

pub fn dma_granted(pid: u32) -> bool { GRANTS.lock().iter().any(|g| g.pid == pid && g.probe_base.is_none()) }

/// `cfg`: one 32-bit register of the caller's own device.
pub fn cfg(pid: u32, off: u64, val: u64) -> u64 {
    let g = GRANTS.lock();
    let Some(g) = g.iter().find(|g| g.pid == pid) else { return u64::MAX };
    if g.probe_base.is_some() { return u64::MAX; }
    if off >= 256 || off % 4 != 0 { return u64::MAX; }
    if val == u64::MAX { return pci::read32(g.bus, g.dev, g.func, off as u8) as u64; }
    // Moving a BAR or the expansion ROM could point the device at RAM.
    if (0x10..0x28).contains(&off) || off == 0x30 { return u64::MAX; }
    pci::write32(g.bus, g.dev, g.func, off as u8, val as u32);
    0
}

/// `screen` ops 1 and 2 (op 0 is served by the kernel task).
pub fn screen(pid: u32, op: u64) -> u64 {
    if !GRANTS.lock().iter().any(|g| g.pid == pid && g.display) { return u64::MAX; }
    let mut s = SCREEN.lock();
    match op {
        1 => {
            if s.reset { s.reset = false; return 1 << 63; }
            match s.damage.take() {
                Some((x0, y0, x1, y1)) => { s.flushes += 1; (x0 as u64) | (y0 as u64) << 16 | (x1 as u64) << 32 | (y1 as u64) << 48 }
                None => 0,
            }
        }
        2 => { s.owner = pid; 0 }
        _ => u64::MAX,
    }
}

/// A task ended: stop its device's DMA, then forget the grant.
pub fn ended(pid: u32) {
    let g = without_interrupts(|| {
        let mut v = GRANTS.lock();
        v.iter().position(|g| g.pid == pid).map(|i| v.swap_remove(i))
    });
    if let Some(g) = g.filter(|g| g.probe_base.is_none()) {
        let c = pci::read32(g.bus, g.dev, g.func, 0x04);
        pci::write32(g.bus, g.dev, g.func, 0x04, (c & 0xFFFF) & !0x4);
        if g.display { without_interrupts(|| { let mut s = SCREEN.lock(); if s.owner == pid { s.owner = 0; s.announced = false; } }); }
    }
}

/// Serves the setup requests (`dev`, `map`, `dma`, `screen` op 0).
pub fn serve(media_topology: crate::intel_media::Topology, log: &mut dyn FnMut(String)) {
    for r in proc::take_driver() {
        let info = without_interrupts(|| GRANTS.lock().iter().find(|g| g.pid == r.pid).map(|g| (g.bus, g.dev, g.func, g.vendor, g.device, g.irq, g.bars, g.display, g.probe_base)));
        let Some((bus, dev, func, vendor, device, irq, bars, display, probe_base)) = info else { proc::answer(r.pid, |_| (u64::MAX, None)); continue };
        if r.op == proc::SYS_VCS_PROBE {
            // Only the signed live probe may ask, only for the root IGD, and
            // no user buffer, register, GPU address or batch enters this path.
            let value = if cfg!(feature = "native-gpu-probe") && probe_base.is_some()
                && (bus, dev, func, vendor, device) == (0, 2, 0, 0x8086, 0x0412)
                && (r.a, r.b, r.c) == (0, 0, 0) {
                use crate::arch::idt::TICKS;
                use core::sync::atomic::Ordering::Relaxed;
                let start = TICKS.load(Relaxed);
                VCS.lock().run(media_topology, &mut crate::intel_media::DisabledVcs,
                    || TICKS.load(Relaxed).saturating_sub(start) < 10) as u64
            } else { u64::MAX };
            proc::answer(r.pid, |_| (value, None));
            continue;
        }
        if r.op == proc::SYS_PROBE_READ {
            // Intel Haswell pipe A/B source size and primary plane control,
            // stride, programmed/live surface, and offset. No arbitrary MMIO.
            let value = match (probe_base, r.a) {
                (Some(base), 0x6001c | 0x6101c |
                    0x70180 | 0x70188 | 0x7019c | 0x701a4 | 0x701ac |
                    0x71180 | 0x71188 | 0x7119c | 0x711a4 | 0x711ac) =>
                    unsafe { core::ptr::read_volatile((base + r.a) as *const u32) as u64 },
                _ => u64::MAX,
            };
            proc::answer(r.pid, |_| (value, None));
            continue;
        }
        if probe_base.is_some() && r.op != proc::SYS_DEV {
            proc::answer(r.pid, |_| (u64::MAX, None));
            continue;
        }
        match r.op {
            proc::SYS_DEV => {
                let mut b = Vec::with_capacity(8 + 6 * 16);
                b.extend_from_slice(&vendor.to_le_bytes());
                b.extend_from_slice(&device.to_le_bytes());
                b.extend_from_slice(&[bus, dev, func, irq]);
                for (base, len, mem) in bars { b.extend_from_slice(&base.to_le_bytes()); b.extend_from_slice(&(len | if mem { 0 } else { 1 << 63 }).to_le_bytes()); }
                let (ptr, cap) = (r.a, r.b as usize);
                b.truncate(cap);
                let n = b.len() as u64;
                proc::answer(r.pid, |_| (n, Some((ptr, b))));
            }
            proc::SYS_MAP => {
                let i = r.a as usize;
                let ok = i < 6 && bars[i].2 && bars[i].1 > 0 && bars[i].1 <= 256 << 20;
                if !ok { log(format!("[deny] drivers: pid {} asked for BAR {} (not a memory BAR of its device)", r.pid, i)); proc::answer(r.pid, |_| (0, None)); continue; }
                let (base, len) = (bars[i].0, bars[i].1);
                let va = DEV_BASE + i as u64 * 0x1000_0000;
                paging::map_mmio(base, len);
                proc::answer(r.pid, |sp| { sp.map_device(va, base & !0xFFF, (len + (base & 0xFFF) + 0xFFF) & !0xFFF); (va + (base & 0xFFF), None) });
            }
            proc::SYS_DMA => {
                let pages = r.a as usize;
                proc::answer(r.pid, |sp| {
                    if pages == 0 || sp.dma_bytes + pages * 4096 > DMA_LIMIT { return (0, None); }
                    let va = DMA_BASE + sp.dma_bytes as u64;
                    match sp.map_dma(va, pages) { Some(_) => (va, None), None => (0, None) }
                });
            }
            proc::SYS_SCREEN => {
                let (phys, w, h) = without_interrupts(|| { let s = SCREEN.lock(); (s.phys, s.w, s.h) });
                if !display || phys == 0 { proc::answer(r.pid, |_| (u64::MAX, None)); continue; }
                let mut b = Vec::new();
                b.extend_from_slice(&SCREEN_BASE.to_le_bytes());
                b.extend_from_slice(&w.to_le_bytes());
                b.extend_from_slice(&h.to_le_bytes());
                let len = ((w as u64 * h as u64 * 4) + 0xFFF) & !0xFFF;
                let ptr = r.b;
                proc::answer(r.pid, |sp| { sp.map_shared(SCREEN_BASE, phys, len); (0, Some((ptr, b))) });
            }
            _ => proc::answer(r.pid, |_| (u64::MAX, None)),
        }
    }
}

/// A driver the kernel started.
pub struct Running { pub entry: Entry, pub image: Vec<u8>, pub slot: String, pub pid: u32, pub restarts: u32, pub dev: pci::Dev }

pub struct Drivers { pub list: Vec<Running>, pub media: Option<String>, pub installed: Vec<String> }

impl Drivers {
    pub const fn new() -> Drivers { Drivers { list: Vec::new(), media: None, installed: Vec::new() } }
    pub fn is_driver(&self, pid: u32) -> bool { self.list.iter().any(|d| d.pid == pid) }

    pub fn start_native_probe(&mut self, image: Option<Vec<u8>>, devices: &mut [pci::Dev],
                              verify: &dyn Fn(&str, &[u8]) -> Result<Vec<u8>, String>,
                              log: &mut dyn FnMut(String)) {
        let Some(image) = image else { return };
        let elf = match verify(NATIVE_PROBE_NAME, &image) {
            Ok(elf) => elf,
            Err(e) => { log(format!("[warn] native GPU live probe: {}", e)); return; }
        };
        log(String::from("[ ok ] native GPU live probe: signed Intel Haswell driver verified"));
        let Some(dev) = devices.iter_mut().find(|d| d.class == 3 && (d.vendor, d.device) == (0x8086, 0x0412)) else {
            log(String::from("[info] native GPU live probe: no supported GPU (8086:0412); retaining GOP"));
            return;
        };
        // Do not size BARs by writing to configuration space. Firmware has
        // already assigned the Haswell register aperture and enabled decode.
        let bar = dev.read(0x10);
        let base = dev.bar(0);
        if dev.read(0x04) & 2 == 0 || bar == u32::MAX || !matches!(bar & 7, 0 | 4) || base < 0x10_0000
            || base & 0xfff != 0 || base >= (1 << 47) - 0x72000 {
            log(String::from("[warn] native GPU live probe: firmware BAR0 unavailable; retaining GOP"));
            return;
        }
        paging::map_mmio(base + 0x60000, 0x12000);
        let pid = match proc::spawn_held(NATIVE_PROBE_NAME, &elf, DRIVER_UID, "driver") {
            Ok(pid) => pid,
            Err(e) => { log(format!("[warn] native GPU live probe: {}", e)); return; }
        };
        let grant = Grant { pid, bus: dev.bus, dev: dev.dev, func: dev.func, vendor: dev.vendor, device: dev.device,
            irq: dev.irq, bars: [(0, 0, false); 6], display: false, probe_base: Some(base) };
        without_interrupts(|| GRANTS.lock().push(grant));
        self.media = Some(String::from("UEFI boot volume"));
        let entry = Entry { name: NATIVE_PROBE_NAME.into(), file: NATIVE_PROBE_NAME.into(),
            id: aurora_drvpack::Id::Exact(dev.vendor, dev.device), version: 0,
            probe: true, desc: "Intel Haswell read-only display probe; firmware scanout retained".into() };
        self.list.push(Running { entry, image, slot: dev.slot(), pid, restarts: 0, dev: dev.clone() });
        log(format!("[ ok ] native GPU live probe: started {} for {} as pid {} (ring 3)", NATIVE_PROBE_NAME, dev.slot(), pid));
        proc::release(pid);
    }

    /// Starts (or restarts) one driver for its device.
    fn launch(d: &mut Running) -> Result<u32, String> {
        // Only verified package payloads reach this cache.
        let pid = proc::spawn_held(&d.entry.name, &d.image, DRIVER_UID, "driver")?;
        d.dev.enable();
        let bars = d.dev.bars();
        let g = Grant { pid, bus: d.dev.bus, dev: d.dev.dev, func: d.dev.func, vendor: d.dev.vendor, device: d.dev.device, irq: d.dev.irq, bars, display: true, probe_base: None };
        without_interrupts(|| GRANTS.lock().push(g));
        proc::release(pid);
        d.pid = pid;
        Ok(pid)
    }

    /// The desktop has one shared screen. Never override a working GOP.
    pub fn start(&mut self, packages: &[(Entry, Vec<u8>)], pci: &mut [pci::Dev], shadow: bool, log: &mut dyn FnMut(String)) {
        if !shadow { return; }
        let mut candidates = Vec::new();
        for (i, dev) in pci.iter().enumerate().filter(|(_, d)| d.driver == "uefi-gop") {
            // 0x2c is the subsystem ID register only for a type-0 header.
            let subsystem = if (dev.read(0x0c) >> 16) & 0x7f == 0 {
                let id = dev.read(0x2c);
                (!matches!(id as u16, 0 | 0xffff)).then_some((id as u16, (id >> 16) as u16))
            } else { None };
            let device = aurora_drvpack::Device { vendor: dev.vendor, device: dev.device,
                subsystem, class: dev.class, subclass: dev.subclass };
            for (entry, elf) in packages {
                if let Some(rank) = aurora_drvpack::rank(entry.id, entry.version, device) {
                    candidates.push((rank, &entry.file, i, entry, elf));
                }
            }
        }
        candidates.sort_unstable_by(|a, b| (a.0, a.1, a.2).cmp(&(b.0, b.1, b.2)));
        for (_, _, i, e, elf) in candidates {
            let dev = &mut pci[i];
            let mut r = Running { entry: e.clone(), image: elf.clone(), slot: dev.slot(), pid: 0, restarts: 0, dev: dev.clone() };
            match Self::launch(&mut r) {
                Ok(pid) => {
                    dev.driver = "user-mode driver";
                    let matched = match e.id {
                        aurora_drvpack::Id::Subsystem(..) => "exact PCI and subsystem ID",
                        aurora_drvpack::Id::Exact(..) => "exact PCI ID",
                        aurora_drvpack::Id::Compatible(..) => "compatible class",
                    };
                    log(format!("[ ok ] drivers: selected {} ({}, version {})", e.file, matched, e.version));
                    log(format!("[ ok ] drivers: started {} for {} {} as pid {} (ring 3, user driver, {} bytes)", e.name, r.slot, e.desc, pid, r.image.len()));
                    self.list.push(r);
                    return;
                }
                Err(err) => log(format!("[fail] drivers: {}: {}", e.name, err)),
            }
        }
        log(String::from("[warn] drivers: no usable staged display package"));
    }

    /// Restarts drivers that ended, up to three times each.
    pub fn watch(&mut self, log: &mut dyn FnMut(String)) {
        for d in self.list.iter_mut() {
            if d.entry.probe { continue; } // one snapshot; never rebind via the writable path
            if d.pid == 0 || proc::alive(d.pid) { continue; }
            let old = d.pid;
            // Wait until the old task was collected (its grant is gone, DMA off).
            if granted_now(old) { continue; }
            d.pid = 0;
            if d.restarts >= MAX_RESTARTS { log(format!("[fail] drivers: {} (pid {}) ended; not restarted again after {} restarts", d.entry.name, old, d.restarts)); continue; }
            d.restarts += 1;
            match Self::launch(d) {
                Ok(pid) => log(format!("[ ok ] drivers: {} (pid {}) ended; restarted as pid {} (restart {} of {})", d.entry.name, old, pid, d.restarts, MAX_RESTARTS)),
                Err(e) => log(format!("[fail] drivers: {} restart: {}", d.entry.name, e)),
            }
        }
    }

    pub fn report(&self) -> Vec<String> {
        let mut v = alloc::vec![format!("\u{5}  DRIVER        DEVICE    PID  STATE     RESTARTS  FROM")];
        for d in &self.list {
            let active = d.pid != 0 && proc::alive(d.pid);
            let st = if active { "running" } else if d.entry.probe { "exited" } else { "stopped" };
            let from = if d.entry.probe { "UEFI boot volume:/aurora/drivers" } else { SYSTEM_DIR };
            v.push(format!("  {:<13} {:<9} {:>3}  {:<9} {:>8}  {}/{}", d.entry.name, d.slot, d.pid, st, d.restarts, from, d.entry.file));
            v.push(format!("\u{2}                {}, ring 3, {} bytes, signed", d.entry.desc, d.image.len()));
        }
        if self.list.is_empty() { v.push(String::from("\u{2}  no user-mode drivers running")); }
        for file in &self.installed { v.push(format!("\u{2}  staged: {}", file)); }
        match &self.media { Some(m) => v.push(format!("\u{2}  installation media: {}{}", m, MEDIA_DIR)), None => v.push(String::from("\u{2}  installation media: not found at boot")) }
        let (owner, flushes) = without_interrupts(|| { let s = SCREEN.lock(); (s.owner, s.flushes) });
        if owner != 0 { v.push(format!("\u{2}  screen shown by pid {} ({} updates)", owner, flushes)); }
        v
    }
}

fn granted_now(pid: u32) -> bool { without_interrupts(|| granted(pid)) }

/// After wake from sleep: display drivers set their device up again.
pub fn resume() { without_interrupts(|| { let mut s = SCREEN.lock(); s.reset = true; s.damage = Some((0, 0, s.w, s.h)); }) }
