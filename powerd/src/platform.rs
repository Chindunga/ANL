//! Boundary to the outside world. The core never calls this; the daemon's
//! run loop does, translating between platform events and the core.
use crate::graph::PowerGraph;
use crate::types::*;
use alloc::vec::Vec;

pub trait PowerPlatform {
    /// Block until the next platform event.
    fn next_event(&mut self) -> Option<PowerEvent>;
    fn allow(&mut self, token: AckToken);
    fn deny(&mut self, token: AckToken);
    fn request_sleep(&mut self, reason: SleepReason);
    fn set_platform_assertion(&mut self, kind: AssertKind, on: bool);
    /// Current power-domain tree, rebuilt on demand.
    fn snapshot_graph(&mut self) -> PowerGraph;
}

/// Carry out the core's actions that concern the platform. Client
/// notifications and logging are returned for the IPC layer to handle.
pub fn apply<P: PowerPlatform>(p: &mut P, actions: Vec<Action>) -> Vec<Action> {
    let mut rest = Vec::new();
    for a in actions {
        match a {
            Action::Allow(t) => p.allow(t),
            Action::Deny(t) => p.deny(t),
            Action::RequestSleep(r) => p.request_sleep(r),
            Action::SetPlatformAssertion { kind, on } => p.set_platform_assertion(kind, on),
            other => rest.push(other),
        }
    }
    rest
}
