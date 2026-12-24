//! PCI Express native hot plug of storage: the kernel polls each hot-plug-capable root or downstream port's
//! slot status. A drive that arrives gets a memory window from its port, is brought up and its volumes mounted;
//! the slot's attention button asks for an orderly removal (sync, unmount, then the slot is powered off so the
//! drive can be pulled); a drive that disappears without that is dropped at once.
use crate::drivers::pci;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// Slot status bits (PCIe 6.0, 7.5.3.11).
const ABP: u16 = 1 << 0; // attention button pressed
const PDC: u16 = 1 << 3; // presence detect changed
const PDS: u16 = 1 << 6; // presence detect state
const DLLSC: u16 = 1 << 8; // data link layer state changed
/// Slot control: power controller off, power and attention indicators.
const PCC_OFF: u16 = 1 << 10;
const PWR_IND: u16 = 3 << 8;
const ATTN_IND: u16 = 3 << 6;
const IND_ON: u16 = 1;
const IND_BLINK: u16 = 2;
const IND_OFF: u16 = 3;

pub struct Slot {
    pub bus: u8, pub dev: u8, pub func: u8,
    cap: u8,
    /// Secondary bus: where the device in the slot appears.
    pub sec: u8,
    /// Device name of the drive in the slot that the kernel brought up ("nvme1n1"), if any.
    pub disk: Option<String>,
    /// The storage controller card in the slot that the kernel brought up ("ahci", "megasas"), if any: its
    /// disks are a drive bay (`ubay`), keyed by the slot's secondary bus.
    pub card: Option<&'static str>,
    has_power: bool,
    /// Polls left to wait for a drive that is present but does not answer yet (its link is still training).
    pub waiting: u8,
    /// A device arrived and devd was asked which driver it gets: (when, vendor, device, class, subclass, prog-if).
    pub asked: Option<(u64, u16, u16, u8, u8, u8)>,
}

pub enum Event { Arrived, Eject, Gone }

impl Slot {
    pub fn name(&self) -> String { format!("{:02x}:{:02x}.{}", self.bus, self.dev, self.func) }
    fn ctl_sts(&self) -> (u16, u16) { let v = pci::read32(self.bus, self.dev, self.func, self.cap + 0x18); (v as u16, (v >> 16) as u16) }
    fn write_ctl(&self, ctl: u16, clear: u16) { pci::write32(self.bus, self.dev, self.func, self.cap + 0x18, ctl as u32 | (clear as u32) << 16); }
    pub fn present(&self) -> bool { self.ctl_sts().1 & PDS != 0 }
    /// False while the kernel holds the slot's power off.
    pub fn powered(&self) -> bool { !self.has_power || self.ctl_sts().0 & PCC_OFF == 0 }

    /// What changed since the last call (status bits are cleared as they are read).
    pub fn poll(&mut self) -> Option<Event> {
        let (ctl, st) = self.ctl_sts();
        let bits = st & (ABP | PDC | DLLSC);
        if bits == 0 { return None; }
        self.write_ctl(ctl, bits);
        // Presence first: some slots (QEMU's among them) also report the button when a drive goes in.
        if st & (PDC | DLLSC) != 0 {
            if st & PDS == 0 { return Some(Event::Gone); }
            if self.disk.is_none() { return Some(Event::Arrived); }
        }
        if st & ABP != 0 { return Some(Event::Eject); }
        None
    }

    /// Indicators: blinking power while a removal is under way, off once it may be pulled.
    fn indicate(&self, power: u16, attention: u16) {
        let (ctl, _) = self.ctl_sts();
        self.write_ctl((ctl & !(PWR_IND | ATTN_IND)) | power << 8 | attention << 6, 0);
    }
    pub fn removing(&self) { self.indicate(IND_BLINK, IND_OFF); }
    /// Cuts the slot's power (when it has a power controller): the drive may now be pulled.
    pub fn power_off(&self) {
        let (ctl, _) = self.ctl_sts();
        let ctl = (ctl & !(PWR_IND | ATTN_IND)) | IND_OFF << 8 | IND_OFF << 6;
        self.write_ctl(if self.has_power { ctl | PCC_OFF } else { ctl }, 0);
    }
    /// Powers an empty slot back on, so the next drive put in it starts.
    pub fn power_on(&self) {
        let (ctl, _) = self.ctl_sts();
        self.write_ctl((ctl & !(PCC_OFF | PWR_IND | ATTN_IND)) | IND_ON << 8 | IND_OFF << 6, 0);
    }

    /// Function 0 behind the slot: (vendor, device, class, subclass, prog-if), if something answers.
    pub fn device(&self) -> Option<(u16, u16, u8, u8, u8)> {
        let id = pci::read32(self.sec, 0, 0, 0);
        if id == 0xFFFF_FFFF || id as u16 == 0xFFFF { return None; }
        let c = pci::read32(self.sec, 0, 0, 0x08);
        Some((id as u16, (id >> 16) as u16, (c >> 24) as u8, (c >> 16) as u8, (c >> 8) as u8))
    }

    /// Places every memory BAR of the device in the slot (function 0) in the port's memory window, one after the
    /// other at its natural alignment, and turns on memory decoding (I/O BARs stay off; bus mastering
    /// waits for the driver).
    /// Returns (BAR index, address, length) of each, or None if a BAR does not fit.
    pub fn assign_memory(&self) -> Option<Vec<(usize, u64, u64)>> {
        let (b, f) = (self.sec, 0u8);
        let cmd = pci::read32(b, 0, f, 0x04);
        pci::write32(b, 0, f, 0x04, cmd & !0x7);
        // The port's non-prefetchable window, else its prefetchable one.
        let w = pci::read32(self.bus, self.dev, self.func, 0x20);
        let (mut base, mut limit) = (((w & 0xFFF0) as u64) << 16, ((w >> 16 & 0xFFF0) as u64) << 16 | 0xF_FFFF);
        if limit <= base {
            let p = pci::read32(self.bus, self.dev, self.func, 0x24);
            let hi_b = pci::read32(self.bus, self.dev, self.func, 0x28) as u64;
            let hi_l = pci::read32(self.bus, self.dev, self.func, 0x2C) as u64;
            base = ((p & 0xFFF0) as u64) << 16 | hi_b << 32;
            limit = ((p >> 16 & 0xFFF0) as u64) << 16 | 0xF_FFFF | hi_l << 32;
        }
        if limit <= base { return None; }
        let mut next = base;
        let mut out = Vec::new();
        let mut i = 0usize;
        while i < 6 {
            let off = 0x10 + i as u8 * 4;
            let lo = pci::read32(b, 0, f, off);
            if lo & 1 != 0 { i += 1; continue; } // I/O space: not used
            let wide = (lo >> 1) & 3 == 2;
            pci::write32(b, 0, f, off, 0xFFFF_FFFF);
            if wide { pci::write32(b, 0, f, off + 4, 0xFFFF_FFFF); }
            let mask = (pci::read32(b, 0, f, off) & !0xF) as u64 | if wide { (pci::read32(b, 0, f, off + 4) as u64) << 32 } else { 0xFFFF_FFFF_0000_0000 };
            let len = (!mask).wrapping_add(1);
            if len == 0 || mask == 0xFFFF_FFFF_0000_0000 { i += if wide { 2 } else { 1 }; continue; } // not implemented
            if len > 1 << 30 { return None; }
            let at = (next + len - 1) & !(len - 1);
            if at + len - 1 > limit || (!wide && at + len > 1 << 32) { return None; }
            pci::write32(b, 0, f, off, at as u32 | (lo & 0xF));
            if wide { pci::write32(b, 0, f, off + 4, (at >> 32) as u32); }
            out.push((i, at, len));
            next = at + len;
            i += if wide { 2 } else { 1 };
        }
        if out.is_empty() { return None; }
        pci::write32(b, 0, f, 0x04, (cmd & 0xFFFF & !0x5) | 0x02 | 0x400);
        let pc = pci::read32(self.bus, self.dev, self.func, 0x04);
        pci::write32(self.bus, self.dev, self.func, 0x04, (pc & 0xFFFF) | 0x02 | 0x04);
        Some(out)
    }

    /// Gives BAR 0 of the device in the slot an address inside the port's memory window and turns decoding on
    /// (bus mastering waits for the driver). Returns (address, length).
    pub fn assign_bar0(&self) -> Option<(u64, u64)> {
        let (b, f) = (self.sec, 0u8);
        let lo = pci::read32(b, 0, f, 0x10);
        if lo & 1 != 0 { return None; }
        let wide = (lo >> 1) & 3 == 2;
        let cmd = pci::read32(b, 0, f, 0x04);
        pci::write32(b, 0, f, 0x04, cmd & !0x7);
        pci::write32(b, 0, f, 0x10, 0xFFFF_FFFF);
        if wide { pci::write32(b, 0, f, 0x14, 0xFFFF_FFFF); }
        let mask = (pci::read32(b, 0, f, 0x10) & !0xF) as u64 | if wide { (pci::read32(b, 0, f, 0x14) as u64) << 32 } else { 0xFFFF_FFFF_0000_0000 };
        let len = (!mask).wrapping_add(1);
        if len == 0 || len > 1 << 30 { return None; }
        // The port's non-prefetchable window, else its prefetchable one.
        let w = pci::read32(self.bus, self.dev, self.func, 0x20);
        let (mut base, mut limit) = (((w & 0xFFF0) as u64) << 16, ((w >> 16 & 0xFFF0) as u64) << 16 | 0xF_FFFF);
        if limit <= base {
            let p = pci::read32(self.bus, self.dev, self.func, 0x24);
            let hi_b = pci::read32(self.bus, self.dev, self.func, 0x28) as u64;
            let hi_l = pci::read32(self.bus, self.dev, self.func, 0x2C) as u64;
            base = ((p & 0xFFF0) as u64) << 16 | hi_b << 32;
            limit = ((p >> 16 & 0xFFF0) as u64) << 16 | 0xF_FFFF | hi_l << 32;
        }
        let at = (base + len - 1) & !(len - 1);
        if limit <= base || at + len - 1 > limit || (!wide && at + len > 1 << 32) { return None; }
        pci::write32(b, 0, f, 0x10, at as u32 | (lo & 0xF));
        if wide { pci::write32(b, 0, f, 0x14, (at >> 32) as u32); }
        pci::write32(b, 0, f, 0x04, (cmd & 0xFFFF & !0x4) | 0x02 | 0x400);
        // The port forwards memory requests and lets the device master.
        let pc = pci::read32(self.bus, self.dev, self.func, 0x04);
        pci::write32(self.bus, self.dev, self.func, 0x04, (pc & 0xFFFF) | 0x02 | 0x04);
        Some((at, len))
    }
}

/// Every bridge whose PCI Express capability says it has a hot-plug-capable slot.
pub fn slots(devs: &[pci::Dev]) -> Vec<Slot> {
    let mut out = Vec::new();
    for d in devs.iter().filter(|d| d.class == 0x06 && d.subclass == 0x04) {
        let mut at = (d.read(0x34) as u8) & !3;
        let mut guard = 0;
        while at >= 0x40 && guard < 48 {
            guard += 1;
            let cap = d.read(at);
            if cap as u8 == 0x10 {
                let ty = (cap >> 20) & 0xF;
                let slot_implemented = cap & (1 << 24) != 0;
                let scap = d.read(at + 0x14);
                if matches!(ty, 4 | 6) && slot_implemented && scap & (1 << 6) != 0 {
                    let sec = (d.read(0x18) >> 8) as u8;
                    out.push(Slot { bus: d.bus, dev: d.dev, func: d.func, cap: at, sec, disk: None, card: None, has_power: scap & (1 << 1) != 0, waiting: 0, asked: None });
                }
                break;
            }
            at = ((cap >> 8) as u8) & !3;
        }
    }
    out
}
