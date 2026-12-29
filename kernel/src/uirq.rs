//! Device interrupts for ring-3 drivers, delivered as wake-ups.
//!
//! A ring-3 driver never runs code in interrupt context. When its device interrupts, the kernel wakes the
//! driver's task early from its sleep (`proc::nudge`); the driver then looks at its device as it would on a
//! timed wake-up. A driver therefore works the same with or without an interrupt, only faster and with
//! fewer idle wake-ups when it has one.
//!
//! The kernel, not the driver, programs the interrupt (`arm`, at launch):
//!
//! * **MSI** when the device has the capability: one vector from `BASE..BASE+COUNT`, fixed delivery to the
//!   bootstrap CPU, edge-triggered. Nothing is shared, so the handler only wakes the owner and sends EOI.
//! * **MSI-X** otherwise: entry 0 gets the vector, every other entry stays masked. The table and the pending
//!   bit array live in a memory BAR; `map_holes` keeps those pages out of the driver's mapping.
//! * **Legacy INTx** on the PIC as the last resort. The line is level-triggered and may be shared: the
//!   handler masks it, wakes every driver on it, and the line is unmasked when one of them goes back to sleep
//!   (`on_sleep`), by which time it has dealt with its device.
//!
//! `cfg` refuses writes inside the MSI and MSI-X capabilities (`protected`), so a driver cannot aim its
//! device's messages at another vector or CPU. A device can also write a message itself, by DMA to the interrupt
//! address range. With an IOMMU that checks interrupts (`iommu::interrupt`) such a message is dropped unless it is
//! the one the device was given; without, nothing stops it.
use crate::drivers::pci;
use crate::iommu::{self, Message};
use core::sync::atomic::{AtomicU16, AtomicU32, AtomicU64, Ordering::Relaxed};
use x86_64::instructions::interrupts::without_interrupts;

pub const BASE: u8 = 0x50;
pub const COUNT: usize = 16;
/// Owner pid of each message vector (0: free).
static VEC_PID: [AtomicU32; COUNT] = [const { AtomicU32::new(0) }; COUNT];
/// Vectors no driver owns that fired: a device made the message up, or sent it after its driver ended.
static STRAY: AtomicU16 = AtomicU16::new(0);
static VEC_HITS: [AtomicU64; COUNT] = [const { AtomicU64::new(0) }; COUNT];
/// Drivers on each PIC line (up to four share one), and the interrupts seen on it.
static LINE_PID: [[AtomicU32; 4]; 16] = [const { [const { AtomicU32::new(0) }; 4] }; 16];
static LINE_HITS: [AtomicU64; 16] = [const { AtomicU64::new(0) }; 16];
/// Lines the handler masked and a driver has not yet unmasked by sleeping.
static LINE_HELD: AtomicU16 = AtomicU16::new(0);
/// Lines that serve ring-3 drivers (never the timer, the cascade, the keyboard or the mouse).
static LINE_OWNED: AtomicU16 = AtomicU16::new(0);
const RESERVED_LINES: u16 = 1 << 0 | 1 << 1 | 1 << 2 | 1 << 12;

/// How a driver's device interrupts.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode { None, Msi(u8), MsiX(u8), Intx(u8) }

impl Mode {
    /// The code `dev` reports to the driver (0 none, 1 MSI, 2 MSI-X, 3 INTx) and the vector or line.
    pub fn code(self) -> (u8, u8) {
        match self { Mode::None => (0, 0), Mode::Msi(v) => (1, v), Mode::MsiX(v) => (2, v), Mode::Intx(l) => (3, l) }
    }
    pub fn label(self) -> alloc::string::String {
        match self {
            Mode::None => "polled".into(),
            Mode::Msi(v) => alloc::format!("MSI vector {:#x}", v),
            Mode::MsiX(v) => alloc::format!("MSI-X vector {:#x}", v),
            Mode::Intx(l) => alloc::format!("INTx IRQ {}", l),
        }
    }
}

/// What `arm` set up, kept in the driver's grant.
#[derive(Clone, Copy, Debug)]
pub struct Armed {
    pub mode: Mode,
    /// Configuration-space bytes the driver may not write: (start, length) of the MSI and MSI-X capabilities.
    pub caps: [(u8, u8); 2],
    /// MSI-X table and pending bits: (BAR index, offset in the BAR, length), page-rounded when mapped.
    pub holes: [(u8, u64, u64); 2],
    /// A malformed MSI-X description means no BAR mapping can be proven safe.
    pub map_safe: bool,
}

impl Armed {
    pub const NONE: Armed = Armed { mode: Mode::None, caps: [(0, 0); 2], holes: [(0xFF, 0, 0); 2], map_safe: true };
    /// Whether a 4-byte configuration write at `off` touches an interrupt capability.
    pub fn protected(&self, off: u64) -> bool {
        self.caps.iter().any(|&(s, n)| n > 0 && off + 4 > s as u64 && off < s as u64 + n as u64)
    }
}

/// A driver's device interrupt: the vector or line taken for it. Dropping it stops the device's messages and gives
/// the vector or line back, so a grant cannot end and leave an interrupt armed.
pub struct Irq { pid: u32, dev: Option<(u8, u8, u8)>, armed: Armed }
impl Irq {
    /// For a driver with no interrupt of its own here (`armed` only describes it: the i8042's fixed lines).
    pub fn none(armed: Armed) -> Irq { Irq { pid: 0, dev: None, armed } }
    /// A copy of what was set up, for those who look at it without owning it.
    pub fn armed(&self) -> Armed { self.armed }
}
impl core::ops::Deref for Irq { type Target = Armed; fn deref(&self) -> &Armed { &self.armed } }
impl Drop for Irq { fn drop(&mut self) { if let Some(dev) = self.dev { disarm(self.pid, dev, &self.armed); } } }

fn find_cap(b: u8, d: u8, f: u8, id: u8) -> Option<u8> {
    if pci::read32(b, d, f, 0x04) & (1 << 20) == 0 { return None; }
    let mut p = (pci::read32(b, d, f, 0x34) & 0xFC) as u8;
    for _ in 0..48 {
        if p < 0x40 { return None; }
        let h = pci::read32(b, d, f, p);
        if h as u8 == id { return Some(p); }
        p = ((h >> 8) & 0xFC) as u8;
    }
    None
}

/// The message for vector `v`, delivered to the bootstrap CPU. Through the IOMMU where it checks interrupts.
fn message(dev: (u8, u8, u8), v: u8) -> Option<Message> {
    // Missing advertised hardware is a failure, not permission to use an unremapped MSI.
    if iommu::required() && !iommu::active() { return None; }
    let cpu = crate::smp::apic_id_of(0) as u8;
    if iommu::checks_interrupts() { return iommu::interrupt(dev, (v - BASE) as usize, v, cpu); }
    Some(Message { address: 0xFEE0_0000 | u32::from(cpu) << 12, data: u32::from(v) })
}

fn lapic_ready() -> bool { crate::smp::TIMER_COUNT.load(Relaxed) != 0 && crate::smp::apic_id_of(0) != u32::MAX }

/// A free vector, and the message a device raises it with.
fn take_vector(pid: u32, dev: (u8, u8, u8)) -> Option<(u8, Message)> {
    let i = (0..COUNT).find(|&i| VEC_PID[i].compare_exchange(0, pid, Relaxed, Relaxed).is_ok())?;
    let v = BASE + i as u8;
    // A vector whose message the IOMMU did not take stays taken: it may still be on its way there.
    message(dev, v).map(|m| (v, m))
}

/// Programs the device's interrupt for the driver `pid`. `bars` are the device's BARs.
pub fn arm(pid: u32, dev: &pci::Dev, bars: &[(u64, u64, bool); 6]) -> Irq {
    Irq { pid, dev: Some((dev.bus, dev.dev, dev.func)), armed: setup(pid, dev, bars) }
}
fn setup(pid: u32, dev: &pci::Dev, bars: &[(u64, u64, bool); 6]) -> Armed {
    let (b, d, f) = (dev.bus, dev.dev, dev.func);
    let mut a = Armed::NONE;
    let msi = find_cap(b, d, f, 0x05);
    let msix = find_cap(b, d, f, 0x11);
    // Disable firmware's previous message mode and protect the capability even if we cannot arm it.
    let msi = msi.filter(|&p| {
        let dw = pci::read32(b, d, f, p);
        let n = if (dw >> 16) & 0x80 != 0 { 24 } else { 20 };
        a.caps[0] = (p, n);
        pci::write32(b, d, f, p, dw & !(1 << 16));
        crate::driver_guard::cap_fits(p, u16::from(n))
    });
    let msix = msix.and_then(|p| {
        a.caps[1] = (p, 12);
        let dw = pci::read32(b, d, f, p);
        pci::write32(b, d, f, p, dw & !(0x8000 << 16));
        // Always keep table/PBA pages from ring 3, including when MSI or INTx wins.
        let layout = if crate::driver_guard::cap_fits(p, 12) {
            let n = ((dw >> 16) & 0x7FF) as u64 + 1;
            crate::driver_guard::msix_layout(bars, pci::read32(b, d, f, p + 4),
                pci::read32(b, d, f, p + 8), n).map(|holes| (holes, n))
        } else { None };
        match layout {
            Some((holes, n)) => { a.holes = holes; Some((p, n)) }
            None => { a.map_safe = false; None }
        }
    });
    if lapic_ready() {
        if let Some(p) = msi {
            if let Some((v, m)) = take_vector(pid, (b, d, f)) {
                program_msi(b, d, f, p, &m);
                a.mode = Mode::Msi(v);
                return a;
            }
        }
        if let Some((p, n)) = msix {
            if let Some((v, m)) = take_vector(pid, (b, d, f)) {
                let (bar, off, _) = a.holes[0];
                program_msix(b, d, f, p, bars[bar as usize].0 + off, n, &m);
                a.mode = Mode::MsiX(v);
                return a;
            }
        }
    }
    let line = dev.irq;
    if take_line(pid, line, || {
        // INTx on: clear the disable bit the kernel set at launch.
        let c = pci::read32(b, d, f, 0x04);
        pci::write32(b, d, f, 0x04, (c & 0xFFFF) & !0x400);
    }) { a.mode = Mode::Intx(line); }
    a
}
/// Takes PIC line `line` for the driver `pid`, if it is one a driver may have; `on` lets the device raise it.
fn take_line(pid: u32, line: u8, on: impl FnOnce()) -> bool {
    if !(1..16).contains(&line) || RESERVED_LINES & (1 << line) != 0 { return false; }
    if !LINE_PID[line as usize].iter().any(|s| s.compare_exchange(0, pid, Relaxed, Relaxed).is_ok()) { return false; }
    on();
    LINE_OWNED.fetch_or(1 << line, Relaxed);
    set_mask(line, false);
    true
}
/// The fixed line of a device that is no PCI function (the second serial port), whose made-up address is `dev`.
pub fn arm_fixed(pid: u32, dev: (u8, u8, u8), line: u8) -> Irq {
    let mode = if take_line(pid, line, || {}) { Mode::Intx(line) } else { Mode::None };
    Irq { pid, dev: Some(dev), armed: Armed { mode, ..Armed::NONE } }
}
/// After wake from sleep, for such a device: the PIC forgot the line.
pub fn rearm_fixed(a: &Armed) {
    let Mode::Intx(l) = a.mode else { return };
    LINE_HELD.fetch_and(!(1 << l), Relaxed);
    set_mask(l, false);
}

fn program_msi(b: u8, d: u8, f: u8, p: u8, m: &Message) {
    let ctl = pci::read32(b, d, f, p) >> 16;
    let wide = ctl & 0x80 != 0;
    if !crate::driver_guard::cap_fits(p, if wide { 24 } else { 20 }) { return; }
    // Off while it is changed; one message (multiple message enable = 0).
    pci::write32(b, d, f, p, (pci::read32(b, d, f, p) & 0xFFFF) | ((ctl & !0x71) << 16));
    pci::write32(b, d, f, p + 4, m.address);
    let data_at = if wide { pci::write32(b, d, f, p + 8, 0); p + 12 } else { p + 8 };
    pci::write32(b, d, f, data_at, m.data);
    if ctl & 0x100 != 0 { pci::write32(b, d, f, if wide { p + 16 } else { p + 12 }, 0); } // unmask vector 0
    pci::write32(b, d, f, p, (pci::read32(b, d, f, p) & 0xFFFF) | (((ctl & !0x70) | 1) << 16));
}

fn program_msix(b: u8, d: u8, f: u8, p: u8, table: u64, n: u64, m: &Message) {
    crate::paging::map_mmio(table & !0xFFF, (n * 16 + (table & 0xFFF) + 0xFFF) & !0xFFF);
    let w = |o: u64, x: u32| crate::drivers::mmio::w32(table + o, x);
    // Function mask on while the table is written.
    let ctl = pci::read32(b, d, f, p) >> 16;
    pci::write32(b, d, f, p, (pci::read32(b, d, f, p) & 0xFFFF) | ((ctl | 0x4000) << 16));
    for i in 0..n { w(i * 16 + 12, 1); }
    w(0, m.address);
    w(4, 0);
    w(8, m.data);
    w(12, 0);
    pci::write32(b, d, f, p, (pci::read32(b, d, f, p) & 0xFFFF) | (((ctl & !0x4000) | 0x8000) << 16));
}

/// The driver `pid` ended: its vector or line goes back, and its device sends no more messages.
fn disarm(pid: u32, dev: (u8, u8, u8), a: &Armed) {
    match a.mode {
        Mode::Msi(v) | Mode::MsiX(v) => {
            let (b, d, f) = dev;
            if let Some(p) = find_cap(b, d, f, if matches!(a.mode, Mode::Msi(_)) { 0x05 } else { 0x11 }) {
                let dw = pci::read32(b, d, f, p);
                let off = if matches!(a.mode, Mode::Msi(_)) { 1u32 << 16 } else { 0x8000u32 << 16 };
                pci::write32(b, d, f, p, dw & !off);
            }
            // Another device gets the vector only once this one can no longer raise it.
            let i = (v - BASE) as usize;
            if iommu::no_interrupt(dev, i) { let _ = VEC_PID[i].compare_exchange(pid, 0, Relaxed, Relaxed); }
        }
        Mode::Intx(l) => {
            for s in &LINE_PID[l as usize] { let _ = s.compare_exchange(pid, 0, Relaxed, Relaxed); }
            if LINE_PID[l as usize].iter().all(|s| s.load(Relaxed) == 0) {
                LINE_OWNED.fetch_and(!(1 << l), Relaxed);
                LINE_HELD.fetch_and(!(1 << l), Relaxed);
                set_mask(l, true);
            }
        }
        Mode::None => {}
    }
}

/// After wake from sleep: configuration space and the PIC lost their state; program both again.
pub fn rearm(pid: u32, dev: &pci::Dev, bars: &[(u64, u64, bool); 6], a: &Armed) {
    // Keep PCI interrupts disarmed if advertised remapping failed to resume.
    if iommu::required() && !iommu::active() { return; }
    let (b, d, f) = (dev.bus, dev.dev, dev.func);
    match a.mode {
        Mode::Msi(v) | Mode::MsiX(v) => {
            let Some(m) = message((b, d, f), v) else {
                return crate::serial::write_line(&alloc::format!("[warn] irq: the IOMMU did not take vector {:#x} back after sleep; pid {} polls its device", v, pid));
            };
            if let Mode::Msi(_) = a.mode {
                if let Some(p) = find_cap(b, d, f, 0x05).filter(|&p| a.caps[0].0 == p) { program_msi(b, d, f, p, &m); }
            } else if let Some(p) = find_cap(b, d, f, 0x11).filter(|&p| crate::driver_guard::cap_fits(p, 12)) {
                let n = ((pci::read32(b, d, f, p) >> 16) & 0x7FF) as u64 + 1;
                let holes = crate::driver_guard::msix_layout(bars, pci::read32(b, d, f, p + 4),
                    pci::read32(b, d, f, p + 8), n);
                // Existing user mappings exclude the original holes, not a relocated table.
                if p == a.caps[1].0 && holes == Some(a.holes) && a.map_safe {
                    let (bar, off, _) = a.holes[0];
                    program_msix(b, d, f, p, bars[bar as usize].0 + off, n, &m);
                } else {
                    let dw = pci::read32(b, d, f, p);
                    pci::write32(b, d, f, p, dw & !(0x8000 << 16));
                }
            }
        }
        Mode::Intx(l) => {
            let c = pci::read32(b, d, f, 0x04);
            pci::write32(b, d, f, 0x04, (c & 0xFFFF) & !0x400);
            LINE_HELD.fetch_and(!(1 << l), Relaxed);
            set_mask(l, false);
        }
        Mode::None => {}
    }
}

/// The 4 KiB pages of BAR `bar` (of length `len`) the driver may map, as (offset, length) runs.
pub fn map_runs(a: &Armed, bar: usize, len: u64) -> alloc::vec::Vec<(u64, u64)> {
    if !a.map_safe || len == 0 || len % 4096 != 0 { return alloc::vec::Vec::new(); }
    let mut cut: alloc::vec::Vec<(u64, u64)> = a.holes.iter().filter(|h| h.0 as usize == bar && h.2 > 0)
        .map(|h| (h.1 & !0xFFF, (h.1 + h.2 + 0xFFF) & !0xFFF)).collect();
    cut.sort();
    let end = (len + 0xFFF) & !0xFFF;
    let mut runs = alloc::vec::Vec::new();
    let mut at = 0;
    for (s, e) in cut {
        let s = s.min(end);
        if s > at { runs.push((at, s - at)); }
        at = at.max(e.min(end));
    }
    if at < end { runs.push((at, end - at)); }
    runs
}

/// A driver went to sleep: it has dealt with its device, so the lines it waits on are unmasked again.
pub fn on_sleep(pid: u32) {
    let held = LINE_HELD.load(Relaxed);
    if held == 0 { return; }
    for l in 0..16u8 {
        if held & (1 << l) != 0 && LINE_PID[l as usize].iter().any(|s| s.load(Relaxed) == pid) {
            LINE_HELD.fetch_and(!(1 << l), Relaxed);
            set_mask(l, false);
        }
    }
}

fn set_mask(line: u8, masked: bool) {
    without_interrupts(|| crate::arch::pic::set_mask(line, masked));
}

/// Interrupt storms: more than this many messages on one vector within one 10 ms tick. The kernel loop then
/// stops the device's messages for a while (`hold`); the driver keeps working on its timed wake-ups.
pub const STORM_PER_TICK: u64 = 1000;
static WIN_TICK: [AtomicU64; COUNT] = [const { AtomicU64::new(0) }; COUNT];
static WIN_COUNT: [AtomicU64; COUNT] = [const { AtomicU64::new(0) }; COUNT];
static STORMS: AtomicU16 = AtomicU16::new(0);

/// Vectors that fired without an owner since the last call, as a bit mask (bit i: vector `BASE + i`).
pub fn take_strays() -> u16 { STRAY.swap(0, Relaxed) }
/// Vectors that stormed since the last call, as a bit mask (bit i: vector `BASE + i`).
pub fn take_storms() -> u16 { STORMS.swap(0, Relaxed) }
/// The index of `a`'s message vector, if it has one.
pub fn vector_index(a: &Armed) -> Option<usize> {
    match a.mode { Mode::Msi(v) | Mode::MsiX(v) => Some((v - BASE) as usize), _ => None }
}
/// Stops (`on`) or restarts a device's messages: the MSI enable bit, or the MSI-X function mask. While held,
/// MSI-X keeps pending bits and delivers on release; plain MSI loses what it would have sent.
pub fn hold(dev: (u8, u8, u8), a: &Armed, on: bool) {
    let (b, d, f) = dev;
    match a.mode {
        Mode::Msi(_) => if let Some(p) = find_cap(b, d, f, 0x05) {
            let dw = pci::read32(b, d, f, p);
            pci::write32(b, d, f, p, if on { dw & !(1 << 16) } else { dw | 1 << 16 });
        },
        Mode::MsiX(_) => if let Some(p) = find_cap(b, d, f, 0x11) {
            let dw = pci::read32(b, d, f, p);
            pci::write32(b, d, f, p, if on { dw | 0x4000 << 16 } else { dw & !(0x4000 << 16) });
        },
        _ => {}
    }
}

/// Test images: whether the device may send its messages now.
#[cfg(feature = "test-serial")]
pub fn sending(dev: (u8, u8, u8), a: &Armed) -> bool {
    let (b, d, f) = dev;
    let dword = |cap| find_cap(b, d, f, cap).map_or(0, |p| pci::read32(b, d, f, p));
    match a.mode {
        Mode::Msi(_) => dword(0x05) & 1 << 16 != 0,
        Mode::MsiX(_) => dword(0x11) >> 30 == 0b10, // enabled, and the function mask off
        _ => false,
    }
}

/// A message vector fired.
fn vector(i: usize) {
    crate::telemetry::wake();
    VEC_HITS[i].fetch_add(1, Relaxed);
    // Messages go to CPU 0 only, so this window needs no more care than this.
    let t = crate::arch::idt::TICKS.load(Relaxed);
    if WIN_TICK[i].swap(t, Relaxed) != t { WIN_COUNT[i].store(0, Relaxed); }
    if WIN_COUNT[i].fetch_add(1, Relaxed) + 1 == STORM_PER_TICK { STORMS.fetch_or(1 << i, Relaxed); }
    let pid = VEC_PID[i].load(Relaxed);
    if pid != 0 { crate::proc::nudge(pid); } else { STRAY.fetch_or(1 << i, Relaxed); }
    crate::smp::eoi();
}

/// A PIC line fired. Returns false when no driver owns it (the caller treats it as spurious).
pub fn line(l: u8) -> bool {
    if LINE_OWNED.load(Relaxed) & (1 << l) == 0 { return false; }
    crate::telemetry::wake();
    LINE_HITS[l as usize].fetch_add(1, Relaxed);
    crate::arch::pic::set_mask(l, true);
    LINE_HELD.fetch_or(1 << l, Relaxed);
    for s in &LINE_PID[l as usize] { let pid = s.load(Relaxed); if pid != 0 { crate::proc::nudge(pid); } }
    crate::arch::pic::eoi(l);
    true
}

/// Counts an interrupt on a line the kernel serves itself for a driver (the PS/2 keyboard and mouse).
pub fn count(l: u8) { if l < 16 { LINE_HITS[l as usize].fetch_add(1, Relaxed); } }

/// Interrupts delivered for `a` so far.
pub fn hits(a: &Armed) -> u64 {
    match a.mode {
        Mode::Msi(v) | Mode::MsiX(v) => VEC_HITS[(v - BASE) as usize].load(Relaxed),
        Mode::Intx(l) => LINE_HITS[l as usize].load(Relaxed),
        Mode::None => 0,
    }
}

macro_rules! vectors {
    ($($i:literal => $name:ident),*) => {
        $(extern "x86-interrupt" fn $name(_f: x86_64::structures::idt::InterruptStackFrame) { vector($i); })*
        /// Installs the message-vector handlers.
        pub fn install(idt: &mut x86_64::structures::idt::InterruptDescriptorTable) {
            $(idt[BASE + $i].set_handler_fn($name);)*
        }
    };
}
vectors!(0 => v0, 1 => v1, 2 => v2, 3 => v3, 4 => v4, 5 => v5, 6 => v6, 7 => v7,
         8 => v8, 9 => v9, 10 => v10, 11 => v11, 12 => v12, 13 => v13, 14 => v14, 15 => v15);
