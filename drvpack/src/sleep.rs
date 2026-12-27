//! System power states and the driver suspend/resume handshake.
//!
//! One machine-wide state, kept by the kernel:
//!
//! ```text
//!   Running --sleep asked--> Preparing --services ready--> Quiescing --drivers answered--> Suspended
//!      ^                        |                              |                              |
//!      |                    (cancelled)                  (S3 refused)                       (wake)
//!      |                        v                              v                              v
//!      +------------------- Running <--------------------- Resuming <-------------------------+
//! ```
//!
//! - `Preparing`: `powerd` tells its clients (`WillSleep`) and waits for them or for its hook deadline.
//! - `Quiescing`: every driver that took the power contract is asked to suspend: finish what it has in hand,
//!   stop starting DMA, and answer. Drivers without the contract are left to the kernel's own quiesce.
//! - `Suspended`: the machine is in S3 (or tried to enter it).
//! - `Resuming`: the kernel restores the platform (CPU tables, interrupts, DMA remapping, PCI config space),
//!   then asks each contract driver to set its device up again and answer.
//!
//! Services go first on the way down and last on the way up; devices sit in between. A driver that does not
//! answer in time is the kernel's to contain: a failed suspend round prevents S3, and the affected drivers
//! are ended for supervised restart. A failed resume also ends the affected driver for restart.

/// Drivers followed in one handshake.
pub const MAX_DEVICES: usize = 32;
/// How long a driver has to answer, per step.
pub const SUSPEND_MS: u64 = 3_000;
pub const RESUME_MS: u64 = 3_000;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Phase { Running, Preparing, Quiescing, Suspended, Resuming }

impl Phase {
    pub fn name(self) -> &'static str {
        match self {
            Phase::Running => "running", Phase::Preparing => "preparing", Phase::Quiescing => "quiescing",
            Phase::Suspended => "suspended", Phase::Resuming => "resuming",
        }
    }
    pub fn allows(self, to: Phase) -> bool {
        use Phase::*;
        matches!((self, to),
            (Running, Preparing) | (Preparing, Running) | (Preparing, Quiescing)
            | (Quiescing, Suspended) | (Quiescing, Resuming) | (Suspended, Resuming) | (Resuming, Running))
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Step { Suspend, Resume }

impl Step {
    pub fn name(self) -> &'static str { match self { Step::Suspend => "suspend", Step::Resume => "resume" } }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Answer {
    Waiting,
    /// Answered in time; the step worked.
    Done,
    /// Answered in time; the driver says its device did not make it.
    Failed,
    /// No answer before the deadline (or the driver ended meanwhile).
    Late,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Entry { pub id: u32, pub answer: Answer, pub ms: u32 }

/// What the kernel does about a driver after a handshake.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Remedy {
    None,
    /// End it and let the supervisor restart it after the cancelled suspend has unwound.
    StopNowRestartAfterWake,
    /// Stop it and start it again.
    Restart,
}

/// One round of asking drivers to suspend or resume.
#[derive(Clone, Copy, Debug)]
pub struct Handshake {
    pub step: Step,
    pub seq: u32,
    started: u64,
    deadline: u64,
    entries: [Option<Entry>; MAX_DEVICES],
    /// Drivers that could not be followed (more than `MAX_DEVICES`).
    pub dropped: u32,
}

impl Handshake {
    /// Starts a round for `ids` (driver process ids; duplicates and 0 are skipped) at `now` ms.
    pub fn begin(step: Step, seq: u32, ids: impl IntoIterator<Item = u32>, now: u64, timeout_ms: u64) -> Handshake {
        let mut h = Handshake { step, seq, started: now, deadline: now.saturating_add(timeout_ms), entries: [None; MAX_DEVICES], dropped: 0 };
        for id in ids {
            if id == 0 || h.entries.iter().flatten().any(|e| e.id == id) { continue; }
            match h.entries.iter_mut().find(|e| e.is_none()) {
                Some(slot) => *slot = Some(Entry { id, answer: Answer::Waiting, ms: 0 }),
                None => h.dropped += 1,
            }
        }
        h
    }

    /// Records an answer. Returns false for an answer that is not wanted: an unknown driver, a stale sequence
    /// number, or a second answer.
    pub fn answer(&mut self, id: u32, seq: u32, ok: bool, now: u64) -> bool {
        if seq != self.seq || now > self.deadline { return false; }
        let started = self.started;
        match self.entries.iter_mut().flatten().find(|e| e.id == id) {
            Some(e) if e.answer == Answer::Waiting => {
                e.answer = if ok { Answer::Done } else { Answer::Failed };
                e.ms = now.saturating_sub(started).min(u32::MAX as u64) as u32;
                true
            }
            _ => false,
        }
    }

    /// A driver ended while it was being waited for: it will not answer.
    pub fn gone(&mut self, id: u32) {
        if let Some(e) = self.entries.iter_mut().flatten().find(|e| e.id == id && e.answer == Answer::Waiting) { e.answer = Answer::Late; }
    }

    pub fn waiting(&self) -> usize { self.entries.iter().flatten().filter(|e| e.answer == Answer::Waiting).count() }

    /// Every driver answered, or the deadline passed.
    pub fn finished(&self, now: u64) -> bool { self.waiting() == 0 || now >= self.deadline }

    /// Ends the round: drivers still waiting are late.
    pub fn close(&mut self) {
        for e in self.entries.iter_mut().flatten() { if e.answer == Answer::Waiting { e.answer = Answer::Late; } }
    }

    pub fn entries(&self) -> impl Iterator<Item = &Entry> { self.entries.iter().flatten() }

    pub fn entry(&self, id: u32) -> Option<&Entry> { self.entries().find(|e| e.id == id) }

    /// Only a complete successful suspend round can authorize moving on to the platform's other safety gates.
    /// An untracked, waiting, failed or late driver is never equivalent to a successful acknowledgement.
    pub fn ready_to_suspend(&self) -> bool {
        self.step == Step::Suspend && self.dropped == 0 && self.entries().all(|e| e.answer == Answer::Done)
    }

    /// What to do about driver `id` once the round is closed.
    pub fn remedy(&self, id: u32) -> Remedy {
        match (self.step, self.entry(id).map(|e| e.answer)) {
            (Step::Suspend, Some(Answer::Late | Answer::Failed)) => Remedy::StopNowRestartAfterWake,
            (Step::Resume, Some(Answer::Late | Answer::Failed)) => Remedy::Restart,
            _ => Remedy::None,
        }
    }

    /// (answered in time and worked, failed, late, slowest answer in ms)
    pub fn summary(&self) -> (u32, u32, u32, u32) {
        let mut s = (0, 0, 0, 0);
        for e in self.entries() {
            match e.answer { Answer::Done => s.0 += 1, Answer::Failed => s.1 += 1, Answer::Late | Answer::Waiting => s.2 += 1 }
            s.3 = s.3.max(e.ms);
        }
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phases_follow_the_cycle() {
        use Phase::*;
        for w in [Running, Preparing, Quiescing, Suspended, Resuming, Running].windows(2) { assert!(w[0].allows(w[1]), "{:?}", w); }
        assert!(Preparing.allows(Running), "a cancelled sleep");
        assert!(Quiescing.allows(Resuming), "S3 refused");
        for (a, b) in [(Running, Suspended), (Running, Quiescing), (Suspended, Running), (Resuming, Suspended), (Quiescing, Running)] {
            assert!(!a.allows(b), "{:?} -> {:?}", a, b);
        }
    }

    #[test]
    fn answers_in_time_finish_the_round() {
        let mut h = Handshake::begin(Step::Suspend, 7, [10, 11, 10, 0], 1000, SUSPEND_MS);
        assert_eq!(h.entries().count(), 2, "duplicates and pid 0 skipped");
        assert!(!h.finished(1000));
        assert!(h.answer(10, 7, true, 1100));
        assert!(!h.answer(10, 7, true, 1150), "second answer");
        assert!(!h.answer(12, 7, true, 1150), "unknown driver");
        assert!(!h.answer(11, 6, true, 1150), "stale sequence");
        assert!(h.answer(11, 7, false, 1200));
        assert!(h.finished(1200));
        h.close();
        assert_eq!(h.summary(), (1, 1, 0, 200));
        assert_eq!(h.remedy(10), Remedy::None);
        assert_eq!(h.remedy(11), Remedy::StopNowRestartAfterWake);
    }

    #[test]
    fn the_deadline_bounds_a_silent_driver() {
        let mut h = Handshake::begin(Step::Resume, 8, [20, 21], 0, RESUME_MS);
        assert!(h.answer(20, 8, true, 50));
        assert!(!h.finished(RESUME_MS - 1));
        assert!(h.finished(RESUME_MS));
        assert!(!h.answer(21, 8, true, RESUME_MS + 1), "too late");
        h.close();
        assert_eq!(h.entry(21).unwrap().answer, Answer::Late);
        assert_eq!(h.remedy(21), Remedy::Restart);
        assert_eq!(h.summary().2, 1);
    }

    #[test]
    fn a_driver_that_ends_counts_as_late() {
        let mut h = Handshake::begin(Step::Suspend, 1, [5], 0, 100);
        h.gone(5);
        assert!(h.finished(1));
        assert_eq!(h.remedy(5), Remedy::StopNowRestartAfterWake);
    }

    #[test]
    fn suspend_requires_all_acknowledgements_and_no_dropped_members() {
        let mut h = Handshake::begin(Step::Suspend, 9, [1, 2], 0, 100);
        assert!(!h.ready_to_suspend());
        assert!(h.answer(1, 9, true, 50));
        assert!(!h.ready_to_suspend());
        assert!(h.answer(2, 9, true, 100));
        assert!(h.ready_to_suspend());
        let mut late = Handshake::begin(Step::Suspend, 10, [1], 0, 100);
        late.close();
        assert!(!late.ready_to_suspend());
        let mut failed = Handshake::begin(Step::Suspend, 11, [1], 0, 100);
        assert!(failed.answer(1, 11, false, 1));
        assert!(!failed.ready_to_suspend());
        let mut full = Handshake::begin(Step::Suspend, 12, 1..=(MAX_DEVICES as u32 + 1), 0, 100);
        for id in 1..=MAX_DEVICES as u32 { assert!(full.answer(id, 12, true, 100)); }
        assert!(!full.ready_to_suspend());
        assert!(Handshake::begin(Step::Suspend, 13, [], 0, 100).ready_to_suspend());
        assert!(!Handshake::begin(Step::Resume, 14, [], 0, 100).ready_to_suspend());
    }

    #[test]
    fn too_many_drivers_are_counted() {
        let h = Handshake::begin(Step::Suspend, 1, 1..=(MAX_DEVICES as u32 + 3), 0, 100);
        assert_eq!(h.entries().count(), MAX_DEVICES);
        assert_eq!(h.dropped, 3);
    }
}
