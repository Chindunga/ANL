//! Waiting for a ring-3 driver that was asked to set its device up again, after sleep.
//!
//! A driver says in its mailbox that it has seen the request (`O_ACK`) and that it serves (`O_READY`). These are two
//! writes, a few instructions apart, and the kernel can look in between. Until 2026-12-25 it stopped at the first and
//! read the second at once, so now and then a disk was given up after sleep although its driver was about to serve it.

/// How long "seen, but not ready" may last, in 10 ms ticks. A driver whose device did not come back stays there.
const GRACE_TICKS: u64 = 50;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Outcome { Back, NotReady, NoAnswer }

pub struct Wait { deadline: u64, seen: Option<u64> }

impl Wait {
    /// Waits until the tick `deadline` at most.
    pub fn until(deadline: u64) -> Wait { Wait { deadline, seen: None } }

    /// One look at the mailbox at tick `now`: how it ended, or nothing yet.
    pub fn look(&mut self, acked: bool, ready: bool, now: u64) -> Option<Outcome> {
        // `ready` alone may be from before the request.
        if acked && ready { return Some(Outcome::Back); }
        if !acked { self.seen = None; return (now >= self.deadline).then_some(Outcome::NoAnswer); }
        let seen = *self.seen.get_or_insert(now);
        (now >= self.deadline || now >= seen + GRACE_TICKS).then_some(Outcome::NotReady)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_look_between_the_two_writes_does_not_give_the_device_up() {
        let mut w = Wait::until(1000);
        assert_eq!(w.look(false, true, 0), None, "ready from before the request");
        assert_eq!(w.look(false, false, 3), None);
        assert_eq!(w.look(true, false, 40), None);
        assert_eq!(w.look(true, true, 40), Some(Outcome::Back));
    }

    #[test]
    fn a_device_that_stays_away_ends_the_wait() {
        let mut w = Wait::until(1000);
        assert_eq!(w.look(true, false, 100), None);
        assert_eq!(w.look(true, false, 149), None);
        assert_eq!(w.look(true, false, 150), Some(Outcome::NotReady));
        let mut w = Wait::until(1000);
        assert_eq!(w.look(true, false, 990), None);
        assert_eq!(w.look(true, false, 1000), Some(Outcome::NotReady), "not past the deadline");
        let mut w = Wait::until(1000);
        assert_eq!(w.look(false, false, 999), None);
        assert_eq!(w.look(false, true, 1000), Some(Outcome::NoAnswer));
        // At the deadline itself an answer still counts.
        assert_eq!(Wait::until(1000).look(true, true, 1000), Some(Outcome::Back));
    }
}
