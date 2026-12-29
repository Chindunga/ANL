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
use crate::arch::cpu;
use crate::drivers::{busmaster, mmio, pci};
use crate::paging;
use crate::proc::{self, DEV_BASE, DMA_BASE, LAYER_BASE, SCREEN_BASE};
use crate::video::SCREEN;
use aurora_gfx::damage::Region;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use crate::irqstorm::{self, Act, Storms};
use x86_64::instructions::interrupts::without_interrupts;

/// Folder on the installation media and on the installed system.
pub const MEDIA_DIR: &str = "/aurora/drivers";
pub const SYSTEM_DIR: &str = "/system/drivers/store";
/// The admin's DMA policy: a line `iommu=required` keeps driver packages off when no IOMMU confines devices.
pub const DMA_POLICY_FILE: &str = "/system/drivers/dma-policy";
const DMA_LIMIT: usize = 16 << 20;
const MAX_RESTARTS: u32 = 3;
const NATIVE_PROBE_NAME: &str = "intel-hsw-probe";
/// Drivers run as this account; it owns no files.
pub const DRIVER_UID: u32 = 900;

#[derive(Clone)]
pub struct Entry {
    pub name: String, pub file: String, pub id: aurora_drvpack::Id,
    pub version: u32, pub probe: bool, pub desc: String,
    /// Signed copy built into the kernel image (storage drivers: the store is on the disk they serve).
    pub builtin: bool,
}

/// What a running driver may touch.
pub struct Grant {
    pub pid: u32, pub bus: u8, pub dev: u8, pub func: u8, pub vendor: u16, pub device: u16, pub irq: u8,
    pub bars: [(u64, u64, bool); 6], pub display: bool,
    /// A network driver: its DMA mailbox (physical = kernel address) once registered.
    pub nic: bool, mailbox: Option<u64>,
    /// A storage driver (its mailbox, once registered, is the `sysabi::blk` one).
    pub blk: bool,
    /// A sound driver (its mailbox is the `sysabi::snd` one).
    pub snd: bool,
    /// A USB host driver: `mailbox` is its `blk` one (sticks), `usb_box` the `sysabi::usb` one (input, devices).
    pub usb: bool, usb_box: Option<u64>,
    /// The PS/2 driver: no PCI function behind it (bdf `PS2_BDF`), ports 0x60 and 0x64 only, and its
    /// `usb_box` carries raw controller bytes.
    pub ps2: bool,
    /// A legacy character device (printer port or second serial port): no PCI function, eight I/O ports, and
    /// `usb_box` is its `sysabi::chr` mailbox.
    pub chr: bool,
    /// A platform-management driver (IPMI system interface): `usb_box` is its `sysabi::sensor` mailbox.
    pub sensor: bool,
    /// The device interrupt the kernel set up for the driver (see `uirq`).
    pub irqs: crate::uirq::Irq,
    probe_base: Option<u64>,
}
/// The made-up address of the i8042 (no PCI function has device 0xFF or function 0xFF).
pub const PS2_BDF: (u8, u8, u8) = (0xFF, 0xFF, 0xFF);
/// Made-up addresses of the legacy character devices, and their I/O ports.
pub const LPT_BDF: (u8, u8, u8) = (0xFF, 0xFE, 0);
pub const COM2_BDF: (u8, u8, u8) = (0xFF, 0xFD, 0);
pub const LPT_PORT: u64 = 0x378;
pub const COM2_PORT: u64 = 0x2F8;
const COM2_LINE: u8 = 3;
/// The PS/2 driver's pid, for the IRQ1/IRQ12 handlers (0: none).
static PS2_PID: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

/// IRQ1 or IRQ12: the controller has a byte. The handler leaves it there and wakes the driver, which
/// reads it (the edge-triggered line stays quiet until then).
pub fn ps2_irq() {
    let pid = PS2_PID.load(core::sync::atomic::Ordering::Relaxed);
    if pid != 0 { proc::nudge(pid); }
}
static GRANTS: crate::klock::Mutex<Vec<Grant>> = crate::klock::Mutex::new(Vec::new());
static VCS: crate::klock::Mutex<crate::intel_media::Broker> = crate::klock::Mutex::new(crate::intel_media::Broker::new());

/// Called from the syscall gate (scheduler lock held, interrupts off).
pub fn granted(pid: u32) -> bool { GRANTS.lock().iter().any(|g| g.pid == pid) }

/// The pid of the driver granted the PCI function `bdf`, if one is.
pub fn driver_of(bdf: (u8, u8, u8)) -> Option<u32> {
    without_interrupts(|| GRANTS.lock().iter().find(|g| (g.bus, g.dev, g.func) == bdf && !g.ps2 && !g.chr).map(|g| g.pid))
}

/// A one-line description of what driver `pid` was granted: its device, the BARs it may map or reach by port,
/// whether its DMA is confined by the IOMMU, and the mailboxes it registered. `None` if it is not a driver.
pub fn grant_of(pid: u32) -> Option<String> {
    let line = without_interrupts(|| {
        let g = GRANTS.lock();
        let g = g.iter().find(|g| g.pid == pid)?;
        let dev = if g.ps2 { String::from("i8042") } else if g.chr { format!("io {:#x}", g.bars[0].0) }
            else { format!("{:02x}:{:02x}.{} {:04x}:{:04x}", g.bus, g.dev, g.func, g.vendor, g.device) };
        let bars: Vec<String> = g.bars.iter().filter(|b| b.1 > 0).map(|&(base, len, mem)| format!("{}{:#x}+{:#x}", if mem { "mem " } else { "io " }, base, len)).collect();
        let mut boxes = Vec::new();
        if g.mailbox.is_some() { boxes.push(if g.nic { "net" } else { "blk" }); }
        if g.usb_box.is_some() { boxes.push(if g.ps2 { "ps2" } else if g.chr { "chr" } else { "usb" }); }
        if g.display { boxes.push("screen"); }
        if g.snd { boxes.push("snd"); }
        Some((dev, bars, boxes, (g.bus, g.dev, g.func), g.probe_base.is_some(), g.ps2 || g.chr))
    })?;
    let (dev, bars, boxes, bdf, probe, legacy) = line;
    let dma = if probe { "probe, no DMA" } else if legacy { "no DMA" } else if crate::iommu::confines(bdf) { "DMA confined" } else { "DMA not confined" };
    Some(format!("{} [{}] {}{}", dev, bars.join(" "), dma, if boxes.is_empty() { String::new() } else { format!(", mailbox {}", boxes.join("+")) }))
}

/// True only when a driver actually reports ready, not just when it allocates its mailbox.
fn serving(pid: u32) -> bool {
    use proc::sysabi::{blk, chr, nic, sensor, snd, usb};
    let owner = without_interrupts(|| SCREEN.lock().owner);
    let ready = |base: Option<u64>, magic: u32, m, r| base.is_some_and(|b| mmio::rd32(b, m) == magic && mmio::rd32(b, r) == 1);
    without_interrupts(|| GRANTS.lock().iter().any(|g| {
        if g.pid != pid { return false; }
        if g.display { return owner == pid; }
        if g.usb { return ready(g.mailbox, blk::MAGIC, blk::O_MAGIC, blk::O_READY) && ready(g.usb_box, usb::MAGIC, usb::O_MAGIC, usb::O_READY); }
        if g.ps2 { return ready(g.usb_box, usb::MAGIC, usb::O_MAGIC, usb::O_READY); }
        if g.chr { return ready(g.usb_box, chr::MAGIC, chr::O_MAGIC, chr::O_READY); }
        if g.sensor { return ready(g.usb_box, sensor::MAGIC, sensor::O_MAGIC, sensor::O_READY); }
        if g.blk { return ready(g.mailbox, blk::MAGIC, blk::O_MAGIC, blk::O_READY); }
        if g.nic { return ready(g.mailbox, nic::MAGIC, nic::O_MAGIC, nic::O_READY); }
        if g.snd { return ready(g.mailbox, snd::MAGIC, snd::O_MAGIC, snd::O_READY); }
        g.probe_base.is_some()
    }))
}

/// Boot/restart watchdog is for drivers with a defined readiness protocol.
fn has_ready_protocol(d: &pci::Dev) -> bool {
    matches!((d.class, d.subclass), (1, 4 | 6 | 8) | (2 | 3, _) | (4, 3) | (0x0C, 3 | 7))
        || matches!((d.bus, d.dev, d.func), PS2_BDF | LPT_BDF | COM2_BDF)
}
const START_TIMEOUT_MS: u64 = 30_000;

/// A bounded broker wait even if CPU 0's timer cannot deliver ticks. TSC is calibrated by proc;
/// an uncalibrated boot uses a finite poll count as a fail-closed fallback.
pub struct WaitLimit { start: u64, cycles: u64, ticks: u64, polls: u64 }
impl WaitLimit {
    pub fn new(ticks: u64) -> Self {
        Self { start: crate::arch::idt::TICKS.load(core::sync::atomic::Ordering::Relaxed),
            cycles: crate::entropy::tsc(), ticks, polls: 0 }
    }
    pub fn expired(&mut self) -> bool {
        self.polls = self.polls.saturating_add(1);
        crate::driver_guard::wait_expired(
            crate::arch::idt::TICKS.load(core::sync::atomic::Ordering::Relaxed).saturating_sub(self.start),
            crate::entropy::tsc().wrapping_sub(self.cycles), proc::tsc_per_us(), self.ticks, self.polls)
    }
}


pub fn dma_granted(pid: u32) -> bool { GRANTS.lock().iter().any(|g| g.pid == pid && g.probe_base.is_none()) }

/// `cfg`: one 32-bit register of the caller's own device.
pub fn cfg(pid: u32, off: u64, val: u64) -> u64 {
    let g = GRANTS.lock();
    let Some(g) = g.iter().find(|g| g.pid == pid) else { return u64::MAX };
    if g.probe_base.is_some() || g.ps2 || g.chr || !crate::driver_guard::valid_bdf(g.dev, g.func) { return u64::MAX; }
    if off >= 256 || off % 4 != 0 { return u64::MAX; }
    if val == u64::MAX { return pci::read32(g.bus, g.dev, g.func, off as u8) as u64; }
    // The kernel owns the interrupt: a driver could otherwise aim its device's messages anywhere.
    if g.irqs.protected(off) { return u64::MAX; }
    // The kernel owns the PCI header (BARs, ROM, capability list and interrupt routing).
    // Drivers may still change command bits and their non-interrupt device-specific capabilities.
    if off < 0x40 && off != 0x04 { return u64::MAX; }
    pci::write32(g.bus, g.dev, g.func, off as u8, val as u32);
    0
}

/// `pio`: one access to an I/O port inside an I/O BAR of the caller's own device (called from the syscall
/// gate, scheduler lock held). Anything else, the PCI configuration ports included, is refused.
pub fn pio(pid: u32, port: u64, op: u64, val: u64) -> u64 {
    use proc::sysabi::PIO_WRITE;
    let width = op & !PIO_WRITE;
    if !matches!(width, 1 | 2 | 4) || op & !(PIO_WRITE | 7) != 0 || port > 0xFFFF || port % width != 0 { return u64::MAX; }
    // PCI configuration ports are kernel-owned even if firmware describes an overlapping I/O BAR.
    if port < 0xD00 && port + width > 0xCF8 { return u64::MAX; }
    if let Some(r) = crate::acpisvc::ec_pio(pid, port as u16, width, (op & PIO_WRITE != 0).then_some(val)) { return r; }
    let g = GRANTS.lock();
    let Some(g) = g.iter().find(|g| g.pid == pid && g.probe_base.is_none()) else { return u64::MAX };
    let inside = g.bars.iter().any(|&(base, len, mem)| !mem && len > 0 && len <= 0x100 && port >= base && port + width <= base + len);
    if !inside { return u64::MAX; }
    let p = port as u16;
    if op & PIO_WRITE != 0 {
        match width { 1 => cpu::out8(p, val as u8), 2 => cpu::out16(p, val as u16), _ => cpu::out32(p, val as u32) }
        0
    } else {
        match width { 1 => cpu::in8(p) as u64, 2 => cpu::in16(p) as u64, _ => cpu::in32(p) as u64 }
    }
}

fn to_device(x0: u32, y0: u32, x1: u32, y1: u32) {
    crate::video::stats::add(&crate::video::stats::DEVICE, x1.saturating_sub(x0) as u64 * y1.saturating_sub(y0) as u64 * 4);
}

/// Test images: the display driver is to act as if its device had stopped answering (`kselftest gpu-stall`).
#[cfg(feature = "test-serial")]
static DRILL: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
#[cfg(feature = "test-serial")]
pub fn drill_display() -> bool {
    DRILL.store(true, core::sync::atomic::Ordering::Relaxed);
    let owner = without_interrupts(|| SCREEN.lock().owner);
    if owner != 0 { proc::nudge(owner); }
    owner != 0
}

/// `screen` ops 1 and 2 (op 0 is served by the kernel task).
/// Displays connected to and disconnected from the display driver's outputs (HDMI/DisplayPort hot-plug detect,
/// virtio-gpu display events). The driver reports each change (screen op 4); the kernel loop tells devd and,
/// for a monitor that arrived, carries devd's answer back (op 5): whether the output shows the desktop.
pub struct DisplayEvent { pub scanout: u8, pub connected: bool, pub w: u16, pub h: u16 }
pub struct Displays {
    /// Changes the loop has not handled yet.
    pub events: Vec<DisplayEvent>,
    /// Per output: 0 no question, 1 waiting for devd, 2 show the desktop (mirror), 3 leave it dark, 4 extend
    /// the desktop onto it.
    pub answer: [u8; 16],
    /// Per output: the size of the monitor last connected to it.
    pub size: [(u16, u16); 16],
    /// Per output: what it shows now: 0 no monitor (or not decided yet), 1 mirror, 2 dark, 3 extend.
    pub role: [u8; 16],
    /// Per output: when devd was asked about its monitor (ms; 0 not asked).
    pub asked: [u64; 16],
    /// Per output that extends the desktop: the x of its column in the screen buffer (answered with it).
    pub at: [u32; 16],
}
pub static DISPLAYS: crate::klock::Mutex<Displays> = crate::klock::Mutex::new(Displays { events: Vec::new(), answer: [0; 16], size: [(0, 0); 16], role: [0; 16], asked: [0; 16], at: [0; 16] });

pub fn screen(pid: u32, op: u64, value: u64) -> u64 {
    if !GRANTS.lock().iter().any(|g| g.pid == pid && g.display) { return u64::MAX; }
    // Display hot plug: op 4 reports a change on an output (bits 8-15 output, bit 16 connected, 24-39 width,
    // 40-55 height); op 5 asks for the answer about one output (bits 8-15): 0 pending, 1 show (mirror), 2 leave
    // dark, 3 extend the desktop (show the screen buffer from x = bits 8-31 of the answer: the output's column
    // right of the primary output).
    // Op 11: eight bytes of what the monitor on an output says about itself (bits 8-15 output, 16-23 which eight of its EDID).
    match op & 0xFF {
        11 => return if crate::monitor::word((op >> 8 & 0xFF) as usize, (op >> 16 & 0xFF) as usize, value) { 0 } else { u64::MAX },
        4 => {
            let scanout = (op >> 8) as u8;
            if scanout >= 16 { return u64::MAX; }
            if op >> 16 & 1 == 0 { crate::monitor::gone(scanout as usize); }
            let ev = DisplayEvent { scanout, connected: op >> 16 & 1 == 1, w: (op >> 24) as u16, h: (op >> 40) as u16 };
            let mut d = DISPLAYS.lock();
            d.answer[scanout as usize] = if ev.connected { 1 } else { 0 };
            if ev.connected { d.size[scanout as usize] = (ev.w, ev.h); }
            if d.events.len() < 32 { d.events.push(ev); }
            return 0;
        }
        5 => {
            let scanout = ((op >> 8) as u8).min(15) as usize;
            let mut d = DISPLAYS.lock();
            return match d.answer[scanout] { 0 => u64::MAX, 1 => 0, 2 => { d.answer[scanout] = 0; 1 } 4 => { d.answer[scanout] = 0; 3 | (d.at[scanout] as u64) << 8 } _ => { d.answer[scanout] = 0; 2 } };
        }
        _ => {}
    }
    let mut s = SCREEN.lock();
    match op {
        1 => {
            if s.reset { s.reset = false; return 1 << 63; }
            s.regions.clear();
            match s.damage.take() {
                Some((x0, y0, x1, y1)) => { s.flushes += 1; to_device(x0, y0, x1, y1); (x0 as u64) | (y0 as u64) << 16 | (x1 as u64) << 32 | (y1 as u64) << 48 }
                None => 0,
            }
        }
        // One damaged rectangle at a time (0: none left). The rectangles together cover what op 1 would report.
        3 => {
            if s.reset { s.reset = false; s.regions.clear(); return 1 << 63; }
            #[cfg(feature = "test-serial")]
            if DRILL.swap(false, core::sync::atomic::Ordering::Relaxed) { return 1 << 63 | 1; }
            // Whole: the tracker's width, which spans an extended display too (`regions.resize`).
            let next = if s.regions.is_full() { let (rw, rh) = s.regions.size(); Some(Region::new(0, 0, rw, rh)) } else { s.regions.rects().first().copied() };
            let Some(r) = next else {
                // Damage recorded only as the rectangle (after a wake from sleep).
                return match s.damage.take() {
                    Some((x0, y0, x1, y1)) => { s.flushes += 1; to_device(x0, y0, x1, y1); (x0 as u64) | (y0 as u64) << 16 | (x1 as u64) << 32 | (y1 as u64) << 48 }
                    None => 0,
                };
            };
            if s.regions.is_full() { s.regions.clear(); } else { s.regions.remove_first(); }
            if s.regions.is_empty() { s.damage = None; }
            s.flushes += 1;
            to_device(r.x0, r.y0, r.x1, r.y1);
            (r.x0 as u64) | (r.y0 as u64) << 16 | (r.x1 as u64) << 32 | (r.y1 as u64) << 48
        }
        2 => { s.owner = pid; 0 }
        // The driver composes GPU layers (`video::layer`): desktopd may lift a dragged window onto one. Or, with 1, no
        // longer does.
        7 => { crate::video::layer::DRIVER.store(if value == 0 { pid } else { 0 }, core::sync::atomic::Ordering::Relaxed); 0 }
        _ => u64::MAX,
    }
}

static NIC_MAC: crate::klock::Mutex<Option<[u8; 6]>> = crate::klock::Mutex::new(None);
static NIC_EPOCH: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(1);

/// Runs `f` with the kernel address of the network driver's mailbox, holding the
/// grant lock with interrupts off so the memory cannot be freed underneath it.
pub fn nic_with<R>(f: impl FnOnce(u64) -> R) -> Option<R> {
    without_interrupts(|| {
        let g = GRANTS.lock();
        let base = g.iter().filter(|g| g.nic).find_map(|g| g.mailbox)?;
        Some(f(base))
    })
}

/// The boot-scoped MAC address and whether a registered driver reports ready.
/// The network driver's pid, to wake it when the kernel queues a frame.
pub fn nic_pid() -> Option<u32> {
    without_interrupts(|| GRANTS.lock().iter().find(|g| g.nic && g.mailbox.is_some()).map(|g| g.pid))
}

/// The network driver's package name (`e1000`, `rtl8139`, ...), and how the adapter is called in reports.
pub fn nic_name() -> (String, &'static str) {
    let name = without_interrupts(|| LIST.lock().iter().find(|r| r.dev.class == 2).map(|r| r.entry.name.clone())).unwrap_or_else(|| String::from("nic"));
    let label = match name.split('-').next().unwrap_or("") {
        "e1000" => "Intel e1000", "rtl8139" => "Realtek RTL8139", "virtio" => "virtio-net", _ => "Ethernet",
    };
    (name, label)
}

pub fn nic_ready() -> Option<[u8; 6]> {
    use proc::sysabi::nic::*;
    let mac = (*NIC_MAC.lock())?;
    nic_with(|b| (mmio::rd32(b, O_MAGIC) == MAGIC && mmio::rd32(b, O_READY) == 1).then_some(mac)).flatten()
}

/// After S3: ask the network driver to reset and reprogram its device.
pub fn nic_reset() {
    use proc::sysabi::nic::*;
    let e = NIC_EPOCH.fetch_add(1, core::sync::atomic::Ordering::Relaxed) + 1;
    nic_with(|b| mmio::wr32(b, O_EPOCH, e));
}

/// Whether the driver has handled the latest reset request and serves again.
pub fn nic_back() -> bool {
    use proc::sysabi::nic::*;
    let e = NIC_EPOCH.load(core::sync::atomic::Ordering::Relaxed);
    nic_with(|b| mmio::rd32(b, O_ACK) == e && mmio::rd32(b, O_READY) == 1).unwrap_or(false)
}

fn nic_register(pid: u32, op: u64, va: u64, log: &mut dyn FnMut(String)) {
    use proc::sysabi::nic::*;
    let mac = *NIC_MAC.lock().get_or_insert_with(|| {
        // Fresh locally administered unicast address each boot; the factory one is never used.
        let mut m = aurora_crypto::rng::bytes::<6>();
        m[0] = (m[0] & 0xfc) | 0x02;
        m
    });
    let epoch = NIC_EPOCH.load(core::sync::atomic::Ordering::Relaxed);
    let is_nic = without_interrupts(|| GRANTS.lock().iter().any(|g| g.pid == pid && g.nic && g.probe_base.is_none() && g.mailbox.is_none()));
    let ok = core::cell::Cell::new(false);
    proc::answer(pid, |sp| {
        if !is_nic || op != 0 { return (u64::MAX, None); }
        let Some(base) = sp.mailbox(va, BYTES) else { return (u64::MAX, None) };
        mmio::clear(base, HEADER_BYTES);
        mmio::wr32(base, O_MAGIC, MAGIC);
        mmio::put(base, O_MAC, &mac);
        mmio::wr32(base, O_EPOCH, epoch);
        without_interrupts(|| { if let Some(g) = GRANTS.lock().iter_mut().find(|g| g.pid == pid) { g.mailbox = Some(base); } });
        ok.set(true);
        (0, None)
    });
    if ok.get() { log(format!("[ ok ] drivers: pid {} registered its network mailbox ({} KiB DMA, {} slots each way)", pid, BYTES / 1024, SLOTS)); }
    else { log(format!("[deny] drivers: pid {} sent an invalid network mailbox request", pid)); }
}

/// Runs `f(mailbox, pid)` for the storage driver of the controller at `bdf`, holding the grant lock with
/// interrupts off so the memory cannot be freed underneath it. None when no driver has registered one.
pub fn blk_with<R>(bdf: (u8, u8, u8), f: impl FnOnce(u64, u32) -> R) -> Option<R> {
    without_interrupts(|| {
        let g = GRANTS.lock();
        let g = g.iter().find(|g| g.blk && (g.bus, g.dev, g.func) == bdf)?;
        Some(f(g.mailbox?, g.pid))
    })
}

fn blk_register(pid: u32, op: u64, va: u64, log: &mut dyn FnMut(String)) {
    use proc::sysabi::blk::*;
    let is_blk = without_interrupts(|| GRANTS.lock().iter().any(|g| g.pid == pid && g.blk && g.probe_base.is_none() && g.mailbox.is_none()));
    let ok = core::cell::Cell::new(false);
    proc::answer(pid, |sp| {
        if !is_blk || op != 0 { return (u64::MAX, None); }
        let Some(base) = sp.mailbox(va, BYTES) else { return (u64::MAX, None) };
        mmio::clear(base, HEADER_BYTES);
        mmio::wr32(base, O_MAGIC, MAGIC);
        mmio::wr32(base, O_EPOCH, 1);
        without_interrupts(|| { if let Some(g) = GRANTS.lock().iter_mut().find(|g| g.pid == pid) { g.mailbox = Some(base); } });
        ok.set(true);
        (0, None)
    });
    if ok.get() { log(format!("[ ok ] drivers: pid {} registered its storage mailbox ({} KiB DMA)", pid, BYTES / 1024)); }
    else { log(format!("[deny] drivers: pid {} sent an invalid storage mailbox request", pid)); }
}

/// Runs `f(mailbox, pid)` for the sound driver, under the grant lock with interrupts off (as `blk_with`).
pub fn snd_with<R>(f: impl FnOnce(u64, u32) -> R) -> Option<R> {
    without_interrupts(|| {
        let g = GRANTS.lock();
        let g = g.iter().find(|g| g.snd && g.mailbox.is_some())?;
        Some(f(g.mailbox?, g.pid))
    })
}

/// The controller the sound driver serves, if one runs.
pub fn snd_device() -> Option<(u8, u8, u8)> {
    without_interrupts(|| GRANTS.lock().iter().find(|g| g.snd).map(|g| (g.bus, g.dev, g.func)))
}

fn snd_register(pid: u32, op: u64, va: u64, log: &mut dyn FnMut(String)) {
    use proc::sysabi::snd::*;
    let is_snd = without_interrupts(|| GRANTS.lock().iter().any(|g| g.pid == pid && g.snd && g.probe_base.is_none() && g.mailbox.is_none()));
    let ok = core::cell::Cell::new(false);
    proc::answer(pid, |sp| {
        if !is_snd || op != 0 { return (u64::MAX, None); }
        let Some(base) = sp.mailbox(va, BYTES) else { return (u64::MAX, None) };
        mmio::clear(base, HEADER_BYTES);
        mmio::wr32(base, O_MAGIC, MAGIC);
        mmio::wr32(base, O_EPOCH, 1);
        mmio::wr32(base, O_VOLUME, crate::usnd::volume_word());
        crate::usnd::registered(pid, sp.dma_share(va));
        without_interrupts(|| { if let Some(g) = GRANTS.lock().iter_mut().find(|g| g.pid == pid) { g.mailbox = Some(base); } });
        ok.set(true);
        (0, None)
    });
    if ok.get() { log(format!("[ ok ] drivers: pid {} registered its sound mailbox ({} KiB DMA)", pid, BYTES / 1024)); }
    else { log(format!("[deny] drivers: pid {} sent an invalid sound mailbox request", pid)); }
}

/// Runs `f(usb mailbox, blk mailbox, pid)` for the USB host driver of `bdf`, under the grant lock with interrupts
/// off (as `blk_with`). None until it has registered both.
pub fn usb_with<R>(bdf: (u8, u8, u8), f: impl FnOnce(u64, u64, u32) -> R) -> Option<R> {
    without_interrupts(|| {
        let g = GRANTS.lock();
        let g = g.iter().find(|g| g.usb && (g.bus, g.dev, g.func) == bdf)?;
        Some(f(g.usb_box?, g.mailbox?, g.pid))
    })
}

/// After wake from sleep: programs every running driver's device interrupt again (configuration space and
/// the PIC lost it).
pub fn rearm_irqs() {
    let list: Vec<(u32, pci::Dev)> = LIST.lock().iter().filter(|d| d.pid != 0).map(|d| (d.pid, d.dev.clone())).collect();
    for (pid, dev) in list {
        let g = without_interrupts(|| GRANTS.lock().iter().find(|g| g.pid == pid && !g.ps2).map(|g| (g.bars, g.irqs.armed(), g.chr)));
        let Some((bars, a, chr)) = g else { continue };
        if chr { crate::uirq::rearm_fixed(&a); continue; }
        crate::uirq::rearm(pid, &dev, &bars, &a);
        // Setting the messages up again also switched them on: a stormed device's stay off, for good or for now.
        let held = STORMS.lock().held(pid);
        if held { crate::uirq::hold((dev.bus, dev.dev, dev.func), &a, true); }
    }
}

/// Runs `f` on the PS/2 driver's input mailbox and its pid.
pub fn ps2_with<R>(f: impl FnOnce(u64, u32) -> R) -> Option<R> {
    without_interrupts(|| {
        let g = GRANTS.lock();
        let g = g.iter().find(|g| g.ps2)?;
        Some(f(g.usb_box?, g.pid))
    })
}

/// Runs `f` on the mailbox of the character device at `bdf` (`LPT_BDF` or `COM2_BDF`) and its driver's pid.
pub fn chr_with<R>(bdf: (u8, u8, u8), f: impl FnOnce(u64, u32) -> R) -> Option<R> {
    without_interrupts(|| {
        let g = GRANTS.lock();
        let g = g.iter().find(|g| g.chr && (g.bus, g.dev, g.func) == bdf)?;
        Some(f(g.usb_box?, g.pid))
    })
}

/// Runs `f` on the sensor mailbox of the platform-management driver at `bdf` and its pid.
pub fn sensor_with<R>(bdf: (u8, u8, u8), f: impl FnOnce(u64, u32) -> R) -> Option<R> {
    without_interrupts(|| {
        let g = GRANTS.lock();
        let g = g.iter().find(|g| g.sensor && (g.bus, g.dev, g.func) == bdf)?;
        Some(f(g.usb_box?, g.pid))
    })
}

/// Whether the platform-management driver at `bdf` registered its mailbox and has read the BMC's sensors.
pub fn sensor_ready(bdf: (u8, u8, u8)) -> bool {
    sensor_with(bdf, |b, _| mmio::rd32(b, proc::sysabi::sensor::O_READY) == 1).unwrap_or(false)
}

/// `usb` op 2 from a platform-management driver: its `sysabi::sensor` mailbox.
fn sensor_register(pid: u32, va: u64, log: &mut dyn FnMut(String)) {
    use proc::sysabi::sensor::*;
    let is_sensor = without_interrupts(|| GRANTS.lock().iter().any(|g| g.pid == pid && g.sensor && g.usb_box.is_none()));
    let ok = core::cell::Cell::new(false);
    proc::answer(pid, |sp| {
        if !is_sensor { return (u64::MAX, None); }
        let Some(base) = sp.mailbox(va, BYTES) else { return (u64::MAX, None) };
        mmio::clear(base, BYTES);
        mmio::wr32(base, O_MAGIC, MAGIC);
        without_interrupts(|| { if let Some(g) = GRANTS.lock().iter_mut().find(|g| g.pid == pid) { g.usb_box = Some(base); } });
        ok.set(true);
        (0, None)
    });
    if ok.get() { log(format!("[ ok ] drivers: pid {} registered its sensor mailbox (power supplies, fans)", pid)); }
    else { log(format!("[deny] drivers: pid {} sent an invalid sensor mailbox request", pid)); }
}

/// `usb` op 1 from a character-device driver: its `sysabi::chr` mailbox.
fn chr_register(pid: u32, va: u64, log: &mut dyn FnMut(String)) {
    use proc::sysabi::chr::*;
    let is_chr = without_interrupts(|| GRANTS.lock().iter().any(|g| g.pid == pid && g.chr && g.usb_box.is_none()));
    let ok = core::cell::Cell::new(false);
    proc::answer(pid, |sp| {
        if !is_chr { return (u64::MAX, None); }
        let Some(base) = sp.mailbox(va, BYTES) else { return (u64::MAX, None) };
        mmio::clear(base, BYTES);
        mmio::wr32(base, O_MAGIC, MAGIC);
        mmio::wr32(base, O_EPOCH, 1);
        without_interrupts(|| { if let Some(g) = GRANTS.lock().iter_mut().find(|g| g.pid == pid) { g.usb_box = Some(base); } });
        ok.set(true);
        (0, None)
    });
    if ok.get() { log(format!("[ ok ] drivers: pid {} registered its character-device mailbox ({} KiB rings)", pid, (TX_BYTES + RX_BYTES) / 1024)); }
    else { log(format!("[deny] drivers: pid {} sent an invalid character-device mailbox request", pid)); }
}

fn usb_register(pid: u32, op: u64, va: u64, log: &mut dyn FnMut(String)) {
    use proc::sysabi::usb::*;
    if op == proc::sysabi::chr::REGISTER { return chr_register(pid, va, log); }
    if op == proc::sysabi::sensor::REGISTER { return sensor_register(pid, va, log); }
    // The storage mailbox comes first, so `usb_with` never sees half a driver.
    let is_usb = without_interrupts(|| GRANTS.lock().iter().any(|g| g.pid == pid && g.probe_base.is_none() && g.usb_box.is_none() && ((g.usb && g.mailbox.is_some()) || g.ps2)));
    let ok = core::cell::Cell::new(false);
    proc::answer(pid, |sp| {
        if !is_usb || op != 0 { return (u64::MAX, None); }
        let Some(base) = sp.mailbox(va, BYTES) else { return (u64::MAX, None) };
        mmio::clear(base, BYTES);
        mmio::wr32(base, O_MAGIC, MAGIC);
        mmio::wr32(base, O_EPOCH, 1);
        without_interrupts(|| { if let Some(g) = GRANTS.lock().iter_mut().find(|g| g.pid == pid) { g.usb_box = Some(base); } });
        ok.set(true);
        (0, None)
    });
    if ok.get() { log(format!("[ ok ] drivers: pid {} registered its USB mailbox ({} KiB: input reports, device list)", pid, BYTES / 1024)); }
    else { log(format!("[deny] drivers: pid {} sent an invalid USB mailbox request", pid)); }
}

/// What `ended` could do about the device's DMA, which decides when the task's memory may be reused.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DmaStop {
    /// Not a DMA driver: free at once.
    NotDma,
    /// The IOMMU blocks the device, or, without one, its bus mastering is off. Writes the device had already
    /// sent may still land for a short while, so the memory waits briefly before it is reused.
    Stopped,
    /// That is not confirmed: keep the memory, and start no other driver for the device, until `retry_blocks` succeeds.
    Unsure,
}

/// Drivers whose end `recover_blk` saw to, before `proc::collect` found their tasks and asks what to do with the memory.
static ENDED_EARLY: crate::klock::Mutex<Vec<(u32, DmaStop)>> = crate::klock::Mutex::new(Vec::new());

/// A task ended: stop its device's DMA, then forget the grant.
pub fn ended(pid: u32) -> DmaStop {
    let early = { let mut v = ENDED_EARLY.lock(); v.iter().position(|e| e.0 == pid).map(|i| v.swap_remove(i).1) };
    if let Some(how) = early { return how; }
    let g = without_interrupts(|| {
        let mut v = GRANTS.lock();
        v.iter().position(|g| g.pid == pid).map(|i| v.swap_remove(i))
    });
    if let Some(g) = g.as_ref().filter(|g| g.ps2) { let _ = PS2_PID.compare_exchange(g.pid, 0, core::sync::atomic::Ordering::Relaxed, core::sync::atomic::Ordering::Relaxed); }
    let Some(g) = g.filter(|g| g.probe_base.is_none() && !g.ps2 && !g.chr) else { return DmaStop::NotDma };
    drop(g.irqs); // its messages stop, and the vector or line is free again
    let bdf = (g.bus, g.dev, g.func);
    let stopped = stop_dma(bdf);
    if g.display { without_interrupts(|| { let mut s = SCREEN.lock(); if s.owner == pid { s.owner = 0; s.announced = false; } }); }
    if stopped { DmaStop::Stopped } else { unsure(bdf); DmaStop::Unsure }
}

/// Takes a device's access to memory away. False while nothing confirms it: neither the IOMMU nor, if it does not stand
/// before the device, the device itself.
fn stop_dma(bdf: (u8, u8, u8)) -> bool {
    if crate::faultinj::fail(crate::faultinj::Point::DmaStop) { return false; }
    let off = busmaster::stop(&mut pci::Machine, bdf) != busmaster::Stop::Stuck;
    // Blocked, it can no longer reach any memory at all, even if it ignored that.
    crate::iommu::block(bdf) && (off || crate::iommu::covers(bdf))
}

/// Devices whose access to memory is not confirmed gone; `retry_blocks` tries again. Each entry has a number of its own.
static UNSURE: crate::klock::Mutex<Vec<(u64, (u8, u8, u8))>> = crate::klock::Mutex::new(Vec::new());
static UNSURE_NO: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
fn unsure(bdf: (u8, u8, u8)) {
    let n = UNSURE_NO.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
    let mut u = UNSURE.lock();
    // Under its new number: a confirmation that is on its way was for the time before.
    u.retain(|e| e.1 != bdf);
    u.push((n, bdf));
}
fn is_unsure(bdf: (u8, u8, u8)) -> bool { UNSURE.lock().iter().any(|e| e.1 == bdf) }

/// Tries again to stop what is not confirmed stopped; true when nothing is left (memory held for it may then be freed).
///
/// The list keeps what is being tried, so nobody finds it empty too early, and it is not held meanwhile: the IOMMU and the
/// configuration space have locks of their own.
pub fn retry_blocks() -> bool {
    let all = UNSURE.lock().clone();
    for (n, bdf) in all {
        if stop_dma(bdf) { UNSURE.lock().retain(|e| e.0 != n); }
    }
    UNSURE.lock().is_empty()
}

static STORMS: crate::klock::Mutex<Storms> = crate::klock::Mutex::new(Storms::new());

/// Interrupt storms (kernel loop): a vector over `uirq::STORM_PER_TICK` gets its device's messages stopped for
/// 100 ms; five storms within 10 s stop them until the driver restarts, and it polls meanwhile.
pub fn police_irqs(log: &mut dyn FnMut(String)) {
    let strays = crate::uirq::take_strays();
    for i in (0..crate::uirq::COUNT).filter(|i| strays & (1 << i) != 0) {
        log(format!("[warn] irq: a message on vector {:#x}, which no driver has: made up by a device, or late", crate::uirq::BASE as usize + i));
    }
    let now = crate::arch::idt::TICKS.load(core::sync::atomic::Ordering::Relaxed);
    let bits = crate::uirq::take_storms();
    let quiet = STORMS.lock().is_empty();
    if bits == 0 && quiet { return; }
    let grants: Vec<(u32, (u8, u8, u8), crate::uirq::Armed)> =
        without_interrupts(|| GRANTS.lock().iter().map(|g| (g.pid, (g.bus, g.dev, g.func), g.irqs.armed())).collect());
    let stormed: Vec<u32> = grants.iter().filter(|g| crate::uirq::vector_index(&g.2).is_some_and(|i| bits & (1 << i) != 0)).map(|g| g.0).collect();
    let drivers: Vec<u32> = grants.iter().map(|g| g.0).collect();
    // Decided under the lock, done without it: the devices' registers, the names and the log have locks of their own.
    let acts = STORMS.lock().step(now, &stormed, &drivers);
    for (pid, act) in acts {
        let Some(&(_, bdf, a)) = grants.iter().find(|g| g.0 == pid) else { continue };
        crate::uirq::hold(bdf, &a, act != Act::Resume);
        let storm = || format!("[warn] irq: storm on {} of {} (pid {})", a.mode.label(), proc::name_of(pid).unwrap_or_default(), pid);
        log(match act {
            Act::Pause => format!("{}: over {} per second; its messages are off for {} ms", storm(), crate::uirq::STORM_PER_TICK * 100, irqstorm::HOLD_TICKS * 10),
            Act::Stop(n) => format!("{}: {} storms in 10 s; its messages stay off and the driver polls", storm(), n),
            Act::Resume => format!("[ ok ] irq: {} of pid {} delivers again", a.mode.label(), pid),
        });
    }
}

/// Test images: the message vector of the first driver that has one, and whether its device may send now.
#[cfg(feature = "test-serial")]
pub fn first_vector() -> Option<(u8, bool)> {
    without_interrupts(|| GRANTS.lock().iter().find_map(|g| match g.irqs.mode {
        crate::uirq::Mode::Msi(v) | crate::uirq::Mode::MsiX(v) => Some((v, crate::uirq::sending((g.bus, g.dev, g.func), &g.irqs.armed()))),
        _ => None,
    }))
}

/// Serves the setup requests (`dev`, `map`, `dma`, `screen` op 0).
pub fn serve(media_topology: crate::intel_media::Topology, log: &mut dyn FnMut(String)) {
    for r in proc::take_driver() {
        let info = without_interrupts(|| GRANTS.lock().iter().find(|g| g.pid == r.pid).map(|g| (g.bus, g.dev, g.func, g.vendor, g.device, g.irq, g.bars, g.display, g.probe_base, g.ps2 || g.chr, g.irqs.armed())));
        let Some((bus, dev, func, vendor, device, irq, bars, display, probe_base, platform, irqs)) = info else { proc::answer(r.pid, |_| (u64::MAX, None)); continue };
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
                    mmio::r32(base + r.a) as u64,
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
                // ABI 1.x addition: how the device interrupts (0 polled, 1 MSI, 2 MSI-X, 3 INTx) and the vector or line,
                // then flags: bit 0 set when the IOMMU confines the device's DMA to the driver's own buffers.
                let (mode, which) = irqs.mode.code();
                let flags = u8::from(crate::iommu::confines((bus, dev, func)));
                b.extend_from_slice(&[mode, which, flags, 0, 0, 0, 0, 0]);
                let (ptr, cap) = (r.a, r.b as usize);
                b.truncate(cap);
                let n = b.len() as u64;
                proc::answer(r.pid, |_| (n, Some((ptr, b))));
            }
            proc::SYS_MAP => {
                let i = r.a as usize;
                let ok = i < 6 && crate::driver_guard::user_bar(bars[i]);
                // One smaller than a page is mapped with its page, when that is the device's alone.
                if i < 6 && !ok && bars[i].2 && (1..4096).contains(&bars[i].1) {
                    let page = crate::driver_guard::small_bar(i, &bars, &irqs.holes, &pci::other_bars((bus, dev, func))).filter(|_| irqs.map_safe);
                    if page.is_none() { log(format!("[warn] drivers: BAR {} of {:02x}:{:02x}.{} has {} bytes in a page with something else; not mapped", i, bus, dev, func, bars[i].1)); }
                    let va = DEV_BASE + i as u64 * 0x1000_0000;
                    if let Some(p) = page { paging::map_mmio(p, 4096); }
                    proc::answer(r.pid, |sp| match page { Some(p) => { sp.map_device(va, p, 4096); (va + (bars[i].0 - p), None) } None => (0, None) });
                    continue;
                }
                if !ok { log(format!("[deny] drivers: pid {} asked for BAR {} (not a memory BAR of its device)", r.pid, i)); proc::answer(r.pid, |_| (0, None)); continue; }
                let (base, len) = (bars[i].0, bars[i].1);
                let va = DEV_BASE + i as u64 * 0x1000_0000;
                // No mapping at all for a malformed MSI-X layout or a fully reserved BAR.
                let runs = crate::uirq::map_runs(&irqs, i, len);
                if runs.is_empty() { proc::answer(r.pid, |_| (0, None)); continue; }
                paging::map_mmio(base, len);
                proc::answer(r.pid, |sp| { for &(o, n) in &runs { sp.map_device(va + o, base + o, n); } (va, None) });
            }
            proc::SYS_DMA => {
                let pages = r.a as usize;
                proc::answer(r.pid, |sp| {
                    // The page count is supplied by an untrusted ring-3 driver. Bound it before
                    // multiplication, then use checked accounting even though the cap is small.
                    if pages == 0 || pages > DMA_LIMIT / 4096 { return (0, None); }
                    let Some(size) = pages.checked_mul(4096) else { return (0, None); };
                    let Some(total) = sp.dma_bytes.checked_add(size) else { return (0, None); };
                    if total > DMA_LIMIT { return (0, None); }
                    let Some(va) = (sp.dma_next as u64).checked_add(DMA_BASE) else { return (0, None); };
                    match sp.map_dma(va, pages) {
                        // The device's IOMMU domain gets the buffer before the driver learns of it.
                        // If installation fails, clear any partial IOMMU leaves and invalidate before
                        // releasing the physical pages. If invalidation fails, keep the allocation pinned
                        // in the address space until the device is stopped and its domain is blocked.
                        Some(p) if platform || crate::iommu::allow((bus, dev, func), p, size as u64, true) => (va, None),
                        Some(p) => {
                            if crate::iommu::deny((bus, dev, func), p, size as u64) {
                                let _ = sp.unmap_dma(va);
                            }
                            (0, None)
                        }
                        None => (0, None),
                    }
                });
            }
            // The GPU layer buffer (`video::layer`): its address and room in pixels.
            proc::SYS_SCREEN if r.a == 10 => {
                use crate::video::layer;
                let (phys, cap) = (layer::BUF.load(core::sync::atomic::Ordering::Relaxed), layer::CAP.load(core::sync::atomic::Ordering::Relaxed));
                if !display || phys == 0 { proc::answer(r.pid, |_| (u64::MAX, None)); continue; }
                let len = (4096 + cap * 4 + 0xFFF) & !0xFFF;
                if !crate::iommu::allow((bus, dev, func), phys, len, false) { proc::answer(r.pid, |_| (u64::MAX, None)); continue; }
                let mut b = Vec::new();
                b.extend_from_slice(&LAYER_BASE.to_le_bytes());
                b.extend_from_slice(&cap.to_le_bytes());
                let ptr = r.b;
                proc::answer(r.pid, |sp| { sp.map_shared(LAYER_BASE, phys, len); (0, Some((ptr, b))) });
            }
            // The device takes Vulkan calls (`gpuport`): the memory for messages (0: it takes none any more), and which BAR the
            // window is in (bits 0-11) and where.
            proc::SYS_SCREEN if r.a == 12 => {
                use crate::gpuport::{self, gpubox};
                if !display { proc::answer(r.pid, |_| (u64::MAX, None)); continue; }
                if r.b == 0 { gpuport::withdraw(r.pid); proc::answer(r.pid, |_| (0, None)); continue; }
                let bar = (r.c & 0xFFF) as usize;
                let low = pci::read32(bus, dev, func, 0x10 + 4 * bar.min(5) as u8);
                let window = crate::driver_guard::lent_bar(bar, low, &bars, &irqs.holes, r.c & !0xFFF, gpubox::WINDOW_BYTES * gpubox::SLOTS as u64).filter(|_| irqs.map_safe);
                let share = core::cell::RefCell::new(None);
                let ok = core::cell::Cell::new(false);
                proc::answer(r.pid, |sp| { *share.borrow_mut() = sp.dma_share(r.b); ok.set(window.is_some() && share.borrow().is_some()); (if ok.get() { 0 } else { u64::MAX }, None) });
                let taken = match (window, share.into_inner()) { (Some(w), Some(b)) => gpuport::offer(r.pid, b, w), _ => false };
                if taken { log(format!("[ ok ] drivers: pid {} offers the GPU for Vulkan: {} places, {} KiB for messages and {} MiB of device memory each", r.pid, gpubox::SLOTS, gpubox::STREAM_BYTES >> 10, gpubox::WINDOW_BYTES >> 20)); }
                else { log(format!("[deny] drivers: pid {} offered device memory that cannot be lent", r.pid)); }
            }
            proc::SYS_SCREEN => {
                let (phys, w, h, stride) = without_interrupts(|| { let s = SCREEN.lock(); (s.phys, s.w, s.h, s.stride.max(s.w)) });
                if !display || phys == 0 { proc::answer(r.pid, |_| (u64::MAX, None)); continue; }
                let mut b = Vec::new();
                b.extend_from_slice(&SCREEN_BASE.to_le_bytes());
                // Op 0 (the first interface) knows only packed rows: it is told the stride as the width.
                b.extend_from_slice(&(if r.a == 6 { w } else { stride }).to_le_bytes());
                b.extend_from_slice(&h.to_le_bytes());
                if r.a == 6 { b.extend_from_slice(&stride.to_le_bytes()); b.extend_from_slice(&0u32.to_le_bytes()); }
                let len = ((stride as u64 * h as u64 * 4) + 0xFFF) & !0xFFF;
                let ptr = r.b;
                if !crate::iommu::allow((bus, dev, func), phys, len, false) { proc::answer(r.pid, |_| (u64::MAX, None)); continue; }
                proc::answer(r.pid, |sp| { sp.map_shared(SCREEN_BASE, phys, len); (0, Some((ptr, b))) });
            }
            proc::SYS_NIC => nic_register(r.pid, r.a, r.b, log),
            proc::SYS_BLK => blk_register(r.pid, r.a, r.b, log),
            proc::SYS_SND => snd_register(r.pid, r.a, r.b, log),
            proc::SYS_USB => usb_register(r.pid, r.a, r.b, log),
            _ => proc::answer(r.pid, |_| (u64::MAX, None)),
        }
    }
}

/// Marker the hardware scan leaves on adapters whose driver runs in ring 3.
pub const NET_PENDING: &str = "user-mode (starting)";
/// The same for storage controllers (their driver is built into the kernel image).
pub const BLK_PENDING: &str = "user-mode storage (starting)";
/// A sound controller left for the built-in ring-3 driver.
pub const SND_PENDING: &str = "user-mode sound (starting)";
/// Markers on USB host controllers whose driver runs in ring 3 (xHCI, EHCI, UHCI).
pub const USB_PENDING: &str = "user-mode USB (starting)";
pub const EHCI_PENDING: &str = "user-mode USB 2 (starting)";
pub const UHCI_PENDING: &str = "user-mode USB 1.1 (starting)";
/// An IPMI system interface (the BMC) left for the built-in ring-3 platform-management driver.
pub const SENSOR_PENDING: &str = "user-mode platform management (starting)";

/// A driver the kernel started.
pub struct Running { pub entry: Entry, pub image: Vec<u8>, pub slot: String, pub pid: u32, pub restarts: u32, pub dev: pci::Dev, pub history: History,
    /// Ended, and devd was asked what to do: (when, the pid that ended).
    pub waiting: Option<(u64, u32)>,
    /// Time when the current instance was launched, for the startup watchdog.
    pub started_at: u64 }

// ---------------------------------------------------------------- devd
// devd, under initd, is the authority for restarting drivers started after boot (docs/DAEMONS.md). When one
// ends, the kernel tells devd (`ended <slot> <driver> <restarts so far>`, a message from pid 0) and waits for its
// answer, a line `devd: restart <slot> <n>` or `devd: give-up <slot> <n>` from initd's devd. Storage controllers'
// drivers (the disk the system, initd and devd live on) stay with the kernel's own budget, and so does every
// driver when devd is not running or does not answer within `DEVD_WAIT_MS`.
const DEVD_WAIT_MS: u64 = 10_000;
/// devd's answers, read by the main loop: (slot, restart, restart number).
static DECISIONS: crate::klock::Mutex<Vec<(String, bool, u32)>> = crate::klock::Mutex::new(Vec::new());
fn ms() -> u64 { crate::arch::idt::TICKS.load(core::sync::atomic::Ordering::Relaxed) * 10 }
/// devd's choices for hot-plugged devices: (slot, driver name, or empty for none).
static MATCHES: crate::klock::Mutex<Vec<(String, String)>> = crate::klock::Mutex::new(Vec::new());
/// devd's choice for the device that arrived in hot-plug slot `slot`, if it answered: Some(None) is "no driver".
pub fn take_match(slot: &str) -> Option<Option<String>> {
    let mut q = MATCHES.lock();
    let i = q.iter().position(|m| m.0 == slot)?;
    let (_, d) = q.remove(i);
    Some((!d.is_empty()).then_some(d))
}
pub fn devd_wait_ms() -> u64 { DEVD_WAIT_MS }
/// A line from initd's devd (the caller checked who wrote it).
pub fn devd_line(l: &str) {
    let mut w = l.split(' ');
    match w.next() {
        // Matching for a hot-plugged device: `bind <slot> <driver>` or `none <slot>`.
        Some(m @ ("bind" | "none")) => {
            let Some(slot) = w.next() else { return };
            let driver = if m == "bind" { match w.next() { Some(d) if d.len() <= 24 && d.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') => d, _ => return } } else { "" };
            let mut q = MATCHES.lock();
            if q.len() < 16 { q.push((String::from(slot), String::from(driver))); }
            return;
        }
        _ => {}
    }
    let mut w = l.split(' ');
    let restart = match w.next() { Some("restart") => true, Some("give-up") => false, _ => return };
    let (Some(slot), Some(n)) = (w.next(), w.next().and_then(|n| n.parse::<u32>().ok())) else { return };
    // devd may reset its count after a stable run, but it may never exceed the kernel's per-burst ceiling.
    if n > MAX_RESTARTS || (restart && n == 0) { return; }
    let mut q = DECISIONS.lock();
    if q.len() < 64 { q.push((String::from(slot), restart, n)); }
}

/// The last few things that happened to one driver (roadmap §14.2: driver health and restart history): when, in
/// seconds of uptime, and what. Bounded, so a driver that fails over and over cannot grow it.
#[derive(Default)]
pub struct History(alloc::collections::VecDeque<(u64, String)>);
impl History {
    const KEEP: usize = 8;
    pub fn note(&mut self, what: String) {
        let s = crate::arch::idt::TICKS.load(core::sync::atomic::Ordering::Relaxed) / 100;
        if self.0.len() == Self::KEEP { self.0.pop_front(); }
        self.0.push_back((s, what));
    }
}

/// The running drivers. Global so a storage request can bring a dead storage driver back itself:
/// every disk request runs on the kernel's main loop, which would otherwise wait on its own restart.
static LIST: crate::klock::Mutex<Vec<Running>> = crate::klock::outer(Vec::new());
static TOPOLOGY: crate::klock::Mutex<Option<crate::intel_media::Topology>> = crate::klock::Mutex::new(None);

pub struct Drivers { pub media: Option<String>, pub installed: Vec<String>,
    /// For serving setup calls while the kernel waits for a storage driver.
    pub topology: crate::intel_media::Topology }

impl Drivers {
    pub fn new(topology: crate::intel_media::Topology) -> Drivers { *TOPOLOGY.lock() = Some(topology); Drivers { media: None, installed: Vec::new(), topology } }
    pub fn is_driver(&self, pid: u32) -> bool { LIST.lock().iter().any(|d| d.pid == pid) }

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
            irq: dev.irq, bars: [(0, 0, false); 6], display: false, nic: false, mailbox: None, blk: false, snd: false, usb: false, usb_box: None, ps2: false, chr: false, sensor: false, irqs: crate::uirq::Irq::none(crate::uirq::Armed::NONE), probe_base: Some(base) };
        without_interrupts(|| GRANTS.lock().push(grant));
        self.media = Some(String::from("UEFI boot volume"));
        let entry = Entry { name: NATIVE_PROBE_NAME.into(), file: NATIVE_PROBE_NAME.into(),
            id: aurora_drvpack::Id::Exact(dev.vendor, dev.device), version: 0,
            probe: true, desc: "Intel Haswell read-only display probe; firmware scanout retained".into(), builtin: false };
        LIST.lock().push(Running { entry, image, slot: dev.slot(), pid, restarts: 0, dev: dev.clone(), history: History::default(), waiting: None, started_at: ms() });
        log(format!("[ ok ] native GPU live probe: started {} for {} as pid {} (ring 3)", NATIVE_PROBE_NAME, dev.slot(), pid));
        proc::release(pid);
    }

    /// Starts (or restarts) one driver for its device.
    fn launch(d: &mut Running) -> Result<u32, String> {
        // Only verified package payloads reach this cache.
        let pid = proc::spawn_held(&d.entry.name, &d.image, DRIVER_UID, "driver")?;
        d.started_at = ms();
        if d.history.0.is_empty() { d.history.note(format!("started as pid {}", pid)); }
        crate::devlife::set((d.dev.bus, d.dev.dev, d.dev.func), aurora_drvpack::life::Life::Assigned, &d.entry.name);
        // A device's interrupt wakes its driver ahead of ordinary programs.
        proc::mark_service(pid);
        if (d.dev.bus, d.dev.dev, d.dev.func) == PS2_BDF {
            // No PCI function, no DMA by the device: the grant is the two controller ports.
            let mut bars = [(0u64, 0u64, false); 6];
            bars[0] = (0x60, 1, false);
            bars[1] = (0x64, 1, false);
            let g = Grant { pid, bus: PS2_BDF.0, dev: PS2_BDF.1, func: PS2_BDF.2, vendor: 0, device: 0, irq: 1, bars, display: false, nic: false, mailbox: None,
                blk: false, snd: false, usb: false, usb_box: None, ps2: true, chr: false, sensor: false, irqs: crate::uirq::Irq::none(crate::uirq::Armed { mode: crate::uirq::Mode::Intx(1), ..crate::uirq::Armed::NONE }), probe_base: None };
            without_interrupts(|| GRANTS.lock().push(g));
            PS2_PID.store(pid, core::sync::atomic::Ordering::Relaxed);
            Self::release_driver(pid, &d.entry.name);
            d.pid = pid;
            return Ok(pid);
        }
        let bdf = (d.dev.bus, d.dev.dev, d.dev.func);
        if bdf == LPT_BDF || bdf == COM2_BDF {
            // No PCI function, no DMA by the device: the grant is eight ports, and the serial port's interrupt. (A printer
            // port has nothing to say by itself.)
            let mut bars = [(0u64, 0u64, false); 6];
            bars[0] = (if bdf == LPT_BDF { LPT_PORT } else { COM2_PORT }, 8, false);
            let g = Grant { pid, bus: bdf.0, dev: bdf.1, func: bdf.2, vendor: 0, device: 0, irq: 0, bars, display: false, nic: false, mailbox: None,
                blk: false, snd: false, usb: false, usb_box: None, ps2: false, chr: true, sensor: false, irqs: if bdf == COM2_BDF { crate::uirq::arm_fixed(pid, bdf, COM2_LINE) } else { crate::uirq::Irq::none(crate::uirq::Armed::NONE) }, probe_base: None };
            without_interrupts(|| GRANTS.lock().push(g));
            Self::release_driver(pid, &d.entry.name);
            d.pid = pid;
            return Ok(pid);
        }
        // The device may still write to the memory of its last driver.
        if !settled(bdf) {
            let _ = proc::end(pid, 0, true);
            return Err(format!("it is not confirmed that {} stopped writing to its last driver's memory", d.dev.slot()));
        }
        // With an IOMMU the device starts in an empty DMA domain; each `dma` buffer is added to it.
        if crate::iommu::required() {
            match crate::iommu::confine(bdf) {
                Ok(None) => {
                    let _ = proc::end(pid, 0, true);
                    return Err(format!("the IOMMU cannot prove DMA coverage for {} ({})", d.dev.slot(), d.entry.name));
                },
                Ok(Some(did)) => crate::serial::write_line(&format!("[ ok ] iommu: {} ({}) confined to DMA domain {} (pid {})", d.dev.slot(), d.entry.name, did, pid)),
                Err(e) => {
                    let _ = proc::end(pid, 0, true);
                    // A domain the unit did not confirm is taken down later, or no driver could ever start here.
                    if crate::iommu::confines(bdf) { unsure(bdf); }
                    return Err(format!("the IOMMU could not confine {}: {}", d.dev.slot(), e));
                }
            }
        }
        // Controllers that can inherit a running schedule after a previous
        // instance died must not master the bus until their new driver resets
        // them and publishes valid DMA addresses.
        let class = (d.dev.class, d.dev.subclass, d.dev.prog_if);
        if matches!(class, (0x04, 0x03, _) | (0x0C, 0x03, 0x00)) {
            let decode = if class.0 == 0x04 { 2 } else { 1 };
            d.dev.write(0x04, (d.dev.read(0x04) & 0xFFFF & !4) | decode | 0x400);
        } else { d.dev.enable(); }
        let bars = d.dev.bars();
        let irqs = crate::uirq::arm(pid, &d.dev, &bars);
        crate::serial::write_line(&format!("[ ok ] drivers: {} ({}) interrupt: {}", d.dev.slot(), d.entry.name,
            match irqs.mode { crate::uirq::Mode::None => String::from("none available, the driver polls"), m => format!("{}, wakes pid {}", m.label(), pid) }));
        let g = Grant { pid, bus: d.dev.bus, dev: d.dev.dev, func: d.dev.func, vendor: d.dev.vendor, device: d.dev.device, irq: d.dev.irq, bars, display: d.dev.class == 3, nic: d.dev.class == 2, mailbox: None,
            blk: (d.dev.class == 1 && matches!(d.dev.subclass, 4 | 6 | 8)) || (d.dev.class, d.dev.subclass) == (0x0C, 3),
            snd: (d.dev.class, d.dev.subclass) == (4, 3), usb: (d.dev.class, d.dev.subclass) == (0x0C, 3), usb_box: None, ps2: false, chr: false, sensor: (d.dev.class, d.dev.subclass) == (0x0C, 7), irqs, probe_base: None };
        without_interrupts(|| GRANTS.lock().push(g));
        Self::release_driver(pid, &d.entry.name);
        d.pid = pid;
        Ok(pid)
    }

    /// Test images can keep the next matching instance held to exercise the real startup watchdog.
    fn release_driver(pid: u32, name: &str) {
        if crate::faultinj::fail_for(crate::faultinj::Point::DrvStart, name.as_bytes()) {
            crate::serial::write_line(&format!("[warn] drivers: {} (pid {}) setup held on purpose", name, pid));
        } else { proc::release(pid); }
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
            let mut r = Running { entry: e.clone(), image: elf.clone(), slot: dev.slot(), pid: 0, restarts: 0, dev: dev.clone(), history: History::default(), waiting: None, started_at: ms() };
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
                    LIST.lock().push(r);
                    return;
                }
                Err(err) => log(format!("[fail] drivers: {}: {}", e.name, err)),
            }
        }
        log(String::from("[warn] drivers: no usable staged display package"));
    }

    /// Network adapters the kernel found but does not drive itself: one signed
    /// ring-3 package per device, matched by exact PCI ID.
    pub fn start_net(&mut self, packages: &[(Entry, Vec<u8>)], pci: &mut [pci::Dev], log: &mut dyn FnMut(String)) {
        for dev in pci.iter_mut().filter(|d| d.driver == NET_PENDING) {
            let device = aurora_drvpack::Device { vendor: dev.vendor, device: dev.device, subsystem: None, class: dev.class, subclass: dev.subclass };
            let mut best: Option<(_, &Entry, &Vec<u8>)> = None;
            for (entry, elf) in packages {
                if let Some(rank) = aurora_drvpack::rank(entry.id, entry.version, device) {
                    if best.as_ref().map_or(true, |b| rank < b.0) { best = Some((rank, entry, elf)); }
                }
            }
            let Some((_, e, elf)) = best else {
                log(format!("[warn] drivers: no staged package for network adapter {} ({:04x}:{:04x})", dev.slot(), dev.vendor, dev.device));
                // Unclaimed after all: runtime power management puts it to sleep like any other unclaimed device.
                dev.driver = "no driver package";
                if !crate::pwrport::device_changed(dev) && crate::runtime_pm::fallback_ran() {
                    dev.driver = "";
                    for l in crate::runtime_pm::suspend_unclaimed(core::slice::from_mut(dev)) { log(l); }
                    if dev.driver.is_empty() { dev.driver = "no driver package"; }
                }
                continue;
            };
            let mut r = Running { entry: e.clone(), image: elf.clone(), slot: dev.slot(), pid: 0, restarts: 0, dev: dev.clone(), history: History::default(), waiting: None, started_at: ms() };
            match Self::launch(&mut r) {
                Ok(pid) => {
                    dev.driver = "user-mode driver";
                    log(format!("[ ok ] drivers: selected {} (exact PCI ID, version {})", e.file, e.version));
                    log(format!("[ ok ] drivers: started {} for {} {} as pid {} (ring 3, user driver, {} bytes)", e.name, r.slot, e.desc, pid, r.image.len()));
                    LIST.lock().push(r);
                }
                Err(err) => log(format!("[fail] drivers: {}: {}", e.name, err)),
            }
        }
    }

    /// Storage controllers the hardware scan left for ring 3: one process per controller, from the signed copy
    /// `elf` built into the kernel. Serves each driver's setup calls until it reports ready (or 10 s pass),
    /// then returns its disks.
    pub fn start_block(&mut self, name: &str, elf: &[u8], class: (u8, u8), desc: &str, pci: &mut [pci::Dev],
                       log: &mut dyn FnMut(String)) -> Vec<crate::ublk::UserBlock> {
        let mut out = Vec::new();
        for (bdf, ms) in self.start_builtin(name, elf, class, desc, BLK_PENDING, pci, log, crate::ublk::ready) {
            let slot = format!("{:02x}:{:02x}.{}", bdf.0, bdf.1, bdf.2);
            match crate::ublk::discover(bdf) {
                Some(disks) => {
                    log(format!("[ ok ] {} {}: {} disk(s), ready after {} ms", name, slot, disks.len(), ms));
                    out.extend(disks);
                }
                None => log(format!("[fail] {} {}: the driver did not report ready", name, slot)),
            }
        }
        out
    }

    /// Starts the built-in driver `name` for every device of `class` the scan marked `pending`, answers its
    /// setup calls until `ready` says it is serving (10 s at most), and returns each device with the time it took.
    pub fn start_builtin(&mut self, name: &str, elf: &[u8], class: (u8, u8), desc: &str, pending: &str, pci: &mut [pci::Dev],
                         log: &mut dyn FnMut(String), ready: fn((u8, u8, u8)) -> bool) -> Vec<((u8, u8, u8), u64)> {
        use crate::arch::idt::TICKS;
        use core::sync::atomic::Ordering::Relaxed;
        let mut out = Vec::new();
        let topology = self.topology;
        for dev in pci.iter_mut().filter(|d| d.driver == pending && (d.class, d.subclass) == class) {
            let entry = Entry { name: name.into(), file: name.into(), id: aurora_drvpack::Id::Compatible(dev.class, dev.subclass),
                version: 1, probe: false, desc: String::from(desc), builtin: true };
            let mut r = Running { entry, image: elf.to_vec(), slot: dev.slot(), pid: 0, restarts: 0, dev: dev.clone(), history: History::default(), waiting: None, started_at: ms() };
            let pid = match Self::launch(&mut r) {
                Ok(pid) => pid,
                Err(e) => { dev.driver = "no driver (start failed)"; log(format!("[fail] drivers: {}: {}", name, e)); continue; }
            };
            dev.driver = "user-mode driver";
            log(format!("[ ok ] drivers: started {} for {} {} as pid {} (ring 3, built-in signed driver, {} bytes)", name, r.slot, r.entry.desc, pid, elf.len()));
            let bdf = (dev.bus, dev.dev, dev.func);
            let t0 = TICKS.load(Relaxed);
            let mut limit = WaitLimit::new(1000);
            loop {
                serve(topology, log);
                if ready(bdf) || !proc::alive(pid) || limit.expired() { break; }
                settle();
            }
            if !proc::alive(pid) { log(format!("[fail] {} {}: the driver ended while it set the device up", name, r.slot)); }
            out.push((bdf, (TICKS.load(Relaxed) - t0) * 10));
            LIST.lock().push(r);
        }
        out
    }

    /// Starts the built-in PS/2 driver for the i8042 (not a PCI function: its grant is ports 0x60 and 0x64).
    /// Returns its pid and how long it took to report ready, in ms.
    pub fn start_ps2(&mut self, elf: &[u8], log: &mut dyn FnMut(String), ready: fn() -> bool) -> Option<(u32, u64)> {
        use crate::arch::idt::TICKS;
        use core::sync::atomic::Ordering::Relaxed;
        let dev = pci::Dev { bus: PS2_BDF.0, dev: PS2_BDF.1, func: PS2_BDF.2, vendor: 0, device: 0, class: 0x09, subclass: 0, prog_if: 0, irq: 1, driver: "ps2" };
        let entry = Entry { name: "ps2".into(), file: "ps2".into(), id: aurora_drvpack::Id::Compatible(0x09, 0), version: 1, probe: false,
            desc: String::from("i8042 PS/2 keyboard and mouse controller"), builtin: true };
        let mut r = Running { entry, image: elf.to_vec(), slot: String::from("i8042"), pid: 0, restarts: 0, dev, history: History::default(), waiting: None, started_at: ms() };
        let pid = match Self::launch(&mut r) {
            Ok(pid) => pid,
            Err(e) => { log(format!("[fail] drivers: ps2: {}", e)); return None; }
        };
        log(format!("[ ok ] drivers: started ps2 for i8042 {} as pid {} (ring 3, built-in signed driver, {} bytes)", r.entry.desc, pid, elf.len()));
        let t0 = TICKS.load(Relaxed);
        let topology = self.topology;
        let mut limit = WaitLimit::new(300);
        loop {
            serve(topology, log);
            if ready() || !proc::alive(pid) || limit.expired() { break; }
            settle();
        }
        let ms = (TICKS.load(Relaxed) - t0) * 10;
        LIST.lock().push(r);
        Some((pid, ms))
    }

    /// Starts the built-in driver for a legacy character device (`LPT_BDF` or `COM2_BDF`) and waits for it to
    /// report ready.
    pub fn start_chr(&mut self, bdf: (u8, u8, u8), name: &str, elf: &[u8], desc: &str, log: &mut dyn FnMut(String), ready: fn((u8, u8, u8)) -> bool) -> Option<(u32, u64)> {
        use crate::arch::idt::TICKS;
        use core::sync::atomic::Ordering::Relaxed;
        let dev = pci::Dev { bus: bdf.0, dev: bdf.1, func: bdf.2, vendor: 0, device: 0, class: 0x07, subclass: if bdf == LPT_BDF { 1 } else { 0 }, prog_if: 0, irq: 0, driver: "legacy" };
        let entry = Entry { name: name.into(), file: name.into(), id: aurora_drvpack::Id::Compatible(0x07, dev.subclass), version: 1, probe: false,
            desc: String::from(desc), builtin: true };
        let slot = String::from(if bdf == LPT_BDF { "lpt1" } else { "com2" });
        let mut r = Running { entry, image: elf.to_vec(), slot, pid: 0, restarts: 0, dev, history: History::default(), waiting: None, started_at: ms() };
        let pid = match Self::launch(&mut r) {
            Ok(pid) => pid,
            Err(e) => { log(format!("[fail] drivers: {}: {}", name, e)); return None; }
        };
        log(format!("[ ok ] drivers: started {} for {} {} as pid {} (ring 3, built-in signed driver, {} bytes)", name, r.slot, desc, pid, elf.len()));
        let t0 = TICKS.load(Relaxed);
        let topology = self.topology;
        let mut limit = WaitLimit::new(300);
        loop {
            serve(topology, log);
            if ready(bdf) || !proc::alive(pid) || limit.expired() { break; }
            settle();
        }
        let ms = (TICKS.load(Relaxed) - t0) * 10;
        LIST.lock().push(r);
        Some((pid, ms))
    }

    /// Stops the driver of the device at `bdf` for good (its device was ejected or pulled): no restart.
    pub fn stop(&mut self, bdf: (u8, u8, u8), log: &mut dyn FnMut(String)) {
        let d = {
            let mut list = LIST.lock();
            let Some(i) = list.iter().position(|d| (d.dev.bus, d.dev.dev, d.dev.func) == bdf) else { return };
            list.remove(i)
        };
        if d.pid != 0 && proc::alive(d.pid) { let _ = proc::end(d.pid, 0, true); }
        crate::devlife::set(bdf, aurora_drvpack::life::Life::Removed, &d.entry.name);
        log(format!("[ ok ] drivers: stopped {} for {} (pid {}): its device is gone", d.entry.name, d.slot, d.pid));
    }

    /// Restarts drivers that ended, up to three times each.
    pub fn watch(&mut self, log: &mut dyn FnMut(String)) {
        use aurora_drvpack::life::Life;
        for d in LIST.lock().iter_mut() {
            if let Some(l) = Self::revive(d) { log(l); }
            // A driver that registered serves its device: assigned (or back from sleep) becomes active.
            let bdf = (d.dev.bus, d.dev.dev, d.dev.func);
            let life = crate::devlife::state(bdf);
            if d.pid == 0 || d.entry.probe || !matches!(life, Some(Life::Assigned | Life::Suspended)) || !proc::alive(d.pid) { continue; }
            if serving(d.pid) {
                crate::devlife::set(bdf, Life::Active, &d.entry.name);
            } else if life == Some(Life::Assigned) && has_ready_protocol(&d.dev) && ms().saturating_sub(d.started_at) >= START_TIMEOUT_MS {
                d.history.note(format!("pid {} failed to report ready", d.pid));
                log(format!("[warn] drivers: {} (pid {}) did not report ready within {} ms; ending it", d.entry.name, d.pid, START_TIMEOUT_MS));
                let _ = proc::end(d.pid, 0, true);
            }
        }
    }

    /// System sleep: every device a driver serves is suspended (`watch` makes it active again once its driver
    /// still serves it after the wake).
    pub fn sleeping(&self) {
        for d in LIST.lock().iter() {
            let bdf = (d.dev.bus, d.dev.dev, d.dev.func);
            if matches!(crate::devlife::state(bdf), Some(aurora_drvpack::life::Life::Active | aurora_drvpack::life::Life::Assigned)) {
                crate::devlife::set(bdf, aurora_drvpack::life::Life::Suspended, &d.entry.name);
            }
        }
    }

    /// Carries out devd's answer for `d`, or the kernel's own policy when devd does not answer in time.
    fn decided(d: &mut Running) -> Option<String> {
        let (asked, old) = d.waiting?;
        let answer = { let mut q = DECISIONS.lock(); q.iter().position(|x| x.0 == d.slot).map(|i| q.remove(i)) };
        match answer {
            Some((_, true, n)) => {
                d.waiting = None;
                d.restarts = n;
                Some(match Self::launch(d) {
                    Ok(pid) => { d.history.note(format!("pid {} ended; restarted as pid {} (devd)", old, pid)); format!("[ ok ] drivers: {} (pid {}) ended; restarted as pid {} (restart {} of {})", d.entry.name, old, pid, d.restarts, MAX_RESTARTS) }
                    Err(e) => { d.history.note(format!("pid {} ended; restart failed: {}", old, e)); format!("[fail] drivers: {} restart: {}", d.entry.name, e) }
                })
            }
            Some((_, false, n)) => {
                d.waiting = None;
                d.restarts = n;
                crate::devlife::set((d.dev.bus, d.dev.dev, d.dev.func), aurora_drvpack::life::Life::Failed, &d.entry.name);
                d.history.note(format!("pid {} ended; given up after {} restarts (devd)", old, n));
                Some(format!("[fail] drivers: {} (pid {}) ended; not restarted again after {} restarts", d.entry.name, old, n))
            }
            None if ms().saturating_sub(asked) < DEVD_WAIT_MS && proc::init_service("devd").is_some() => None,
            None => {
                // devd is gone or silent: the kernel's own budget, so a device is never left without a decision.
                d.waiting = None;
                d.pid = old;
                Self::revive_own(d, true).map(|l| format!("{} (devd did not answer)", l))
            }
        }
    }

    /// Restarts `d` if it ended and its old task is gone; returns what to log. Drivers started after boot are
    /// devd's to restart while it runs.
    fn revive(d: &mut Running) -> Option<String> {
        if d.waiting.is_some() { return Self::decided(d); }
        if d.entry.probe { return None; } // one snapshot; never rebind via the writable path
        if d.pid == 0 || proc::alive(d.pid) { return None; }
        let old = d.pid;
        // Wait until the old task is off every CPU, its grant is gone and its device surely stopped.
        if granted_now(old) || !settled((d.dev.bus, d.dev.dev, d.dev.func)) { return None; }
        // Storage and USB hosts can serve the disk the kernel is synchronously waiting for. devd cannot
        // answer while that same main loop is blocked inside recover_blk, so both use the kernel's budget.
        if d.dev.class != 0x01 && (d.dev.class, d.dev.subclass) != (0x0C, 3) {
            if let Some(devd) = proc::init_service("devd") {
                let m = format!("ended {} {} {}", d.slot, d.entry.name, d.restarts);
                if proc::kernel_send(devd, m.as_bytes()) {
                    d.pid = 0;
                    d.waiting = Some((ms(), old));
                    d.history.note(format!("pid {} ended; devd asked", old));
                    return Some(format!("[info] drivers: {} (pid {}) ended; devd decides whether it restarts", d.entry.name, old));
                }
            }
        }
        Self::revive_own(d, false)
    }

    /// The kernel's own policy: up to `MAX_RESTARTS`, at once.
    fn revive_own(d: &mut Running, checked: bool) -> Option<String> {
        if !checked && (d.pid == 0 || proc::alive(d.pid)) { return None; }
        let old = d.pid;
        d.pid = 0;
        if d.restarts >= MAX_RESTARTS {
            crate::devlife::set((d.dev.bus, d.dev.dev, d.dev.func), aurora_drvpack::life::Life::Failed, &d.entry.name);
            d.history.note(format!("pid {} ended; given up after {} restarts", old, d.restarts));
            return Some(format!("[fail] drivers: {} (pid {}) ended; not restarted again after {} restarts", d.entry.name, old, d.restarts));
        }
        d.restarts += 1;
        Some(match Self::launch(d) {
            Ok(pid) => { d.history.note(format!("pid {} ended; restarted as pid {}", old, pid)); format!("[ ok ] drivers: {} (pid {}) ended; restarted as pid {} (restart {} of {})", d.entry.name, old, pid, d.restarts, MAX_RESTARTS) }
            Err(e) => { d.history.note(format!("pid {} ended; restart failed: {}", old, e)); format!("[fail] drivers: {} restart: {}", d.entry.name, e) }
        })
    }

    pub fn report(&self) -> Vec<String> {
        let mut v = alloc::vec![format!("\u{5}  DRIVER        DEVICE    PID  STATE     RESTARTS  FROM")];
        let list = LIST.lock();
        for d in list.iter() {
            let active = d.pid != 0 && proc::alive(d.pid);
            let st = if active { "running" } else if d.entry.probe { "exited" } else if d.waiting.is_some() { "ended" } else { "stopped" };
            let from = if d.entry.probe { "UEFI boot volume:/aurora/drivers" } else if d.entry.builtin { "kernel image" } else { SYSTEM_DIR };
            v.push(format!("  {:<13} {:<9} {:>3}  {:<9} {:>8}  {}/{}", d.entry.name, d.slot, d.pid, st, d.restarts, from, d.entry.file));
            v.push(format!("\u{2}                {}, ring 3, {} bytes, signed", d.entry.desc, d.image.len()));
            for (t, what) in d.history.0.iter() { v.push(format!("\u{2}                at {}s: {}", t, what)); }
            if active {
                let irq = without_interrupts(|| GRANTS.lock().iter().find(|g| g.pid == d.pid).map(|g| g.irqs.armed()));
                if let Some(a) = irq.filter(|a| a.mode != crate::uirq::Mode::None) {
                    v.push(format!("\u{2}                interrupt: {}, {} delivered", a.mode.label(), crate::uirq::hits(&a)));
                }
            }
        }
        if list.is_empty() { v.push(String::from("\u{2}  no user-mode drivers running")); }
        for file in &self.installed { v.push(format!("\u{2}  staged: {}", file)); }
        match &self.media { Some(m) => v.push(format!("\u{2}  installation media: {}{}", m, MEDIA_DIR)), None => v.push(String::from("\u{2}  installation media: not found at boot")) }
        let (owner, flushes) = without_interrupts(|| { let s = SCREEN.lock(); (s.owner, s.flushes) });
        if owner != 0 { v.push(format!("\u{2}  screen shown by pid {} ({} updates)", owner, flushes)); }
        let (wakes, avg, worst) = proc::wake_latency();
        v.push(format!("\u{2}  servers: {} wake-up(s), average {} us, worst {} us to run; {} busy CPU(s) preempted; {} doorbell ring(s)",
            wakes, avg, worst, proc::PREEMPTS.load(core::sync::atomic::Ordering::Relaxed), proc::BELLS.load(core::sync::atomic::Ordering::Relaxed)));
        v
    }
}

/// A short pause (tens of microseconds) between two passes of a loop that waits for a driver. Each pass takes
/// the scheduler lock; without the pause the waiting CPU holds it nearly all the time and the driver's own
/// system calls (`pio`, `cfg`), which need it too, starve.
fn settle() { for _ in 0..2000 { core::hint::spin_loop(); } }

fn granted_now(pid: u32) -> bool { without_interrupts(|| granted(pid)) }

/// Whether a driver may start for the device: nothing says any more that it writes to an earlier one's memory.
fn settled(bdf: (u8, u8, u8)) -> bool {
    if !is_unsure(bdf) { return true; }
    retry_blocks();
    !is_unsure(bdf)
}

/// One step of bringing back the storage driver of `bdf` from inside a disk request (the main loop is
/// the caller, so it cannot do this for it): releases the grant of a driver that ended once its task
/// is off every CPU, starts the replacement, and answers its setup calls. The caller repeats it until
/// the new driver reports ready or its own deadline passes.
/// False when nothing can come back: the driver was stopped or used up its restarts.
pub fn recover_blk(bdf: (u8, u8, u8)) -> bool {
    let owner = without_interrupts(|| GRANTS.lock().iter().find(|g| g.blk && (g.bus, g.dev, g.func) == bdf).map(|g| g.pid));
    if let Some(pid) = owner.filter(|&pid| proc::dead_and_off_cpu(pid)) {
        // Its memory is still there, and waits as that of any driver once `proc::collect` finds the task.
        let how = ended(pid);
        ENDED_EARLY.lock().push((pid, how));
    }
    if let Some(mut list) = LIST.try_lock() {
        match list.iter_mut().find(|d| (d.dev.bus, d.dev.dev, d.dev.func) == bdf) {
            Some(d) => {
                if let Some(l) = Drivers::revive(d) { crate::serial::write_line(&l); }
                if d.pid == 0 { return false; }
            }
            None => return false,
        }
    }
    let topology = *TOPOLOGY.lock();
    if let Some(t) = topology { serve(t, &mut |l| crate::serial::write_line(&l)); }
    true
}

/// After wake from sleep: display drivers set their device up again.
pub fn resume() {
    let owner = without_interrupts(|| { let mut s = SCREEN.lock(); s.reset = true; s.damage = Some((0, 0, s.w, s.h)); s.regions.add_full(); s.owner });
    if owner != 0 { proc::nudge(owner); }
}

// ---- The driver power contract (`drv_pm`, ABI 1.20; states and deadlines in `aurora_drvpack::sleep`).

use aurora_drvpack::sleep::{Handshake, Remedy, Step, MAX_DEVICES};

struct Pm { takers: [u32; MAX_DEVICES], round: Option<Handshake>, seq: u32,
    /// Drivers a round ended: left out of later rounds (their replacements have new pids).
    ended: [u32; MAX_DEVICES], ended_at: usize,
    /// Test images: drivers this round's request is hidden from (`fault pmlate`).
    muted: [u32; MAX_DEVICES] }
/// A leaf lock: nothing else is taken under it (the system call path holds the scheduler lock).
static PM: crate::klock::Mutex<Pm> = crate::klock::Mutex::new(Pm { takers: [0; MAX_DEVICES], round: None, seq: 0, ended: [0; MAX_DEVICES], ended_at: 0, muted: [0; MAX_DEVICES] });

fn pm_now() -> u64 { crate::arch::idt::TICKS.load(core::sync::atomic::Ordering::Relaxed) * 10 }

/// `drv_pm(op, seq, ok)` from driver `pid`. No allocation: it runs on the system-call path.
pub fn pm_call(pid: u32, op: u64, seq: u64, ok: u64) -> u64 {
    use proc::sysabi::{DRV_PM_ANSWER, DRV_PM_POLL, DRV_PM_RESUME, DRV_PM_SUSPEND, DRV_PM_TAKE};
    if !granted(pid) { return u64::MAX; }
    // A slot of a driver that ended is free again. (Looked at without the lock; only this call, under the scheduler's, fills one.)
    let takers = PM.lock().takers;
    let gone = takers.map(|p| p == 0 || !granted(p));
    let mut pm = PM.lock();
    match op {
        DRV_PM_TAKE => {
            if pm.takers.contains(&pid) { return 0; }
            match gone.iter().position(|g| *g) { Some(i) => { pm.takers[i] = pid; 0 } None => proc::sysabi::Errno::NoSpc.ret() }
        }
        DRV_PM_POLL => {
            if pm.muted.contains(&pid) { return 0; }
            match pm.round.as_ref() {
                Some(h) if h.entry(pid).is_some_and(|e| e.answer == aurora_drvpack::sleep::Answer::Waiting) =>
                    ((if h.step == Step::Suspend { DRV_PM_SUSPEND } else { DRV_PM_RESUME }) << 32) | h.seq as u64,
                _ => 0,
            }
        }
        DRV_PM_ANSWER => {
            let now = pm_now();
            let taken = seq <= u32::MAX as u64 && pm.round.as_mut().is_some_and(|h| h.answer(pid, seq as u32, ok == 1, now));
            if taken { 0 } else { proc::sysabi::Errno::Inval.ret() }
        }
        _ => proc::sysabi::Errno::Inval.ret(),
    }
}

/// The running drivers that took the contract, and the number that did not: ((pid, name, bdf), without).
fn pm_members() -> (Vec<(u32, String, (u8, u8, u8))>, usize) {
    let (takers, ended) = { let pm = PM.lock(); (pm.takers, pm.ended) };
    let list = LIST.lock();
    let mut with = Vec::new();
    let mut without = 0;
    for d in list.iter().filter(|d| d.pid != 0 && !d.entry.probe && !ended.contains(&d.pid)) {
        if takers.contains(&d.pid) { with.push((d.pid, d.entry.name.clone(), (d.dev.bus, d.dev.dev, d.dev.func))); } else { without += 1; }
    }
    (with, without)
}

/// Asks every contract driver to take `step`, waits for the answers (at most `timeout_ms`) and requests
/// termination of the drivers that did not answer. Their grant/DMA cleanup and restart are done by the
/// driver supervisor; marking a task dead is not a confirmation that its device stopped.
pub fn pm_round(step: Step, timeout_ms: u64) -> (Handshake, Vec<String>) {
    use aurora_drvpack::life::Life;
    let (members, without) = pm_members();
    let seq = { let mut pm = PM.lock(); pm.seq = pm.seq.wrapping_add(1).max(1); pm.seq };
    let now = pm_now();
    let h = Handshake::begin(step, seq, members.iter().map(|m| m.0), now, timeout_ms);
    let mut muted = [0u32; MAX_DEVICES];
    for (i, (pid, name, _)) in members.iter().enumerate().take(MAX_DEVICES) {
        // Test images: a request the driver never sees (`kselftest fault pmlate <driver>`).
        if crate::faultinj::fail_for(crate::faultinj::Point::PmLate, name.as_bytes()) {
            crate::serial::write_line(&format!("[warn] power: {} request to {} (pid {}) dropped on purpose", step.name(), name, pid));
            muted[i] = *pid;
        }
    }
    // Before the request can be seen.
    if step == Step::Resume { for (_, _, bdf) in &members { crate::uusb::match_alone(*bdf); } }
    { let mut pm = PM.lock(); pm.round = Some(h); pm.muted = muted; }
    // The request is posted; wake the drivers so they ask for it now rather than after their idle sleep.
    for (pid, _, _) in &members { proc::nudge(*pid); }
    loop {
        // `alive` takes the scheduler lock, which the system-call path holds around `PM`: not under `PM`.
        let dead: Vec<u32> = members.iter().map(|m| m.0).filter(|&p| !proc::alive(p)).collect();
        let done = {
            let mut pm = PM.lock();
            let h = pm.round.as_mut().unwrap();
            for p in &dead { h.gone(*p); }
            h.finished(pm_now())
        };
        if done { break; }
        proc::doze();
    }
    let mut h = PM.lock().round.take().unwrap();
    h.close();
    let mut log = Vec::new();
    for (pid, name, bdf) in &members {
        let Some(e) = h.entry(*pid) else { continue };
        match h.remedy(*pid) {
            Remedy::None => {
                crate::devlife::set(*bdf, if step == Step::Suspend { Life::Suspended } else { Life::Active }, name);
                log.push(format!("[ ok ] power: {} (pid {}) answered the {} in {} ms", name, pid, step.name(), e.ms));
            }
            _ => {
                let what = if e.answer == aurora_drvpack::sleep::Answer::Failed { "reported that its device failed the" } else { "did not answer the" };
                let then = "termination requested; restart by the driver supervisor";
                log.push(format!("[fail] power: {} (pid {}) {} {} within {} ms; {}", name, pid, what, step.name(), timeout_ms, then));
                let _ = proc::end(*pid, 0, true);
                let mut pm = PM.lock();
                let i = pm.ended_at % MAX_DEVICES;
                pm.ended[i] = *pid;
                pm.ended_at += 1;
            }
        }
    }
    let (ok, failed, late, slowest) = h.summary();
    log.push(format!("[{}] power: drivers {}: {} of {} answered in time (slowest {} ms), {} failed, {} late; {} without the power contract",
        if failed + late + h.dropped == 0 { " ok " } else { "warn" }, step.name(), ok, ok + failed + late, slowest, failed, late, without));
    if h.dropped != 0 { log.push(format!("[warn] power: {} driver(s) untracked in the {} round", h.dropped, step.name())); }
    (h, log)
}

/// The final device-side preflight before parking APs. A closed power round is only a
/// protocol result; ending a task is asynchronous and an outstanding DMA quarantine
/// means that bus mastering or IOMMU denial was not confirmed.
pub fn suspend_barrier(h: &Handshake) -> Result<(), &'static str> {
    if !h.ready_to_suspend() { return Err("driver suspend handshake incomplete"); }
    if h.entries().any(|e| !proc::alive(e.id)) { return Err("driver exit pending cleanup"); }
    let pids: Vec<u32> = without_interrupts(|| GRANTS.lock().iter()
        .filter(|g| g.probe_base.is_none() && !g.ps2 && !g.chr).map(|g| g.pid).collect());
    if pids.into_iter().any(|pid| !proc::alive(pid)) { return Err("driver exit pending cleanup"); }
    if !retry_blocks() || crate::faultinj::fail(crate::faultinj::Point::SleepDma) {
        return Err("DMA containment unconfirmed");
    }
    Ok(())
}

/// Whether the driver of the device at `bdf` took the power contract (for powerd's device tree).
pub fn pm_contract(bdf: (u8, u8, u8)) -> bool { pm_members().0.iter().any(|m| m.2 == bdf) }

/// For `drivers`: whether `pid` took the power contract.
pub fn pm_taken(pid: u32) -> bool { pid != 0 && PM.lock().takers.contains(&pid) }

/// For `power status`: which running drivers take part in suspend and resume.
pub fn pm_report() -> String {
    let (with, without) = pm_members();
    let names: Vec<&str> = with.iter().map(|m| m.1.as_str()).collect();
    format!("power contract taken by {} driver(s){}{}; {} without (quiesced by the kernel)",
        names.len(), if names.is_empty() { "" } else { ": " }, names.join(", "), without)
}
