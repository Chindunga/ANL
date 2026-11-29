//! User-mode drivers.
//!
//! Drivers are ordinary signed ring-3 programs that ship with the userland on
//! the installation media (`/aurora/drivers` on the boot volume, listed in
//! `drivers.conf`). At boot the kernel copies new or changed ones into
//! `/system/drivers` on the root volume, then starts the driver of every PCI
//! device it matches. A driver gets exactly one device:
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
pub const SYSTEM_DIR: &str = "/system/drivers";
const DMA_LIMIT: usize = 16 << 20;
const MAX_RESTARTS: u32 = 3;
/// Drivers run as this account; it owns no files.
pub const DRIVER_UID: u32 = 900;

/// One line of drivers.conf: `name  vendor:device  class  description`.
#[derive(Clone)]
pub struct Entry { pub name: String, pub vendor: u16, pub device: u16, pub class: String, pub desc: String }

pub fn parse_conf(text: &str) -> Vec<Entry> {
    let mut v = Vec::new();
    for l in text.lines() {
        let l = l.trim();
        if l.is_empty() || l.starts_with('#') { continue; }
        let mut it = l.split_whitespace();
        let (Some(name), Some(id), Some(class)) = (it.next(), it.next(), it.next()) else { continue };
        let Some((vs, ds)) = id.split_once(':') else { continue };
        let (Ok(vendor), Ok(device)) = (u16::from_str_radix(vs, 16), u16::from_str_radix(ds, 16)) else { continue };
        if name.contains('/') || name.starts_with('.') { continue; }
        let desc: Vec<&str> = it.collect();
        v.push(Entry { name: name.into(), vendor, device, class: class.into(), desc: desc.join(" ") });
    }
    v
}

/// What a running driver may touch.
pub struct Grant {
    pub pid: u32, pub bus: u8, pub dev: u8, pub func: u8, pub vendor: u16, pub device: u16, pub irq: u8,
    pub bars: [(u64, u64, bool); 6], pub display: bool,
}
static GRANTS: spin::Mutex<Vec<Grant>> = spin::Mutex::new(Vec::new());

/// Called from the syscall gate (scheduler lock held, interrupts off).
pub fn granted(pid: u32) -> bool { GRANTS.lock().iter().any(|g| g.pid == pid) }

/// `cfg`: one 32-bit register of the caller's own device.
pub fn cfg(pid: u32, off: u64, val: u64) -> u64 {
    let g = GRANTS.lock();
    let Some(g) = g.iter().find(|g| g.pid == pid) else { return u64::MAX };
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
    if let Some(g) = g {
        let c = pci::read32(g.bus, g.dev, g.func, 0x04);
        pci::write32(g.bus, g.dev, g.func, 0x04, (c & 0xFFFF) & !0x4);
        if g.display { without_interrupts(|| { let mut s = SCREEN.lock(); if s.owner == pid { s.owner = 0; s.announced = false; } }); }
    }
}

/// Serves the setup requests (`dev`, `map`, `dma`, `screen` op 0).
pub fn serve(log: &mut dyn FnMut(String)) {
    for r in proc::take_driver() {
        let info = without_interrupts(|| GRANTS.lock().iter().find(|g| g.pid == r.pid).map(|g| (g.bus, g.dev, g.func, g.vendor, g.device, g.irq, g.bars, g.display)));
        let Some((bus, dev, func, vendor, device, irq, bars, display)) = info else { proc::answer(r.pid, |_| (u64::MAX, None)); continue };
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

    /// Starts (or restarts) one driver for its device.
    fn launch(d: &mut Running, verify: &dyn Fn(&str, &[u8]) -> Result<Vec<u8>, String>) -> Result<u32, String> {
        let elf = verify(&d.entry.name, &d.image)?;
        let pid = proc::spawn_held(&d.entry.name, &elf, DRIVER_UID, "driver")?;
        d.dev.enable();
        let bars = d.dev.bars();
        let g = Grant { pid, bus: d.dev.bus, dev: d.dev.dev, func: d.dev.func, vendor: d.dev.vendor, device: d.dev.device, irq: d.dev.irq, bars, display: d.entry.class == "display" };
        without_interrupts(|| GRANTS.lock().push(g));
        proc::release(pid);
        d.pid = pid;
        Ok(pid)
    }

    /// Starts the driver of every matching PCI device. Display drivers only
    /// start when the screen is a RAM buffer (the firmware gave no framebuffer).
    pub fn start(&mut self, conf: &[Entry], images: &mut dyn FnMut(&str) -> Option<Vec<u8>>, pci: &mut [pci::Dev], shadow: bool,
                 verify: &dyn Fn(&str, &[u8]) -> Result<Vec<u8>, String>, log: &mut dyn FnMut(String)) {
        for e in conf {
            let Some(dev) = pci.iter_mut().find(|p| p.vendor == e.vendor && p.device == e.device) else {
                log(format!("[info] drivers: {} ({:04x}:{:04x}) installed, no such device in this machine", e.name, e.vendor, e.device));
                continue;
            };
            if e.class == "display" && !shadow {
                log(format!("[info] drivers: {} not started: the firmware framebuffer already drives the screen", e.name));
                continue;
            }
            let Some(image) = images(&e.name) else { log(format!("[fail] drivers: {}{}/{} missing", "", SYSTEM_DIR, e.name)); continue };
            let mut r = Running { entry: e.clone(), image, slot: dev.slot(), pid: 0, restarts: 0, dev: dev.clone() };
            match Self::launch(&mut r, verify) {
                Ok(pid) => {
                    dev.driver = "user-mode driver";
                    log(format!("[ ok ] drivers: started {} for {} {} as pid {} (ring 3, user driver, {} bytes)", e.name, r.slot, e.desc, pid, r.image.len()));
                    self.list.push(r);
                }
                Err(err) => log(format!("[fail] drivers: {}: {}", e.name, err)),
            }
        }
    }

    /// Restarts drivers that ended, up to three times each.
    pub fn watch(&mut self, verify: &dyn Fn(&str, &[u8]) -> Result<Vec<u8>, String>, log: &mut dyn FnMut(String)) {
        for d in self.list.iter_mut() {
            if d.pid == 0 || proc::alive(d.pid) { continue; }
            let old = d.pid;
            // Wait until the old task was collected (its grant is gone, DMA off).
            if granted_now(old) { continue; }
            d.pid = 0;
            if d.restarts >= MAX_RESTARTS { log(format!("[fail] drivers: {} (pid {}) ended; not restarted again after {} restarts", d.entry.name, old, d.restarts)); continue; }
            d.restarts += 1;
            match Self::launch(d, verify) {
                Ok(pid) => log(format!("[ ok ] drivers: {} (pid {}) ended; restarted as pid {} (restart {} of {})", d.entry.name, old, pid, d.restarts, MAX_RESTARTS)),
                Err(e) => log(format!("[fail] drivers: {} restart: {}", d.entry.name, e)),
            }
        }
    }

    pub fn report(&self) -> Vec<String> {
        let mut v = alloc::vec![format!("\u{5}  DRIVER        DEVICE    PID  STATE     RESTARTS  FROM")];
        for d in &self.list {
            let st = if d.pid != 0 && proc::alive(d.pid) { "running" } else { "stopped" };
            v.push(format!("  {:<13} {:<9} {:>3}  {:<9} {:>8}  {}/{}", d.entry.name, d.slot, d.pid, st, d.restarts, SYSTEM_DIR, d.entry.name));
            v.push(format!("\u{2}                {}, ring 3, {} bytes, signed", d.entry.desc, d.image.len()));
        }
        if self.list.is_empty() { v.push(String::from("\u{2}  no user-mode drivers running")); }
        match &self.media { Some(m) => v.push(format!("\u{2}  installation media: {}{}", m, MEDIA_DIR)), None => v.push(String::from("\u{2}  installation media: not found at boot")) }
        let (owner, flushes) = without_interrupts(|| { let s = SCREEN.lock(); (s.owner, s.flushes) });
        if owner != 0 { v.push(format!("\u{2}  screen shown by pid {} ({} updates)", owner, flushes)); }
        v
    }
}

fn granted_now(pid: u32) -> bool { without_interrupts(|| granted(pid)) }

/// After wake from sleep: display drivers set their device up again.
pub fn resume() { without_interrupts(|| { let mut s = SCREEN.lock(); s.reset = true; s.damage = Some((0, 0, s.w, s.h)); }) }
