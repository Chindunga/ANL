//! Endpoint registry: init owns every endpoint name, authorizes clients by
//! capability, and queues connection requests while the owner is not up, so
//! a restarting service does not drop its clients.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::platform::Pid;
use crate::unit::Unit;

pub const MAX_PENDING_PER_ENDPOINT: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pending {
    pub client: Pid,
    pub endpoint: String,
}

pub struct Registry {
    /// endpoint name -> owning unit index
    owners: BTreeMap<String, usize>,
    pending: Vec<Pending>,
}

impl Registry {
    /// Endpoint uniqueness is validated by `Graph::build`.
    pub fn new(units: &[Unit]) -> Self {
        let mut owners = BTreeMap::new();
        for (i, u) in units.iter().enumerate() {
            for e in &u.endpoints {
                owners.insert(e.clone(), i);
            }
        }
        Registry { owners, pending: Vec::new() }
    }

    pub fn owner_of(&self, endpoint: &str) -> Option<usize> {
        self.owners.get(endpoint).copied()
    }

    /// A client may connect if it holds `ipc:<endpoint>` or `ipc:<owner-name>`.
    pub fn authorize(client: &Unit, owner: &Unit, endpoint: &str) -> bool {
        let by_endpoint = format!("ipc:{}", endpoint);
        let by_owner = format!("ipc:{}", owner.name);
        client.caps.iter().any(|c| *c == by_endpoint || *c == by_owner)
    }

    /// Returns false when the endpoint's queue is full.
    pub fn enqueue(&mut self, client: Pid, endpoint: &str) -> bool {
        let queued = self.pending.iter().filter(|p| p.endpoint == endpoint).count();
        if queued >= MAX_PENDING_PER_ENDPOINT {
            return false;
        }
        self.pending.push(Pending { client, endpoint: String::from(endpoint) });
        true
    }

    pub fn has_pending_for(&self, endpoints: &[String]) -> bool {
        self.pending.iter().any(|p| endpoints.contains(&p.endpoint))
    }

    /// Remove and return queued requests for these endpoints, in arrival order.
    pub fn take_for(&mut self, endpoints: &[String]) -> Vec<Pending> {
        let mut taken = Vec::new();
        let mut kept = Vec::new();
        for p in self.pending.drain(..) {
            if endpoints.contains(&p.endpoint) {
                taken.push(p);
            } else {
                kept.push(p);
            }
        }
        self.pending = kept;
        taken
    }

    /// Drop everything a dead client had queued.
    pub fn forget_client(&mut self, pid: Pid) {
        self.pending.retain(|p| p.client != pid);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn authorization_by_endpoint_or_owner() {
        let mut owner = Unit::new("printd", "/x");
        owner.endpoints = vec!["print.socket".to_string()];
        let mut c = Unit::new("c", "/x");
        assert!(!Registry::authorize(&c, &owner, "print.socket"));
        c.caps = vec!["ipc:print.socket".to_string()];
        assert!(Registry::authorize(&c, &owner, "print.socket"));
        c.caps = vec!["ipc:printd".to_string()];
        assert!(Registry::authorize(&c, &owner, "print.socket"));
        c.caps = vec!["ipc:other".to_string()];
        assert!(!Registry::authorize(&c, &owner, "print.socket"));
    }

    #[test]
    fn queue_is_fifo_bounded_and_forgets_dead_clients() {
        let mut owner = Unit::new("s", "/x");
        owner.endpoints = vec!["e".to_string()];
        let eps = owner.endpoints.clone();
        let mut r = Registry::new(&[owner]);
        for i in 0..MAX_PENDING_PER_ENDPOINT as u64 {
            assert!(r.enqueue(i, "e"));
        }
        assert!(!r.enqueue(999, "e"));
        r.forget_client(0);
        let got = r.take_for(&eps);
        assert_eq!(got.len(), MAX_PENDING_PER_ENDPOINT - 1);
        assert_eq!(got[0].client, 1);
        assert!(!r.has_pending_for(&eps));
    }
}
