//! Shapes to coverage: how much of each pixel a shape covers, computed from the exact areas under its edges.
//!
//! One row at a time: every edge adds the area it cuts off in its row, and a running sum over the row is the winding of
//! each pixel. Nothing is kept for the whole shape but its edges, so a shape as large as the page costs no more memory.
use alloc::vec::Vec;
use kurbo::{Affine, PathEl, Point};
use libm::{ceil, floor};

/// Whole pixels: from `x0`, `y0` up to, not including, `x1`, `y1`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Area { pub x0: i32, pub y0: i32, pub x1: i32, pub y1: i32 }

impl Area {
    pub const fn new(x0: i32, y0: i32, x1: i32, y1: i32) -> Self { Area { x0, y0, x1, y1 } }
    pub fn width(&self) -> usize { (self.x1 - self.x0).max(0) as usize }
    pub fn height(&self) -> usize { (self.y1 - self.y0).max(0) as usize }
    pub fn pixels(&self) -> usize { self.width() * self.height() }
    pub fn is_empty(&self) -> bool { self.x1 <= self.x0 || self.y1 <= self.y0 }
    pub fn both(&self, o: Area) -> Area { Area::new(self.x0.max(o.x0), self.y0.max(o.y0), self.x1.min(o.x1), self.y1.min(o.y1)) }
    pub fn around(&self, o: Area) -> Area {
        if self.is_empty() { return o; }
        if o.is_empty() { return *self; }
        Area::new(self.x0.min(o.x0), self.y0.min(o.y0), self.x1.max(o.x1), self.y1.max(o.y1))
    }
    /// Every pixel the rectangle touches (by more than a sliver).
    pub fn touched(r: kurbo::Rect) -> Area {
        Area::new(whole(floor(r.x0 + SLIVER)), whole(floor(r.y0 + SLIVER)), whole(ceil(r.x1 - SLIVER)), whole(ceil(r.y1 - SLIVER)))
    }
}

/// A number of pixels, far outside the page at most.
pub fn whole(v: f64) -> i32 { if v.is_nan() { 0 } else { v.clamp(-1e6, 1e6) as i32 } }

/// What does not count as touched, in pixels.
pub const SLIVER: f64 = 1.0 / 64.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Rule { NonZero, EvenOdd }

/// An edge going down from `y0` to `y1`; `x` at `y0`, `step` per row, and which way it went.
struct Edge { y0: f64, y1: f64, x: f64, step: f64, way: f32 }

/// The edges of a shape (`open`: some were left out as they are right of what is looked at), and what one row of it needs. Kept and used again from shape to shape.
#[derive(Default)]
pub struct Shape { edges: Vec<Edge>, open: bool, going: Vec<u32>, sums: Vec<f32>, row: Vec<u8> }

/// How far from its curve a line may be, in pixels.
const CLOSE: f64 = 0.04;
/// Shapes with more edges than this are cut off: nothing drawn on purpose has so many.
const EDGES_MAX: usize = 1 << 20;

/// The most lines a curve becomes.
const LINES_MAX: f64 = 500.0;

/// A curve as lines, none further from it than `CLOSE`; one that is not to be seen as one.
fn bend(a: Point, p: Point, q: Point, b: Point, within: Area, line: &mut impl FnMut(Point, Point)) {
    let (l, t, r, d) = (within.x0 as f64, within.y0 as f64, within.x1 as f64, within.y1 as f64);
    let all = |f: &dyn Fn(Point) -> bool| f(a) && f(p) && f(q) && f(b);
    // (Left of what is looked at only the rows it goes past count, and those it goes back over cancel out.)
    if all(&|p| p.y <= t) || all(&|p| p.y >= d) || all(&|p| p.x >= r) || all(&|p| p.x <= l) { return line(a, b); }
    // Wang's bound for equal steps.
    let off = |a: Point, b: Point, c: Point| (a.to_vec2() - b.to_vec2() * 2.0 + c.to_vec2()).hypot();
    let n = ceil(libm::sqrt(0.75 * off(a, p, q).max(off(p, q, b)) / CLOSE));
    let n = if n > 1.0 { n.min(LINES_MAX) } else { 1.0 };
    let mut last = a;
    for i in 1..n as u32 {
        let k = i as f64 / n;
        let m = 1.0 - k;
        let to = (a.to_vec2() * (m * m * m) + p.to_vec2() * (3.0 * m * m * k) + q.to_vec2() * (3.0 * m * k * k) + b.to_vec2() * (k * k * k)).to_point();
        line(last, to);
        last = to;
    }
    line(last, b);
}

impl Shape {
    /// Takes in a path, moved by `t`, as far as it lies in `within`.
    pub fn set(&mut self, path: impl Iterator<Item = PathEl>, t: Affine, within: Area) {
        self.edges.clear();
        self.open = false;
        if within.is_empty() || !t.is_finite() { return; }
        let (edges, open) = (&mut self.edges, &mut self.open);
        let (top, bottom, right) = (within.y0 as f64, within.y1 as f64, within.x1 as f64);
        let mut line = |a: Point, b: Point| {
            if a.y == b.y || !(a.is_finite() && b.is_finite()) || edges.len() >= EDGES_MAX { return; }
            let (a, b, way) = if a.y < b.y { (a, b, 1.0) } else { (b, a, -1.0) };
            if b.y <= top || a.y >= bottom { return; }
            if a.x >= right && b.x >= right { *open = true; return; }
            let step = (b.x - a.x) / (b.y - a.y);
            let y0 = a.y.max(top);
            edges.push(Edge { y0, y1: b.y.min(bottom), x: a.x + (y0 - a.y) * step, step, way });
        };
        let (mut first, mut last) = (Point::ZERO, Point::ZERO);
        for e in path {
            match t * e {
                PathEl::MoveTo(p) => { line(last, first); (first, last) = (p, p); }
                PathEl::LineTo(p) => { line(last, p); last = p; }
                PathEl::ClosePath => { line(last, first); last = first; }
                PathEl::QuadTo(p, q) => { bend(last, last + (p - last) * (2.0 / 3.0), q + (p - q) * (2.0 / 3.0), q, within, &mut line); last = q; }
                PathEl::CurveTo(p, q, r) => { bend(last, p, q, r, within, &mut line); last = r; }
            }
        }
        line(last, first);
        self.edges.sort_unstable_by(|a, b| a.y0.total_cmp(&b.y0));
    }

    /// The pixels of `within` that the shape can touch.
    pub fn area(&self, within: Area) -> Area {
        let (mut l, mut r, mut top, mut bottom) = (f64::MAX, f64::MIN, f64::MAX, f64::MIN);
        for e in &self.edges {
            let end = e.x + (e.y1 - e.y0) * e.step;
            (l, r) = (l.min(e.x).min(end), r.max(e.x).max(end));
            (top, bottom) = (top.min(e.y0), bottom.max(e.y1));
        }
        if self.edges.is_empty() { return Area::default(); }
        // (Edges beyond the right side are not here: what they shut in reaches as far as it can.)
        if self.open { r = f64::MAX; }
        Area::new(whole(floor(l)), whole(floor(top)), whole(ceil(r)), whole(ceil(bottom))).both(within)
    }

    /// Gives every row of `within` that the shape touches to `out`: its y, its first x, and the coverage from there on.
    pub fn rows(&mut self, rule: Rule, within: Area, mut out: impl FnMut(i32, i32, &[u8])) {
        let Some(first) = self.edges.first() else { return };
        let wide = within.width();
        let (left, right) = (within.x0 as f64, wide as f64);
        self.sums.clear();
        self.sums.resize(wide + 2, 0.0);
        self.row.resize(wide, 0);
        self.going.clear();
        let (mut next, mut y) = (0, whole(floor(first.y0)).max(within.y0));
        while y < within.y1 {
            if self.going.is_empty() {
                // Nothing goes through here: on to where the next edge begins.
                let Some(e) = self.edges.get(next) else { break };
                y = y.max(whole(floor(e.y0)));
                if y >= within.y1 { break; }
            }
            let (top, bottom) = (y as f64, (y + 1) as f64);
            while self.edges.get(next).is_some_and(|e| e.y0 < bottom) { self.going.push(next as u32); next += 1; }
            let (mut lo, mut hi) = (wide, 0);
            let (edges, sums) = (&self.edges, &mut self.sums[..]);
            self.going.retain(|&i| {
                let e = &edges[i as usize];
                let (ya, yb) = (e.y0.max(top), e.y1.min(bottom));
                if yb > ya {
                    let (xa, xb) = (e.x + (ya - e.y0) * e.step - left, e.x + (yb - e.y0) * e.step - left);
                    cut(sums, right, xa, xb, (yb - ya) as f32 * e.way, &mut lo, &mut hi);
                }
                e.y1 > bottom
            });
            if lo < wide {
                // What is right of the last edge has the same winding all the way: 0 for a shape that is all here, and
                // something else only where edges lie beyond the right side.
                let hi = hi.min(wide);
                let mut sum = 0.0f32;
                for (v, c) in self.sums[lo..hi].iter_mut().zip(&mut self.row[lo..hi]) { sum += core::mem::take(v); *c = cover(rule, sum); }
                let rest = cover(rule, sum);
                let mut end = hi;
                if rest > 0 { self.row[hi..wide].fill(rest); end = wide; }
                self.sums[hi..].fill(0.0);
                out(y, within.x0 + lo as i32, &self.row[lo..end]);
            }
            y += 1;
        }
        // (An edge that was given up on the way leaves nothing behind.)
        self.sums.fill(0.0);
    }
}

fn cover(rule: Rule, sum: f32) -> u8 {
    let a = match rule {
        Rule::NonZero => sum.abs().min(1.0),
        Rule::EvenOdd => { let s = sum.abs(); let r = s - 2.0 * libm::floorf(s * 0.5); if r > 1.0 { 2.0 - r } else { r } }
    };
    (a * 255.0 + 0.5) as u8
}

/// Adds what an edge cuts off in its row: from `xa` at the top to `xb` at the bottom, `tall` of the row high (signed).
/// `lo` and `hi`: the places written so far. What lies left of the row counts from its first pixel; right of it nothing.
fn cut(sums: &mut [f32], right: f64, xa: f64, xb: f64, tall: f32, lo: &mut usize, hi: &mut usize) {
    let (l, r) = if xa < xb { (xa, xb) } else { (xb, xa) };
    if l >= right { return; }
    let mut add = |i: usize, v: f32| { sums[i] += v; *lo = (*lo).min(i); *hi = (*hi).max(i + 1); };
    if r <= 0.0 { add(0, tall); return; }
    // The parts beyond the sides, in the measure they have of the whole.
    let (mut l, mut r, mut tall) = (l, r, tall);
    let whole = r - l;
    let all = tall;
    if l < 0.0 { let part = all * ((-l) / whole) as f32; add(0, part); tall -= part; l = 0.0; }
    if r > right { tall -= all * ((r - right) / whole) as f32; r = right; }
    let (l, r) = (l as f32, r as f32);
    let i = l as usize;
    let j = r as usize;
    if i == j {
        let mid = (l + r) * 0.5 - i as f32;
        add(i, tall * (1.0 - mid));
        add(i + 1, tall * mid);
        return;
    }
    // Over several pixels: `per` of the height in each full one.
    let per = tall / (r - l);
    let head = (i + 1) as f32 - l;
    let a = per * head * head * 0.5;
    add(i, a);
    let tail = r - j as f32;
    let last = per * tail * tail * 0.5;
    if j == i + 1 {
        let b = tall - a - last;
        // In pixel j: what came in before it, and the triangle to `r`.
        add(j, b);
        add(j + 1, last);
        return;
    }
    let before = per * head;
    add(i + 1, before + per * 0.5 - a);
    for k in i + 2..j { add(k, per); }
    let there = before + per * (j - i - 1) as f32;
    let was = there - per * 0.5;
    let now = tall - last;
    add(j, now - was);
    add(j + 1, last);
}

#[cfg(test)]
mod tests {
    use super::*;
    use kurbo::{BezPath, Circle, Rect, Shape as _};

    fn drawn(p: &BezPath, rule: Rule, a: Area) -> Vec<u8> {
        let mut s = Shape::default();
        let mut v = alloc::vec![0u8; a.pixels()];
        s.set(p.iter(), Affine::IDENTITY, a);
        s.rows(rule, a, |y, x, c| { let at = (y - a.y0) as usize * a.width() + (x - a.x0) as usize; v[at..at + c.len()].copy_from_slice(c); });
        v
    }
    fn sum(v: &[u8]) -> f64 { v.iter().map(|&c| c as f64 / 255.0).sum() }

    #[test] fn a_rectangle_covers_its_area_exactly() {
        let a = Area::new(0, 0, 10, 8);
        let v = drawn(&Rect::new(1.25, 2.5, 6.5, 5.0).to_path(0.1), Rule::NonZero, a);
        assert_eq!(v[2 * 10 + 1], (0.75f32 * 0.5 * 255.0 + 0.5) as u8);
        assert_eq!((v[3 * 10 + 1], v[3 * 10 + 3], v[3 * 10 + 6], v[3 * 10 + 7]), (191, 255, 128, 0));
        assert!((sum(&v) - 5.25 * 2.5).abs() < 0.05);
    }

    #[test] fn what_lies_outside_is_cut_off_right() {
        // The same circle seen through windows: each shows the part of it that the whole picture has there.
        let c = Circle::new((20.3, 19.6), 17.2).to_path(0.01);
        let all = Area::new(0, 0, 40, 40);
        let v = drawn(&c, Rule::NonZero, all);
        assert!((sum(&v) - core::f64::consts::PI * 17.2 * 17.2).abs() < 3.0, "{}", sum(&v));
        for w in [Area::new(10, 10, 30, 30), Area::new(0, 0, 9, 40), Area::new(22, 3, 40, 21), Area::new(18, 30, 19, 40)] {
            let part = drawn(&c, Rule::NonZero, w);
            for y in w.y0..w.y1 { for x in w.x0..w.x1 {
                let (p, q) = (part[(y - w.y0) as usize * w.width() + (x - w.x0) as usize], v[(y * 40 + x) as usize]);
                assert!(p.abs_diff(q) <= 1, "{w:?} at {x},{y}: {p} and {q}");
            } }
        }
    }

    #[test] fn flat_edges_over_many_pixels_add_up() {
        // A long flat triangle: its area, and a coverage that only grows along it.
        let mut p = BezPath::new();
        p.move_to((-30.0, 0.2)); p.line_to((50.0, 3.7)); p.line_to((-30.0, 3.7)); p.close_path();
        let a = Area::new(0, 0, 50, 5);
        let v = drawn(&p, Rule::NonZero, a);
        let (at0, slope) = (0.2 + 30.0 * 3.5 / 80.0, 3.5 / 80.0);
        let area: f64 = (0..50).map(|x| 3.7 - (at0 + (x as f64 + 0.5) * slope)).sum();
        assert!((sum(&v) - area).abs() < 0.15, "{} and {area}", sum(&v));
        for y in 0..5 { for x in 1..50 { assert!(v[y * 50 + x] <= v[y * 50 + x - 1].saturating_add(1), "{x},{y}"); } }
    }

    #[test] fn holes_follow_the_rule() {
        let mut p = Rect::new(1.0, 1.0, 9.0, 9.0).to_path(0.1);
        p.extend(Rect::new(3.0, 3.0, 7.0, 7.0).to_path(0.1));
        let a = Area::new(0, 0, 10, 10);
        assert_eq!(drawn(&p, Rule::NonZero, a)[5 * 10 + 5], 255);
        assert_eq!(drawn(&p, Rule::EvenOdd, a)[5 * 10 + 5], 0);
        assert_eq!(drawn(&p, Rule::EvenOdd, a)[2 * 10 + 2], 255);
    }

    #[test] fn a_curve_of_any_size_is_so_many_lines() {
        let a = Area::new(0, 0, 100, 100);
        let mut s = Shape::default();
        for v in [1e3, 1e9, 1e30, 1e200] {
            let mut p = BezPath::new();
            p.move_to((-v, -v)); p.curve_to((v, -v), (-v, v), (v, v)); p.close_path();
            s.set(p.iter(), Affine::IDENTITY, a);
            assert!(s.edges.len() <= LINES_MAX as usize + 1, "{v}: {}", s.edges.len());
        }
        // One that is close by is as close to its lines as they should be.
        let mut p = BezPath::new();
        p.move_to((5.0, 90.0)); p.curve_to((20.0, -40.0), (70.0, 180.0), (95.0, 10.0)); p.line_to((95.0, 90.0)); p.close_path();
        s.set(p.iter(), Affine::IDENTITY, a);
        assert!((10..200).contains(&s.edges.len()), "{}", s.edges.len());
        assert!((sum(&drawn(&p, Rule::NonZero, a)) - p.area().abs()).abs() < 2.0);
    }

    #[test] fn odd_numbers_do_no_harm() {
        let a = Area::new(0, 0, 10, 10);
        for v in [f64::NAN, f64::INFINITY, 1e300, -1e300, 1e-300] {
            let mut p = BezPath::new();
            p.move_to((v, 1.0)); p.line_to((5.0, v)); p.quad_to((v, v), (1.0, 2.0)); p.close_path();
            drawn(&p, Rule::NonZero, a);
        }
    }
}
