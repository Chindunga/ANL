extern crate alloc;
use alloc::vec::Vec;

/// Which devices of segment 0 a remapping unit translates.
#[derive(Default)]
pub(crate) struct Scope {
    pub(crate) all: bool,
    pub(crate) endpoints: Vec<(u8, u8, u8)>,
    pub(crate) bridges: Vec<(u8, u8, u8)>,
    pub(crate) bus_ranges: Vec<(u8, u8)>,
}

/// Resolves a DMAR PCI path using live bridge bus-number registers. A path is
/// accepted only when every intermediate hop is a bridge whose primary bus
/// matches the bus reached by the preceding hop.
pub(crate) fn resolve_scope_path(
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn bridge_map(items: &[((u8, u8, u8), (u8, u8))]) -> BTreeMap<(u8, u8, u8), (u8, u8)> {
        items.iter().copied().collect()
    }

    #[test]
    fn direct_endpoint_scope_uses_start_bus() {
        let mut scope = Scope::default();
        resolve_scope_path(1, 7, &[3, 2], |_| None, &mut scope).unwrap();
        assert_eq!(scope.endpoints, vec![(7, 3, 2)]);
        assert!(scope.bridges.is_empty());
    }

    #[test]
    fn multi_hop_endpoint_requires_consistent_bridge_ancestry() {
        let bridges = bridge_map(&[
            ((0, 1, 0), (2, 7)),
            ((2, 4, 0), (5, 6)),
        ]);
        let mut scope = Scope::default();
        resolve_scope_path(1, 0, &[1, 0, 4, 0, 8, 1],
            |bdf| bridges.get(&bdf).copied(), &mut scope).unwrap();
        assert_eq!(scope.endpoints, vec![(5, 8, 1)]);
        // Endpoint scopes isolate the endpoint, not the bridge functions used to reach it.
        assert!(scope.bridges.is_empty());
    }

    #[test]
    fn bridge_scope_covers_only_validated_downstream_interval() {
        let mut scope = Scope::default();
        resolve_scope_path(2, 0, &[1, 0],
            |bdf| (bdf == (0, 1, 0)).then_some((2, 7)), &mut scope).unwrap();
        assert_eq!(scope.bus_ranges, vec![(2, 7)]);
    }

    #[test]
    fn nested_bridge_scope_must_stay_inside_parent_subordinate_bus() {
        let bridges = bridge_map(&[
            ((0, 1, 0), (2, 7)),
            ((2, 4, 0), (5, 6)),
        ]);
        let mut scope = Scope::default();
        resolve_scope_path(2, 0, &[1, 0, 4, 0],
            |bdf| bridges.get(&bdf).copied(), &mut scope).unwrap();
        assert_eq!(scope.bus_ranges, vec![(5, 6)]);
    }

    #[test]
    fn rejects_nested_bridge_range_outside_parent() {
        let bridges = bridge_map(&[
            ((0, 1, 0), (2, 4)),
            ((2, 4, 0), (5, 6)),
        ]);
        let mut scope = Scope::default();
        assert!(resolve_scope_path(2, 0, &[1, 0, 4, 0],
            |bdf| bridges.get(&bdf).copied(), &mut scope).is_none());
        assert!(scope.bus_ranges.is_empty());
    }

    #[test]
    fn rejects_invalid_bdf_and_unknown_scope_type() {
        let mut scope = Scope::default();
        assert!(resolve_scope_path(1, 0, &[32, 0], |_| None, &mut scope).is_none());
        assert!(resolve_scope_path(1, 0, &[1, 8], |_| None, &mut scope).is_none());
        assert!(resolve_scope_path(3, 0, &[1, 0], |_| None, &mut scope).is_none());
    }
}
