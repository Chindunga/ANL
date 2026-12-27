//! A shootdown covers only PTEs cleared before it began. The scheduler lock serializes
//! stamping new limbo pages and closing an epoch; it is deliberately not held during IPIs.
use core::sync::atomic::{AtomicU64, Ordering::Relaxed};

pub struct Epoch(AtomicU64);
impl Epoch {
    pub const fn new() -> Self { Self(AtomicU64::new(0)) }
    pub fn stamp(&self) -> u64 { self.0.load(Relaxed) }
    pub fn begin(&self) -> u64 {
        // Never permit wrap to make a post-shootdown page eligible for an earlier flush.
        self.0.fetch_update(Relaxed, Relaxed, |n| n.checked_add(1)).expect("limbo epoch exhausted")
    }
    pub const fn covers(through: u64, stamp: u64) -> bool { stamp <= through }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pages_reclaimed_while_an_ipi_is_in_flight_must_wait() {
        let e = Epoch::new();
        let before = e.stamp();
        let cutoff = e.begin();
        let during = e.stamp();
        assert!(Epoch::covers(cutoff, before));
        assert!(!Epoch::covers(cutoff, during));
        assert!(Epoch::covers(e.begin(), during));
    }
    #[test]
    fn a_failed_flush_can_be_retried_without_releasing_later_pages() {
        let e = Epoch::new();
        let old = e.stamp();
        let _failed = e.begin();
        let more = e.stamp();
        let retry = e.begin();
        let later = e.stamp();
        assert!(Epoch::covers(retry, old));
        assert!(Epoch::covers(retry, more));
        assert!(!Epoch::covers(retry, later));
    }
}
