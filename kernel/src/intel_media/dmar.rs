//! Read-only VT-d topology inspection for the root integrated GPU at
//! segment 0, 00:02.0. A candidate is inventory, not an isolation proof.
pub const MAX_DMAR: usize = 65536;
const HEADER: usize = 48;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Route { pub drhd: u64, pub host_bits: u8 }

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Topology {
    #[default]
    Absent,
    Invalid,
    Unrouted,
    Reserved,
    Candidate(Route),
}

fn u16_at(b: &[u8], at: usize) -> u16 { u16::from_le_bytes(b[at..at + 2].try_into().unwrap()) }
fn u64_at(b: &[u8], at: usize) -> u64 { u64::from_le_bytes(b[at..at + 8].try_into().unwrap()) }

/// Returns (exact IGD endpoint, scope that cannot be ruled out for RMRR).
fn scopes(mut bytes: &[u8]) -> Option<(bool, bool)> {
    let (mut exact, mut indirect) = (false, false);
    while !bytes.is_empty() {
        let len = usize::from(*bytes.get(1)?);
        if len < 8 || len % 2 != 0 { return None; }
        let scope = bytes.get(..len)?;
        if scope[2] != 0 || scope[3] != 0 ||
            !scope[6..].chunks_exact(2).all(|hop| hop[0] <= 31 && hop[1] <= 7) {
            return None;
        }
        if scope[0] == 0 { return None; }
        let here = scope[0] == 1 && scope[5] == 0 && scope[6..] == [2, 0];
        if here && exact { return None; }
        exact |= here;
        indirect |= match scope[0] {
            1 => len != 8 || (scope[5] == 0 && scope[6] == 2),
            3 | 4 => false, // IOAPIC/HPET, not memory requester device scopes.
            _ => true,
        };
        bytes = bytes.get(len..)?;
    }
    Some((exact, indirect))
}

pub fn discover(b: &[u8]) -> Topology { parse(b).unwrap_or(Topology::Invalid) }

fn parse(b: &[u8]) -> Option<Topology> {
    if !(HEADER..=MAX_DMAR).contains(&b.len()) || &b[..4] != b"DMAR" ||
        u32::from_le_bytes(b[4..8].try_into().ok()?) as usize != b.len() ||
        b.iter().copied().fold(0u8, u8::wrapping_add) != 0 {
        return None;
    }
    let host_bits = b[36].checked_add(1)?;
    if !(32..=52).contains(&host_bits) { return None; }
    let mut data = &b[HEADER..];
    let (mut specific, mut include_all, mut reserved) = (None, None, false);
    while !data.is_empty() {
        let h = data.get(..4)?;
        let len = u16_at(h, 2) as usize;
        if len < 4 { return None; }
        let r = data.get(..len)?;
        match u16_at(h, 0) {
            0 => { // DRHD
                if len < 16 { return None; }
                let segment = u16_at(r, 6);
                let base = u64_at(r, 8);
                if base == 0 || base & 0xfff != 0 || base >= (1u64 << host_bits) || r[4] & !1 != 0 {
                    return None;
                }
                let (direct, _) = scopes(&r[16..])?;
                if segment == 0 {
                    let route = Route { drhd: base, host_bits };
                    if direct && specific.replace(route).is_some() { return None; }
                    if r[4] & 1 != 0 && include_all.replace(route).is_some() { return None; }
                }
            }
            1 => { // RMRR
                if len <= 24 { return None; }
                let start = u64_at(r, 8);
                let end = u64_at(r, 16);
                if start > end || start & 0xfff != 0 || end & 0xfff != 0xfff ||
                    end >= (1u64 << host_bits) { return None; }
                let (direct, indirect) = scopes(&r[24..])?;
                reserved |= u16_at(r, 6) == 0 && (direct || indirect);
            }
            _ => {} // Other well-bounded records don't establish isolation.
        }
        data = &data[len..];
    }
    if reserved { return Some(Topology::Reserved); }
    Some(specific.or(include_all).map_or(Topology::Unrouted, Topology::Candidate))
}

#[cfg(test)]
mod tests {
    use super::*;
    const IGD: [u8; 8] = [1, 8, 0, 0, 0, 0, 2, 0];
    const USB: [u8; 8] = [1, 8, 0, 0, 0, 0, 20, 0];

    fn record(kind: u16, len: usize, segment: u16, scope: &[u8]) -> Vec<u8> {
        let mut b = vec![0u8; len];
        b[..2].copy_from_slice(&kind.to_le_bytes());
        b[2..4].copy_from_slice(&((len + scope.len()) as u16).to_le_bytes());
        b[6..8].copy_from_slice(&segment.to_le_bytes());
        b.extend_from_slice(scope);
        b
    }

    fn drhd(addr: u64, all: bool, scope: &[u8]) -> Vec<u8> {
        let mut b = record(0, 16, 0, scope);
        b[4] = u8::from(all);
        b[8..16].copy_from_slice(&addr.to_le_bytes());
        b
    }

    fn rmrr(segment: u16, scope: &[u8]) -> Vec<u8> {
        let mut b = record(1, 24, segment, scope);
        b[8..16].copy_from_slice(&0x4000000u64.to_le_bytes());
        b[16..24].copy_from_slice(&0x41fffffu64.to_le_bytes());
        b
    }

    fn table(records: &[Vec<u8>]) -> Vec<u8> {
        let mut b = vec![0u8; HEADER];
        b[..4].copy_from_slice(b"DMAR");
        b[36] = 38;
        for r in records { b.extend_from_slice(r); }
        let len = b.len() as u32;
        b[4..8].copy_from_slice(&len.to_le_bytes());
        b[9] = 0u8.wrapping_sub(b.iter().copied().fold(0u8, u8::wrapping_add));
        b
    }

    #[test]
    fn exact_drhd_beats_include_all_in_either_order() {
        let expected = Topology::Candidate(Route { drhd: 0xfed90000, host_bits: 39 });
        let exact = drhd(0xfed90000, false, &IGD);
        let shared = drhd(0xfed91000, true, &[]);
        assert_eq!(discover(&table(&[shared.clone(), exact.clone()])), expected);
        assert_eq!(discover(&table(&[exact, shared])), expected);
        assert_eq!(discover(&table(&[drhd(0xfed90000, false, &USB)])), Topology::Unrouted);
    }

    #[test]
    fn reserves_igd_or_unresolved_paths_but_not_unrelated_endpoints() {
        let route = drhd(0xfed90000, true, &[]);
        let bridge = [2, 8, 0, 0, 0, 0, 3, 0];
        for reserved in [rmrr(0, &IGD), rmrr(0, &bridge)] {
            assert_eq!(discover(&table(&[route.clone(), reserved])), Topology::Reserved);
        }
        let expected = Topology::Candidate(Route { drhd: 0xfed90000, host_bits: 39 });
        assert_eq!(discover(&table(&[route, rmrr(0, &USB), rmrr(1, &IGD)])), expected);
    }

    #[test]
    fn rejects_duplicates_bad_checksum_malformed_scope_and_every_truncation() {
        let a = drhd(0xfed90000, false, &IGD);
        assert_eq!(discover(&table(&[a.clone(), a.clone()])), Topology::Invalid);
        assert_eq!(discover(&table(&[drhd(0xfed90000, true, &[]), drhd(0xfed91000, true, &[])])), Topology::Invalid);
        let mut invalid_scope = IGD;
        invalid_scope[1] = 9;
        assert_eq!(discover(&table(&[drhd(0xfed90000, false, &invalid_scope)])), Topology::Invalid);
        let mut data = table(&[a]);
        for n in 0..data.len() { assert_eq!(discover(&data[..n]), Topology::Invalid); }
        data[20] ^= 1;
        assert_eq!(discover(&data), Topology::Invalid);
    }
}
