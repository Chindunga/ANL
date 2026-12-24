//! ACPI table parsing on byte slices: the RSDP, the XSDT or RSDT, the FADT (with the DSDT's sleep types), the
//! MADT, SSDTs, TPM2, DMAR and IVRS. The firmware's tables are input the kernel does not control: every read is
//! bounded by the table's own length and by what [`Phys`] can hand out, so a short, oversized or corrupt table
//! gives zeros or `None`, never a read outside it. Pure (no kernel state), so the host fuzzes it
//! (`fuzz/fuzz_targets/acpi.rs`); `acpi.rs` reads physical memory through it.
use alloc::string::String;
use alloc::vec::Vec;

/// Physical memory as the parser may read it: `len` bytes at `addr`, or `None` if any of it is not there.
pub trait Phys { fn bytes(&self, addr: u64, len: usize) -> Option<&[u8]>; }

/// What the AML namespace declares, found by scanning for hardware ids and thermal-zone opcodes. A scan, not
/// an interpreter: it says what the firmware describes, not whether a method works.
#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
pub struct Devices {
    pub thermal_zones: u32,
    pub batteries: u32,
    pub ac_adapters: u32,
    pub lids: u32,
    pub power_buttons: u32,
    pub sleep_buttons: u32,
    pub fans: u32,
}

#[derive(Default, Clone, Debug)]
pub struct Tables {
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
    /// The TPM2 table: (start method, control area address). Method 6 is the TIS interface, 7 is CRB.
    pub tpm2: Option<(u32, u64)>,
    /// The SCI: its interrupt, and the SMI command port and value that hand ACPI events from SMM to the OS.
    pub sci_int: u16,
    pub smi_cmd: u32,
    pub acpi_enable: u8,
    /// General-purpose event block 0 (status bytes, then as many enable bytes).
    pub gpe0_blk: u16,
    pub gpe0_len: u8,
    /// FADT flags: bit 4 is "the power button is a control-method device", bit 5 the same for sleep.
    pub fadt_flags: u32,
    /// Devices the firmware describes in the DSDT and SSDTs (found by their hardware ids).
    pub devices: Devices,
    /// The last well-formed DMAR table (address, length), and how many DMAR tables there were.
    pub dmar: Option<(u64, usize)>,
    pub dmars: u32,
    /// The IVRS table (AMD-Vi), if it is well-formed (address, length).
    pub ivrs: Option<(u64, usize)>,
    /// Copies of the AML tables (the DSDT first, then the SSDTs, whole), for acpid; at most [`MAX_AML`] bytes.
    pub aml: Vec<Vec<u8>>,
}

/// Largest root table, SSDT and FADT read; largest DSDT.
const MAX_TABLE: usize = 1 << 20;
const MAX_DSDT: usize = 4 << 20;
/// More entries than any machine has: the rest are ignored.
const MAX_ENTRIES: usize = 1024;
const MAX_CPUS: usize = 4096;

/// Little-endian reads inside one table: past its end they give 0.
struct T<'a>(&'a [u8]);
impl T<'_> {
    fn b(&self, o: usize) -> u8 { self.0.get(o).copied().unwrap_or(0) }
    fn n<const N: usize>(&self, o: usize) -> [u8; N] {
        let mut v = [0u8; N];
        if let Some(s) = o.checked_add(N).and_then(|e| self.0.get(o..e)) { v.copy_from_slice(s); }
        v
    }
    fn u16(&self, o: usize) -> u16 { u16::from_le_bytes(self.n(o)) }
    fn u32(&self, o: usize) -> u32 { u32::from_le_bytes(self.n(o)) }
    fn u64(&self, o: usize) -> u64 { u64::from_le_bytes(self.n(o)) }
}

/// A whole table at `addr`: its header says how long it is (36 to `max` bytes), and all of it must be readable.
fn table<'a>(p: &'a dyn Phys, addr: u64, max: usize) -> Option<&'a [u8]> {
    let h = p.bytes(addr, 36)?;
    let len = T(h).u32(4) as usize;
    if !(36..=max).contains(&len) { return None; }
    p.bytes(addr, len)
}

fn sig(t: &[u8]) -> String { t.iter().take(4).map(|&c| c as char).collect() }

/// Most bytes of AML tables kept for acpid, and most tables.
pub const MAX_AML: usize = 4 << 20;
pub const MAX_AML_TABLES: usize = 64;

/// Keeps a copy of a whole DSDT or SSDT (the DSDT goes first) while the total stays within [`MAX_AML`].
fn keep_aml(a: &mut Tables, t: &[u8]) {
    let total: usize = a.aml.iter().map(|x| x.len()).sum();
    if a.aml.len() >= MAX_AML_TABLES || total + t.len() > MAX_AML { return; }
    if t.starts_with(b"DSDT") { a.aml.insert(0, t.to_vec()); } else { a.aml.push(t.to_vec()); }
}

/// Counts the devices declared in one AML table body.
pub fn scan_aml(aml: &[u8], d: &mut Devices) {
    // Compressed EISA ids: PNP0C0A battery, PNP0C0C power button, PNP0C0D lid, PNP0C0E sleep button, PNP0C0B fan.
    let eisa = |dev: u8| [0x0C, 0x41, 0xD0, 0x0C, dev];
    for i in 0..aml.len() {
        let w = &aml[i..];
        if w.starts_with(&[0x5B, 0x85]) { d.thermal_zones += 1; }
        else if w.starts_with(&eisa(0x0A)) { d.batteries += 1; }
        else if w.starts_with(&eisa(0x0C)) { d.power_buttons += 1; }
        else if w.starts_with(&eisa(0x0D)) { d.lids += 1; }
        else if w.starts_with(&eisa(0x0E)) { d.sleep_buttons += 1; }
        else if w.starts_with(&eisa(0x0B)) { d.fans += 1; }
        else if w.starts_with(b"\x0DACPI0003\0") { d.ac_adapters += 1; }
        else if w.starts_with(b"\x0DPNP0C0A\0") { d.batteries += 1; }
    }
}

/// Finds `name` (e.g. `_S5_`) in the DSDT, then PackageOp (0x12), PkgLength, NumElements, and returns the
/// first element (SLP_TYPa).
pub fn sleep_type(dsdt: &[u8], name: &[u8; 4]) -> Option<u16> {
    let t = T(dsdt);
    for o in 36..dsdt.len().saturating_sub(8) {
        if dsdt[o..o + 4] != *name { continue; }
        let mut p = o + 4;
        if t.b(p) != 0x12 { continue; }
        p += 1;
        let lead = t.b(p);
        p += 1 + (lead >> 6) as usize;
        p += 1; // NumElements
        return Some(match t.b(p) { 0x0A => t.b(p + 1) as u16, 0x00 => 0, 0x01 => 1, x => x as u16 });
    }
    None
}

fn fadt(a: &mut Tables, p: &dyn Phys, f: &[u8]) {
    let (t, len) = (T(f), f.len());
    a.sci_int = t.u16(46);
    a.smi_cmd = t.u32(48);
    a.acpi_enable = t.b(52);
    a.gpe0_blk = t.u32(80) as u16;
    a.gpe0_len = t.b(92);
    a.pm1a_cnt = t.u32(64) as u16;
    a.pm1a_evt = t.u32(56) as u16;
    a.pm_tmr = t.u32(76) as u16;
    a.pm1_evt_len = t.b(88);
    a.century = t.b(108);
    a.facs = t.u32(36) as u64;
    if len >= 140 { let x = t.u64(132); if x != 0 { a.facs = x; } }
    let flags = t.u32(112);
    a.fadt_flags = flags;
    if len >= 129 && flags & (1 << 10) != 0 { a.reset = Some((t.b(116), t.u64(120), t.b(128))); }
    let mut dsdt = t.u32(40) as u64;
    if len >= 148 { let x = t.u64(140); if x != 0 { dsdt = x; } }
    if dsdt == 0 { return; }
    let Some(d) = table(p, dsdt, MAX_DSDT) else { return };
    a.tables.push(sig(d));
    a.slp_typ_a = sleep_type(d, b"_S5_").unwrap_or(0);
    a.slp_typ_s3 = sleep_type(d, b"_S3_");
    scan_aml(&d[36..], &mut a.devices);
    keep_aml(a, d);
}

fn madt(a: &mut Tables, m: &[u8]) {
    let t = T(m);
    a.lapic = t.u32(36) as u64;
    let mut o = 44usize;
    while o + 2 <= m.len() {
        let (ty, l) = (t.b(o), t.b(o + 1) as usize);
        if l < 2 { break; }
        // An entry's fields lie inside the entry.
        let e = T(&m[o..(o + l).min(m.len())]);
        let mut cpu = |id: u32| if a.apic_ids.len() < MAX_CPUS { a.cpus += 1; a.apic_ids.push(id); };
        match ty {
            0 => if e.u32(4) & 1 != 0 { cpu(e.b(3) as u32) },
            5 => a.lapic = e.u64(4),
            1 => a.ioapics += 1,
            9 => if e.u32(8) & 1 != 0 { cpu(e.u32(4)) },
            _ => {}
        }
        o += l;
    }
}

/// Parses the tables reachable from the RSDP at `rsdp`. `max_dmar` is the largest DMAR or IVRS table accepted.
pub fn parse(p: &dyn Phys, rsdp: u64, max_dmar: usize) -> Option<Tables> {
    let r = p.bytes(rsdp, 20)?;
    if &r[..8] != b"RSD PTR " { return None; }
    let mut a = Tables { revision: r[15], ..Default::default() };
    a.oem = r[9..15].iter().map(|&c| c as char).collect::<String>().trim().into();
    let (root, wide) = if a.revision >= 2 { (T(p.bytes(rsdp, 36)?).u64(24), true) } else { (T(r).u32(16) as u64, false) };
    let rt = table(p, root, MAX_TABLE)?;
    let step = if wide { 8 } else { 4 };
    for e in rt[36..].chunks_exact(step).take(MAX_ENTRIES) {
        let at = if wide { T(e).u64(0) } else { T(e).u32(0) as u64 };
        let Some(h) = p.bytes(at, 36) else { continue };
        let s = sig(h);
        match s.as_str() {
            "FACP" => if let Some(f) = table(p, at, MAX_TABLE) { fadt(&mut a, p, f) },
            "APIC" => if let Some(m) = table(p, at, MAX_TABLE) { madt(&mut a, m) },
            "SSDT" => if let Some(t) = table(p, at, MAX_TABLE) { scan_aml(&t[36..], &mut a.devices); keep_aml(&mut a, t) },
            "TPM2" => if let Some(t) = table(p, at, MAX_TABLE).filter(|t| t.len() >= 52) { a.tpm2 = Some((T(t).u32(48), T(t).u64(40))) },
            "DMAR" => {
                a.dmars += 1;
                if let Some(t) = table(p, at, max_dmar).filter(|t| t.len() >= 48) { a.dmar = Some((at, t.len())); }
            }
            "IVRS" => if let Some(t) = table(p, at, max_dmar) { a.ivrs = Some((at, t.len())) },
            _ => {}
        }
        a.tables.push(s);
    }
    Some(a)
}
