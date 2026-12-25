//! Keys that are held down type again and again: one repeater for all keyboards (no dependencies, so it is host-tested
//! on its own with `rustc --test`). A USB keyboard only tells which keys are down; what a PS/2 keyboard repeats by
//! itself is left out, so both go at the pace the person chose.

/// A pace: how long a key is held before it repeats, and how often from then on (ms).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pace { pub first: u64, pub then: u64 }

/// The pace by its number in the settings (`a11y repeat off|slow|normal|fast`); `None`: keys do not repeat.
pub fn pace(n: u8) -> Option<Pace> {
    match n { 0 => None, 1 => Some(Pace { first: 1000, then: 120 }), 3 => Some(Pace { first: 300, then: 20 }), _ => Some(Pace { first: 500, then: 40 }) }
}

/// The key pressed last, while it is down: when it types again.
pub struct Held { key: Option<u16>, next: u64 }

impl Held {
    pub const fn new() -> Held { Held { key: None, next: 0 } }

    /// A key went down. False if it is the one that is down already (a PS/2 keyboard repeating it).
    pub fn down(&mut self, key: u16, now: u64, pace: Option<Pace>) -> bool {
        if self.key == Some(key) { return false; }
        (self.key, self.next) = (Some(key), pace.map_or(u64::MAX, |p| now.saturating_add(p.first)));
        true
    }

    /// A key was let go. Another one than the last changes nothing: the last still repeats.
    pub fn up(&mut self, key: u16) { if self.key == Some(key) { self.key = None; } }

    /// Lets go of whatever is down: its keyboard is gone, or it typed nothing.
    pub fn clear(&mut self) { self.key = None; }

    pub fn key(&self) -> Option<u16> { self.key }

    /// The key that types again at `now`, if it is time. However late the look is, it is once.
    pub fn due(&mut self, now: u64, pace: Option<Pace>) -> Option<u16> {
        let (key, pace) = (self.key?, pace?);
        if now < self.next { return None; }
        self.next = now + pace.then;
        Some(key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const P: Option<Pace> = Some(Pace { first: 500, then: 40 });
    #[test]
    fn a_held_key_repeats_until_it_is_let_go() {
        let mut h = Held::new();
        assert!(h.down(30, 1000, P));
        let at = |h: &mut Held, t: u64| h.due(t, P);
        assert_eq!((at(&mut h, 1499), at(&mut h, 1500), at(&mut h, 1510), at(&mut h, 1540)), (None, Some(30), None, Some(30)));
        // What the keyboard repeats by itself changes nothing.
        assert!(!h.down(30, 1545, P));
        assert_eq!((at(&mut h, 1579), at(&mut h, 1580)), (None, Some(30)));
        // Nobody looked for a while: once, not all that were missed.
        assert_eq!((at(&mut h, 9000), at(&mut h, 9000)), (Some(30), None));
        h.up(30);
        assert_eq!((at(&mut h, 99_000), h.key()), (None, None));
    }
    #[test]
    fn the_last_key_is_the_one_that_repeats() {
        let mut h = Held::new();
        h.down(30, 0, P);
        assert!(h.down(31, 400, P));
        assert_eq!((h.due(600, P), h.due(900, P)), (None, Some(31)));
        h.up(30);
        assert_eq!(h.due(940, P), Some(31), "the first was let go");
        h.up(31);
        assert_eq!(h.due(2000, P), None, "and the first does not come back");
        h.down(31, 3000, P);
        h.clear();
        assert_eq!(h.due(4000, P), None);
    }
    #[test]
    fn without_a_pace_nothing_repeats_and_the_keyboards_own_repeats_are_left_out() {
        let mut h = Held::new();
        assert!(h.down(30, 0, pace(0)) && !h.down(30, 600, pace(0)));
        assert_eq!(h.due(u64::MAX, pace(0)), None);
        h.up(30);
        assert!(h.down(30, 700, pace(0)));
        // Chosen while a key is down: it goes by the pace of the moment.
        assert_eq!(h.due(800, P), None);
        for n in 1..=3 { let p = pace(n).unwrap(); assert!(p.first >= 300 && p.then >= 20 && p.then < p.first); }
        assert_eq!((pace(2), pace(77)), (P, P));
    }
}
