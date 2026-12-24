//! The I/O virtualization units of the ACPI IVRS table (AMD-Vi) and which devices each translates. No hardware
//! access. Built for the host too (`fuzz`: tests and the `acpi` target).
use alloc::vec::Vec;

pub type Bdf = (u8, u8, u8);

/// A device's number in the unit's tables and on the bus: bus, device and function.
pub fn id(b: Bdf) -> u16 { u16::from(b.0) << 8 | u16::from(b.1 & 31) << 3 | u16::from(b.2 & 7) }

/// One unit.
#[derive(Debug, PartialEq, Eq)]
pub struct Unit { pub base: u64, /// The bus attributes the firmware asks for (IVHD flags, bits 0 to 5).
    pub flags: u8 }

/// Everything the table says about segment 0.
#[derive(Debug, Default)]
pub struct Units {
    /// Bits in a physical address.
    pub host_bits: u8,
    pub units: Vec<Unit>,
    /// Devices some unit translates, as ranges (first, last).
    named: Vec<(u16, u16)>,
    /// Devices whose requests carry another device's number: (first, last, that number).
    aliases: Vec<(u16, u16, u16)>,
    /// What the firmware wants in the table entries of a range (system management messages, legacy interrupts).
    pub settings: Vec<(u16, u16, u8)>,
}

impl Units {
    /// Whether a unit is proven to translate this device's DMA under the device's own number. Behind a bridge that
    /// puts its own number on requests, devices cannot be told apart, so none of them counts, nor does the bridge.
    pub fn covers(&self, b: Bdf) -> bool {
        let d = id(b);
        self.named.iter().any(|r| (r.0..=r.1).contains(&d))
            && !self.aliases.iter().any(|&(first, last, to)| ((first..=last).contains(&d) && to != d) || (to == d && (first, last) != (d, d)))
    }
}

/// A range that a "start" entry opened: first device, settings, alias.
type Open = (u16, u8, Option<u16>);

fn entries(mut e: &[u8], out: &mut Units) -> Option<()> {
    let mut open: Option<Open> = None;
    while let Some(&kind) = e.first() {
        // The two top bits give the length; an ACPI name (0xF0) carries its own.
        let len = match kind { 0xF0 => 22 + usize::from(*e.get(21)?), k => 4 << (k >> 6) };
        let (this, rest) = e.split_at_checked(len)?;
        e = rest;
        let dev = u16::from_le_bytes([this[1], this[2]]);
        let set = this[3];
        let mut add = |first: u16, last: u16, set: u8, alias: Option<u16>| {
            out.named.push((first, last));
            if set != 0 { out.settings.push((first, last, set)); }
            if let Some(a) = alias { out.aliases.push((first, last, a)); }
        };
        // Only an end may follow a start.
        if open.is_some() && !matches!(kind, 0 | 4) { return None; }
        let alias = || Some(u16::from_le_bytes([this[5], this[6]]));
        match kind {
            1 => add(0, u16::MAX, set, None),
            2 | 0x46 => add(dev, dev, set, None),
            0x42 => add(dev, dev, set, alias()),
            3 | 0x47 => open = Some((dev, set, None)),
            0x43 => open = Some((dev, set, alias())),
            4 => {
                let (first, set, alias) = open.take()?;
                if dev < first { return None; }
                add(first, dev, set, alias);
            }
            // An I/O APIC or HPET, and the number its interrupts carry.
            0x48 => { let d = u16::from_le_bytes([this[5], this[6]]); add(d, d, set, None); }
            // Padding, devices that are not on PCI, and kinds this does not know.
            _ => {}
        }
    }
    open.is_none().then_some(())
}

/// Reads the table. None if it is malformed anywhere or names no unit for segment 0.
pub fn parse(t: &[u8]) -> Option<Units> {
    if t.len() < 48 || &t[..4] != b"IVRS" { return None; }
    let host_bits = (u32::from_le_bytes(t[36..40].try_into().ok()?) >> 8 & 0x7F) as u8;
    if !(32..=64).contains(&host_bits) { return None; }
    let mut blocks = Vec::new();
    let mut o = 48;
    while o < t.len() {
        let b = &t[o..];
        let len = usize::from(u16::from_le_bytes([*b.get(2)?, *b.get(3)?]));
        if len < 4 { return None; }
        blocks.push(b.get(..len)?);
        o += len;
    }
    // A unit may be described by up to three kinds of block, each with more than the one before; the last is used.
    let kind = blocks.iter().map(|b| b[0]).filter(|k| matches!(k, 0x10 | 0x11 | 0x40)).max()?;
    let mut out = Units { host_bits, ..Units::default() };
    for b in blocks.iter().filter(|b| b[0] == kind) {
        let head = if kind == 0x10 { 24 } else { 40 };
        if b.len() < head { return None; }
        if u16::from_le_bytes([b[16], b[17]]) != 0 { continue; }
        let base = u64::from_le_bytes(b[8..16].try_into().ok()?);
        if base == 0 || base & 0x3FFF != 0 || base >= 1 << 52 || out.units.iter().any(|u| u.base == base) { return None; }
        out.units.push(Unit { base, flags: b[1] & 0x3F });
        entries(&b[head..], &mut out)?;
    }
    (!out.units.is_empty()).then_some(out)
}
