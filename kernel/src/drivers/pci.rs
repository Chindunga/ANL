//! PCI configuration space (legacy 0xCF8/0xCFC mechanism) and enumeration.
use alloc::string::String;
use alloc::vec::Vec;
use alloc::format;
use crate::arch::cpu::{in32, out32};

#[derive(Clone, Debug)]
pub struct Dev {
    pub bus: u8, pub dev: u8, pub func: u8,
    pub vendor: u16, pub device: u16,
    pub class: u8, pub subclass: u8, pub prog_if: u8,
    pub irq: u8,
    pub driver: &'static str,
}

fn addr(b: u8, d: u8, f: u8, off: u8) -> u32 {
    0x8000_0000 | (b as u32) << 16 | (d as u32) << 11 | (f as u32) << 8 | (off as u32 & 0xFC)
}
/// The address/data port pair is shared by every CPU: user-mode drivers on
/// other cores reach configuration space through the kernel too.
static CFG: crate::klock::Mutex<()> = crate::klock::Mutex::new(());
pub fn read32(b: u8, d: u8, f: u8, off: u8) -> u32 {
    if !crate::driver_guard::valid_bdf(d, f) { return u32::MAX; }
    x86_64::instructions::interrupts::without_interrupts(|| {
        let _g = CFG.lock();
        out32(0xCF8, addr(b, d, f, off)); in32(0xCFC)
    })
}
pub fn write32(b: u8, d: u8, f: u8, off: u8, v: u32) {
    if !crate::driver_guard::valid_bdf(d, f) { return; }
    x86_64::instructions::interrupts::without_interrupts(|| {
        let _g = CFG.lock();
        out32(0xCF8, addr(b, d, f, off)); out32(0xCFC, v)
    })
}

/// The machine's configuration space.
pub struct Machine;
impl super::busmaster::Config for Machine {
    fn read(&mut self, (b, d, f): super::busmaster::Bdf, off: u8) -> u32 { read32(b, d, f, off) }
    fn write(&mut self, (b, d, f): super::busmaster::Bdf, off: u8, v: u32) { write32(b, d, f, off, v) }
}

impl Dev {
    pub fn read(&self, off: u8) -> u32 { read32(self.bus, self.dev, self.func, off) }
    pub fn write(&self, off: u8, v: u32) { write32(self.bus, self.dev, self.func, off, v) }
    /// Memory space + bus mastering on, legacy INTx off (we poll).
    pub fn enable(&self) {
        let c = self.read(0x04);
        self.write(0x04, (c & 0xFFFF) | 0x02 | 0x04 | 0x400);
    }
    /// Base address of a memory BAR (handles 64-bit BARs).
    pub fn bar(&self, i: u8) -> u64 {
        let lo = self.read(0x10 + i * 4);
        if lo & 1 != 0 { return (lo & !3) as u64; }
        let mut a = (lo & !0xF) as u64;
        if (lo >> 1) & 3 == 2 { a |= (self.read(0x14 + i * 4) as u64) << 32; }
        a
    }
    /// (base, length, is_memory) of every BAR; length found by the all-ones
    /// probe with decoding off. The upper half of a 64-bit BAR reads as empty.
    pub fn bars(&self) -> [(u64, u64, bool); 6] {
        let mut out = [(0u64, 0u64, false); 6];
        let cmd = self.read(0x04);
        self.write(0x04, cmd & !0x3);
        let mut i = 0u8;
        while i < 6 {
            let o = 0x10 + i * 4;
            let lo = self.read(o);
            let io = lo & 1 != 0;
            let wide = !io && (lo >> 1) & 3 == 2 && i < 5;
            self.write(o, 0xFFFF_FFFF);
            let m = self.read(o);
            self.write(o, lo);
            let mut size_mask = if io { (m & !3) as u64 | 0xFFFF_FFFF_0000_0000 } else { (m & !0xF) as u64 };
            let mut base = if io { (lo & !3) as u64 } else { (lo & !0xF) as u64 };
            if wide {
                let hi = self.read(o + 4);
                self.write(o + 4, 0xFFFF_FFFF);
                let mh = self.read(o + 4);
                self.write(o + 4, hi);
                size_mask |= (mh as u64) << 32;
                base |= (hi as u64) << 32;
            } else if !io { size_mask |= 0xFFFF_FFFF_0000_0000; }
            let len = if m == 0 || m == 0xFFFF_FFFF && lo == 0 { 0 } else { (!size_mask).wrapping_add(1) };
            if base != 0 && len != 0 { out[i as usize] = (base, len, !io); }
            i += if wide { 2 } else { 1 };
        }
        self.write(0x04, cmd);
        out
    }
    /// Inventory only: type-0 config header, no writes or resource grants.
    pub fn agx_adapter(&self) -> Option<aurora_gfx::agx::native::Adapter> {
        if self.class != 3 { return None; }
        let id = self.read(0);
        let class = self.read(8);
        let header = self.read(0x0c);
        let subsystem = self.read(0x2c);
        if id != (u32::from(self.device) << 16 | u32::from(self.vendor))
            || class >> 8 != (u32::from(self.class) << 16 | u32::from(self.subclass) << 8 | u32::from(self.prog_if))
            || self.read(0) != id { return None; }
        aurora_gfx::agx::native::Adapter::from_header(id, class, header, subsystem)
    }
    pub fn slot(&self) -> String { format!("{:02x}:{:02x}.{}", self.bus, self.dev, self.func) }
    pub fn class_name(&self) -> &'static str { class_name(self.class, self.subclass, self.prog_if) }
    pub fn name(&self) -> &'static str { device_name(self.vendor, self.device) }
}

/// Where the memory BARs of every function but this one begin, also those of bridges and of expansion ROMs that are on. (Their
/// sizes would take a probe, which turns a device in use off for a moment.)
pub fn other_bars(bdf: (u8, u8, u8)) -> Vec<u64> {
    let mut out = Vec::new();
    for d in scan().iter().filter(|d| (d.bus, d.dev, d.func) != bdf) {
        let (count, rom) = match d.read(0x0C) >> 16 & 0x7F { 0 => (6, 0x30), 1 => (2, 0x38), _ => continue };
        let mut i = 0;
        while i < count {
            let lo = d.read(0x10 + i * 4);
            if lo & 1 == 0 && lo & !0xF != 0 { out.push(d.bar(i)); }
            i += if lo & 7 == 4 { 2 } else { 1 };
        }
        let rom = d.read(rom);
        if rom & 1 != 0 { out.push(u64::from(rom & !0x7FF)); }
    }
    out
}

pub fn scan() -> Vec<Dev> {
    let mut out = Vec::new();
    for bus in 0..=255u8 {
        for dev in 0..32u8 {
            let id = read32(bus, dev, 0, 0);
            if id & 0xFFFF == 0xFFFF { continue; }
            let multi = (read32(bus, dev, 0, 0x0C) >> 16) & 0x80 != 0;
            for func in 0..if multi { 8 } else { 1 } {
                let id = read32(bus, dev, func, 0);
                if id & 0xFFFF == 0xFFFF { continue; }
                let cls = read32(bus, dev, func, 0x08);
                out.push(Dev {
                    bus, dev, func, vendor: id as u16, device: (id >> 16) as u16,
                    class: (cls >> 24) as u8, subclass: (cls >> 16) as u8, prog_if: (cls >> 8) as u8,
                    irq: read32(bus, dev, func, 0x3C) as u8, driver: "",
                });
            }
        }
    }
    out
}

/// Whether a function nobody drives must keep its power and its access to memory: bridges forward for others, a display
/// may still read the firmware's picture, and an AMD IOMMU is a PCI function whose command and event rings are in memory.
pub fn host_part(class: u8, sub: u8) -> bool { matches!(class, 0x03 | 0x06) || (class, sub) == (0x08, 0x06) }

pub fn class_name(c: u8, s: u8, p: u8) -> &'static str {
    match (c, s, p) {
        (0x01, 0x01, _) => "IDE controller",
        (0x01, 0x06, 0x01) => "SATA controller (AHCI)",
        (0x01, 0x08, 0x02) => "NVMe controller",
        (0x01, 0x00, _) => "SCSI controller",
        (0x01, _, _) => "Storage controller",
        (0x02, 0x00, _) => "Ethernet controller",
        (0x02, 0x80, _) => "Wireless / other network",
        (0x02, _, _) => "Network controller",
        (0x03, 0x00, _) => "VGA display controller",
        (0x03, _, _) => "Display controller",
        (0x04, 0x01, _) => "Audio device",
        (0x04, 0x03, _) => "HD Audio controller",
        (0x04, _, _) => "Multimedia controller",
        (0x05, _, _) => "Memory controller",
        (0x06, 0x00, _) => "Host bridge",
        (0x06, 0x01, _) => "ISA / LPC bridge",
        (0x06, 0x04, _) => "PCI-to-PCI bridge",
        (0x06, _, _) => "Bridge",
        (0x07, 0x00, _) => "Serial controller",
        (0x07, _, _) => "Communication controller",
        (0x08, 0x06, _) => "IOMMU",
        (0x08, _, _) => "System peripheral",
        (0x09, _, _) => "Input controller",
        (0x0C, 0x03, 0x00) => "USB 1.1 controller (UHCI)",
        (0x0C, 0x03, 0x10) => "USB 1.1 controller (OHCI)",
        (0x0C, 0x03, 0x20) => "USB 2.0 controller (EHCI)",
        (0x0C, 0x03, 0x30) => "USB 3 controller (xHCI)",
        (0x0C, 0x05, _) => "SMBus controller",
        (0x0C, _, _) => "Serial bus controller",
        (0x0D, _, _) => "Wireless controller",
        (0x10, _, _) => "Encryption controller",
        (0x11, _, _) => "Signal processing controller",
        (0x12, _, _) => "Processing accelerator",
        (0xFF, _, _) => "Vendor-specific device",
        _ => "Unclassified device",
    }
}

pub fn device_name(v: u16, d: u16) -> &'static str {
    match (v, d) {
        (0x8086, 0x29C0) => "Intel Q35 host bridge",
        (0x8086, 0x2918) => "Intel ICH9 LPC bridge",
        (0x8086, 0x2922) => "Intel ICH9 AHCI",
        (0x8086, 0x2930) => "Intel ICH9 SMBus",
        (0x8086, 0x1237) => "Intel 440FX host bridge",
        (0x8086, 0x7000) => "Intel PIIX3 ISA bridge",
        (0x8086, 0x7010) => "Intel PIIX3 IDE",
        (0x8086, 0x7113) => "Intel PIIX4 ACPI",
        (0x8086, 0x100E) => "Intel 82540EM Gigabit",
        (0x8086, 0x10D3) => "Intel 82574L (e1000e)",
        (0x8086, 0x293E) => "Intel ICH9 HD Audio",
        (0x8086, 0x2668) => "Intel ICH6 HD Audio",
        (0x1B36, 0x000D) => "Red Hat QEMU xHCI",
        (0x1B36, 0x0010) => "Red Hat QEMU NVMe",
        (0x1B36, 0x0001) => "Red Hat PCI bridge",
        (0x1234, 0x1111) => "QEMU standard VGA",
        (0x1AF4, 0x1000) | (0x1AF4, 0x1041) => "Virtio network",
        (0x1AF4, 0x1001) | (0x1AF4, 0x1042) => "Virtio block",
        (0x1AF4, 0x1050) => "Virtio GPU",
        (0x10EC, 0x8139) => "Realtek RTL8139",
        (0x10EC, 0x8168) => "Realtek RTL8111/8168",
        (0x15AD, 0x0405) => "VMware SVGA II",
        (0x80EE, 0xBEEF) => "VirtualBox graphics",
        _ => "",
    }
}

pub fn vendor_name(v: u16) -> &'static str {
    match v {
        0x1ED5 => "Moore Threads", 0x8086 => "Intel", 0x1022 => "AMD", 0x10DE => "NVIDIA", 0x1002 => "AMD/ATI", 0x10EC => "Realtek",
        0x14E4 => "Broadcom", 0x1B36 => "Red Hat", 0x1AF4 => "Red Hat (virtio)", 0x1234 => "QEMU",
        0x144D => "Samsung", 0x15B7 => "SanDisk/WD", 0x1987 => "Phison", 0x168C => "Qualcomm Atheros",
        0x8087 => "Intel", 0x1106 => "VIA", 0x1912 => "Renesas", 0x1B21 => "ASMedia", 0x15AD => "VMware",
        0x80EE => "VirtualBox", _ => "",
    }
}
