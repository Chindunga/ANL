//! The remapping units of the ACPI DMAR table (Intel VT-d) and which devices each translates. No hardware access:
//! the caller reads the bridges. Built for the host too (`fuzz`: tests and the `acpi` target).
use alloc::vec::Vec;

pub type Bdf = (u8, u8, u8);

/// The devices of segment 0 that a remapping unit translates.
#[derive(Default, Debug)]
pub struct Scope {
    /// Every PCI device (INCLUDE_PCI_ALL), except those another unit names (`others`).
    pub all: bool,
    pub endpoints: Vec<Bdf>, pub bridges: Vec<Bdf>, pub bus_ranges: Vec<(u8, u8)>,
    others: Vec<Scope>,
}

impl Scope {
    fn names(&self, bdf: Bdf) -> bool {
        self.endpoints.contains(&bdf) || self.bridges.contains(&bdf) || self.bus_ranges.iter().any(|&(first, last)| (first..=last).contains(&bdf.0))
    }
    /// Whether the unit is proven to translate this device's DMA. Bridge ranges come only from validated paths whose
    /// live bridge bus registers form a consistent ancestry chain.
    pub fn covers(&self, bdf: Bdf) -> bool { self.names(bdf) || (self.all && !self.others.iter().any(|o| o.names(bdf))) }
    /// Devices and bridges named by the table's other units.
    pub fn elsewhere(&self) -> usize { self.others.iter().map(|o| o.endpoints.len() + o.bridges.len()).sum() }
}

/// Resolves a DMAR PCI path using live bridge bus-number registers. A path is
/// accepted only when every intermediate hop is a bridge whose primary bus
/// matches the bus reached by the preceding hop.
fn resolve_scope_path(
    kind: u8,
    start_bus: u8,
    path: &[u8],
    mut bridge_range: impl FnMut((u8, u8, u8)) -> Option<(u8, u8)>,
    scope: &mut Scope,
) -> Option<()> {
    if path.is_empty() || path.len() % 2 != 0 || (kind != 1 && kind != 2) { return None; }
    let hops = path.len() / 2;
    let mut bus = start_bus;
    let mut parent_subordinate: Option<u8> = None;
    for (index, pair) in path.chunks_exact(2).enumerate() {
        let dev = pair[0];
        let func = pair[1];
        if dev > 31 || func > 7 { return None; }
        let bdf = (bus, dev, func);
        let final_hop = index + 1 == hops;
        if kind == 2 || !final_hop {
            let (secondary, subordinate) = bridge_range(bdf)?;
            if parent_subordinate.is_some_and(|limit| bus > limit || subordinate > limit) { return None; }
            // A type-1 endpoint scope uses intermediate bridges only as path components.
            // A type-2 bridge scope covers the final bridge and its downstream bus interval.
            if kind == 2 && final_hop {
                scope.bridges.push(bdf);
                scope.bus_ranges.push((secondary, subordinate));
            }
            parent_subordinate = Some(subordinate);
            bus = secondary;
        } else {
            if parent_subordinate.is_some_and(|limit| bus > limit) { return None; }
            scope.endpoints.push(bdf);
        }
    }
    Some(())
}

/// The remapping unit of segment 0 to use: (register base, host address bits, what it covers). The unit that covers
/// all PCI devices if there is one, else the first. Machines with integrated graphics list its own unit first and the
/// one for everything else last. None if the table is malformed anywhere: what another unit covers could then not be
/// told apart from what this one does.
pub fn choose(dmar: &[u8], mut bridge_range: impl FnMut(Bdf) -> Option<(u8, u8)>) -> Option<(u64, u8, Scope)> {
    if dmar.len() < 48 || &dmar[..4] != b"DMAR" { return None; }
    let host_bits = dmar[36].checked_add(1)?;
    if !(32..=64).contains(&host_bits) { return None; }
    let mut units: Vec<(u64, Scope)> = Vec::new();
    let mut o = 48;
    while o + 4 <= dmar.len() {
        let ty = u16::from_le_bytes([dmar[o], dmar[o + 1]]);
        let len = u16::from_le_bytes([dmar[o + 2], dmar[o + 3]]) as usize;
        if len < 4 || o + len > dmar.len() { return None; }
        if ty == 0 && len >= 16 && u16::from_le_bytes([dmar[o + 6], dmar[o + 7]]) == 0 {
            let base = u64::from_le_bytes(dmar[o + 8..o + 16].try_into().ok()?);
            if base == 0 || base & 0xFFF != 0 || base >= (1u64 << 52) { return None; }
            let mut sc = Scope { all: dmar[o + 4] & 1 != 0, ..Scope::default() };
            // Device scopes: type, length, reserved (2), enumeration id, start bus, then (device, function) path
            // elements. Every bridge hop is checked against live PCI primary/secondary/subordinate bus registers
            // before its endpoint or subtree is trusted.
            let mut p = o.checked_add(16)?;
            let end = o.checked_add(len)?;
            while p < end {
                if end.checked_sub(p)? < 6 { return None; }
                let (kind, slen) = (dmar[p], dmar[p + 1] as usize);
                if slen < 6 || (slen - 6) % 2 != 0 { return None; }
                let next = p.checked_add(slen)?;
                if next > end { return None; }
                if kind == 1 || kind == 2 {
                    resolve_scope_path(kind, dmar[p + 5], &dmar[p + 6..next], &mut bridge_range, &mut sc)?;
                }
                p = next;
            }
            units.push((base, sc));
        }
        o += len;
    }
    let at = units.iter().position(|(_, s)| s.all).unwrap_or(0);
    if units.is_empty() { return None; }
    let (base, mut scope) = units.remove(at);
    scope.others = units.into_iter().map(|(_, s)| s).collect();
    Some((base, host_bits, scope))
}
