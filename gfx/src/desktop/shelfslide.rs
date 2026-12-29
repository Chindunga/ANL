//! The icons of the shelf glide to their places when one comes, goes or is taken to another place; one that comes grows, one that
//! goes shrinks, and one that is let go goes from the hand to its place. For the pointer, the keyboard and the screen reader
//! everything is where it is going to be at once.
//!
//! It is found out before each frame, by comparing where everything belongs with the frame before, so whatever changes the shelf
//! need not know of it. It is for the same computers as windows that move (`motion`).
use super::*;
use crate::chrome::{ShelfPlace, SHELF_MID};

const LASTS_MS: u64 = 180;

/// An icon on its way: how far from its place it is, and how large, of its full size.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) struct Off { pub dx: f32, pub dy: f32, pub size: f32 }
impl Off { const NONE: Off = Off { dx: 0.0, dy: 0.0, size: 1.0 }; }

/// Where the shelf and everything on it was when the movement began: the middle of each icon, and its size in points.
struct Run {
    x: f32, w: f32,
    from: Vec<(ShelfItem, f32, f32, f32)>,
    /// When it began (0: it does with the next tick), and in how many frames it has been.
    since: u64,
    frames: u32,
}

#[derive(Default)]
pub(super) struct Slide {
    /// Where everything belonged in the last frame, on which size of screen, and whose shelf it was.
    last: Option<(ShelfPlace, (usize, usize), String)>,
    run: Option<Run>,
    /// What was let go, and where it was in the hand.
    dropped: Option<(ShelfItem, f32, f32, f32)>,
}

/// How much of the way is done after the part `p` of the time: slower towards the end.
fn eased(p: f32) -> f32 { let q = 1.0 - p.clamp(0.0, 1.0); 1.0 - q * q * q }
/// The size of an icon that comes: a little too large before it is right.
fn grown(p: f32) -> f32 { let q = p.clamp(0.0, 1.0) - 1.0; 1.0 + 2.7 * q * q * q + 1.7 * q * q }

impl Desktop {
    fn slides(&self) -> bool { self.moves_windows() && self.prompt.is_none() && self.elevate.is_none() }

    /// The shelf as it shows now, on its way to `to`: its place, how far from its own place each icon is, and what is still
    /// there of icons that have gone (the middle, and the size in points).
    pub(super) fn shelf_seen(&self, to: &ShelfPlace) -> (ShelfPlace, [Off; chrome::SHELF_MOST], Vec<(ShelfItem, f32, f32, f32)>) {
        let (mut place, mut off, mut gone) = (*to, [Off::NONE; chrome::SHELF_MOST], Vec::new());
        let Some(run) = &self.shelf.slide.run else { return (place, off, gone) };
        let p = if run.since == 0 { 0.0 } else { self.now.saturating_sub(run.since) as f32 / LASTS_MS as f32 };
        if p >= 1.0 { return (place, off, gone); }
        let left = 1.0 - eased(p);
        (place.x, place.w) = (to.x + (run.x - to.x) * left, to.w + (run.w - to.w) * left);
        let mid = to.y + SHELF_MID;
        for (o, &(it, x)) in off.iter_mut().zip(to.items()) {
            *o = match run.from.iter().find(|f| f.0 == it) {
                Some(&(_, fx, fy, side)) => Off { dx: (fx - x) * left, dy: (fy - mid) * left, size: 1.0 + (side / to.icon.max(1.0) - 1.0) * left },
                // (It has nothing to grow from at first.)
                None => Off { size: grown(p).max(0.0), ..Off::NONE },
            };
        }
        let held = self.shelf.held.as_ref().map(|h| h.it);
        for &(it, x, y, side) in &run.from {
            if Some(it) != held && to.middle_of(it).is_none() && p < 0.6 { gone.push((it, x, y, side * (1.0 - p / 0.6))); }
        }
        (place, off, gone)
    }

    /// The item that was in the hand is let go at `x`, `y`, `side` points wide there.
    pub(super) fn shelf_let_go(&mut self, it: ShelfItem, x: f32, y: f32, side: f32) { self.shelf.slide.dropped = Some((it, x, y, side)); }

    /// Before a frame is drawn: if something belongs elsewhere than in the last one, everything sets out from where it was seen.
    pub(super) fn settle_shelf(&mut self) {
        let to = self.shelf_place();
        let dropped = self.shelf.slide.dropped.take();
        let was = self.shelf.slide.last.take().filter(|l| l.1 == (self.w, self.h) && l.2 == self.user && self.slides());
        if was.as_ref().is_none_or(|w| w.0 != to || dropped.is_some()) {
            let from = was.map(|(was, ..)| {
                let (place, off, mut from) = self.shelf_seen(&was);
                let mid = was.y + SHELF_MID;
                from.extend(was.items().iter().zip(off).map(|(&(it, x), o)| (it, x + o.dx, mid + o.dy, was.icon * o.size)));
                // Out of the part of the screen that is drawn with the shelf, what is let go is there at once.
                if let Some(d) = dropped { from.retain(|f| f.0 != d.0); if (d.2 - mid).abs() < SHELF_MID { from.push(d); } }
                Run { x: place.x, w: place.w, from, since: 0, frames: 0 }
            });
            if from.is_none() && self.shelf.slide.run.is_none() { self.shelf.slide.last = Some((to, (self.w, self.h), self.user.clone())); return; }
            self.shelf.slide.run = from;
            self.dirty_shelf();
        }
        self.shelf.slide.last = Some((to, (self.w, self.h), self.user.clone()));
        let now = self.now;
        if let Some(run) = &mut self.shelf.slide.run {
            run.frames += 1;
            if run.since != 0 && now.saturating_sub(run.since) >= LASTS_MS {
                self.trace.push(format!("shelf: in place after {} step(s)", run.frames));
                self.shelf.slide.run = None;
                self.dirty_shelf();
            }
        }
    }

    /// The next frame is due with every tick while something is on its way.
    pub(super) fn slide_tick(&mut self) -> bool {
        let at = self.now.saturating_sub(FRAME_MS).max(1);
        let Some(run) = &mut self.shelf.slide.run else { return false };
        if run.since == 0 { run.since = at; }
        self.dirty_shelf();
        true
    }
    pub(super) fn slide_wake(&self) -> Option<u64> { self.shelf.slide.run.as_ref().map(|r| if r.since == 0 { 0 } else { self.now + FRAME_MS }) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_icon_that_comes_is_right_in_the_end() {
        assert!(grown(0.0).abs() < 0.001 && (grown(1.0) - 1.0).abs() < 0.001 && (eased(0.0), eased(1.0)) == (0.0, 1.0));
        let most = (0..=100).map(|p| grown(p as f32 / 100.0)).fold(0.0, f32::max);
        assert!((1.05..1.15).contains(&most), "{most}");
    }
}
