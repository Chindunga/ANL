//! Which part of a Mandelbrot or Julia set is shown, and in what order it is computed: first in large squares, so that there is
//! something to see at once, then every pixel, some rows at a time.
#![no_std]
extern crate alloc;
use alloc::vec::Vec;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Set { Mandelbrot, Julia(f64, f64) }
/// The point in the middle, and how much of the plane fits into the shorter side of the picture.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View { pub set: Set, pub x: f64, pub y: f64, pub span: f64 }

/// All of a set, with some space around it.
const SPAN: f64 = 2.8;
/// The shader counts in 32-bit numbers. Two pixels that are closer than this would be the same to it.
const UNIT_MIN: f64 = 4.0e-7;
/// A Julia set that is worth looking at, for when no other is asked for.
const USUAL: Set = Set::Julia(-0.8, 0.156);

impl View {
    pub fn whole(set: Set) -> View { View { set, x: if set == Set::Mandelbrot { -0.65 } else { 0.0 }, y: 0.0, span: SPAN } }
    /// The Julia set of the point in the middle, or the usual one if nothing has been sought out yet.
    pub fn julia(&self) -> View { View::whole(if self.set == Set::Mandelbrot && *self != View::whole(self.set) { Set::Julia(self.x, self.y) } else { USUAL }) }
    fn unit(&self, (w, h): (u32, u32)) -> f64 { self.span / w.min(h).max(1) as f64 }
    /// Whether it can be made larger for a picture of this size.
    pub fn deeper(&self, size: (u32, u32)) -> bool { self.unit(size) > UNIT_MIN }
    /// So many times as large, with the point at pixel (px, py) staying where it is.
    #[must_use]
    pub fn zoomed(&self, by: f64, (px, py): (f64, f64), size: (u32, u32)) -> View {
        let most = SPAN * 2.0;
        let least = (UNIT_MIN * size.0.min(size.1).max(1) as f64).min(most);
        let span = (self.span / by).clamp(least, most);
        let (dx, dy) = (px - size.0 as f64 / 2.0, py - size.1 as f64 / 2.0);
        let n = size.0.min(size.1).max(1) as f64;
        View { x: self.x + dx * (self.span - span) / n, y: self.y + dy * (self.span - span) / n, span, ..*self }.near()
    }
    #[must_use]
    pub fn moved(&self, dx: f64, dy: f64, size: (u32, u32)) -> View { let u = self.unit(size); View { x: self.x + dx * u, y: self.y + dy * u, ..*self }.near() }
    /// Not away from the set.
    fn near(mut self) -> View { (self.x, self.y) = (self.x.clamp(-2.5, 2.5), self.y.clamp(-2.5, 2.5)); self }
    /// How many steps a point is followed: more, the closer one looks.
    pub fn steps(&self) -> u32 { let (mut n, mut s) = (120, SPAN); while s > self.span * 1.5 && n < 1000 { s /= 2.0; n += 45; } n }
}

/// Which part of the picture is computed next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rows { pub first: u32, pub rows: u32, /// One point for so many pixels each way.
    pub square: u32 }

/// The picture as it comes: squares first, then pixels.
pub struct Picture { pub size: (u32, u32), pub px: Vec<u32>, square: u32, next: u32, rows: u32 }
/// How large the squares are at first.
const SQUARE: u32 = 6;
/// How long one piece of work should take. Shorter: more of the time goes into asking. Longer: the picture follows the hand late.
const PIECE_MS: u64 = 60;

impl Picture {
    pub fn new(size: (u32, u32)) -> Picture { let size = (size.0.max(1), size.1.max(1)); Picture { size, px: alloc::vec![0; size.0 as usize * size.1 as usize], square: SQUARE, next: 0, rows: 32 } }
    /// From the beginning, for another view. What is there stays until something new is.
    pub fn again(&mut self) { (self.square, self.next) = (SQUARE, 0); }
    /// Points in a row and rows, with squares of this size.
    fn points(&self, square: u32) -> (u32, u32) { (self.size.0.div_ceil(square), self.size.1.div_ceil(square)) }
    pub fn next(&self) -> Option<Rows> {
        if self.square == 0 { return None; }
        let all = self.points(self.square).1;
        Some(Rows { first: self.next, rows: self.rows.min(all - self.next), square: self.square })
    }
    pub fn done(&self) -> bool { self.square == 0 }
    /// The most points one piece can have.
    pub fn most(&self) -> usize { self.px.len() }

    /// The points of `r` have come, after `ms`. True: this was the last of its round, so there is a whole picture to be seen.
    pub fn put(&mut self, r: Rows, points: &[u32], ms: u64) -> bool {
        let (wide, all) = self.points(r.square);
        if Some(r) != self.next() || points.len() != (wide * r.rows) as usize { return false; }
        let (w, h, s) = (self.size.0 as usize, self.size.1 as usize, r.square as usize);
        for (row, from) in points.chunks_exact(wide as usize).enumerate() {
            let y = (r.first as usize + row) * s;
            for line in self.px[y * w..h.min(y + s) * w].chunks_exact_mut(w) { for (cell, p) in line.chunks_mut(s).zip(from) { cell.fill(*p); } }
        }
        // As many rows as fit into the time; a round with smaller squares has more to do in each.
        let fit = (r.rows as u64 * PIECE_MS / ms.max(1)).clamp(1, 4 * r.rows as u64) as u32;
        self.rows = fit.clamp(8, 4096);
        self.next += r.rows;
        if self.next < all { return false; }
        (self.next, self.square) = (0, if r.square > 1 { 1 } else { 0 });
        self.rows = (self.rows / r.square).clamp(8, 4096);
        true
    }
}

/// Points looked at for a pixel, each way, where that can be afforded.
pub const FINE: u32 = 2;
/// The shader's constants, as `fractals.comp` has them.
pub fn constants(v: &View, size: (u32, u32), r: Rows, fine: u32) -> [u8; 44] {
    let unit = v.unit(size);
    let from = (v.x - unit * size.0 as f64 / 2.0, v.y - unit * size.1 as f64 / 2.0);
    let (julia, c) = match v.set { Set::Mandelbrot => (0, (0.0, 0.0)), Set::Julia(x, y) => (1, (x, y)) };
    let f = |v: f64| (v as f32).to_bits();
    let mut b = [0; 44];
    let words = [f(from.0), f(from.1), f(unit * r.square as f64), size.0.div_ceil(r.square), f(c.0), f(c.1), julia, r.first, r.rows, v.steps(), if r.square > 1 { 1 } else { fine }];
    for (to, w) in b.chunks_exact_mut(4).zip(words) { to.copy_from_slice(&w.to_le_bytes()); }
    b
}
/// Workgroups of 8 by 8 for so many rows.
pub fn groups(size: (u32, u32), r: Rows) -> [u32; 3] { [size.0.div_ceil(r.square).div_ceil(8), r.rows.div_ceil(8), 1] }

#[cfg(test)]
mod tests {
    use super::*;
    const SIZE: (u32, u32) = (300, 200);

    #[test]
    fn the_point_under_the_pointer_stays() {
        let v = View::whole(Set::Mandelbrot);
        let at = |v: &View, p: (f64, f64)| (v.x + (p.0 - 150.0) * v.unit(SIZE), v.y + (p.1 - 100.0) * v.unit(SIZE));
        let (p, mut z) = ((40.0, 150.0), v);
        for _ in 0..5 { z = z.zoomed(1.5, p, SIZE); }
        let (a, b) = (at(&v, p), at(&z, p));
        assert!((a.0 - b.0).abs() < 1e-9 && (a.1 - b.1).abs() < 1e-9 && z.span < v.span / 7.0);
        for _ in 0..5 { z = z.zoomed(1.0 / 1.5, p, SIZE); }
        assert!((z.x - v.x).abs() < 1e-9 && (z.span - v.span).abs() < 1e-9);
        // A hand that drags the picture takes the point with it.
        let m = v.moved(-10.0, 5.0, SIZE);
        let (a, b) = (at(&v, (50.0, 50.0)), at(&m, (60.0, 45.0)));
        assert!((a.0 - b.0).abs() < 1e-9 && (a.1 - b.1).abs() < 1e-9);
    }
    #[test]
    fn it_ends_where_the_numbers_do() {
        let mut v = View::whole(Set::Mandelbrot);
        for _ in 0..100 { v = v.zoomed(2.0, (150.0, 100.0), SIZE); }
        assert!(!v.deeper(SIZE) && v.unit(SIZE) >= UNIT_MIN * 0.999 && v.steps() <= 1000 && v.steps() > View::whole(v.set).steps());
        // Two pixels next to each other are two numbers.
        assert_ne!((v.x + 2.0) as f32, (v.x + 2.0 + v.unit(SIZE)) as f32);
        for _ in 0..100 { v = v.zoomed(0.5, (0.0, 0.0), SIZE).moved(500.0, 0.0, SIZE); }
        assert!(v.span <= SPAN * 2.0 && v.x <= 2.5);
    }
    #[test]
    fn the_julia_set_of_a_place_that_was_sought_out() {
        let v = View::whole(Set::Mandelbrot);
        assert_eq!(v.julia().set, USUAL);
        let v = v.zoomed(4.0, (20.0, 20.0), SIZE);
        assert_eq!(v.julia(), View { set: Set::Julia(v.x, v.y), x: 0.0, y: 0.0, span: SPAN });
    }
    #[test]
    fn the_picture_comes_whole_in_each_round() {
        let mut p = Picture::new((301, 200));
        let (mut rounds, mut pieces) = (0, 0);
        while let Some(r) = p.next() {
            let wide = 301u32.div_ceil(r.square);
            // Each point says which round, row and column it is of.
            let points: Vec<u32> = (0..r.rows).flat_map(|y| (0..wide).map(move |x| r.square << 24 | (r.first + y) << 12 | x)).collect();
            assert!(!p.put(Rows { first: r.first + 1, ..r }, &points, 1) && !p.put(r, &points[1..], 1), "not what was asked for");
            pieces += 1;
            if p.put(r, &points, 90) {
                rounds += 1;
                for y in 0..200 { for x in 0..301 { assert_eq!(p.px[(y * 301 + x) as usize], r.square << 24 | (y / r.square) << 12 | x / r.square); } }
            }
            assert!(pieces < 100);
        }
        assert!(rounds == 2 && p.done() && pieces > 4);
        p.again();
        assert!(!p.done() && p.next().unwrap().first == 0);
    }
    #[test]
    fn what_the_shader_is_told() {
        let v = View { set: Set::Julia(0.25, -0.5), x: 0.0, y: 0.0, span: 2.0 };
        let r = Rows { first: 16, rows: 9, square: 1 };
        let b = constants(&v, SIZE, r, FINE);
        let w = |i: usize| u32::from_le_bytes(b[4 * i..][..4].try_into().unwrap());
        assert_eq!([f32::from_bits(w(0)), f32::from_bits(w(1)), f32::from_bits(w(2))], [-1.5, -1.0, 0.01]);
        assert_eq!((w(3), f32::from_bits(w(4)), f32::from_bits(w(5)), w(6), w(7), w(8), w(10)), (300, 0.25, -0.5, 1, 16, 9, 2));
        assert_eq!(groups(SIZE, r), [38, 2, 1]);
        assert_eq!(groups(SIZE, Rows { first: 0, rows: 34, square: 6 }), [7, 5, 1]);
    }
}
