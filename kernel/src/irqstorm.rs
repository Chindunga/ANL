//! Which drivers' devices have their messages stopped because they sent too many, and for how long. Only the decisions:
//! `udrv::police_irqs` carries them out, after it let go of the lock these are kept under.
#[cfg(not(test))]
use alloc::vec::Vec;

/// Ticks a device's messages stay off, and how many storms in `STRIKE_TICKS` leave them off for good.
pub const HOLD_TICKS: u64 = 10;
const STRIKES: u32 = 5;
const STRIKE_TICKS: u64 = 1000;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum State { On, OffUntil(u64), OffForGood }
/// A driver whose device stormed, how often since `first`.
struct Storm { pid: u32, state: State, strikes: u32, first: u64 }

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Act {
    /// Off for `HOLD_TICKS`.
    Pause,
    /// Off until the driver restarts: so many storms.
    Stop(u32),
    /// On again.
    Resume,
}

pub struct Storms(Vec<Storm>);
impl Storms {
    pub const fn new() -> Self { Storms(Vec::new()) }
    pub fn is_empty(&self) -> bool { self.0.is_empty() }
    /// Whether the messages of driver `pid`'s device are off.
    pub fn held(&self, pid: u32) -> bool { self.0.iter().any(|e| e.pid == pid && e.state != State::On) }

    /// What to do at tick `now`: `stormed` are the drivers whose devices sent too many since the last time, `drivers` all
    /// there are (the others are forgotten).
    pub fn step(&mut self, now: u64, stormed: &[u32], drivers: &[u32]) -> Vec<(u32, Act)> {
        let mut acts = Vec::new();
        self.0.retain(|e| drivers.contains(&e.pid) && !(e.state == State::On && now.saturating_sub(e.first) > STRIKE_TICKS));
        for &pid in stormed {
            let k = self.0.iter().position(|e| e.pid == pid).unwrap_or_else(|| { self.0.push(Storm { pid, state: State::On, strikes: 0, first: now }); self.0.len() - 1 });
            let e = &mut self.0[k];
            if now.saturating_sub(e.first) > STRIKE_TICKS { e.first = now; e.strikes = 0; }
            e.strikes += 1;
            let good = e.strikes >= STRIKES;
            e.state = if good { State::OffForGood } else { State::OffUntil(now + HOLD_TICKS) };
            acts.push((pid, if good { Act::Stop(e.strikes) } else { Act::Pause }));
        }
        for e in &mut self.0 {
            if matches!(e.state, State::OffUntil(t) if now >= t) { e.state = State::On; acts.push((e.pid, Act::Resume)); }
        }
        acts
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn off_for_a_while_and_then_for_good() {
        let mut s = Storms::new();
        assert!(s.step(5, &[], &[7]).is_empty() && s.is_empty());
        for (i, at) in [100, 200, 300, 400].into_iter().enumerate() {
            assert_eq!(s.step(at, &[7], &[7, 8]), [(7, Act::Pause)], "storm {i}");
            assert!(s.held(7) && !s.held(8));
            assert!(s.step(at + HOLD_TICKS - 1, &[], &[7, 8]).is_empty() && s.held(7));
            assert_eq!(s.step(at + HOLD_TICKS, &[], &[7, 8]), [(7, Act::Resume)]);
            assert!(!s.held(7) && s.step(at + HOLD_TICKS + 1, &[], &[7, 8]).is_empty(), "said twice");
        }
        assert_eq!(s.step(500, &[7], &[7, 8]), [(7, Act::Stop(5))]);
        for at in [600, 5000, 1_000_000] { assert!(s.step(at, &[], &[7, 8]).is_empty() && s.held(7)); }
        // Its driver was restarted: another process, with a clean sheet.
        assert!(s.step(1_000_001, &[], &[8, 9]).is_empty() && s.is_empty());
        assert_eq!(s.step(1_000_002, &[9], &[8, 9]), [(9, Act::Pause)]);
    }
    #[test]
    fn rare_storms_do_not_add_up() {
        let mut s = Storms::new();
        for i in 0..20 {
            let at = i * 400;
            assert_eq!(s.step(at, &[7], &[7]), [(7, Act::Pause)], "storm {i}");
            assert_eq!(s.step(at + 50, &[], &[7]), [(7, Act::Resume)]);
        }
        // Forgotten once it has been quiet for long enough.
        s.step(100_000, &[], &[7]);
        assert!(s.is_empty());
    }
    #[test]
    fn each_driver_for_itself() {
        let mut s = Storms::new();
        assert_eq!(s.step(100, &[7, 8], &[7, 8, 9]), [(7, Act::Pause), (8, Act::Pause)]);
        // One storms again while it is off (messages that were on their way): it stays off for longer.
        assert_eq!(s.step(105, &[7], &[7, 8, 9]), [(7, Act::Pause)]);
        assert_eq!(s.step(110, &[], &[7, 8, 9]), [(8, Act::Resume)]);
        assert_eq!(s.step(115, &[], &[7, 8, 9]), [(7, Act::Resume)]);
    }
}
