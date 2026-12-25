use crate::types::*;
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;

#[derive(Clone, Debug)]
pub struct Assertion {
    pub id: AssertId,
    pub owner: ClientId,
    pub kind: AssertKind,
    pub name: String,
    pub created_ms: u64,
    pub expires_ms: Option<u64>,
}

#[derive(Default)]
pub struct AssertionTable {
    next: AssertId,
    map: BTreeMap<AssertId, Assertion>,
}

impl AssertionTable {
    pub fn new() -> Self {
        Self { next: 1, map: BTreeMap::new() }
    }

    pub fn count_for(&self, c: ClientId) -> usize {
        self.map.values().filter(|a| a.owner == c).count()
    }

    pub fn create(
        &mut self,
        now: u64,
        owner: ClientId,
        kind: AssertKind,
        name: &str,
        timeout_ms: Option<u64>,
        per_client_limit: usize,
    ) -> Result<AssertId, PowerError> {
        if name.is_empty() {
            return Err(PowerError::EmptyName);
        }
        if owner != SYSTEM_CLIENT && self.count_for(owner) >= per_client_limit {
            return Err(PowerError::TooManyAssertions);
        }
        let id = self.next;
        self.next += 1;
        self.map.insert(
            id,
            Assertion {
                id,
                owner,
                kind,
                name: name.into(),
                created_ms: now,
                expires_ms: timeout_ms.map(|t| now.saturating_add(t)),
            },
        );
        Ok(id)
    }

    pub fn release(&mut self, owner: ClientId, id: AssertId) -> Result<Assertion, PowerError> {
        match self.map.get(&id) {
            None => Err(PowerError::NoSuchAssertion),
            Some(a) if a.owner != owner => Err(PowerError::NotOwner),
            Some(_) => Ok(self.map.remove(&id).unwrap()),
        }
    }

    pub fn remove_owned_by(&mut self, owner: ClientId) -> usize {
        let before = self.map.len();
        self.map.retain(|_, a| a.owner != owner);
        before - self.map.len()
    }

    /// Remove and return assertions whose timeout has passed.
    pub fn take_expired(&mut self, now: u64) -> Vec<Assertion> {
        let ids: Vec<AssertId> = self
            .map
            .values()
            .filter(|a| a.expires_ms.map_or(false, |e| now >= e))
            .map(|a| a.id)
            .collect();
        ids.into_iter().filter_map(|i| self.map.remove(&i)).collect()
    }

    /// Remove non-system assertions older than `max_age_ms`.
    pub fn take_overage(&mut self, now: u64, max_age_ms: u64) -> Vec<Assertion> {
        let ids: Vec<AssertId> = self
            .map
            .values()
            .filter(|a| a.owner != SYSTEM_CLIENT && now.saturating_sub(a.created_ms) >= max_age_ms)
            .map(|a| a.id)
            .collect();
        ids.into_iter().filter_map(|i| self.map.remove(&i)).collect()
    }

    pub fn held(&self, kind: AssertKind) -> bool {
        self.map.values().any(|a| a.kind == kind)
    }

    pub fn mask(&self) -> u8 {
        self.map.values().fold(0, |m, a| m | a.kind.bit())
    }

    pub fn audit(&self, now: u64, min_age_ms: u64) -> Vec<AuditEntry> {
        self.map
            .values()
            .filter(|a| now.saturating_sub(a.created_ms) >= min_age_ms)
            .map(|a| AuditEntry {
                id: a.id,
                owner: a.owner,
                kind: a.kind,
                name: a.name.clone(),
                age_ms: now.saturating_sub(a.created_ms),
            })
            .collect()
    }

    /// Every assertion, oldest first.
    pub fn iter(&self) -> impl Iterator<Item = &Assertion> {
        self.map.values()
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }
    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }
}

impl AssertionTable {
    /// Earliest timeout among all assertions, if any.
    pub fn next_expiry(&self) -> Option<u64> {
        self.map.values().filter_map(|a| a.expires_ms).min()
    }
}
