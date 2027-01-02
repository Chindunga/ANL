//! Damage: the parts of the screen that changed since the last present.
//!
//! A [`Damage`] holds at most [`MAX_RECTS`] rectangles, clipped to the screen, or the whole screen. It never
//! reports less than was added: when a rectangle does not fit, the two rectangles whose union adds the least
//! area are merged, and once the rectangles cover most of the screen it becomes the whole screen (one copy is
//! cheaper than many). Nothing added at all means "unknown", which callers treat as the whole screen, so a
//! change that forgets to record its damage is drawn in full rather than lost.

/// Half-open pixel rectangle: columns `x0..x1`, rows `y0..y1`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Region { pub x0: u32, pub y0: u32, pub x1: u32, pub y1: u32 }

impl Region {
    pub const fn new(x0: u32, y0: u32, x1: u32, y1: u32) -> Self { Region { x0, y0, x1, y1 } }
    pub fn is_empty(&self) -> bool { self.x0 >= self.x1 || self.y0 >= self.y1 }
    pub fn area(&self) -> u64 { if self.is_empty() { 0 } else { (self.x1 - self.x0) as u64 * (self.y1 - self.y0) as u64 } }
    pub fn union(&self, o: &Region) -> Region {
        Region { x0: self.x0.min(o.x0), y0: self.y0.min(o.y0), x1: self.x1.max(o.x1), y1: self.y1.max(o.y1) }
    }
    pub fn contains(&self, o: &Region) -> bool { o.x0 >= self.x0 && o.y0 >= self.y0 && o.x1 <= self.x1 && o.y1 <= self.y1 }
    /// Overlapping or touching edge to edge: merging such rectangles costs little.
    pub fn touches(&self, o: &Region) -> bool { self.x0 <= o.x1 && o.x0 <= self.x1 && self.y0 <= o.y1 && o.y0 <= self.y1 }
    pub fn clip(&self, w: u32, h: u32) -> Region {
        Region { x0: self.x0.min(w), y0: self.y0.min(h), x1: self.x1.min(w), y1: self.y1.min(h) }
    }
    /// From signed, possibly off-screen coordinates (a window dragged partly off the screen).
    pub fn from_i32(x0: i32, y0: i32, x1: i32, y1: i32) -> Region {
        let c = |v: i32| v.max(0) as u32;
        Region { x0: c(x0), y0: c(y0), x1: c(x1), y1: c(y1) }
    }
    pub fn tuple(&self) -> (u32, u32, u32, u32) { (self.x0, self.y0, self.x1, self.y1) }
}

pub const MAX_RECTS: usize = 16;
/// Past this share of the screen (in percent), the damage is the whole screen.
const FULL_PERCENT: u64 = 70;

#[derive(Clone, Debug)]
pub struct Damage { w: u32, h: u32, rects: [Region; MAX_RECTS], n: usize, full: bool }

impl Damage {
    pub const fn new(w: u32, h: u32) -> Self { Damage { w, h, rects: [Region::new(0, 0, 0, 0); MAX_RECTS], n: 0, full: false } }
    pub fn size(&self) -> (u32, u32) { (self.w, self.h) }
    /// New screen size: everything is damaged.
    pub fn resize(&mut self, w: u32, h: u32) { self.w = w; self.h = h; self.add_full(); }
    pub fn is_full(&self) -> bool { self.full }
    /// Nothing recorded (callers treat it as unknown, that is, the whole screen).
    pub fn is_empty(&self) -> bool { !self.full && self.n == 0 }
    pub fn add_full(&mut self) { self.full = true; self.n = 0; }

    pub fn add(&mut self, r: Region) {
        if self.full { return; }
        let r = r.clip(self.w, self.h);
        if r.is_empty() { return; }
        if self.rects[..self.n].iter().any(|x| x.contains(&r)) { return; }
        // Absorb every rectangle the new one covers or touches, so rectangles never overlap much.
        let mut r = r;
        let mut i = 0;
        while i < self.n {
            if self.rects[i].touches(&r) && self.rects[i].union(&r).area() <= self.rects[i].area().saturating_add(r.area()).saturating_add(r.area() / 2) {
                r = r.union(&self.rects[i]);
                self.n -= 1;
                self.rects[i] = self.rects[self.n];
                i = 0;
                continue;
            }
            i += 1;
        }
        if self.n == MAX_RECTS {
            self.merge_cheapest(r);
        } else {
            self.rects[self.n] = r;
            self.n += 1;
        }
        if u128::from(self.area()) * 100 >= self.w as u128 * self.h as u128 * FULL_PERCENT as u128 { self.add_full(); }
    }

    /// Include the incoming rectangle in the comparison. Otherwise a
    /// one-pixel gap near the pointer can merge distant windows instead.
    fn merge_cheapest(&mut self, incoming: Region) {
        let mut best = (u64::MAX, 0, self.n);
        for i in 0..self.n {
            for j in i+1..=self.n {
                let a = self.rects[i];
                let b = if j == self.n { incoming } else { self.rects[j] };
                let cost = a.union(&b).area().saturating_sub(a.area()).saturating_sub(b.area());
                if cost < best.0 { best = (cost, i, j); }
            }
        }
        let (_, i, j) = best;
        if j == self.n {
            self.rects[i] = self.rects[i].union(&incoming);
        } else {
            self.rects[i] = self.rects[i].union(&self.rects[j]);
            self.rects[j] = incoming;
        }
    }

    /// Everything in `other` as well.
    pub fn merge(&mut self, other: &Damage) {
        if other.full { self.add_full(); return; }
        for r in other.rects() { self.add(*r); }
    }

    /// The rectangles (empty when full).
    pub fn rects(&self) -> &[Region] { &self.rects[..self.n] }
    /// Sum of the rectangles' areas (they may overlap a little, so this can exceed the covered area).
    pub fn area(&self) -> u64 { if self.full { self.w as u64 * self.h as u64 } else { self.rects().iter().fold(0u64, |sum, r| sum.saturating_add(r.area())) } }
    /// One rectangle around all of it.
    pub fn bounds(&self) -> Option<Region> {
        if self.full { return Some(Region::new(0, 0, self.w, self.h)); }
        self.rects().iter().copied().reduce(|a, b| a.union(&b))
    }
    /// What to present: the rectangles, or the whole screen when full or when nothing was recorded.
    pub fn take(&mut self) -> alloc::vec::Vec<Region> {
        let out = if self.full || self.n == 0 { alloc::vec![Region::new(0, 0, self.w, self.h)] } else { self.rects().to_vec() };
        self.full = false;
        self.n = 0;
        out
    }
    pub fn clear(&mut self) { self.full = false; self.n = 0; }
    /// Drops the first rectangle (a consumer that takes them one at a time).
    pub fn remove_first(&mut self) {
        if self.n == 0 { return; }
        self.rects.copy_within(1..self.n, 0);
        self.n -= 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clips_skips_and_contains() {
        let mut d = Damage::new(100, 100);
        assert!(d.is_empty());
        d.add(Region::new(90, 90, 200, 200));
        assert_eq!(d.rects(), &[Region::new(90, 90, 100, 100)]);
        d.add(Region::new(95, 95, 99, 99));
        assert_eq!(d.rects().len(), 1);
        d.add(Region::new(100, 0, 120, 10));
        assert_eq!(d.rects().len(), 1, "off-screen damage is dropped");
        assert_eq!(Region::from_i32(-5, -5, 10, 10), Region::new(0, 0, 10, 10));
    }

    #[test]
    fn touching_rectangles_merge_and_far_ones_stay_apart() {
        let mut d = Damage::new(1000, 1000);
        d.add(Region::new(0, 0, 10, 10));
        d.add(Region::new(10, 0, 20, 10));
        assert_eq!(d.rects(), &[Region::new(0, 0, 20, 10)]);
        d.add(Region::new(500, 500, 510, 510));
        assert_eq!(d.rects().len(), 2);
    }

    #[test]
    fn incoming_region_can_be_the_best_merge() {
        let mut d = Damage::new(4096, 1024);
        for i in 0..MAX_RECTS as u32 { d.add(Region::new(i*200, 0, i*200+1, 1)); }
        d.add(Region::new(2,0,3,1));
        assert_eq!(d.area(), MAX_RECTS as u64+2);
        assert!(d.rects().contains(&Region::new(0,0,3,1)));
        let mut huge = Damage::new(u32::MAX, u32::MAX);
        huge.add(Region::new(0,0,u32::MAX,u32::MAX));
        assert!(huge.is_full());
    }

    #[test]
    fn bounded_and_never_loses_damage() {
        let mut d = Damage::new(4000, 4000);
        let mut added = alloc::vec::Vec::new();
        for i in 0..40u32 {
            let r = Region::new(i * 97 % 3900, i * 61 % 3900, i * 97 % 3900 + 7, i * 61 % 3900 + 5);
            d.add(r);
            added.push(r);
            assert!(d.rects().len() <= MAX_RECTS);
        }
        assert!(!d.is_full());
        for r in added { assert!(d.rects().iter().any(|x| x.contains(&r)), "{:?} lost", r); }
    }

    #[test]
    fn most_of_the_screen_becomes_full_and_take_resets() {
        let mut d = Damage::new(100, 100);
        d.add(Region::new(0, 0, 100, 40));
        assert!(!d.is_full());
        d.add(Region::new(0, 50, 100, 90));
        assert!(d.is_full());
        assert_eq!(d.take(), alloc::vec![Region::new(0, 0, 100, 100)]);
        assert!(d.is_empty());
        // Nothing recorded: the whole screen, so a change that did not say what it touched is still drawn.
        assert_eq!(d.take(), alloc::vec![Region::new(0, 0, 100, 100)]);
        let mut a = Damage::new(100, 100);
        a.add(Region::new(1, 1, 2, 2));
        let mut b = Damage::new(100, 100);
        b.add_full();
        a.merge(&b);
        assert!(a.is_full());
        a.resize(50, 50);
        assert_eq!(a.bounds(), Some(Region::new(0, 0, 50, 50)));
    }
}
