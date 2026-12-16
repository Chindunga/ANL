//! ACPI: finds the RSDP from the UEFI configuration table, walks the XSDT,
//! counts CPUs from the MADT, and implements S5 power-off and reset from the
//! FADT (+ the \_S5 package in the DSDT).
use x86_64::instructions::port::Port;
use crate::intel_media::{self, Topology};

pub use super::acpi_tables::{scan_aml, Devices, Tables};

/// The firmware's tables (see `acpi_tables.rs`), and the media-engine topology from the DMAR table.
#[derive(Default, Clone)]
pub struct Acpi {
    pub t: Tables,
    pub intel_media: Topology,
}
impl core::ops::Deref for Acpi { type Target = Tables; fn deref(&self) -> &Tables { &self.t } }

/// Physical memory below `limit`, identity-mapped at boot.
struct Identity { limit: u64 }
impl super::acpi_tables::Phys for Identity {
    fn bytes(&self, addr: u64, len: usize) -> Option<&[u8]> {
        if addr == 0 || addr.checked_add(len as u64)? > self.limit { return None; }
        Some(unsafe { core::slice::from_raw_parts(addr as *const u8, len) })
    }
}

pub fn parse(rsdp: u64, phys_limit: u64) -> Option<Acpi> {
    let mem = Identity { limit: phys_limit };
    let t = super::acpi_tables::parse(&mem, rsdp, intel_media::MAX_DMAR)?;
    // One well-formed DMAR table describes the media engines; none means there are none to describe, and a
    // malformed one or several mean the description cannot be trusted.
    let intel_media = match (t.dmars, t.dmar) {
        (0, _) => Topology::Absent,
        (1, Some((at, n))) => intel_media::discover(unsafe { core::slice::from_raw_parts(at as *const u8, n) }),
        _ => Topology::Invalid,
    };
    Some(Acpi { t, intel_media })
}

impl Acpi {
    pub fn power_off(&self) -> ! {
        if self.pm1a_cnt != 0 {
            unsafe { Port::<u16>::new(self.pm1a_cnt).write((self.slp_typ_a << 10) | (1 << 13)) };
        }
        loop { x86_64::instructions::hlt(); }
    }
    pub fn reset(&self) -> ! {
        if let Some((1, addr, v)) = self.reset { unsafe { Port::<u8>::new(addr as u16).write(v) }; }
        unsafe { Port::<u8>::new(0x64).write(0xFE) };
        loop { x86_64::instructions::hlt(); }
    }
}
