//! Rows of pixels (0x00RRGGBB), four at a time: what a frame of the desktop spends its time with. Each function does exactly what
//! its loop over single pixels would do ([`blend_u8`](crate::canvas::blend_u8), a mean over a window), which the tests compare.
//!
//! Where programs have SSE2 (`desktopd` has it) the four are one register; elsewhere (the kernel, which must not touch those
//! registers) the same steps are done one by one. The build of the desktop is for size, so the compiler makes no such registers
//! out of plain loops.

use alloc::vec;
use lanes::{Eight, Four};

#[cfg(target_feature = "sse2")]
use sse2 as lanes;
#[cfg(not(target_feature = "sse2"))]
use one_by_one as lanes;

/// Four pixels in a register, and eight of their bytes as numbers of 16 bits. Nothing here takes a pointer, or leaves this module.
#[cfg(target_feature = "sse2")]
mod sse2 {
    use core::arch::x86_64::*;
    /// What the processor does with registers alone.
    macro_rules! op {
        ($e:expr) => {
            // SAFETY: this module is there only in programs for processors that have SSE2, and none of these reads or writes memory.
            unsafe { $e }
        };
    }
    #[derive(Clone, Copy)]
    pub struct Four(__m128i);
    #[derive(Clone, Copy)]
    pub struct Eight(__m128i);
    impl Four {
        #[inline(always)]
        pub fn of(p: &[u32; 4]) -> Four {
            // SAFETY: `p` is 16 bytes that may be read, and this load asks for no alignment.
            Four(unsafe { _mm_loadu_si128(p.as_ptr().cast()) })
        }
        #[inline(always)]
        pub fn put(self, p: &mut [u32; 4]) {
            // SAFETY: `p` is 16 bytes that may be written, and this store asks for no alignment.
            unsafe { _mm_storeu_si128(p.as_mut_ptr().cast(), self.0) }
        }
        /// Bytes red, green, blue and alpha of each.
        #[inline(always)]
        pub fn bytes(p: &[[u8; 4]; 4]) -> Four {
            // SAFETY: `p` is 16 bytes that may be read, and this load asks for no alignment.
            Four(unsafe { _mm_loadu_si128(p.as_ptr().cast()) })
        }
        /// Without the upper byte of each.
        #[inline(always)]
        pub fn rgb(self) -> Four { Four(op!(_mm_and_si128(self.0, _mm_set1_epi32(0x00FF_FFFF)))) }
        /// `self`, and where `a` and `b` differ.
        #[inline(always)]
        pub fn or_differ(self, a: Four, b: Four) -> Four { Four(op!(_mm_or_si128(self.0, _mm_xor_si128(a.0, b.0)))) }
        #[inline(always)]
        pub fn is_none(self) -> bool { op!(_mm_movemask_epi8(_mm_cmpeq_epi8(self.0, _mm_setzero_si128()))) == 0xFFFF }
        /// Each byte of `a` four times.
        #[inline(always)]
        pub fn each(a: u32) -> Four {
            let a = op!(_mm_cvtsi32_si128(a as i32));
            let a = op!(_mm_unpacklo_epi8(a, a));
            Four(op!(_mm_unpacklo_epi16(a, a)))
        }
        #[inline(always)]
        pub fn wide(self) -> [Eight; 2] {
            let z = op!(_mm_setzero_si128());
            [Eight(op!(_mm_unpacklo_epi8(self.0, z))), Eight(op!(_mm_unpackhi_epi8(self.0, z)))]
        }
        /// Numbers above 255 are not for this.
        #[inline(always)]
        pub fn narrow([a, b]: [Eight; 2]) -> Four { Four(op!(_mm_packus_epi16(a.0, b.0))) }
    }
    impl Eight {
        #[inline(always)]
        pub fn all(v: u16) -> Eight { Eight(op!(_mm_set1_epi16(v as i16))) }
        #[inline(always)]
        pub fn add(self, o: Eight) -> Eight { Eight(op!(_mm_add_epi16(self.0, o.0))) }
        #[inline(always)]
        pub fn sub(self, o: Eight) -> Eight { Eight(op!(_mm_sub_epi16(self.0, o.0))) }
        #[inline(always)]
        pub fn times(self, o: Eight) -> Eight { Eight(op!(_mm_mullo_epi16(self.0, o.0))) }
        /// The upper 16 bits of the products.
        #[inline(always)]
        pub fn upper(self, o: Eight) -> Eight { Eight(op!(_mm_mulhi_epu16(self.0, o.0))) }
        #[inline(always)]
        pub fn down(self, by: u32) -> Eight { Eight(op!(_mm_srl_epi16(self.0, _mm_cvtsi32_si128(by as i32)))) }
        /// Of each pixel the fourth number four times.
        #[inline(always)]
        pub fn fourth(self) -> Eight { Eight(op!(_mm_shufflehi_epi16::<0b11_11_11_11>(_mm_shufflelo_epi16::<0b11_11_11_11>(self.0)))) }
        /// Of each pixel the first number and the third in each other's place.
        #[inline(always)]
        pub fn turned(self) -> Eight { Eight(op!(_mm_shufflehi_epi16::<0b11_00_01_10>(_mm_shufflelo_epi16::<0b11_00_01_10>(self.0)))) }
    }
}

/// The same without such registers.
#[cfg(any(test, not(target_feature = "sse2")))]
mod one_by_one {
    #[derive(Clone, Copy)]
    pub struct Four([u8; 16]);
    #[derive(Clone, Copy)]
    pub struct Eight([u16; 8]);
    impl Four {
        #[inline(always)]
        pub fn of(p: &[u32; 4]) -> Four { let p = p.map(u32::to_le_bytes); Four(core::array::from_fn(|i| p[i / 4][i % 4])) }
        #[inline(always)]
        pub fn put(self, p: &mut [u32; 4]) { *p = core::array::from_fn(|i| u32::from_le_bytes(core::array::from_fn(|k| self.0[i * 4 + k]))); }
        #[inline(always)]
        pub fn bytes(p: &[[u8; 4]; 4]) -> Four { Four(core::array::from_fn(|i| p[i / 4][i % 4])) }
        #[inline(always)]
        pub fn rgb(self) -> Four { Four(core::array::from_fn(|i| if i % 4 == 3 { 0 } else { self.0[i] })) }
        #[inline(always)]
        pub fn or_differ(self, a: Four, b: Four) -> Four { Four(core::array::from_fn(|i| self.0[i] | (a.0[i] ^ b.0[i]))) }
        #[cfg_attr(target_feature = "sse2", allow(dead_code))] // (The test of the steps asks the registers only.)
        #[inline(always)]
        pub fn is_none(self) -> bool { self.0 == [0; 16] }
        #[inline(always)]
        pub fn each(a: u32) -> Four { let a = a.to_le_bytes(); Four(core::array::from_fn(|i| a[i / 4])) }
        #[inline(always)]
        pub fn wide(self) -> [Eight; 2] { [0, 8].map(|at| Eight(core::array::from_fn(|i| u16::from(self.0[at + i])))) }
        #[inline(always)]
        pub fn narrow([a, b]: [Eight; 2]) -> Four { Four(core::array::from_fn(|i| if i < 8 { a.0[i] as u8 } else { b.0[i - 8] as u8 })) }
    }
    impl Eight {
        #[inline(always)]
        fn with(self, o: Eight, f: impl Fn(u16, u16) -> u16) -> Eight { Eight(core::array::from_fn(|i| f(self.0[i], o.0[i]))) }
        #[inline(always)]
        pub fn all(v: u16) -> Eight { Eight([v; 8]) }
        #[inline(always)]
        pub fn add(self, o: Eight) -> Eight { self.with(o, u16::wrapping_add) }
        #[inline(always)]
        pub fn sub(self, o: Eight) -> Eight { self.with(o, u16::wrapping_sub) }
        #[inline(always)]
        pub fn times(self, o: Eight) -> Eight { self.with(o, u16::wrapping_mul) }
        #[inline(always)]
        pub fn upper(self, o: Eight) -> Eight { self.with(o, |a, b| (u32::from(a) * u32::from(b) >> 16) as u16) }
        #[inline(always)]
        pub fn down(self, by: u32) -> Eight { Eight(self.0.map(|v| v >> by)) }
        #[inline(always)]
        pub fn fourth(self) -> Eight { Eight(core::array::from_fn(|i| self.0[i | 3])) }
        #[inline(always)]
        pub fn turned(self) -> Eight { Eight(core::array::from_fn(|i| self.0[if i % 2 == 0 { i ^ 2 } else { i }])) }
    }
}

/// Does `one` to every four pixels of `px`, which gets their number. What is left over at the end is done with others that are 0.
#[inline(always)]
fn fours(px: &mut [u32], mut one: impl FnMut(usize, &mut [u32; 4])) {
    let (all, rest) = px.as_chunks_mut::<4>();
    let n = all.len();
    for (i, p) in all.iter_mut().enumerate() { one(i, p); }
    if !rest.is_empty() {
        let mut p = [0; 4];
        p[..rest.len()].copy_from_slice(rest);
        one(n, &mut p);
        rest.copy_from_slice(&p[..rest.len()]);
    }
}
/// The four with number `i` of a row, 0 past its end.
#[inline(always)]
fn four<T: Copy + Default>(row: &[T], i: usize) -> [T; 4] {
    if let Some(p) = row.get(i * 4..i * 4 + 4).and_then(|r| r.first_chunk()) { return *p; }
    let mut p = [T::default(); 4];
    if let Some(r) = row.get(i * 4..) { for (p, r) in p.iter_mut().zip(r) { *p = *r; } }
    p
}

/// Such four of a row of bytes, in one word: `!` makes 255 - each of them.
#[inline(always)]
fn word(row: &[u8], i: usize) -> u32 { u32::from_le_bytes(four(row, i)) }

/// `n / 255`, to the nearest, for each `n` of at most 255 * 255.
#[inline(always)]
fn parts(n: Eight) -> Eight { let t = n.add(Eight::all(128)); t.add(t.down(8)).down(8) }

/// Makes each pixel darker by its part of 255: mixed with black.
pub fn darken(px: &mut [u32], by: &[u8]) {
    fours(px, |i, p| {
        let a = word(by, i);
        // Most of a shadow is so far from its window that it is not seen.
        if a == 0 { return; }
        let (d, a) = (Four::of(p).wide(), Four::each(!a).wide());
        Four::narrow([parts(d[0].times(a[0])), parts(d[1].times(a[1]))]).put(p);
    });
}

/// Lays `over` on `px`, as much of each pixel as `mask` says (255: all of it).
pub fn cover(px: &mut [u32], over: &[u32], mask: &[u8]) {
    /// All of a window is like this, but for its corners.
    const RUN: usize = 64;
    let n = px.len().min(over.len()).min(mask.len());
    let mut at = 0;
    while at < n {
        let to = (at + RUN).min(n);
        let (p, o, m) = (&mut px[at..to], &over[at..to], &mask[at..to]);
        at = to;
        if m.iter().fold(255, |a, m| a & m) == 255 { p.copy_from_slice(o); continue; }
        fours(p, |i, p| {
            let a = word(m, i);
            if a == 0 { return; }
            let (d, s) = (Four::of(p).wide(), Four::of(&four(o, i)).wide());
            let (a, b) = (Four::each(a).wide(), Four::each(!a).wide());
            Four::narrow([parts(d[0].times(b[0]).add(s[0].times(a[0]))), parts(d[1].times(b[1]).add(s[1].times(a[1])))]).put(p);
        });
    }
}

/// `from` with `a` of 255 parts of the colour `tint`, into `px`.
pub fn tinted(px: &mut [u32], from: &[u32], tint: u32, a: u8) {
    let of = |v: u8| Eight::all(u16::from(v));
    let (t, b) = (Four::of(&[tint; 4]).wide()[0].times(of(a)), of(255 - a));
    fours(px, |i, p| {
        let s = Four::of(&four(from, i)).wide();
        Four::narrow([parts(s[0].times(b).add(t)), parts(s[1].times(b).add(t))]).put(p);
    });
}

/// Pixels of an AGX image (bytes red, green, blue, and how much of what is below it hides) over `px`, all of them with `opacity` of
/// 255 parts of that.
pub fn over(px: &mut [u32], from: &[[u8; 4]], opacity: u8) {
    let (all, o) = (Eight::all(255), Eight::all(u16::from(opacity)));
    fours(px, |i, p| {
        let (d, s) = (Four::of(p).wide(), Four::bytes(&four(from, i)).wide());
        let half = |d: Eight, s: Eight| { let a = parts(s.fourth().times(o)); parts(s.turned().times(a).add(d.times(all.sub(a)))) };
        Four::narrow([half(d[0], s[0]), half(d[1], s[1])]).rgb().put(p);
    });
}

/// Whether the whole row is like its first pixel.
pub fn is_plain(row: &[[u8; 4]]) -> bool {
    let Some(&first) = row.first() else { return true };
    let Some(last) = row.last_chunk::<4>() else { return row.iter().all(|p| *p == first) };
    let all = Four::bytes(&[first; 4]);
    // (The last four may be some that were seen before.)
    row.as_chunks::<4>().0.iter().fold(Four::of(&[0; 4]).or_differ(all, Four::bytes(last)), |d, p| d.or_differ(all, Four::bytes(p))).is_none()
}

/// The mean over windows of `2 * r + 1` pixels, along the rows and then along the columns: `box_blur` where that is at most
/// [`BLUR_MOST`] wide. What lies past an edge is as the pixel on it.
pub fn blur(buf: &mut [u32], w: usize, h: usize, r: usize) {
    let d = 2 * r + 1;
    debug_assert!((3..=BLUR_MOST).contains(&d) && w > 0 && h > 0);
    // Division by `d` as a multiplication by `m / 2^(16 + k)`. With 2^k < d < 2^(k + 1), `m` fits 16 bits and is too large by less
    // than 1, so a quotient of a sum of at most 255 * d is too large by less than 255 * d / 2^(16 + k), which is less than the 1 / d
    // it may be. (No sum is larger than 16 bits hold.)
    let k = d.ilog2();
    let m = Eight::all((1u32 << (16 + k)).div_ceil(d as u32) as u16);
    let mean = |s: [Eight; 2]| Four::narrow([s[0].upper(m).down(k), s[1].upper(m).down(k)]);
    let step = |s: &mut [Eight; 2], add: &[u32; 4], sub: &[u32; 4]| {
        let (a, b) = (Four::of(add).wide(), Four::of(sub).wide());
        for i in 0..2 { s[i] = s[i].add(a[i]).sub(b[i]); }
    };
    let none = [Eight::all(0); 2];

    // Along the rows, four of them side by side, each with its ends made longer.
    let mut line = vec![[0u32; 4]; w + d];
    for rows in buf[..w * h].chunks_mut(w * 4) {
        let n = rows.len() / w;
        for (i, row) in rows.chunks_exact(w).enumerate() { for (l, p) in line[r..].iter_mut().zip(row) { l[i] = *p; } }
        let (first, last) = (line[r], line[r + w - 1]);
        line[..r].fill(first);
        line[r + w..].fill(last);
        let mut s = none;
        for l in &line[..d] { step(&mut s, l, &[0; 4]); }
        for x in 0..w {
            let next = line[x + d];
            let gone = line[x];
            // (Nothing looks at what is left of here any more.)
            mean(s).put(&mut line[x]);
            step(&mut s, &next, &gone);
        }
        for (i, row) in rows.chunks_exact_mut(w).enumerate().take(n) { for (p, l) in row.iter_mut().zip(&line) { *p = l[i]; } }
    }

    // Along the columns, a row at a time: going down each column by itself would miss the cache at every pixel.
    let mut sums = vec![none; w.div_ceil(4)];
    for i in 0..d {
        let y = i.saturating_sub(r).min(h - 1);
        for (x, s) in sums.iter_mut().enumerate() { step(s, &four(&buf[y * w..(y + 1) * w], x), &[0; 4]); }
    }
    // The rows as they were, from `r` above the current one: they still have to leave the sums.
    let kept = (r + 1).min(h);
    let mut ring = vec![0u32; kept * w];
    for y in 0..h {
        let slot = y % kept * w;
        ring[slot..slot + w].copy_from_slice(&buf[y * w..(y + 1) * w]);
        let gone = y.saturating_sub(r) % kept * w;
        let (done, rest) = buf.split_at_mut((y + 1) * w);
        let next = (y + r + 1).min(h - 1);
        let add = if next == y { &ring[slot..slot + w] } else { &rest[(next - y - 1) * w..(next - y) * w] };
        let sub = &ring[gone..gone + w];
        fours(&mut done[y * w..], |x, p| {
            let s = &mut sums[x];
            mean(*s).put(p);
            step(s, &four(add, x), &four(sub, x));
        });
    }
}
/// The widest window of [`blur`].
pub const BLUR_MOST: usize = 127;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::canvas::blend_u8;
    use alloc::vec::Vec;

    struct Dice(u64);
    impl Dice {
        fn roll(&mut self, n: u64) -> u64 { self.0 ^= self.0 << 13; self.0 ^= self.0 >> 7; self.0 ^= self.0 << 17; (self.0 >> 8) % n }
        fn pixels(&mut self, n: usize) -> Vec<u32> { (0..n).map(|_| if self.roll(5) == 0 { 0xFF_FFFF } else { self.roll(1 << 24) as u32 }).collect() }
        /// Runs of nothing, of all and of anything.
        fn mask(&mut self, n: usize) -> Vec<u8> {
            let mut m = Vec::new();
            while m.len() < n { let (what, long) = (self.roll(3), 1 + self.roll(150)); for _ in 0..long { m.push(match what { 0 => 0, 1 => 255, _ => self.roll(256) as u8 }); } }
            m.truncate(n);
            m
        }
    }

    /// Every colour with every part, whatever way the four and their bytes lie.
    #[test]
    fn each_pixel_is_as_by_itself() {
        // Each byte with each part, on black and on white, and as the tint.
        let all: Vec<u32> = (0..256 * 256).map(|i| (i & 255) * 0x01_0101).collect();
        let by: Vec<u8> = (0..256 * 256).map(|i| (i >> 8) as u8).collect();
        let mut px = all.clone();
        darken(&mut px, &by);
        assert!(px.iter().zip(&all).zip(&by).all(|((p, d), a)| *p == blend_u8(*d, 0, u32::from(*a))));
        for tint in [0, 0xFF_FFFF, 0x10_80C4] {
            let (mut px, from) = (all.clone(), alloc::vec![tint; all.len()]);
            cover(&mut px, &from, &by);
            assert!(px.iter().zip(&all).zip(&by).all(|((p, d), a)| *p == blend_u8(*d, tint, u32::from(*a))));
            for a in 0..=255 {
                let mut px = [0; 256];
                tinted(&mut px, &all[..256], tint, a);
                assert!(px.iter().zip(&all).all(|(p, d)| *p == blend_u8(*d, tint, u32::from(a))));
            }
        }
        // Rows of any length, and what comes after them stays as it is.
        let mut dice = Dice(7);
        for n in (0..70).chain([127, 128, 129, 1000]) {
            for _ in 0..20 {
                let (d, s, m) = (dice.pixels(n + 5), dice.pixels(n), dice.mask(n));
                let want = |f: &dyn Fn(usize) -> u32| -> Vec<u32> { (0..n + 5).map(|i| if i < n { f(i) } else { d[i] }).collect() };
                let (mut a, mut b, mut c) = (d.clone(), d.clone(), d.clone());
                darken(&mut a[..n], &m);
                cover(&mut b[..n], &s, &m);
                tinted(&mut c[..n], &s, 0x33_66CC, 77);
                assert!(a == want(&|i| blend_u8(d[i], 0, u32::from(m[i]))));
                assert!(b == want(&|i| blend_u8(d[i], s[i], u32::from(m[i]))));
                assert!(c == want(&|i| blend_u8(s[i], 0x33_66CC, 77)));
            }
        }
    }

    /// Pixels that hide a part, by themselves and as a whole; and rows of one colour.
    #[test]
    fn images_over_a_row() {
        let mut dice = Dice(31);
        for n in (0..40).chain([64, 100]) {
            for o in [0, 1, 77, 128, 254, 255] {
                let (d, alpha) = (dice.pixels(n + 5), dice.mask(n));
                let from: Vec<[u8; 4]> = alpha.iter().map(|a| { let c = dice.roll(1 << 24) as u32; [(c >> 16) as u8, (c >> 8) as u8, c as u8, *a] }).collect();
                let mut px = d.clone();
                over(&mut px[..n], &from, o);
                for (i, p) in px.iter().enumerate() {
                    let want = from.get(i).map_or(d[i], |&[r, g, b, a]| blend_u8(d[i], u32::from_be_bytes([0, r, g, b]), (u32::from(a) * u32::from(o) + 127) / 255));
                    assert_eq!(*p, want, "{i} of {n}, {o}");
                }
            }
            let mut row = alloc::vec![[1, 2, 3, 4]; n];
            assert!(is_plain(&row));
            for i in 0..n {
                for c in 0..4 { row[i][c] ^= 0x80; assert_eq!(is_plain(&row), n == 1, "{i} of {n}"); row[i][c] ^= 0x80; }
            }
        }
    }

    /// No sum of a window is divided wrongly.
    #[test]
    fn means_are_whole_quotients() {
        for d in (3..=BLUR_MOST).step_by(2) {
            let k = d.ilog2();
            let m = (1u32 << (16 + k)).div_ceil(d as u32);
            assert!(m < 1 << 16);
            for s in 0..=255 * d as u32 { assert_eq!(s * m >> 16 >> k, s / d as u32, "{s} / {d}"); }
        }
    }

    /// With and without the registers each step gives the same.
    #[cfg(target_feature = "sse2")]
    #[test]
    fn registers_do_as_the_bytes_do() {
        use super::{one_by_one as b, sse2 as a};
        let mut dice = Dice(99);
        for _ in 0..20_000 {
            let mut four = || -> [u32; 4] { core::array::from_fn(|_| dice.roll(1 << 32) as u32) };
            let (p, q, word) = (four(), four(), four()[0]);
            let by = word % 16;
            let (mut x, mut y) = ([[0u32; 4]; 10], [[0u32; 4]; 10]);
            macro_rules! steps { ($m:ident, $out:ident) => {{
                let (s, t) = ($m::Four::of(&p).wide(), $m::Four::of(&q).wide());
                let e = $m::Four::each(word).wide();
                // (Products and sums use all 16 bits; what is put back has 8.)
                let low = |v: [$m::Eight; 2]| [v[0], v[1]].map(|v| v.sub(v.down(8).times($m::Eight::all(256))));
                let both = |f: &dyn Fn($m::Eight, $m::Eight) -> $m::Eight| [f(s[0], t[0]), f(s[1], t[1])];
                let big = both(&|a, b| a.times(b));
                let of = [low(both(&|a, b| a.add(b))), low(both(&|a, b| a.sub(b))), low(big), big.map(|v| v.down(8)),
                    [big[0].upper(e[0].times($m::Eight::all(257))).down(8), big[1].upper(e[1].times($m::Eight::all(257))).down(8)], low([big[0].down(by), big[1].down(by)]), e, s.map(|s| s.fourth()), s.map(|s| s.turned())];
                for (o, v) in $out.iter_mut().zip(of) { $m::Four::narrow(v).put(o); }
                $m::Four::of(&p).rgb().or_differ($m::Four::of(&q), $m::Four::bytes(&p.map(u32::to_be_bytes))).put(&mut $out[9]);
            }}; }
            steps!(a, x);
            steps!(b, y);
            assert_eq!(x, y);
        }
    }
}
