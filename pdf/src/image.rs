//! Pictures in a document, brought to the size they have on the page: averaged when they get smaller, smoothed when they get
//! a little larger, and left as they are (squares) when they get a lot larger.
use crate::raster::{whole, Area};
use alloc::vec;
use alloc::vec::Vec;
use kurbo::{Affine, Point};
use libm::{ceil, floor};

/// Pixels in rows, `n` bytes each.
pub struct Raw<'a> { pub px: &'a [u8], pub w: usize, pub h: usize, pub n: usize }

/// How a picture is looked at where it is enlarged, and what is beyond its sides.
#[derive(Clone, Copy)]
pub struct Look { pub smooth: bool, pub open: bool }

/// From this enlargement on, the squares are left to be seen.
const SQUARES: f64 = 4.0;

/// What of the source makes up one pixel: from `first` on, so much of each.
struct Mix { first: u32, at: u32, n: u32 }
struct Line { mixes: Vec<Mix>, weights: Vec<f32> }

/// How `to` pixels from `from` on see a line of `size` pixels, where pixel p begins at `p * step + off` of the source.
fn line(from: i32, to: i32, step: f64, off: f64, size: usize, look: Look) -> Line {
    let (mut mixes, mut weights) = (Vec::with_capacity((to - from).max(0) as usize), Vec::new());
    let (end, wide) = (size as f64, step.abs());
    let smooth = wide < 1.0 && (look.smooth || wide * SQUARES > 1.0);
    for p in from..to {
        let (a, b) = (p as f64 * step + off, (p + 1) as f64 * step + off);
        let (a, b) = if a < b { (a, b) } else { (b, a) };
        let at = weights.len() as u32;
        let first;
        if smooth {
            let c = (a + b) * 0.5 - 0.5;
            let i = floor(c);
            let part = (c - i) as f32;
            let (i, last) = (whole(i), size as i32 - 1);
            first = i.clamp(0, last);
            // (Beyond an open side there is nothing: a pixel half outside sees half of it.)
            let here = if look.open { (((b.min(end) - a.max(0.0)) / (b - a)).max(0.0)) as f32 } else { 1.0 };
            if i < 0 || i >= last { weights.push(here); } else { weights.push((1.0 - part) * here); weights.push(part * here); }
        } else {
            // The part of the line under this pixel. Beyond its ends the last pixel goes on, or there is nothing.
            let (l, r) = (a.clamp(0.0, end), b.clamp(0.0, end));
            if r - l < 1e-9 {
                if look.open { mixes.push(Mix { first: 0, at, n: 0 }); continue; }
                first = whole(floor(l)).clamp(0, size as i32 - 1);
                weights.push(1.0);
            } else {
                let i0 = whole(floor(l)).clamp(0, size as i32 - 1);
                let i1 = whole(ceil(r)).clamp(i0 + 1, size as i32);
                let all = if look.open { b - a } else { r - l };
                first = i0;
                for i in i0..i1 { weights.push(((r.min((i + 1) as f64) - l.max(i as f64)).max(0.0) / all) as f32); }
            }
        }
        mixes.push(Mix { first: first as u32, at, n: weights.len() as u32 - at });
    }
    Line { mixes, weights }
}

/// The pixels of `out` as they see the picture, where `x` and `y` say (scale, start) where in it a pixel of the page begins.
/// `n` bytes for each pixel, in rows.
pub fn straight(src: &Raw, x: (f64, f64), y: (f64, f64), out: Area, look: Look) -> Vec<u8> {
    let (n, wide) = (src.n, out.width());
    let mut res = vec![0u8; out.pixels() * n];
    if src.w == 0 || src.h == 0 || src.px.len() < src.w * src.h * n || res.is_empty() { return res; }
    let (cols, rows) = (line(out.x0, out.x1, x.0, x.1, src.w, look), line(out.y0, out.y1, y.0, y.1, src.h, look));
    let row = |i: usize, to: &mut [f32]| {
        let from = &src.px[i * src.w * n..(i + 1) * src.w * n];
        for (m, t) in cols.mixes.iter().zip(to.chunks_exact_mut(n)) {
            let w = &cols.weights[m.at as usize..(m.at + m.n) as usize];
            let from = &from[m.first as usize * n..];
            match n {
                3 => { let mut s = [0.0f32; 3]; for (p, w) in from.chunks_exact(3).zip(w) { for c in 0..3 { s[c] += p[c] as f32 * w; } } t.copy_from_slice(&s); }
                _ => t[0] = from.iter().zip(w).map(|(p, w)| *p as f32 * w).sum(),
            }
        }
    };
    // The last two rows are kept: enlarged, one row of the source is seen by several.
    let mut kept = [(usize::MAX, vec![0.0f32; wide * n]), (usize::MAX, vec![0.0f32; wide * n])];
    let mut turn = 0;
    let mut sum = vec![0.0f32; wide * n];
    for (m, to) in rows.mixes.iter().zip(res.chunks_exact_mut(wide * n)) {
        sum.fill(0.0);
        for (k, &w) in rows.weights[m.at as usize..(m.at + m.n) as usize].iter().enumerate() {
            let i = m.first as usize + k;
            let at = match kept.iter().position(|r| r.0 == i) {
                Some(at) => at,
                None => { turn ^= 1; row(i, &mut kept[turn].1); kept[turn].0 = i; turn }
            };
            for (s, v) in sum.iter_mut().zip(&kept[at].1) { *s += v * w; }
        }
        for (t, s) in to.iter_mut().zip(&sum) { *t = (s + 0.5) as u8; }
    }
    res
}

/// The same for a picture that is turned or slanted: `back` leads from the page into it. It is first made as small as it will
/// be seen; `size` gives the picture and its measures.
pub fn turned(src: &Raw, back: Affine, out: Area, look: Look) -> Vec<u8> {
    let [a, b, c, d, _, _] = back.as_coeffs();
    let (sx, sy) = (libm::hypot(a, c).max(1e-6), libm::hypot(b, d).max(1e-6));
    let (w, h) = (small(src.w, sx), small(src.h, sy));
    let kept;
    let (src, back) = if w < src.w || h < src.h {
        let (kx, ky) = (src.w as f64 / w as f64, src.h as f64 / h as f64);
        kept = straight(src, (kx, 0.0), (ky, 0.0), Area::new(0, 0, w as i32, h as i32), Look { smooth: false, open: false });
        (Raw { px: &kept, w, h, n: src.n }, Affine::scale_non_uniform(1.0 / kx, 1.0 / ky) * back)
    } else { (Raw { px: src.px, w: src.w, h: src.h, n: src.n }, back) };
    let n = src.n;
    let mut res = vec![0u8; out.pixels() * n];
    if src.w == 0 || src.h == 0 || src.px.len() < src.w * src.h * n || res.is_empty() { return res; }
    let smooth = look.smooth || sx.max(sy) * SQUARES > 1.0;
    let (lx, ly) = (src.w as f64 - 1.0, src.h as f64 - 1.0);
    for (y, to) in (out.y0..out.y1).zip(res.chunks_exact_mut(out.width() * n)) {
        for (x, t) in (out.x0..out.x1).zip(to.chunks_exact_mut(n)) {
            let p = back * Point::new(x as f64 + 0.5, y as f64 + 0.5);
            let (u, v) = (p.x - 0.5, p.y - 0.5);
            if look.open && (u < -0.5 || v < -0.5 || u > lx + 0.5 || v > ly + 0.5) { continue; }
            let (u, v) = (u.clamp(0.0, lx), v.clamp(0.0, ly));
            if smooth {
                let (i, j) = (u as usize, v as usize);
                let (fu, fv) = ((u - i as f64) as f32, (v - j as f64) as f32);
                let (i1, j1) = ((i + 1).min(src.w - 1), (j + 1).min(src.h - 1));
                for c in 0..n {
                    let g = |i: usize, j: usize| src.px[(j * src.w + i) * n + c] as f32;
                    let top = g(i, j) * (1.0 - fu) + g(i1, j) * fu;
                    let low = g(i, j1) * (1.0 - fu) + g(i1, j1) * fu;
                    t[c] = (top * (1.0 - fv) + low * fv + 0.5) as u8;
                }
            } else {
                let at = (((v + 0.5) as usize).min(src.h - 1) * src.w + ((u + 0.5) as usize).min(src.w - 1)) * n;
                t.copy_from_slice(&src.px[at..at + n]);
            }
        }
    }
    res
}
/// How many pixels are enough for a line of `n` of which `step` go into one of the page.
fn small(n: usize, step: f64) -> usize { if step > 1.0 { (ceil(n as f64 / step) as usize).clamp(1, n.max(1)) } else { n } }

/// The picture with rows and columns changed over.
pub fn swapped(src: &Raw) -> Vec<u8> {
    let mut v = Vec::with_capacity(src.px.len());
    if src.px.len() < src.w * src.h * src.n { return v; }
    for x in 0..src.w { for y in 0..src.h { let at = (y * src.w + x) * src.n; v.extend_from_slice(&src.px[at..at + src.n]); } }
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    const SHUT: Look = Look { smooth: false, open: false };

    #[test] fn smaller_is_the_average() {
        let px = [0, 100, 200, 40, 10, 20, 30, 40];
        let src = Raw { px: &px, w: 4, h: 2, n: 1 };
        assert_eq!(straight(&src, (2.0, 0.0), (2.0, 0.0), Area::new(0, 0, 2, 1), SHUT), [33, 78]);
        // Mirrored, and only its second pixel.
        assert_eq!(straight(&src, (-2.0, 4.0), (2.0, 0.0), Area::new(1, 0, 2, 1), SHUT), [33]);
    }

    #[test] fn larger_keeps_squares_or_is_smooth() {
        let px = [0, 80];
        let src = Raw { px: &px, w: 2, h: 1, n: 1 };
        assert_eq!(straight(&src, (0.125, 0.0), (1.0, 0.0), Area::new(0, 0, 16, 1), SHUT), [0, 0, 0, 0, 0, 0, 0, 0, 80, 80, 80, 80, 80, 80, 80, 80]);
        let v = straight(&src, (0.125, 0.0), (1.0, 0.0), Area::new(0, 0, 16, 1), Look { smooth: true, open: false });
        assert!(v.windows(2).all(|w| w[0] <= w[1]) && v[0] == 0 && v[15] == 80 && (30..50).contains(&v[7]), "{v:?}");
    }

    #[test] fn open_sides_fade() {
        // One black pixel over two and a half of the page.
        let src = Raw { px: &[255], w: 1, h: 1, n: 1 };
        let v = straight(&src, (0.4, 0.0), (1.0, 0.0), Area::new(-1, 0, 4, 1), Look { smooth: false, open: true });
        assert_eq!(v[0], 0);
        assert!(v[1..3].iter().all(|&a| a == 255) && v[3] == 128 && v[4] == 0, "{v:?}");
    }

    #[test] fn turned_by_a_right_angle_is_the_same_picture() {
        let px: Vec<u8> = (0..12).map(|v| v * 20).collect();
        let src = Raw { px: &px, w: 4, h: 3, n: 1 };
        // Page x runs along the rows of the picture's y: back(x, y) = (y, x).
        let v = turned(&src, Affine::new([0.0, 1.0, 1.0, 0.0, 0.0, 0.0]), Area::new(0, 0, 3, 4), SHUT);
        assert_eq!(v, swapped(&src));
    }
}
