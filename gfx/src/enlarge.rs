//! A part of a picture, enlarged a whole number of times: what the screen magnifier shows.
//!
//! Smooth, each pixel is mixed from the four nearest to its middle, as `agx` samples a texture with `Filter::Linear`;
//! that is what the tests judge it by. Here it goes row by row with whole numbers, so that the kernel, which has no
//! floating point, can do it for every frame. Not smooth, each pixel is repeated.
use alloc::vec::Vec;

/// How many times larger at most.
pub const MOST: usize = 8;

/// Left, top, right, bottom; the last two are the first that do not belong to it.
pub type Area = (usize, usize, usize, usize);

/// Where the picture is and what of it to show. What is shown is as large as the picture.
#[derive(Clone, Copy, Debug)]
pub struct Part {
    /// The picture's size, and how many pixels it is from one row to the next.
    pub w: usize, pub h: usize, pub stride: usize,
    /// The corner to begin at.
    pub x: usize, pub y: usize,
    /// How many times larger, up to `MOST`.
    pub times: usize,
    pub smooth: bool,
}

impl Part {
    /// All that is shown.
    pub fn all(&self) -> Area { (0, 0, self.w, self.h) }

    /// Where a change in this area of the picture can be seen; `None`: nowhere.
    pub fn seen(&self, (x0, y0, x1, y1): Area) -> Option<Area> {
        // A pixel is mixed into those beside it.
        let by = self.smooth as usize;
        let along = |a: usize, b: usize, from: usize, n: usize| {
            let at = |k: usize| k.saturating_sub(from).saturating_mul(self.times).min(n);
            (at(a.saturating_sub(by)), at(b.saturating_add(by)))
        };
        let ((l, r), (t, b)) = (along(x0, x1, self.x, self.w), along(y0, y1, self.y, self.h));
        (x0 < x1 && y0 < y1 && l < r && t < b).then_some((l, t, r, b))
    }
}

/// `a` and `b` mixed, `f` of 256 parts from `b`.
#[inline(always)]
fn mix(a: u32, b: u32, f: u32) -> u32 {
    if a == b { return a; }
    let g = 256 - f;
    let rb = ((a & 0xFF_00FF) * g + (b & 0xFF_00FF) * f + 0x80_0080) >> 8 & 0xFF_00FF;
    let ag = ((a >> 8 & 0xFF_00FF) * g + (b >> 8 & 0xFF_00FF) * f + 0x80_0080) >> 8 & 0xFF_00FF;
    rb | ag << 8
}

/// Of the places one pixel takes up, number `i` lies between it and the pixel before (true) or after it; and how much of 256
/// the later of the two has there.
fn between(i: usize, times: usize) -> (bool, u32) {
    // From the middle of the pixel to the middle of the place, in halves of a place.
    let (at, middle, whole) = (2 * i + 1, times, 2 * times);
    let part = |n: usize| ((n * 256 + times) / whole) as u32;
    if at < middle { (true, part(at + whole - middle)) } else { (false, part(at - middle)) }
}
/// The two of `n` pixels, for pixel `k`.
#[inline(always)]
fn pair(k: usize, before: bool, n: usize) -> (usize, usize) { if before { (k.saturating_sub(1), k) } else { (k, (k + 1).min(n - 1)) } }

/// Gives each row of `area` of what is shown to `put`, from the top down. False, and nothing given: the part is not in the
/// picture, the area not in what is shown, or there is no memory for three rows.
pub fn rows(src: &[u32], p: Part, (x0, y0, x1, y1): Area, mut put: impl FnMut(usize, &[u32])) -> bool {
    let Part { w, h, stride, x, y, times, smooth } = p;
    if w == 0 || h == 0 || times == 0 || times > MOST || stride < w || src.len() < stride.saturating_mul(h - 1).saturating_add(w)
        || x > w - w.div_ceil(times) || y > h - h.div_ceil(times) || x0 >= x1 || y0 >= y1 || x1 > w || y1 > h { return false; }
    let n = x1 - x0;
    let mut buf: Vec<u32> = Vec::new();
    if buf.try_reserve_exact(3 * n).is_err() { return false; }
    buf.resize(3 * n, 0);
    let (a, rest) = buf.split_at_mut(n);
    let (b, out) = rest.split_at_mut(n);
    let mut ways = [(false, 0); MOST];
    if smooth { for (i, v) in ways[..times].iter_mut().enumerate() { *v = between(i, times); } }
    // One row of the picture, enlarged sideways.
    let wide = |k: usize, out: &mut [u32]| {
        let src = &src[k * stride..k * stride + w];
        let (mut k, mut i) = (x + x0 / times, x0 % times);
        for v in out.iter_mut() {
            let (before, f) = ways[i];
            *v = if f == 0 { src[k] } else { let (l, r) = pair(k, before, w); mix(src[l], src[r], f) };
            i += 1;
            if i == times { (k, i) = (k + 1, 0); }
        }
    };
    let (mut a, mut b, mut have) = (a, b, (usize::MAX, usize::MAX));
    for i in y0..y1 {
        let (before, f) = ways[i % times];
        let (t, u) = pair(y + i / times, before, h);
        // (Often the second row becomes the first.)
        if have.0 != t { if have.1 == t { core::mem::swap(&mut a, &mut b); have.1 = have.0; } else { wide(t, a); } have.0 = t; }
        if f == 0 || t == u { put(i, a); continue; }
        if have.1 != u { wide(u, b); have.1 = u; }
        for ((o, &a), &b) in out.iter_mut().zip(a.iter()).zip(b.iter()) { *o = mix(a, b, f); }
        put(i, out);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agx::{render::{Area as Texels, ColorSpace, Filter, SamplingOptions, TextureBlend}, resources::ImagePool, state::{ImageBarrier, ImageState}, Capabilities, Format, ImageDesc, SoftwareQueue};
    use alloc::vec;

    fn shown(src: &[u32], p: Part) -> Vec<u32> {
        let mut all = Vec::new();
        assert!(rows(src, p, p.all(), |i, row| { assert_eq!((i * p.w, row.len()), (all.len(), p.w)); all.extend_from_slice(row); }));
        assert_eq!(all.len(), p.w * p.h);
        all
    }

    /// The whole picture `times` larger, by the reference.
    fn sampled(src: &[u32], (w, h): (usize, usize), times: usize, filter: Filter) -> Vec<u32> {
        let mut pool = ImagePool::new(Capabilities::software(1 << 20), 1 << 20);
        let mut image = |w: usize, h: usize| pool.create(ImageDesc { width: w as u32, height: h as u32, format: Format::Bgra8 }).unwrap();
        let (from, to) = (image(w, h), image(w * times, h * times));
        let mut turn = |i, states: &[(ImageState, ImageState)]| for &(before, after) in states { pool.barrier(i, ImageBarrier { before, after }).unwrap(); };
        turn(from, &[(ImageState::Undefined, ImageState::TransferDst)]);
        turn(to, &[(ImageState::Undefined, ImageState::ColorAttachment)]);
        let bytes: Vec<u8> = src.iter().flat_map(|p| (p | 0xFF00_0000).to_le_bytes()).collect();
        pool.upload(from, 0, &bytes).unwrap();
        pool.barrier(from, ImageBarrier { before: ImageState::TransferDst, after: ImageState::ShaderRead }).unwrap();
        let area = |w: usize, h: usize| Texels::new(0, 0, w as _, h as _).unwrap();
        SoftwareQueue::default().sample_image_with_options(&mut pool, from, to, area(w, h), area(w * times, h * times), SamplingOptions { blend: TextureBlend::Replace, filter, color_space: ColorSpace::Encoded }).unwrap();
        pool.barrier(to, ImageBarrier { before: ImageState::ColorAttachment, after: ImageState::TransferSrc }).unwrap();
        pool.bytes(to).unwrap().chunks_exact(4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], 0])).collect()
    }

    #[test]
    fn it_shows_what_the_reference_samples() {
        let (w, h) = (23usize, 17usize);
        let mut n = 7u32;
        let src: Vec<u32> = (0..w * h).map(|_| { n = n.wrapping_mul(1_103_515_245).wrapping_add(12_345); if n & 0x70_0000 == 0 { 0xFF_FFFF } else { n >> 8 } }).collect();
        for times in [1, 2, 3, 4, 8] {
            for smooth in [false, true] {
                let want = sampled(&src, (w, h), times, if smooth { Filter::Linear } else { Filter::Nearest });
                let most = (w - w.div_ceil(times), h - h.div_ceil(times));
                for (x, y) in [(0, 0), most, (most.0 / 2, most.1 / 3), (most.0, 0)] {
                    let got = shown(&src, Part { w, h, stride: w, x, y, times, smooth });
                    for (i, &p) in got.iter().enumerate() {
                        let q = want[(y * times + i / w) * w * times + x * times + i % w];
                        // (Rounded twice, not once.)
                        let off = (0..3).map(|c| ((p >> (8 * c)) as u8).abs_diff((q >> (8 * c)) as u8)).max().unwrap();
                        assert!(off <= if smooth { 1 } else { 0 }, "{times} times, smooth {smooth}, from {x},{y}, at {i}: {p:06x} {q:06x}");
                    }
                }
            }
        }
    }

    #[test]
    fn rows_may_be_longer_than_what_shows() {
        // Another screen's pixels follow in each row: they do not show, not in the mixed edge either.
        let (w, h, stride) = (4, 4, 6);
        let mut src = vec![0x20_4060u32; stride * h];
        for r in src.chunks_mut(stride) { r[w..].fill(0xFF_FFFF); }
        for smooth in [false, true] {
            assert!(shown(&src, Part { w, h, stride, x: 2, y: 2, times: 2, smooth }).iter().all(|&p| p == 0x20_4060));
        }
    }

    #[test]
    fn what_is_not_in_the_picture_is_refused() {
        let src = vec![0u32; 12];
        let good = Part { w: 4, h: 3, stride: 4, x: 2, y: 1, times: 2, smooth: true };
        assert!(rows(&src, good, good.all(), |_, _| ()));
        for bad in [Part { x: 3, ..good }, Part { y: 2, ..good }, Part { times: 0, ..good }, Part { times: 9, ..good }, Part { stride: 3, ..good }, Part { stride: 5, ..good }, Part { w: 0, ..good }, Part { h: 0, ..good }, Part { h: 4, ..good }] {
            assert!(!rows(&src, bad, bad.all(), |_, _| panic!("{bad:?}")), "{bad:?}");
        }
        for bad in [(0, 0, 5, 3), (0, 0, 4, 4), (2, 0, 2, 3), (0, 2, 4, 1)] { assert!(!rows(&src, good, bad, |_, _| panic!("{bad:?}")), "{bad:?}"); }
    }

    #[test]
    fn a_change_is_seen_where_it_says_and_nowhere_else() {
        let (w, h) = (19usize, 13usize);
        let mut n = 11u64;
        let mut any = |most: usize| { n = n.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407); (n >> 33) as usize % most };
        let (mut shown_some, mut shown_none) = (0, 0);
        for round in 0..2000 {
            let (times, smooth) = (1 + any(4), any(2) == 1);
            let p = Part { w, h, stride: w, x: any(w - w.div_ceil(times) + 1), y: any(h - h.div_ceil(times) + 1), times, smooth };
            let mut src: Vec<u32> = (0..w * h).map(|_| any(1 << 24) as u32).collect();
            let mut screen = shown(&src, p);
            let (x0, y0) = (any(w), any(h));
            let at = (x0, y0, x0 + 1 + any(w - x0), y0 + 1 + any(h - y0));
            for y in at.1..at.3 { for x in at.0..at.2 { src[y * w + x] = any(1 << 24) as u32; } }
            match p.seen(at) {
                Some(a) => {
                    shown_some += 1;
                    assert!(rows(&src, p, a, |y, row| { assert_eq!(row.len(), a.2 - a.0); screen[y * w + a.0..y * w + a.2].copy_from_slice(row); }));
                }
                None => shown_none += 1,
            }
            assert!(screen == shown(&src, p), "round {round}: {p:?} {at:?}");
        }
        assert!(shown_some > 500 && shown_none > 100, "{shown_some} {shown_none}");
    }
}
