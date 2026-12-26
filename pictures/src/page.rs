//! A picture on a page that is printed: in the middle, the way round that leaves it larger, as large as fits between the
//! margins, but no coarser than [`COARSEST`]. The page is made row by row, so that only the picture is in memory.
use crate::cover::between;
use crate::{Info, Job, Source, Turn, Want};
use alloc::vec::Vec;

/// A small picture is not blown up further than to this many of its pixels an inch.
const COARSEST: u64 = 72;
/// So many pixels of a picture are kept at most: 200 an inch on A4.
pub const PIXELS: u64 = 3 << 20;

/// Where a picture goes: the dots of the page it covers, and how it is turned there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Place { pub x: u32, pub y: u32, pub w: u32, pub h: u32, pub turn: Turn }

impl Place {
    /// On a page of `w` x `h` dots, `dpi` an inch, `margin` of them free at each side.
    pub fn of(i: &Info, w: u32, h: u32, margin: u32, dpi: u32) -> Place {
        let (aw, ah) = ((w.saturating_sub(2 * margin)).max(1) as u64, (h.saturating_sub(2 * margin)).max(1) as u64);
        let seen = i.turn.size(i.w, i.h);
        let turn = if (seen.0 > seen.1 && aw < ah) || (seen.0 < seen.1 && aw > ah) { i.turn.more(1) } else { i.turn };
        let (sw, sh) = turn.size(i.w, i.h);
        let (sw, sh) = (sw as u64, sh as u64);
        let (mut pw, mut ph) = if sw * ah > sh * aw { (aw, sh * aw / sw) } else { (sw * ah / sh, ah) };
        if pw * COARSEST > sw * dpi as u64 { (pw, ph) = (sw * dpi as u64 / COARSEST, sh * dpi as u64 / COARSEST); }
        let (pw, ph) = (pw.clamp(1, aw) as u32, ph.clamp(1, ah) as u32);
        Place { x: w.saturating_sub(pw) / 2, y: h.saturating_sub(ph) / 2, w: pw, h: ph, turn }
    }

    /// What to read of the picture for it: all of it, in no more pixels than there are dots, or than `PIXELS`.
    pub fn want(&self, i: &Info) -> Want {
        let (mut w, mut h) = self.turn.size(self.w, self.h);
        (w, h) = (w.min(i.w), h.min(i.h));
        while w as u64 * h as u64 > PIXELS { (w, h) = (w - w / 16, h - h / 16); }
        Want { x: 0, y: 0, w: i.w, h: i.h, to_w: w, to_h: h }
    }
}

/// A picture that was read, on its page.
pub struct Page {
    pub place: Place,
    px: Vec<u8>,
    size: (u32, u32),
    /// For each dot of a row: the two pixels it is between, as their distance from the first of their row, and how far.
    across: Vec<(isize, isize, u32)>,
}

impl Page {
    pub fn new<S: Source>(job: Job<S>, place: Place) -> Page {
        let size = (job.want.to_w, job.want.to_h);
        let (sw, _) = place.turn.size(size.0, size.1);
        let away = |x: u32| Self::at(place.turn, size, x, 0) as isize - Self::at(place.turn, size, 0, 0) as isize;
        let across = (0..place.w).map(|x| { let (a, b, f) = between(x, place.w, sw); (away(a), away(b), f) }).collect();
        Page { place, px: job.take(), size, across }
    }

    fn at(t: Turn, size: (u32, u32), x: u32, y: u32) -> usize {
        let (sx, sy) = t.stored(x, y, size.0, size.1);
        (sy as usize * size.0 as usize + sx as usize) * 3
    }

    /// Whether row `y` of the page has something of the picture.
    pub fn has(&self, y: u32) -> bool { (self.place.y..self.place.y + self.place.h).contains(&y) }

    /// Its dots in that row, red, green and blue: `place.w` of them.
    pub fn row(&self, y: u32, out: &mut Vec<u8>) {
        out.clear();
        if !self.has(y) { return; }
        let (_, sh) = self.place.turn.size(self.size.0, self.size.1);
        let (y0, y1, fy) = between(y - self.place.y, self.place.h, sh);
        let (r0, r1) = (Self::at(self.place.turn, self.size, 0, y0), Self::at(self.place.turn, self.size, 0, y1));
        out.reserve(self.across.len() * 3);
        for &(a, b, fx) in &self.across {
            let i = [r0.wrapping_add_signed(a), r0.wrapping_add_signed(b), r1.wrapping_add_signed(a), r1.wrapping_add_signed(b)];
            for k in 0..3 {
                let v = i.map(|i| self.px[i + k] as u32);
                out.push((((v[0] * (256 - fx) + v[1] * fx) * (256 - fy) + (v[2] * (256 - fx) + v[3] * fx) * fy + (1 << 15)) >> 16).min(255) as u8);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Format;
    use alloc::vec;

    fn info(w: u32, h: u32, n: u16) -> Info { Info { format: Format::Jpeg, w, h, turn: Turn::from_exif(n) } }

    #[test]
    fn a_picture_lies_in_the_middle_and_as_large_as_it_goes() {
        // A4 with 300 dots an inch, 118 free at each side: 2244 x 3271.
        let place = |w, h, n| Place::of(&info(w, h, n), 2480, 3507, 118, 300);
        // A screen lies on its side: 1280 x 800 becomes 2044 x 3271.
        assert_eq!(place(1280, 800, 1), Place { x: 218, y: 118, w: 2044, h: 3271, turn: Turn { mirrored: false, quarters: 1 } });
        assert_eq!((place(800, 1280, 1).turn, place(800, 1280, 1).w), (Turn::NONE, 2044));
        // A camera held upright stores its picture on the side: it is seen upright, and stays so.
        assert_eq!((place(4000, 3000, 6).turn, place(4000, 3000, 6).w), (Turn { mirrored: false, quarters: 1 }, 2244));
        // A small one is not blown up to the whole page.
        assert_eq!(place(48, 36, 1), Place { x: (2480 - 150) / 2, y: (3507 - 200) / 2, w: 150, h: 200, turn: Turn { mirrored: false, quarters: 1 } });
        for (w, h) in [(1, 1), (100_000, 1), (1, 100_000), (100_000, 100_000), (65_000, 40)] {
            for n in 1..=8 {
                for (pw, ph, m) in [(2480, 3507, 118), (3507, 2480, 118), (1, 1, 0), (10, 10, 5)] {
                    let (i, p) = (info(w, h, n), Place::of(&info(w, h, n), pw, ph, m, 300));
                    assert!(p.w > 0 && p.h > 0 && p.x + p.w <= pw && p.y + p.h <= ph, "{i:?} {p:?}");
                    let t = p.want(&i);
                    assert!(t.to_w > 0 && t.to_h > 0 && t.to_w <= w && t.to_h <= h && t.to_w as u64 * t.to_h as u64 <= PIXELS, "{t:?}");
                }
            }
        }
    }

    #[test]
    fn a_page_is_read_row_by_row() {
        // Two rows of three (a BMP, from its last row up), on a page of 5 x 8 dots, 72 an inch: turned to the right, each its size.
        let mut f = vec![0u8; 54];
        f[..2].copy_from_slice(b"BM");
        for (at, v) in [(2, 78u32), (10, 54), (14, 40), (18, 3), (22, 2), (26, 1 | 24 << 16), (34, 24)] { f[at..at + 4].copy_from_slice(&v.to_le_bytes()); }
        for row in [[4u8, 5, 6], [1, 2, 3]] { for n in row { f.extend_from_slice(&[n, 0, n * 10]); } f.extend_from_slice(&[0; 3]); }
        let i = crate::look(&f[..]).unwrap();
        let place = Place::of(&i, 6, 7, 1, 72);
        assert_eq!(place, Place { x: 2, y: 2, w: 2, h: 3, turn: Turn { mirrored: false, quarters: 1 } });
        let mut job = Job::new(&f[..], 0xFF_FFFF, |i| place.want(i)).unwrap();
        while !job.step().unwrap() {}
        let p = Page::new(job, place);
        let red = |y: u32| { let mut v = Vec::new(); p.row(y, &mut v); v.chunks(3).map(|c| { assert_eq!((c[0], c[1]), (c[2] * 10, 0)); c[2] }).collect::<Vec<u8>>() };
        assert_eq!((0..7).map(red).collect::<Vec<_>>(), [vec![], vec![], vec![4, 1], vec![5, 2], vec![6, 3], vec![], vec![]]);
    }
}
