//! Device lifecycle (roadmap 9.1): the states a device passes through and which moves between them are
//! legal. The kernel keeps one state per device and logs every move; a move this table does not allow is
//! still recorded (the device is where it is) but logged as a warning, so a broken path shows up in tests.
//!
//! * `Discovered`: enumerated, no driver bound.
//! * `Assigned`: a driver was started for it (or restarted after a crash) and has not finished setting up.
//! * `Active`: its driver registered and serves it.
//! * `Suspended`: powered down (system sleep, or runtime power management of a device with no driver).
//! * `Failed`: its driver kept crashing and the restart limit was reached; nothing serves it.
//! * `Removed`: ejected or pulled; its driver is gone and its DMA blocked.

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Life { Discovered, Assigned, Active, Suspended, Failed, Removed }

impl Life {
    pub fn name(self) -> &'static str {
        match self {
            Life::Discovered => "discovered", Life::Assigned => "assigned", Life::Active => "active",
            Life::Suspended => "suspended", Life::Failed => "failed", Life::Removed => "removed",
        }
    }

    /// Whether a device may move from `self` to `to`.
    pub fn allows(self, to: Life) -> bool {
        use Life::*;
        matches!((self, to),
            (Discovered, Assigned | Suspended | Removed)
            | (Assigned, Assigned | Active | Suspended | Failed | Removed)
            | (Active, Suspended | Assigned | Failed | Removed)
            | (Suspended, Active | Assigned | Discovered | Failed | Removed)
            | (Failed, Removed)
            | (Removed, Discovered))
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::Life::{self, *};
    const ALL: [Life; 6] = [Discovered, Assigned, Active, Suspended, Failed, Removed];

    #[test]
    fn normal_paths_are_allowed() {
        // Boot, crash and restart, sleep and wake, give up, hot removal and a new card in the same slot.
        for path in [[Discovered, Assigned, Active, Suspended, Active].as_slice(), &[Active, Assigned, Active],
                     &[Assigned, Assigned, Failed, Removed], &[Active, Removed, Discovered, Assigned], &[Discovered, Suspended, Discovered]] {
            for w in path.windows(2) { assert!(w[0].allows(w[1]), "{:?} -> {:?}", w[0], w[1]); }
        }
    }

    #[test]
    fn dead_ends_hold() {
        // A failed device comes back only by being removed; a removed one only by being found again; a device
        // with no driver is never active.
        for to in ALL { assert_eq!(Failed.allows(to), to == Removed); assert_eq!(Removed.allows(to), to == Discovered); }
        assert!(!Discovered.allows(Active));
        assert!(!Active.allows(Active) && !Active.allows(Discovered));
        assert_eq!(ALL.iter().map(|l| l.name()).collect::<std::collections::BTreeSet<_>>().len(), 6);
    }
}
