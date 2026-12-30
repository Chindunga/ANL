//! Switches whose knob slides from one side to the other when they are turned.
//!
//! A canvas remembers the switches that were drawn on it and what each one said. When it is drawn again and one says
//! something else, the knob begins where it was and goes to where it belongs a little further with each picture. So
//! whatever turns a switch need not know of it: a click, a key, or another program.
use crate::icons::settle_motion;
use alloc::{string::String, vec::Vec};

/// How long the way takes, in milliseconds.
pub const LASTS: u64 = 200;
/// The first picture shows this much of it already: it answers at once.
const FIRST: u64 = 16;

#[derive(Clone, Copy, Debug)]
struct Knob {
    at: (i32, i32),
    on: bool,
    /// Where it was when it began, from 0 (off) to 1, and when that was (0: it does with the next tick). None: it rests.
    way: Option<(f32, u64)>,
}
impl Knob {
    fn shown(&self, now: u64) -> f32 {
        let to = if self.on { 1.0 } else { 0.0 };
        self.way.map_or(to, |(from, since)| {
            let age = if since == 0 { FIRST } else { now.saturating_sub(since) };
            from + (to - from) * settle_motion(age as f32 / LASTS as f32)
        })
    }
}

#[derive(Clone, Debug, Default)]
pub struct Knobs {
    /// Whose and which page this is.
    of: String,
    /// The time, if anything may move.
    now: Option<u64>,
    was: Vec<Knob>,
    are: Vec<Knob>,
    steps: u32,
}
impl Knobs {
    /// The canvas is drawn again. The switches of another page (`of`) have nothing to do with those of the last one, though
    /// they may be in the same places. Without a time everything is where it belongs.
    pub fn begin(&mut self, of: &str, now: Option<u64>) {
        self.was = core::mem::take(&mut self.are);
        if self.of != of { self.was.clear(); self.of = of.into(); }
        self.now = now;
        self.steps = if self.was.iter().any(|k| k.way.is_some()) { self.steps + 1 } else { 1 };
    }
    /// A switch is drawn here: how far its knob is on its way from off (0) to on (1).
    pub fn draw(&mut self, at: (i32, i32), on: bool) -> f32 {
        let mut k = Knob { at, on, way: None };
        // (The same one: as many were drawn before it, and it is in the same place.)
        if let (Some(now), Some(old)) = (self.now, self.was.get(self.are.len()).filter(|o| o.at == at)) {
            k.way = if old.on != on { Some((old.shown(now), 0)) } else { old.way.filter(|w| w.1 == 0 || now.saturating_sub(w.1) < LASTS) };
        }
        self.are.push(k);
        k.shown(self.now.unwrap_or(0))
    }
    /// Whether one is on its way, so that the canvas has to be drawn again.
    pub fn moving(&self) -> bool { self.are.iter().any(|k| k.way.is_some()) }
    pub fn begun(&self) -> bool { self.are.iter().all(|k| k.way.is_none_or(|w| w.1 != 0)) }
    /// The next picture is due: for those that have just begun the clock starts, one picture ago.
    pub fn tick(&mut self, now: u64) {
        for k in &mut self.are { if let Some((_, since @ 0)) = &mut k.way { *since = now.saturating_sub(2 * FIRST).max(1); } }
    }
    /// Nobody sees them: they are where they belong.
    pub fn stop(&mut self) { for k in &mut self.are { k.way = None; } }
    /// In how many pictures the last ones went their way.
    pub fn steps(&self) -> u32 { self.steps }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Draws switches in these places, which say this.
    fn all(k: &mut Knobs, of: &str, now: Option<u64>, on: &[bool]) -> Vec<f32> {
        k.begin(of, now);
        on.iter().enumerate().map(|(i, &on)| k.draw((400, 60 * i as i32), on)).collect()
    }

    #[test]
    fn one_that_is_turned_slides_and_the_others_rest() {
        let mut k = Knobs::default();
        assert_eq!(all(&mut k, "a", Some(1000), &[true, false, true]), [1.0, 0.0, 1.0]);
        assert!(!k.moving());
        let first = all(&mut k, "a", Some(5000), &[true, true, true]);
        assert!(k.moving() && first[0] == 1.0 && first[2] == 1.0 && first[1] > 0.0 && first[1] < 0.3, "{first:?}");
        let (mut last, mut now, mut n) = (first[1], 5000, 1);
        while k.moving() {
            now += 16;
            k.tick(now);
            let v = all(&mut k, "a", Some(now), &[true, true, true]);
            assert!(v[1] >= last && v[0] == 1.0 && v[2] == 1.0, "{v:?} after {last}");
            (last, n) = (v[1], n + 1);
        }
        assert!(last == 1.0 && (10..16).contains(&n), "{last} after {n}");
        assert_eq!(k.steps(), n);
    }
    #[test]
    fn turned_back_on_its_way_it_goes_back_from_there() {
        let mut k = Knobs::default();
        all(&mut k, "a", Some(1000), &[false]);
        all(&mut k, "a", Some(1000), &[true]);
        k.tick(1016);
        let there = all(&mut k, "a", Some(1060), &[true])[0];
        assert!(there > 0.3 && there < 1.0, "{there}");
        let back = all(&mut k, "a", Some(1060), &[false])[0];
        assert!(back < there && back > there * 0.7, "{back} after {there}");
    }
    #[test]
    fn another_page_or_place_is_there_at_once() {
        let mut k = Knobs::default();
        all(&mut k, "alice 4", Some(1000), &[false, false]);
        assert_eq!(all(&mut k, "alice 2", Some(1000), &[true, true]), [1.0, 1.0]);
        assert_eq!(all(&mut k, "bob 2", Some(1000), &[false, true]), [0.0, 1.0]);
        k.begin("bob 2", Some(1000));
        assert_eq!(k.draw((410, 0), true), 1.0);
        // Nor does one move where nothing may.
        all(&mut k, "a", Some(1000), &[false]);
        assert_eq!(all(&mut k, "a", None, &[true]), [1.0]);
        assert!(!k.moving());
        all(&mut k, "a", Some(1000), &[false]);
        k.stop();
        assert!(!k.moving() && all(&mut k, "a", Some(1000), &[false]) == [0.0]);
    }
}
