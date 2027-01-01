//! Read-only PCI adapter inventory for the native AGX bring-up programme.
//! Identification is not authorization: no BAR sizing, MMIO, DMA or render
//! capability follows from this information, including for known device IDs.

pub mod amd_firmware;
pub mod diagnostic;
pub mod copy;
mod packets;
pub mod turing;
pub mod ring;
pub mod mtt_memory;
pub mod probe;
pub mod gpu_vm;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Vendor { Amd, Intel, Nvidia, MooreThreads, Virtio, Other }
impl Vendor {
    pub const fn from_pci(id: u16) -> Self {
        match id {
            0x1002 => Self::Amd,
            0x8086 => Self::Intel,
            0x10de => Self::Nvidia,
            0x1ed5 => Self::MooreThreads,
            0x1af4 => Self::Virtio,
            _ => Self::Other,
        }
    }
    pub const fn name(self) -> &'static str {
        match self {
            Self::Amd => "AMD/ATI", Self::Intel => "Intel",
            Self::Nvidia => "NVIDIA", Self::MooreThreads => "Moore Threads (MTT)",
            Self::Virtio => "virtio", Self::Other => "unknown",
        }
    }
}

/// The candidate path is descriptive, not a driver grant or a capability.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route { IntelHaswellSnapshot, QemuRv100Scanout, VirtioGpu, NativeResearch, Unidentified }
impl Route {
    pub const fn name(self) -> &'static str {
        match self {
            Self::IntelHaswellSnapshot => "Haswell read-only probe candidate",
            Self::QemuRv100Scanout => "QEMU RV100 scanout candidate",
            Self::VirtioGpu => "virtio-gpu candidate",
            Self::NativeResearch => "native driver research; no acceleration",
            Self::Unidentified => "unidentified; no native acceleration",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Adapter {
    pub vendor_id: u16,
    pub device_id: u16,
    pub subsystem_vendor: u16,
    pub subsystem_device: u16,
    pub revision: u8,
    pub subclass: u8,
    pub interface: u8,
}
impl Adapter {
    /// Standard type-0 PCI config dwords: 0x00, 0x08, 0x0c, 0x2c.
    /// No guessing at vendor-specific configuration or accelerator-class devices.
    pub const fn from_header(id: u32, class: u32, header: u32, subsystem: u32) -> Option<Self> {
        if id as u16 == 0 || id as u16 == u16::MAX || (id >> 16) as u16 == u16::MAX
            || class >> 24 != 3 || (header >> 16) & 0x7f != 0 {
            return None;
        }
        Some(Self {
            vendor_id: id as u16, device_id: (id >> 16) as u16,
            subsystem_vendor: subsystem as u16, subsystem_device: (subsystem >> 16) as u16,
            revision: class as u8, subclass: (class >> 16) as u8, interface: (class >> 8) as u8,
        })
    }
    pub const fn vendor(self) -> Vendor { Vendor::from_pci(self.vendor_id) }
    pub const fn route(self) -> Route {
        match (self.vendor_id, self.device_id, self.subsystem_vendor, self.subsystem_device) {
            (0x8086, 0x0412, _, _) => Route::IntelHaswellSnapshot,
            (0x1002, 0x5159, 0x1af4, 0x1100) => Route::QemuRv100Scanout,
            (0x1af4, 0x1050, _, _) => Route::VirtioGpu,
            (0x1002 | 0x8086 | 0x10de | 0x1ed5, _, _, _) => Route::NativeResearch,
            _ => Route::Unidentified,
        }
    }
}

/// Only the programmed address is available from a BAR read. Size, mapping
/// suitability, VRAM ownership and DMA isolation are deliberately not inferred.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bar { Absent, Io(u32), Memory32 { base: u32, prefetch: bool },
    Memory64 { base: u64, prefetch: bool }, UpperHalf, Invalid }

pub fn decode_bars(raw: [u32; 6]) -> [Bar; 6] {
    let mut out = [Bar::Absent; 6];
    let mut i = 0;
    while i < raw.len() {
        let lo = raw[i];
        if lo == u32::MAX { out[i] = Bar::Invalid; }
        else if lo & 1 != 0 {
            if lo & 2 != 0 { out[i] = Bar::Invalid; }
            else if lo & !3 != 0 { out[i] = Bar::Io(lo & !3); }
        } else {
            let prefetch = lo & 8 != 0;
            match (lo >> 1) & 3 {
                0 => {
                    if lo & !15 != 0 { out[i] = Bar::Memory32 { base: lo & !15, prefetch }; }
                }
                2 if i + 1 < raw.len() => {
                    let base = u64::from(lo & !15) | (u64::from(raw[i + 1]) << 32);
                    out[i] = if base == 0 { Bar::Absent } else { Bar::Memory64 { base, prefetch } };
                    i += 1;
                    out[i] = Bar::UpperHalf;
                }
                _ => out[i] = Bar::Invalid,
            }
        }
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    fn adapter(v: u16, d: u16, sub: u32) -> Adapter {
        Adapter::from_header(u32::from(v) | (u32::from(d) << 16), 0x0300_0002, 0, sub).unwrap()
    }
    #[test]
    fn vendor_detection_does_not_confer_native_support() {
        for (v, d, vendor) in [(0x1002, 0x73bf, Vendor::Amd), (0x8086, 0x56a0, Vendor::Intel),
            (0x10de, 0x2684, Vendor::Nvidia), (0x1ed5, 0x0201, Vendor::MooreThreads)] {
            let a = adapter(v, d, 0);
            assert_eq!(a.vendor(), vendor);
            assert_eq!(a.route(), Route::NativeResearch);
        }
        assert_eq!(adapter(0x8086, 0x0412, 0).route(), Route::IntelHaswellSnapshot);
        assert_eq!(adapter(0x1002, 0x5159, 0x1100_1af4).route(), Route::QemuRv100Scanout);
        assert_eq!(adapter(0x1002, 0x5159, 0).route(), Route::NativeResearch);
        assert_eq!(adapter(0x1af4, 0x1050, 0).route(), Route::VirtioGpu);
        assert_eq!(adapter(0x1234, 0x1111, 0).route(), Route::Unidentified);
    }
    #[test]
    fn refuses_non_display_and_invalid_headers() {
        for class in [0x0403_0000, 0x0600_0000, 0x1200_0000, u32::MAX] {
            assert!(Adapter::from_header(0x0201_1ed5, class, 0, 0).is_none());
        }
        for id in [0, u32::MAX, 0xffff_1002] {
            assert!(Adapter::from_header(id, 0x0300_0000, 0, 0).is_none());
        }
        assert!(Adapter::from_header(0x0201_1ed5, 0x0300_0000, 1 << 16, 0).is_none());
        assert!(Adapter::from_header(0x0201_1ed5, 0x0302_0000, 0x80 << 16, 0).is_some());
    }
    #[test]
    fn bar_addresses_are_not_sizes() {
        assert_eq!(decode_bars([0xd000_0008, 0xc001, 0x0000_000c, 2, 0, 4]), [
            Bar::Memory32 { base: 0xd000_0000, prefetch: true }, Bar::Io(0xc000),
            Bar::Memory64 { base: 0x2_0000_0000, prefetch: true }, Bar::UpperHalf, Bar::Absent, Bar::Invalid]);
        assert_eq!(decode_bars([4, 0, u32::MAX, 3, 2, 6]),
            [Bar::Absent, Bar::UpperHalf, Bar::Invalid, Bar::Invalid, Bar::Invalid, Bar::Invalid]);
    }
}
