//! How a program shows a PDF document: the pages one below the other, how large they are and what of them is to be seen
//! ([`View`]), which parts of the picture on the screen are there and which have to be drawn ([`Screen`]), and the text that is
//! selected ([`words`]). Nothing here reads a document: that is `pdfd`'s part (docs/adr/0014-pdf-documents.md).
#![no_std]
extern crate alloc;
pub mod words;
use alloc::vec::Vec;

#[path = "../../../abi/pdfipc.rs"]
#[allow(dead_code)]
mod ipc;

/// Between two pages, and around them, in pixels of a screen that has one for each point of a window.
pub const GAP: i32 = 12;
/// Pixels for each point at 100 percent (96 to the inch).
pub const FULL: f32 = 96.0 / 72.0;
/// The sizes the larger and smaller keys go through, in percent.
pub const STEPS: [u16; 13] = [10, 25, 50, 67, 75, 100, 125, 150, 200, 250, 300, 400, 600];

/// A rectangle of whole pixels; the right and lower edge do not belong to it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Area { pub x0: i32, pub y0: i32, pub x1: i32, pub y1: i32 }
impl Area {
    pub const fn new(x0: i32, y0: i32, x1: i32, y1: i32) -> Area { Area { x0, y0, x1, y1 } }
    pub fn w(&self) -> i32 { (self.x1 - self.x0).max(0) }
    pub fn h(&self) -> i32 { (self.y1 - self.y0).max(0) }
    pub fn is_empty(&self) -> bool { self.x1 <= self.x0 || self.y1 <= self.y0 }
    pub fn both(&self, o: Area) -> Area { Area::new(self.x0.max(o.x0), self.y0.max(o.y0), self.x1.min(o.x1), self.y1.min(o.y1)) }
    pub fn moved(&self, x: i32, y: i32) -> Area { Area::new(self.x0 + x, self.y0 + y, self.x1 + x, self.y1 + y) }
    pub fn has(&self, x: i32, y: i32) -> bool { x >= self.x0 && x < self.x1 && y >= self.y0 && y < self.y1 }
    /// What is left of it without `o`, in at most four parts.
    fn without(&self, o: Area, out: &mut Vec<Area>) {
        let b = self.both(o);
        if b.is_empty() { out.push(*self); return; }
        for p in [Area::new(self.x0, self.y0, self.x1, b.y0), Area::new(self.x0, b.y1, self.x1, self.y1), Area::new(self.x0, b.y0, b.x0, b.y1), Area::new(b.x1, b.y0, self.x1, b.y1)] {
            if !p.is_empty() { out.push(p); }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Zoom { Width, Page, At(u16) }

/// A part of a page that is to be seen: `of` it (in the pixels of its picture) is at `at`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Part { pub page: usize, pub of: Area, pub at: (i32, i32) }

/// The pages, and what of them is to be seen through a window of `room` pixels. On a screen with small pixels, which has `dense`
/// percent as many of them, everything here counts in those, and comes out as large as on others.
pub struct View {
    sizes: Vec<(f32, f32)>,
    /// Where each page starts, from the top of the first; and where the last one ends.
    tops: Vec<i64>,
    room: (i32, i32),
    dense: u32,
    pub zoom: Zoom,
    k: f32,
    wide: i32,
    x: i32,
    y: i64,
}

impl View {
    /// `sizes`: of the pages, in points.
    pub fn new(sizes: Vec<(f32, f32)>, room: (i32, i32)) -> View {
        let sizes = sizes.into_iter().map(|(w, h)| (sound(w), sound(h))).collect();
        let mut v = View { sizes, tops: Vec::new(), room: (room.0.max(1), room.1.max(1)), dense: 100, zoom: Zoom::Width, k: 1.0, wide: 0, x: 0, y: 0 };
        v.lay();
        v
    }
    pub fn pages(&self) -> usize { self.sizes.len() }
    /// Pixels for each point, and the same in percent.
    pub fn k(&self) -> f32 { self.k }
    pub fn percent(&self) -> u32 { (self.k / FULL * 100.0 / self.times() + 0.5) as u32 }
    fn times(&self) -> f32 { self.dense as f32 / 100.0 }
    /// How many of the screen's pixels something has that has `v` on an ordinary one.
    pub fn fine(&self, v: i32) -> i32 { (v as i64 * self.dense as i64 / 100) as i32 }
    pub fn room(&self) -> (i32, i32) { self.room }

    /// The most pixels for each point that no page is too large with.
    fn most(&self) -> f32 { let side = self.sizes.iter().map(|s| s.0.max(s.1)).fold(1.0, f32::max); (ipc::SIDE_MAX as f32 / 2.0 / side).min(STEPS[STEPS.len() - 1] as f32 / 100.0 * FULL * self.times()) }
    fn wanted(&self) -> f32 {
        let at = self.page();
        let (w, h) = self.sizes.get(at).copied().unwrap_or((612.0, 792.0));
        let gap = self.fine(GAP);
        let (rw, rh) = ((self.room.0 - 2 * gap).max(16) as f32, (self.room.1 - 2 * gap).max(16) as f32);
        // The widest page fits, so that the size does not change from page to page.
        let widest = self.sizes.iter().map(|s| s.0).fold(1.0, f32::max);
        let k = match self.zoom { Zoom::Width => rw / widest, Zoom::Page => (rw / w).min(rh / h), Zoom::At(p) => p as f32 / 100.0 * FULL * self.times() };
        k.clamp(0.02, self.most().max(0.02))
    }
    fn side(&self, points: f32) -> i32 { ipc::side(points, self.k).unwrap_or(1).max(1) }
    /// The pixels page `i` has now.
    pub fn size(&self, i: usize) -> (i32, i32) { self.sizes.get(i).map_or((0, 0), |s| (self.side(s.0), self.side(s.1))) }

    fn lay(&mut self) {
        self.k = self.wanted();
        self.tops.clear();
        let gap = self.fine(GAP);
        let (mut y, mut wide) = (gap as i64, 0);
        for i in 0..self.sizes.len() {
            self.tops.push(y);
            let (w, h) = self.size(i);
            wide = wide.max(w);
            y += h as i64 + gap as i64;
        }
        self.tops.push(y);
        self.wide = wide + 2 * gap;
    }
    /// How far it goes down, and to the right.
    fn ends(&self) -> (i32, i64) { ((self.wide - self.room.0).max(0), (self.tops[self.sizes.len()] - self.room.1 as i64).max(0)) }
    fn keep(&mut self) { let (x, y) = self.ends(); self.x = self.x.clamp(0, x); self.y = self.y.clamp(0, y); }

    /// Lays the pages out anew, so that what is at the height `at` of the window stays there.
    fn again(&mut self, at: i32, change: impl FnOnce(&mut View)) {
        let (page, down) = self.over(at);
        let mid = (self.x + self.room.0 / 2) as f32 / self.wide.max(1) as f32;
        let was = self.dense as i64;
        change(self);
        self.lay();
        // (Between two pages: so far above the next one.)
        self.y = self.tops[page] + if down < 0.0 { down as i64 * self.dense as i64 / was } else { (down * self.size(page).1 as f32) as i64 } - at as i64;
        self.x = (mid * self.wide as f32) as i32 - self.room.0 / 2;
        self.keep();
    }
    /// The page at a height of the window, and which part of it (or how many pixels above it, below 0).
    fn over(&self, at: i32) -> (usize, f32) {
        let y = self.y + at as i64;
        let i = self.tops[..self.sizes.len()].partition_point(|t| *t <= y).max(1) - 1;
        let d = (y - self.tops[i]) as f32;
        let h = self.size(i).1 as f32;
        if d > h && i + 1 < self.sizes.len() { (i + 1, (y - self.tops[i + 1]) as f32) } else if d < 0.0 { (i, d) } else { (i, d / h.max(1.0)) }
    }
    pub fn resize(&mut self, room: (i32, i32)) { self.on(room, self.dense); }
    /// Another window, or a screen with other pixels. True if it is not the same as before.
    pub fn on(&mut self, room: (i32, i32), dense: u32) -> bool {
        let (room, dense) = ((room.0.max(1), room.1.max(1)), dense.clamp(25, 400));
        if (room, dense) == (self.room, self.dense) { return false; }
        self.again(0, |v| (v.room, v.dense) = (room, dense));
        true
    }
    /// Another size; what is at the height `at` stays where it is.
    pub fn set_zoom(&mut self, z: Zoom, at: i32) { self.again(at, |v| v.zoom = z); if z == Zoom::Page { let p = self.page(); self.show(p, 0.0); } }
    /// The next larger or smaller one of the usual sizes.
    pub fn step(&mut self, larger: bool, at: i32) {
        let now = self.k / FULL * 100.0 / self.times();
        let to = if larger { STEPS.iter().find(|s| **s as f32 > now * 1.01) } else { STEPS.iter().rev().find(|s| (**s as f32) < now * 0.99) };
        if let Some(p) = to { self.set_zoom(Zoom::At(*p), at); }
    }

    /// Moves what is seen, as far as there is something. True if it moved.
    pub fn scroll(&mut self, x: i32, y: i64) -> bool {
        let was = (self.x, self.y);
        self.x = self.x.saturating_add(x);
        self.y = self.y.saturating_add(y);
        self.keep();
        (self.x, self.y) != was
    }
    /// Shows a page from `down` points below its upper edge on.
    pub fn show(&mut self, page: usize, down: f32) {
        let Some(t) = self.tops.get(page).filter(|_| page < self.sizes.len()) else { return };
        self.y = t + (down * self.k) as i64 - self.fine(GAP) as i64;
        self.keep();
    }
    /// Shows a place on a page, unless it is to be seen already: then nothing moves.
    pub fn reveal(&mut self, page: usize, r: [f32; 4]) {
        let Some(a) = self.on_screen(page, r) else { return };
        let (w, h) = self.room;
        if a.y0 < 0 || a.y1 > h { self.y += (a.y0 - h / 3) as i64; }
        if a.x0 < 0 || a.x1 > w { self.x += a.x0 - w / 4; }
        self.keep();
    }
    /// The page that takes the middle of the window.
    pub fn page(&self) -> usize { if self.tops.is_empty() { 0 } else { self.over(self.room.1 / 2).0 } }
    /// Where it is (from the top, in all) and how much of it is seen, for a bar at the side.
    pub fn down(&self) -> (i64, i64) { (self.y, self.tops[self.sizes.len()].max(self.room.1 as i64)) }
    /// Moves so that the bar at the side is at `part` (0 to 1) of its way.
    pub fn down_to(&mut self, part: f32) { self.y = (self.ends().1 as f64 * part.clamp(0.0, 1.0) as f64) as i64; self.keep(); }

    /// Where a page is on the screen; far outside for one that is far away.
    fn at(&self, page: usize) -> Area {
        let (w, h) = self.size(page);
        let y = (self.tops[page] - self.y).clamp(i32::MIN as i64 / 4, i32::MAX as i64 / 4) as i32;
        let x = (self.wide.max(self.room.0) - w) / 2 - self.x;
        Area::new(x, y, x + w, y + h)
    }
    /// What there is to be seen.
    pub fn parts(&self) -> Vec<Part> {
        let window = Area::new(0, 0, self.room.0, self.room.1);
        let first = self.tops[..self.sizes.len()].partition_point(|t| *t <= self.y).max(1) - 1;
        (first..self.sizes.len()).take_while(|&i| self.tops[i] < self.y + self.room.1 as i64).filter_map(|page| {
            let p = self.at(page);
            let seen = p.both(window);
            (!seen.is_empty()).then(|| Part { page, of: seen.moved(-p.x0, -p.y0), at: (seen.x0, seen.y0) })
        }).collect()
    }
    /// The page at a place of the window, and where on it, in points. `near`: the nearest place of the nearest page.
    pub fn hit(&self, x: i32, y: i32, near: bool) -> Option<(usize, f32, f32)> {
        if self.sizes.is_empty() { return None; }
        let (page, _) = self.over(y);
        let a = self.at(page);
        if !near && !a.has(x, y) { return None; }
        let (w, h) = self.sizes[page];
        Some((page, ((x - a.x0) as f32 / self.k).clamp(0.0, w), ((y - a.y0) as f32 / self.k).clamp(0.0, h)))
    }
    /// The pixels a rectangle of a page (in points: left, top, right, bottom) takes on the screen; they may be outside of it.
    pub fn on_screen(&self, page: usize, r: [f32; 4]) -> Option<Area> {
        if page >= self.sizes.len() { return None; }
        let a = self.at(page);
        let lo = |p: f32| (p * self.k) as i32;
        let hi = |p: f32| { let v = p * self.k; let i = v as i32; if v > i as f32 { i + 1 } else { i } };
        Some(Area::new(a.x0 + lo(r[0]), a.y0 + lo(r[1]), a.x0 + hi(r[2]).max(lo(r[0]) + 1), a.y0 + hi(r[3]).max(lo(r[1]) + 1)))
    }
    /// How far it was moved since a place that [`View::origin`] gave.
    pub fn origin(&self) -> (i32, i64) { (self.x, self.y) }
}
fn sound(v: f32) -> f32 { if v.is_finite() { v.clamp(1.0, 100_000.0) } else { 612.0 } }

/// What is asked for in one go: no more pixels than this.
pub const PIECE: i32 = (ipc::DATA_BYTES / 4) as i32;

/// The picture in the window: what of it is there already.
pub struct Screen { pub w: i32, pub h: i32, pub px: Vec<u32>, there: Vec<Area>, paper: u32, desk: u32 }

impl Screen {
    /// `paper`: what a page looks like before it is drawn. `desk`: beside the pages.
    pub fn new(paper: u32, desk: u32) -> Screen { Screen { w: 0, h: 0, px: Vec::new(), there: Vec::new(), paper, desk } }
    pub fn colours(&mut self, desk: u32) { if desk != self.desk { self.desk = desk; self.there.clear(); } }

    fn blank(&self, parts: &[Part]) -> Vec<u32> {
        let mut px = alloc::vec![self.desk; (self.w * self.h) as usize];
        for p in parts { self.fill(&mut px, Area::new(p.at.0, p.at.1, p.at.0 + p.of.w(), p.at.1 + p.of.h()), self.paper); }
        px
    }
    fn fill(&self, px: &mut [u32], a: Area, c: u32) {
        let a = a.both(Area::new(0, 0, self.w, self.h));
        if a.is_empty() { return; }
        for y in a.y0..a.y1 { let row = (y * self.w) as usize; px[row + a.x0 as usize..row + a.x1 as usize].fill(c); }
    }
    /// It has another size, or shows something else: nothing of it is there. `grown`: what was there is shown larger or smaller
    /// until then (what was at the first place, `by` as large, goes to the second).
    pub fn renew(&mut self, room: (i32, i32), parts: &[Part], grown: Option<((i32, i32), f32, (i32, i32))>) {
        let was = (core::mem::take(&mut self.px), self.w, self.h);
        (self.w, self.h) = (room.0.max(1), room.1.max(1));
        let mut px = self.blank(parts);
        if let Some((from, by, to)) = grown.filter(|g| g.1 > 0.0 && !was.0.is_empty()) {
            for p in parts {
                for y in p.at.1..p.at.1 + p.of.h() {
                    let sy = from.1 + ((y - to.1) as f32 / by) as i32;
                    if sy < 0 || sy >= was.2 { continue; }
                    for x in p.at.0..p.at.0 + p.of.w() {
                        let sx = from.0 + ((x - to.0) as f32 / by) as i32;
                        if sx >= 0 && sx < was.1 { px[(y * self.w + x) as usize] = was.0[(sy * was.1 + sx) as usize]; }
                    }
                }
            }
        }
        self.px = px;
        self.there.clear();
    }
    /// What is seen has moved by so much (what was at (x, y) is at (0, 0) now). What was there goes along.
    pub fn moved(&mut self, x: i32, y: i64, parts: &[Part]) {
        let y = y.clamp(-(self.h as i64), self.h as i64) as i32;
        let x = x.clamp(-self.w, self.w);
        let mut px = self.blank(parts);
        let all = Area::new(0, 0, self.w, self.h);
        for a in &mut self.there { *a = a.moved(-x, -y).both(all); }
        self.there.retain(|a| !a.is_empty());
        for a in &self.there {
            for row in a.y0..a.y1 {
                let to = (row * self.w + a.x0) as usize;
                let from = ((row + y) * self.w + a.x0 + x) as usize;
                px[to..to + a.w() as usize].copy_from_slice(&self.px[from..from + a.w() as usize]);
            }
        }
        self.px = px;
    }
    /// What is not there yet: parts of pages, none larger than can be asked for in one go. The one that is highest first.
    pub fn missing(&self, parts: &[Part]) -> Vec<Part> {
        let mut out = Vec::new();
        for p in parts {
            let mut left = alloc::vec![Area::new(p.at.0, p.at.1, p.at.0 + p.of.w(), p.at.1 + p.of.h())];
            for t in &self.there { let mut next = Vec::new(); for l in left { l.without(*t, &mut next); } left = next; }
            for l in left {
                let rows = (PIECE / l.w().max(1)).max(1);
                let mut y = l.y0;
                while y < l.y1 {
                    let to = l.y1.min(y + rows);
                    out.push(Part { page: p.page, of: Area::new(l.x0, y, l.x1, to).moved(p.of.x0 - p.at.0, p.of.y0 - p.at.1), at: (l.x0, y) });
                    y = to;
                }
            }
        }
        out.sort_by_key(|p| p.at.1);
        out
    }
    /// Puts a part of a page where it is now. `part`: as it was asked for; `parts`: what is to be seen.
    pub fn put(&mut self, part: &Part, px: &[u32], parts: &[Part]) {
        let Some(p) = parts.iter().find(|p| p.page == part.page) else { return };
        let (dx, dy) = (p.at.0 - p.of.x0, p.at.1 - p.of.y0);
        let of = part.of.both(p.of);
        if of.is_empty() || px.len() < (part.of.w() * part.of.h()) as usize { return; }
        for y in of.y0..of.y1 {
            let from = ((y - part.of.y0) * part.of.w() + of.x0 - part.of.x0) as usize;
            let to = ((y + dy) * self.w + of.x0 + dx) as usize;
            self.px[to..to + of.w() as usize].copy_from_slice(&px[from..from + of.w() as usize]);
        }
        self.there.push(of.moved(dx, dy));
        if self.missing(parts).is_empty() { self.there = alloc::vec![Area::new(0, 0, self.w, self.h)]; }
    }
    /// Colours a part of the picture as a marker pen does: what is dark stays so.
    pub fn mark(&self, px: &mut [u32], a: Area, c: u32) {
        let a = a.both(Area::new(0, 0, self.w, self.h));
        if a.is_empty() { return; }
        for y in a.y0..a.y1 {
            let row = (y * self.w) as usize;
            for p in &mut px[row + a.x0 as usize..row + a.x1 as usize] {
                let one = |s: u32| ((*p >> s & 255) * (c >> s & 255) + 127) / 255 << s;
                *p = one(16) | one(8) | one(0);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn view(n: usize, room: (i32, i32)) -> View { View::new(alloc::vec![(600.0, 800.0); n], room) }

    #[test] fn pages_fit_the_window() {
        let mut v = view(3, (624, 400));
        assert_eq!((v.k(), v.size(0)), (1.0, (600, 800)));
        assert_eq!(v.parts(), [Part { page: 0, of: Area::new(0, 0, 600, 388), at: (12, 12) }]);
        v.set_zoom(Zoom::Page, 0);
        assert_eq!(v.size(0), (282, 376));
        assert_eq!(v.parts()[0].of.h(), 376);
        v.set_zoom(Zoom::At(100), 0);
        assert_eq!(v.size(0), (800, 1067));
        assert_eq!(v.percent(), 100);
    }
    #[test] fn small_pixels_make_it_sharp_and_no_larger() {
        for dense in [125u32, 150, 200, 300] {
            let of = |v: i32| v * dense as i32 / 100;
            let (mut one, mut fine) = (view(5, (624, 400)), view(5, (624, 400)));
            assert!(fine.on((of(624), of(400)), dense) && !fine.on((of(624), of(400)), dense));
            let same = |one: &View, fine: &View| {
                assert!(one.percent().abs_diff(fine.percent()) <= 1 && one.page() == fine.page(), "{dense}: {} {}", one.percent(), fine.percent());
                let ((p, x, y), (q, u, v)) = (one.hit(300, 150, true).unwrap(), fine.hit(of(300), of(150), true).unwrap());
                assert!(p == q && (x - u).abs() < 2.5 && (y - v).abs() < 2.5, "{dense}: {p} {x} {y}, {q} {u} {v}");
            };
            same(&one, &fine);
            for step in 0..4 {
                for (v, by) in [(&mut one, 1.0), (&mut fine, dense as f32 / 100.0)] {
                    match step { 0 => v.set_zoom(Zoom::At(150), 0), 1 => { v.scroll(0, (700.0 * by) as i64); } 2 => v.step(false, 0), _ => v.show(3, 100.0) }
                }
                same(&one, &fine);
            }
            // Moved to a screen like the other: the same place.
            fine.on((624, 400), 100);
            let ((p, _, y), (q, _, v)) = (one.hit(300, 150, true).unwrap(), fine.hit(300, 150, true).unwrap());
            assert!(p == q && (y - v).abs() < 4.0, "{dense}: {p} {y}, {q} {v}");
        }
    }
    #[test] fn a_new_size_keeps_the_place() {
        let mut v = view(20, (624, 400));
        v.show(7, 300.0);
        assert_eq!(v.parts()[0].page, 7);
        let before = v.hit(300, 200, false).unwrap();
        v.step(true, 200);
        assert_eq!(v.percent(), 100);
        let after = v.hit(300, 200, false).unwrap();
        assert_eq!(before.0, after.0);
        assert!((before.2 - after.2).abs() < 2.0, "{before:?} {after:?}");
        v.resize((324, 500));
        assert_eq!(v.page(), 7);
    }
    #[test] fn it_does_not_leave_the_document() {
        let mut v = view(2, (624, 400));
        assert!(!v.scroll(0, -50) && !v.scroll(40, 0));
        assert!(v.scroll(0, i64::MAX));
        assert_eq!(v.parts().last().unwrap(), &Part { page: 1, of: Area::new(0, 412, 600, 800), at: (12, 0) });
        assert_eq!(v.page(), 1);
        let (y, all) = v.down();
        assert_eq!((y, all), (1624 + 12 - 400, 1636));
        v.down_to(0.0);
        assert_eq!(v.origin(), (0, 0));
        // Between two pages, and beside them.
        v.show(1, 0.0);
        assert_eq!(v.hit(300, 4, false), None);
        assert_eq!(v.hit(300, 4, true), Some((1, 288.0, 0.0)));
        assert_eq!(v.hit(2, 20, false), None);
    }
    #[test] fn strange_sizes_do_no_harm() {
        for s in [f32::NAN, f32::INFINITY, -5.0, 0.0, 1e9, 1e-9] {
            let mut v = View::new(alloc::vec![(s, 800.0), (600.0, s)], (300, 200));
            for z in [Zoom::Width, Zoom::Page, Zoom::At(600), Zoom::At(10)] { v.set_zoom(z, 50); v.scroll(5, 1 << 40); v.parts(); v.hit(1, 1, true); }
        }
        let v = View::new(Vec::new(), (300, 200));
        assert!(v.parts().is_empty() && v.hit(1, 1, true).is_none() && v.page() == 0);
    }

    /// Draws a page as a number for each pixel, the way the screen asks for it.
    fn draw(s: &mut Screen, v: &View) -> usize {
        let parts = v.parts();
        let want = s.missing(&parts);
        for m in &want {
            assert!(m.of.w() * m.of.h() <= PIECE);
            let px: Vec<u32> = (m.of.y0..m.of.y1).flat_map(|y| (m.of.x0..m.of.x1).map(move |x| (x + y * 1000) as u32)).collect();
            s.put(m, &px, &parts);
        }
        assert!(s.missing(&parts).is_empty());
        for p in &parts { for y in 0..p.of.h() { for x in 0..p.of.w() { assert_eq!(s.px[((p.at.1 + y) * s.w + p.at.0 + x) as usize], (p.of.x0 + x + (p.of.y0 + y) * 1000) as u32); } } }
        want.iter().map(|m| (m.of.w() * m.of.h()) as usize).sum()
    }
    #[test] fn only_what_is_new_is_drawn() {
        let mut v = view(4, (624, 400));
        let mut s = Screen::new(0xFFFFFF, 0x808080);
        s.renew(v.room(), &v.parts(), None);
        assert_eq!(draw(&mut s, &v), 600 * 388);
        for (x, y, new) in [(0, 30, 600 * 30), (0, 700, 600 * 330 + 0), (0, -10, 0), (0, 5000, 0)] {
            let was = v.origin();
            v.scroll(x, y);
            let now = v.origin();
            s.moved(now.0 - was.0, now.1 - was.1, &v.parts());
            let n = draw(&mut s, &v);
            if y == 30 { assert_eq!(n, new); }
        }
        v.set_zoom(Zoom::At(200), 0);
        s.renew(v.room(), &v.parts(), Some(((0, 0), 2.0, (0, 0))));
        draw(&mut s, &v);
        let was = v.origin();
        v.scroll(37, -91);
        s.moved(v.origin().0 - was.0, v.origin().1 - was.1, &v.parts());
        assert!(draw(&mut s, &v) < 624 * 400 / 3);
        // An answer that comes late goes where its page is now, or nowhere.
        let part = Part { page: 0, of: Area::new(0, 0, 10, 10), at: (0, 0) };
        s.put(&part, &[7; 100], &v.parts());
        s.put(&part, &[7; 3], &v.parts());
    }
    #[test] fn a_mark_leaves_the_letters() {
        let mut s = Screen::new(0xFFFFFF, 0);
        s.renew((2, 1), &[Part { page: 0, of: Area::new(0, 0, 2, 1), at: (0, 0) }], None);
        let mut px = alloc::vec![0xFFFFFF, 0x101010];
        s.mark(&mut px, Area::new(-5, -5, 9, 9), 0xFFE080);
        assert_eq!(px, [0xFFE080, 0x100E08]);
    }
}
