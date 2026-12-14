//! ACPI: finds the RSDP from the UEFI configuration table, walks the XSDT,
//! counts CPUs from the MADT, and implements S5 power-off and reset from the
//! FADT (+ the \_S5 package in the DSDT).
use alloc::string::String;
use alloc::vec::Vec;
use x86_64::instructions::port::Port;
use crate::intel_media::{self, Topology};

#[derive(Default, Clone)]
pub struct Acpi {
    pub revision: u8,
    pub oem: String,
    pub tables: Vec<String>,
    pub cpus: u32,
    pub ioapics: u32,
    pub pm1a_cnt: u16,
    pub slp_typ_a: u16,
    pub reset: Option<(u8, u64, u8)>, // (address space, address, value)
    /// Local APIC IDs of enabled processors, in MADT order (BSP first on QEMU/OVMF).
    pub apic_ids: Vec<u32>,
    pub lapic: u64,
    pub pm1a_evt: u16,
    pub pm1_evt_len: u8,
    pub pm_tmr: u16,
    /// SLP_TYP for S3 (suspend to RAM), if the DSDT has an `_S3_` package.
    pub slp_typ_s3: Option<u16>,
    pub facs: u64,
    pub century: u8,
    pub intel_media: Topology,
    /// The TPM2 table: (start method, control area address). Method 6 is the TIS interface, 7 is CRB.
    pub tpm2: Option<(u32, u64)>,
}

unsafe fn rd<T: Copy>(a: u64) -> T { unsafe { core::ptr::read_unaligned(a as *const T) } }
fn sig(a: u64) -> String { (0..4).map(|i| unsafe { rd::<u8>(a + i) } as char).collect() }

pub fn parse(rsdp: u64, phys_limit: u64) -> Option<Acpi> {
    let mapped = |start: u64, len: u64| start != 0 && start.checked_add(len).is_some_and(|end| end <= phys_limit);
    unsafe {
        if !mapped(rsdp, 20) { return None; }
        if (0..8).map(|i| rd::<u8>(rsdp + i)).collect::<Vec<_>>() != b"RSD PTR " { return None; }
        let mut a = Acpi { revision: rd(rsdp + 15), ..Default::default() };
        a.oem = (0..6).map(|i| rd::<u8>(rsdp + 9 + i) as char).collect::<String>().trim().into();
        if a.revision >= 2 && !mapped(rsdp, 36) { return None; }
        let (root, wide) = if a.revision >= 2 { (rd::<u64>(rsdp + 24), true) } else { (rd::<u32>(rsdp + 16) as u64, false) };
        if !mapped(root, 36) { return None; }
        let len: u32 = rd(root + 4);
        if !(36..=1 << 20).contains(&len) || !mapped(root, u64::from(len)) { return None; }
        let n = (len as u64 - 36) / if wide { 8 } else { 4 };
        for i in 0..n {
            let t = if wide { rd::<u64>(root + 36 + i * 8) } else { rd::<u32>(root + 36 + i * 4) as u64 };
            if !mapped(t, 36) { continue; }
            let s = sig(t);
            match s.as_str() {
                "FACP" => fadt(&mut a, t),
                "APIC" => madt(&mut a, t),
                "TPM2" if rd::<u32>(t + 4) >= 52 => a.tpm2 = Some((rd::<u32>(t + 48), rd::<u64>(t + 40))),
                "DMAR" => {
                    let size = rd::<u32>(t + 4) as usize;
                    a.intel_media = if a.intel_media == Topology::Absent
                        && (48..=intel_media::MAX_DMAR).contains(&size) && mapped(t, size as u64) {
                        intel_media::discover(core::slice::from_raw_parts(t as *const u8, size))
                    } else { Topology::Invalid };
                }
                _ => {}
            }
            a.tables.push(s);
        }
        Some(a)
    }
}

unsafe fn fadt(a: &mut Acpi, t: u64) {
    unsafe {
        let len: u32 = rd(t + 4);
        a.pm1a_cnt = rd::<u32>(t + 64) as u16;
        a.pm1a_evt = rd::<u32>(t + 56) as u16;
        a.pm_tmr = rd::<u32>(t + 76) as u16;
        a.pm1_evt_len = rd(t + 88);
        a.century = rd(t + 108);
        a.facs = rd::<u32>(t + 36) as u64;
        if len >= 140 { let x: u64 = rd(t + 132); if x != 0 { a.facs = x; } }
        let flags: u32 = rd(t + 112);
        if len >= 129 && flags & (1 << 10) != 0 {
            a.reset = Some((rd(t + 116), rd(t + 120), rd(t + 128)));
        }
        let mut dsdt = rd::<u32>(t + 40) as u64;
        if len >= 148 { let x: u64 = rd(t + 140); if x != 0 { dsdt = x; } }
        if dsdt != 0 {
            a.tables.push(sig(dsdt));
            let dl: u32 = rd(dsdt + 4);
            a.slp_typ_a = sleep_type(dsdt, dl, b"_S5_").unwrap_or(0);
            a.slp_typ_s3 = sleep_type(dsdt, dl, b"_S3_");
        }
    }
}

/// Finds `name` (e.g. `_S5_`) in the DSDT, then PackageOp (0x12), PkgLength,
/// NumElements, and returns the first element (SLP_TYPa).
unsafe fn sleep_type(dsdt: u64, dl: u32, name: &[u8; 4]) -> Option<u16> {
    unsafe {
        for o in 36..dl as u64 - 8 {
            if rd::<[u8; 4]>(dsdt + o) != *name { continue; }
            let mut p = dsdt + o + 4;
            if rd::<u8>(p) != 0x12 { continue; }
            p += 1;
            let lead: u8 = rd(p);
            p += 1 + ((lead >> 6) as u64);
            p += 1; // NumElements
            let v: u8 = rd(p);
            return Some(match v { 0x0A => rd::<u8>(p + 1) as u16, 0x00 => 0, 0x01 => 1, x => x as u16 });
        }
        None
    }
}

unsafe fn madt(a: &mut Acpi, t: u64) {
    unsafe {
        let len: u32 = rd(t + 4);
        a.lapic = rd::<u32>(t + 36) as u64;
        let mut o = 44u64;
        while o + 2 <= len as u64 {
            let (ty, l): (u8, u8) = (rd(t + o), rd(t + o + 1));
            if l < 2 { break; }
            match ty {
                0 => if rd::<u32>(t + o + 4) & 1 != 0 { a.cpus += 1; a.apic_ids.push(rd::<u8>(t + o + 3) as u32); },
                5 => a.lapic = rd(t + o + 4),
                1 => a.ioapics += 1,
                9 => if rd::<u32>(t + o + 8) & 1 != 0 { a.cpus += 1; a.apic_ids.push(rd(t + o + 4)); },
                _ => {}
            }
            o += l as u64;
        }
    }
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
