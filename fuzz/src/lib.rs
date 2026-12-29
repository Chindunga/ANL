//! Helpers shared by the fuzz targets.
use vfs::{FsError, Sectors};

/// Sectors backed by fuzzer bytes, padded to whole sectors; out-of-range access is an I/O error, never a panic.
#[derive(Clone)]
pub struct Disk(pub std::rc::Rc<std::cell::RefCell<Vec<u8>>>);

impl Disk {
    pub fn new(data: &[u8]) -> Disk {
        let mut v = data.to_vec();
        v.resize(data.len().div_ceil(512).max(1) * 512, 0);
        Disk(std::rc::Rc::new(std::cell::RefCell::new(v)))
    }
}

impl Sectors for Disk {
    fn sector_count(&self) -> u64 { (self.0.borrow().len() / 512) as u64 }
    fn read_sectors(&mut self, lba: u64, b: &mut [u8]) -> Result<(), FsError> {
        let d = self.0.borrow();
        let o = lba.checked_mul(512).and_then(|o| usize::try_from(o).ok()).ok_or(FsError::Io)?;
        let src = o.checked_add(b.len()).and_then(|e| d.get(o..e)).ok_or(FsError::Io)?;
        b.copy_from_slice(src);
        Ok(())
    }
    fn write_sectors(&mut self, lba: u64, b: &[u8]) -> Result<(), FsError> {
        let mut d = self.0.borrow_mut();
        let o = lba.checked_mul(512).and_then(|o| usize::try_from(o).ok()).ok_or(FsError::Io)?;
        let dst = o.checked_add(b.len()).and_then(|e| d.get_mut(o..e)).ok_or(FsError::Io)?;
        dst.copy_from_slice(b);
        Ok(())
    }
}

/// The largest file `fsd` reads (`FILE_MAX` in `abi/fsipc.rs`).
const READ_MAX: u64 = 24 << 20;

/// Walks a volume: lists folders (depth and count limited), stats and reads files, then tries a few writes.
pub fn exercise(v: &mut dyn vfs::Volume) {
    let _ = (v.fs_name(), v.label(), v.serial(), v.capacity());
    let mut todo = vec![String::from("/")];
    let mut seen = 0;
    while let Some(dir) = todo.pop() {
        let Ok(list) = v.list(&dir) else { continue };
        for e in list.into_iter().take(64) {
            seen += 1;
            if seen > 256 { return; }
            let p = if dir == "/" { format!("/{}", e.name) } else { format!("{}/{}", dir, e.name) };
            // As `fsd` does: a file may be sparse and say any size, and only up to this much is read.
            let small = v.stat(&p).is_ok_and(|e| e.size <= READ_MAX);
            if e.dir { if p.matches('/').count() < 6 { todo.push(p); } continue; }
            let whole = if small { v.read(&p).ok() } else { None };
            // Held open it is the same, in whatever parts.
            if let Ok((id, size)) = v.hold(&p) {
                for off in [0, size / 2, size.saturating_sub(700)] {
                    let part = v.held_read(id, off, 70_000);
                    if let (Some(w), Ok(part)) = (&whole, part) { assert!(w.get(off as usize..).is_some_and(|w| w.starts_with(&part)), "{p} from {off}"); }
                }
                v.release(id);
            }
        }
    }
    let _ = v.check();
    if !v.read_only() {
        let _ = v.make_dir("/fz");
        let _ = v.write("/fz/a", b"fuzz", false);
        let _ = v.write("/fz/a", b"more", true);
        let _ = v.rename("/fz/a", "/fz/b");
        // One that comes in parts while another is written, in the place of one that is held.
        let held = v.hold("/fz/b");
        if let Ok(id) = v.begin("/fz/b", 0) {
            let part = [0x5A; 3000];
            let came = v.put(id, &part).is_ok() && { let _ = v.write("/fz/c", &part[..700], false); v.put(id, &part).is_ok() };
            if came && v.finish(id, "/fz/b").is_ok() { if let Ok(d) = v.read("/fz/b") { assert!(d.len() == 6000 && d.iter().all(|b| *b == 0x5A)); } }
        }
        if let Ok((id, _)) = held { if let Ok(d) = v.held_read(id, 0, 100) { assert_eq!(d, b"fuzzmore"); } v.release(id); }
        let _ = v.remove("/fz/b");
        let _ = v.sync();
        // A volume that was repaired is a good one. What cannot be is said, and stays.
        if let Ok(fixed) = v.repair() {
            let left = v.check();
            assert!(fixed.iter().any(|l| l.starts_with("NOT REPAIRED")) || left.as_ref().is_ok_and(|l| l.is_empty()), "{fixed:?}, and then {left:?}");
        }
    }
}

extern crate alloc;
/// The kernel's ACPI table parser, built for the host.
#[path = "../../kernel/src/drivers/acpi_tables.rs"]
pub mod acpi_tables;
/// The kernel's choice of a VT-d remapping unit.
#[path = "../../kernel/src/drivers/dmar.rs"]
pub mod dmar;
/// The AMD-Vi units and the devices they translate.
#[path = "../../kernel/src/drivers/ivrs.rs"]
pub mod ivrs;

/// The USB host drivers' descriptor parsers (device, configuration, hub, string) and the UVC camera parser.
#[path = "../../userland/src/usbdesc.rs"]
pub mod usbdesc;
#[path = "../../userland/src/pointer.rs"]
pub mod pointer;
#[path = "../../userland/src/kbdlights.rs"]
pub mod kbdlights;
/// The volume steps of a sound codec's amplifiers.
#[path = "../../userland/src/amp.rs"]
pub mod amp;
use aurora_userland::sysabi;
#[path = "../../userland/src/uvc.rs"]
pub mod uvc;
/// What the three host controller drivers share, on a host controller of the fuzzer's.
#[path = "../../userland/src/usbcore.rs"]
pub mod usbcore;
#[path = "../../userland/src/usbbus.rs"]
pub mod usbbus;
pub mod usbdev;
/// powerd, whole (its entry is not run; `power` drives its parts).
#[path = "../../userland/src/bin/powerd.rs"]
#[allow(unused_attributes, dead_code, static_mut_refs)]
pub mod powerd;
pub mod power;

/// Physical memory for the ACPI parser: `data` at `base`; anything outside is not there.
pub struct Mem<'a> { pub base: u64, pub data: &'a [u8] }
impl acpi_tables::Phys for Mem<'_> {
    fn bytes(&self, addr: u64, len: usize) -> Option<&[u8]> {
        let o = usize::try_from(addr.checked_sub(self.base)?).ok()?;
        self.data.get(o..o.checked_add(len)?)
    }
}

/// Where the ACPI seed image sits in "physical memory".
pub const ACPI_BASE: u64 = 0x1000;

/// A small but complete set of ACPI tables at [`ACPI_BASE`]: RSDP 2.0, XSDT, FADT (with a reset register),
/// DSDT (`_S5_` and `_S3_`, a power button and a battery), MADT (2 processors, 1 I/O APIC), TPM2 and DMAR.
pub fn acpi_seed() -> Vec<u8> {
    fn table(sig: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut t = Vec::new();
        t.extend_from_slice(sig);
        t.extend_from_slice(&((36 + body.len()) as u32).to_le_bytes());
        t.resize(36, 0);
        t.extend_from_slice(body);
        t
    }
    let at = |off: usize| ACPI_BASE + off as u64;
    // Layout: RSDP at 0, XSDT at 64, then the tables one after another.
    let mut dsdt_body = Vec::new();
    dsdt_body.extend_from_slice(b"\x08_S5_\x12\x06\x04\x0A\x05\x00\x00\x00");
    dsdt_body.extend_from_slice(b"\x08_S3_\x12\x06\x04\x0A\x01\x00\x00\x00");
    dsdt_body.extend_from_slice(&[0x0C, 0x41, 0xD0, 0x0C, 0x0C]); // PNP0C0C
    dsdt_body.extend_from_slice(b"\x0DPNP0C0A\0");
    let dsdt = table(b"DSDT", &dsdt_body);
    let mut madt_body = vec![0u8; 8];
    madt_body[..4].copy_from_slice(&0xFEE0_0000u32.to_le_bytes());
    for id in 0..2u8 { madt_body.extend_from_slice(&[0, 8, id, id, 1, 0, 0, 0]); }
    madt_body.extend_from_slice(&[1, 12, 0, 0, 0, 0, 0xC0, 0xFE, 0, 0, 0, 0]);
    let madt = table(b"APIC", &madt_body);
    let mut tpm = vec![0u8; 16];
    tpm[4..12].copy_from_slice(&0xFED4_0040u64.to_le_bytes());
    tpm[12..16].copy_from_slice(&7u32.to_le_bytes());
    let tpm2 = table(b"TPM2", &tpm);
    let dmar = table(b"DMAR", &[0u8; 12]);
    let xsdt_at = 64;
    let n = 4;
    let fadt_at = xsdt_at + 36 + 8 * n;
    let fadt_len = 244;
    let dsdt_at = fadt_at + fadt_len;
    let madt_at = dsdt_at + dsdt.len();
    let tpm_at = madt_at + madt.len();
    let dmar_at = tpm_at + tpm2.len();
    let mut fadt = vec![0u8; fadt_len - 36];
    let put = |v: &mut Vec<u8>, o: usize, b: &[u8]| v[o - 36..o - 36 + b.len()].copy_from_slice(b);
    put(&mut fadt, 40, &(at(dsdt_at) as u32).to_le_bytes());
    put(&mut fadt, 46, &9u16.to_le_bytes());
    put(&mut fadt, 64, &0x604u32.to_le_bytes());
    put(&mut fadt, 112, &(1u32 << 10).to_le_bytes());
    put(&mut fadt, 116, &[1]);
    put(&mut fadt, 120, &0xCF9u64.to_le_bytes());
    put(&mut fadt, 128, &[6]);
    let fadt = table(b"FACP", &fadt);
    let mut xsdt_body = Vec::new();
    for t in [fadt_at, madt_at, tpm_at, dmar_at] { xsdt_body.extend_from_slice(&at(t).to_le_bytes()); }
    let xsdt = table(b"XSDT", &xsdt_body);
    let mut img = vec![0u8; dmar_at + dmar.len()];
    img[..8].copy_from_slice(b"RSD PTR ");
    img[9..15].copy_from_slice(b"AURORA");
    img[15] = 2;
    img[24..32].copy_from_slice(&at(xsdt_at).to_le_bytes());
    for (o, t) in [(xsdt_at, &xsdt), (fadt_at, &fadt), (dsdt_at, &dsdt), (madt_at, &madt), (tpm_at, &tpm2), (dmar_at, &dmar)] {
        img[o..o + t.len()].copy_from_slice(t);
    }
    img
}

#[cfg(test)]
mod tests {
    use super::*;
    use acpi_tables::parse;

    /// A DMAR table (39-bit addresses) of units: (register base, covers all, scopes as (kind, start bus, path)).
    fn dmar_table(units: &[(u64, bool, &[(u8, u8, &[u8])])]) -> Vec<u8> {
        let mut t = vec![0u8; 48];
        t[..4].copy_from_slice(b"DMAR");
        t[36] = 38;
        for (base, all, scopes) in units {
            let mut u = vec![0, 0, 0, 0, *all as u8, 0, 0, 0];
            u.extend_from_slice(&base.to_le_bytes());
            for (kind, bus, path) in *scopes {
                u.extend_from_slice(&[*kind, 6 + path.len() as u8, 0, 0, 0, *bus]);
                u.extend_from_slice(path);
            }
            let n = (u.len() as u16).to_le_bytes();
            u[2..4].copy_from_slice(&n);
            t.extend_from_slice(&u);
        }
        t
    }
    /// One bridge, 00:1c.0, to buses 2 and 3.
    fn ivrs_table(blocks: &[(u8, u64, u16, &[u8])]) -> Vec<u8> {
        let mut t = b"IVRS".to_vec();
        t.resize(36, 0);
        t.extend_from_slice(&(48u32 << 8 | 1).to_le_bytes());
        t.resize(48, 0);
        for (kind, base, segment, entries) in blocks {
            let head = if *kind == 0x10 { 24 } else { 40 };
            let mut b = vec![*kind, 0xC1, 0, 0, 2, 0, 0x40, 0];
            b.extend_from_slice(&base.to_le_bytes());
            b.extend_from_slice(&segment.to_le_bytes());
            b.resize(head, 0);
            b.extend_from_slice(entries);
            let n = b.len() as u16;
            b[2..4].copy_from_slice(&n.to_le_bytes());
            t.extend(b);
        }
        t
    }

    #[test]
    fn ivrs_ranges_aliases_and_settings() {
        // 00:01.0 alone, 01:00.0 to 01:1f.7, 02:00.0 to 02:01.0 whose requests carry 00:02.0's number, an I/O APIC.
        let e = [&[2u8, 8, 0, 0xD7][..], &[3, 0, 1, 0], &[4, 0xFF, 1, 0], &[0x43, 0, 2, 0, 0, 0x10, 0, 0], &[4, 8, 2, 0],
            &[2, 0x10, 0, 0], &[0x48, 0, 0, 0xD0, 0, 0xA0, 0, 1], &[0, 0, 0, 0]].concat();
        // The older description of the same unit is passed over, and a unit of another segment.
        let t = ivrs_table(&[(0x10, 0xFED8_0000, 0, &[1, 0, 0, 0]), (0x11, 0xFED8_0000, 0, &e), (0x11, 0xFED9_0000, 1, &[1, 0, 0, 0])]);
        let u = ivrs::parse(&t).unwrap();
        assert_eq!((u.host_bits, u.units.len(), u.units[0].base, u.units[0].flags), (48, 1, 0xFED8_0000, 1));
        assert!(u.covers((0, 1, 0)) && u.covers((1, 0, 0)) && u.covers((1, 31, 7)));
        assert!(!u.covers((0, 1, 1)) && !u.covers((3, 0, 0)), "not named");
        assert!(!u.covers((2, 0, 0)) && !u.covers((2, 1, 0)) && !u.covers((0, 2, 0)), "cannot be told apart");
        assert_eq!(u.settings, [(8, 8, 0xD7), (0xA0, 0xA0, 0xD0)]);
        assert!(ivrs::parse(&ivrs_table(&[(0x10, 0xFED8_0000, 0, &[1, 0, 0, 0])])).unwrap().covers((9, 9, 1)));
    }

    #[test]
    fn ivrs_malformed_is_refused() {
        let all: &[u8] = &[1, 0, 0, 0];
        let good = ivrs_table(&[(0x10, 0xFED8_0000, 0, all)]);
        assert!(ivrs::parse(&good).is_some());
        for n in 0..good.len() { assert!(ivrs::parse(&good[..n]).is_none(), "{n}"); }
        for blocks in [
            &[][..], &[(0x10, 0xFED8_0000, 1, all)], &[(0x10, 0, 0, all)], &[(0x10, 0xFED8_1000, 0, all)],
            &[(0x10, 0xFED8_0000, 0, all), (0x10, 0xFED8_0000, 0, all)],
            // A range that never ends, ends before it starts, ends without a start, or holds another entry.
            &[(0x10, 0xFED8_0000, 0, &[3, 0, 1, 0])], &[(0x10, 0xFED8_0000, 0, &[3, 0, 1, 0, 4, 0, 0, 0])],
            &[(0x10, 0xFED8_0000, 0, &[4, 0, 1, 0])], &[(0x10, 0xFED8_0000, 0, &[3, 0, 1, 0, 2, 1, 1, 0, 4, 9, 1, 0])],
            // Cut short: an eight-byte entry, and an ACPI name.
            &[(0x10, 0xFED8_0000, 0, &[0x42, 0, 1, 0])], &[(0x40, 0xFED8_0000, 0, &[0xF0, 0, 1, 0])],
        ] { assert!(ivrs::parse(&ivrs_table(blocks)).is_none(), "{blocks:?}"); }
    }

    fn one_bridge(b: dmar::Bdf) -> Option<(u8, u8)> { (b == (0, 0x1C, 0)).then_some((2, 3)) }

    #[test]
    fn dmar_takes_the_unit_for_everything_else() {
        // Integrated graphics first, the rest of the machine last, as real firmware has it.
        let t = dmar_table(&[(0xFED9_0000, false, &[(1, 0, &[2, 0])]), (0xFED9_1000, true, &[(3, 0, &[0x1F, 0])])]);
        let (base, bits, s) = dmar::choose(&t, one_bridge).unwrap();
        assert_eq!((base, bits, s.all, s.elsewhere()), (0xFED9_1000, 39, true, 1));
        assert!(!s.covers((0, 2, 0)), "the graphics device belongs to the other unit");
        assert!(s.covers((0, 0x1F, 2)) && s.covers((3, 0, 0)));
    }

    #[test]
    fn dmar_without_such_a_unit_takes_the_first() {
        let t = dmar_table(&[(0xFED9_0000, false, &[(2, 0, &[0x1C, 0])]), (0xFED9_1000, false, &[(1, 0, &[3, 0])])]);
        let (base, _, s) = dmar::choose(&t, one_bridge).unwrap();
        assert_eq!(base, 0xFED9_0000);
        assert!(s.covers((0, 0x1C, 0)) && s.covers((2, 5, 0)) && !s.covers((0, 3, 0)) && !s.covers((4, 0, 0)));
    }

    #[test]
    fn dmar_a_path_through_no_bridge_is_refused() {
        let bad: &[(u8, u8, &[u8])] = &[(1, 0, &[0x1D, 0, 0, 0])];
        assert!(dmar::choose(&dmar_table(&[(0xFED9_0000, false, bad), (0xFED9_1000, true, &[])]), one_bridge).is_none());
        assert!(dmar::choose(&dmar_table(&[(0xFED9_0001, true, &[])]), one_bridge).is_none());
        assert!(dmar::choose(&dmar_table(&[]), one_bridge).is_none());
        let t = dmar_table(&[(0xFED9_0000, true, &[])]);
        assert!(dmar::choose(&t[..t.len() - 1], one_bridge).is_none(), "cut short");
    }

    #[test]
    fn acpi_seed_parses() {
        let img = acpi_seed();
        let t = parse(&Mem { base: ACPI_BASE, data: &img }, ACPI_BASE, 1 << 16).expect("tables");
        assert_eq!((t.revision, t.oem.as_str(), t.cpus, t.ioapics), (2, "AURORA", 2, 1));
        assert_eq!(t.tables, ["DSDT", "FACP", "APIC", "TPM2", "DMAR"]);
        assert_eq!((t.slp_typ_a, t.slp_typ_s3, t.sci_int, t.pm1a_cnt), (5, Some(1), 9, 0x604));
        assert_eq!(t.reset, Some((1, 0xCF9, 6)));
        assert_eq!(t.tpm2, Some((7, 0xFED4_0040)));
        assert_eq!((t.devices.power_buttons, t.devices.batteries, t.dmars), (1, 1, 1));
        assert!(t.dmar.is_some());
    }

    /// Regressions for the pointer-based parser this replaced: a FADT shorter than its fields, a DSDT shorter
    /// than 8 bytes (its scan length underflowed) or longer than memory, a MADT claiming 4 GiB, an entry
    /// running off the table. Each must parse without reading outside the image.
    #[test]
    fn acpi_corrupt_tables_stay_inside() {
        let img = acpi_seed();
        let find = |sig: &[u8]| img.windows(4).rposition(|w| w == sig).unwrap();
        let mut cases = Vec::new();
        let mut v = img.clone(); let f = find(b"FACP"); v[f + 4..f + 8].copy_from_slice(&40u32.to_le_bytes()); cases.push(v);
        let mut v = img.clone(); let d = find(b"DSDT"); v[d + 4..d + 8].copy_from_slice(&4u32.to_le_bytes()); cases.push(v);
        let mut v = img.clone(); let d = find(b"DSDT"); v[d + 4..d + 8].copy_from_slice(&(3u32 << 20).to_le_bytes()); cases.push(v);
        let mut v = img.clone(); let m = find(b"APIC"); v[m + 4..m + 8].copy_from_slice(&u32::MAX.to_le_bytes()); cases.push(v);
        let mut v = img.clone(); let m = find(b"APIC"); let e = m + 44; v[e + 1] = 255; cases.push(v);
        let mut v = img.clone(); v.truncate(find(b"DMAR") + 20); cases.push(v);
        for (i, v) in cases.iter().enumerate() {
            let t = parse(&Mem { base: ACPI_BASE, data: v }, ACPI_BASE, 1 << 16);
            assert!(t.is_some(), "case {i}: the RSDP and XSDT are intact");
        }
        // A DSDT of 4 bytes is not read at all; a FADT of 40 bytes gives zeros for the fields it lacks.
        let t = parse(&Mem { base: ACPI_BASE, data: &cases[1] }, ACPI_BASE, 1 << 16).unwrap();
        assert_eq!((t.slp_typ_a, t.tables.contains(&String::from("DSDT"))), (0, false));
        let t = parse(&Mem { base: ACPI_BASE, data: &cases[0] }, ACPI_BASE, 1 << 16).unwrap();
        assert_eq!((t.sci_int, t.reset), (0, None));
    }
}
