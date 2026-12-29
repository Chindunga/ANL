//! A cancellable AP parking rendezvous, independent of the hardware and scheduler.
//! State and the exact set of acknowledged CPUs share one atomic word: a cancellation
//! cannot race with a separate acknowledgement counter or a stale success flag.
use core::sync::atomic::{AtomicU64, Ordering::SeqCst};

const CPU_BITS: u32 = 16;
const CPU_MASK: u64 = (1 << CPU_BITS) - 1;
const COLLECT: u64 = 1 << CPU_BITS;
const COMMITTED: u64 = 1 << (CPU_BITS + 1);
const STATE_MASK: u64 = CPU_MASK | COLLECT | COMMITTED;
const GENERATION: u64 = COMMITTED << 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action { Run, Wait, Halt }

pub struct ParkGate(AtomicU64);

impl ParkGate {
    pub const fn new() -> Self { Self(AtomicU64::new(0)) }
    pub fn active(&self) -> bool { self.0.load(SeqCst) & STATE_MASK != 0 }
    pub fn generation(&self) -> u64 { self.0.load(SeqCst) & !STATE_MASK }

    /// Only the BSP starts a rendezvous. No previous acknowledgement survives starting one.
    pub fn begin(&self) -> bool {
        let w = self.0.load(SeqCst);
        w & STATE_MASK == 0 && self.0.compare_exchange(w, w | COLLECT, SeqCst, SeqCst).is_ok()
    }

    /// An AP calls this only from its idle context, with interrupts off. Waiting is cancellable;
    /// once committed, the AP must halt until the firmware or the BSP resets it.
    pub fn acknowledge(&self, cpu: usize, generation: u64) -> Action {
        if cpu == 0 || cpu >= CPU_BITS as usize { return Action::Run; }
        let bit = 1u64 << cpu;
        loop {
            let w = self.0.load(SeqCst);
            // A delayed AP that acknowledged before reset must never return to its old idle stack.
            if w & !STATE_MASK != generation || w & COMMITTED != 0 { return Action::Halt; }
            if w & COLLECT == 0 { return Action::Run; }
            if w & bit != 0 { return Action::Wait; }
            if self.0.compare_exchange(w, w | bit, SeqCst, SeqCst).is_ok() { return Action::Wait; }
        }
    }

    /// No duplicate or unexpected acknowledgement can substitute for a missing online AP.
    pub fn commit(&self, expected: u32) -> bool {
        let expected = u64::from(expected);
        if expected & !CPU_MASK != 0 || expected & 1 != 0 { return false; }
        let w = self.0.load(SeqCst);
        (w & STATE_MASK) == (COLLECT | expected) && self.0.compare_exchange(w, (w & !STATE_MASK) | COMMITTED | expected, SeqCst, SeqCst).is_ok()
    }

    /// A timeout must release all waiting CPUs without pretending they lost power or resetting
    /// the scheduler's live idle contexts. A committed park cannot be cancelled this way.
    pub fn cancel(&self) -> bool {
        self.0.fetch_update(SeqCst, SeqCst, |w| (w & COLLECT != 0).then_some(w & !STATE_MASK)).is_ok()
    }

    /// After S3, or after a committed S3 that firmware refused. The old APs are permanently
    /// halted, so INIT-SIPI (not a cancellation) must bring them back.
    pub fn after_reset(&self) {
        let w = self.0.load(SeqCst);
        self.0.store((w & !STATE_MASK).wrapping_add(GENERATION), SeqCst);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_online_cpu_must_acknowledge_once() {
        let g = ParkGate::new();
        assert!(g.begin());
        assert!(!g.begin());
        assert_eq!(g.acknowledge(1, g.generation()), Action::Wait);
        assert_eq!(g.acknowledge(1, g.generation()), Action::Wait);
        assert!(!g.commit((1 << 1) | (1 << 3)));
        assert_eq!(g.acknowledge(3, g.generation()), Action::Wait);
        assert!(g.commit((1 << 1) | (1 << 3)));
        assert_eq!(g.acknowledge(1, g.generation()), Action::Halt);
        assert_eq!(g.acknowledge(3, g.generation()), Action::Halt);
        assert!(!g.cancel());
    }

    #[test]
    fn cancel_releases_waiters_and_discards_stale_acknowledgements() {
        let g = ParkGate::new();
        assert!(g.begin());
        assert_eq!(g.acknowledge(2, g.generation()), Action::Wait);
        assert!(g.cancel());
        assert!(!g.active());
        assert_eq!(g.acknowledge(2, g.generation()), Action::Run);
        assert!(g.begin());
        assert!(!g.commit(1 << 2));
        assert_eq!(g.acknowledge(2, g.generation()), Action::Wait);
        assert!(g.commit(1 << 2));
        assert!(!g.cancel());
        g.after_reset();
        assert!(!g.active());
        assert_eq!(g.acknowledge(2, g.generation()), Action::Run);
    }

    #[test]
    fn delayed_old_cpu_cannot_resume_a_retired_stack() {
        let g = ParkGate::new();
        let old = g.generation();
        assert!(g.begin());
        assert_eq!(g.acknowledge(1, old), Action::Wait);
        assert!(g.commit(1 << 1));
        // The old AP has not yet observed COMMITTED when the BSP resets its contexts.
        g.after_reset();
        assert_eq!(g.acknowledge(1, old), Action::Halt);
        assert_eq!(g.acknowledge(1, g.generation()), Action::Run);
        assert!(g.begin());
        assert_eq!(g.acknowledge(1, old), Action::Halt);
        assert!(!g.commit(1 << 1));
        assert_eq!(g.acknowledge(1, g.generation()), Action::Wait);
        assert!(g.commit(1 << 1));
    }

    #[test]
    fn single_cpu_and_invalid_or_unexpected_masks() {
        let g = ParkGate::new();
        assert!(g.begin());
        assert_eq!(g.acknowledge(0, g.generation()), Action::Run);
        assert_eq!(g.acknowledge(16, g.generation()), Action::Run);
        assert!(!g.commit(1));
        assert!(!g.commit(1 << 16));
        assert!(g.commit(0));
        g.after_reset();
        assert!(g.begin());
        assert_eq!(g.acknowledge(4, g.generation()), Action::Wait);
        assert!(!g.commit(0));
        assert!(g.cancel());
    }
}
