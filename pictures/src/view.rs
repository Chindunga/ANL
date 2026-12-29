//! What a window shows of a picture: how large, which part, and what has to be read of the file for it. All of the app's
//! arithmetic is here, where it can be tested.
use crate::{Info, Turn, Want};
use alloc::string::String;
use alloc::vec::Vec;

/// The sizes one can choose, in hundredths.
pub const STEPS: [u32; 9] = [5, 10, 25, 50, 75, 100, 200, 400, 800];
/// Pixels that are kept of a picture larger than the window.
const KEPT: u64 = 900_000;

pub type Part = (u32, u32, u32, u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct View {
    /// The picture as stored, and how it is turned.
    w: u32, h: u32, pub turn: Turn,
    /// Hundredths, or as much as fits.
    zoom: Option<u32>,
    /// What is in the middle of the window, in the picture as it is seen.
    at: (u32, u32),
    /// How many pixels of the screen the window has for each of its own, in percent: with more of them a picture is
    /// sharper, not larger.
    pub dense: u32,
}

/// Pixels read of a file, turned as they are seen: `part` of the picture in `w` x `h`.
pub struct Kept { pub part: Part, pub w: u32, pub h: u32, pub px: Vec<u8> }

impl View {
    pub fn new(i: &Info) -> View { let s = i.turn.size(i.w, i.h); View { w: i.w, h: i.h, turn: i.turn, zoom: None, at: (s.0 / 2, s.1 / 2), dense: 100 } }
    /// For a screen with so many pixels.
    pub fn on(self, dense: u32) -> View { View { dense, ..self } }
    /// The size it is seen in at full size.
    pub fn size(&self) -> (u32, u32) { self.turn.size(self.w, self.h) }
    pub fn fits(&self) -> bool { self.zoom.is_none() }
    /// Window pixels for so many of the picture.
    fn scale(&self, room: (u32, u32)) -> (u64, u64) {
        let (w, h) = self.size();
        match self.zoom {
            Some(z) => if z % 100 == 0 { (z as u64 / 100, 1) } else { (z as u64, 100) },
            None if w <= room.0 && h <= room.1 => (1, 1),
            None if w as u64 * room.1 as u64 > h as u64 * room.0 as u64 => (room.0.max(1) as u64, w as u64),
            None => (room.1.max(1) as u64, h as u64),
        }
    }
    /// The screen's pixels for so many of the picture.
    fn fine(&self, room: (u32, u32)) -> (u64, u64) { let (n, d) = self.scale(room); (n * self.dense as u64, d * 100) }
    pub fn percent(&self, room: (u32, u32)) -> u32 { let (n, d) = self.scale(room); ((n * 100 + d / 2) / d).max(1) as u32 }

    /// The part that is seen in a window with this much room.
    pub fn part(&self, room: (u32, u32)) -> Part {
        let ((w, h), (n, d)) = (self.size(), self.scale(room));
        let side = |all: u32, room: u32, at: u32| { let len = (room as u64 * d).div_ceil(n).clamp(1, all as u64) as u32; (at.saturating_sub(len / 2).min(all - len), len) };
        let ((x, pw), (y, ph)) = (side(w, room.0, self.at.0), side(h, room.1, self.at.1));
        (x, y, pw, ph)
    }
    /// What to read: that part and, of a picture that goes on, some around it, so that moving is quick.
    pub fn read(&self, room: (u32, u32)) -> (Part, Want) {
        let ((w, h), (n, d), p) = (self.size(), self.fine(room), self.part(room));
        let to = |v: u32| if n >= d { v } else { ((v as u64 * n / d) as u32).max(1) };
        let mut r = p;
        for share in [2, 4, 8] {
            let wide = |at: u32, len: u32, all: u32| { let a = at.saturating_sub(len / share); (a, at.saturating_add(len).saturating_add(len / share).min(all) - a) };
            let ((x, pw), (y, ph)) = (wide(p.0, p.2, w), wide(p.1, p.3, h));
            if to(pw) as u64 * to(ph) as u64 <= KEPT { r = (x, y, pw, ph); break; }
        }
        let (x, y, sw, sh) = self.turn.part(r, self.w, self.h);
        let (tw, th) = self.turn.size(to(r.2), to(r.3));
        (r, Want { x, y, w: sw, h: sh, to_w: tw, to_h: th })
    }
    /// Whether what is kept does for this window. (`read` gives the same sizes for the same scale.)
    pub fn does(&self, k: &Kept, room: (u32, u32)) -> bool {
        let ((n, d), p, q) = (self.fine(room), self.part(room), k.part);
        let to = |v: u32| if n >= d { v } else { ((v as u64 * n / d) as u32).max(1) };
        p.0 >= q.0 && p.1 >= q.1 && p.0 + p.2 <= q.0 + q.2 && p.1 + p.3 <= q.1 + q.3 && (k.w, k.h) == (to(q.2), to(q.3))
    }
    /// The screen's pixels, 0x00RRGGBB, and how many across and down.
    pub fn draw(&self, k: &Kept, room: (u32, u32)) -> (usize, usize, Vec<u32>) {
        let ((n, d), p) = (self.fine(room), self.part(room));
        let out = |len: u32, room: u32| ((len as u64 * n / d).max(1) as u32).min(((room as u64 * self.dense as u64 / 100) as u32).max(1));
        let (w, h) = (out(p.2, room.0), out(p.3, room.1));
        let from = |at: u32, first: u32, kept: u32, i: u32| -> usize {
            let v = if n >= d { (at - first) as u64 + i as u64 * d / n } else { (at - first) as u64 * n / d + i as u64 };
            v.min(kept as u64 - 1) as usize
        };
        if k.px.len() != k.w as usize * k.h as usize * 3 || k.px.is_empty() || !self.does(k, room) { return (0, 0, Vec::new()); }
        let mut px = Vec::with_capacity(w as usize * h as usize);
        // Larger ones show their pixels as squares. Those that are larger only as the screen's are small do not.
        if n > d && self.zoom.is_none_or(|z| z <= 100) {
            let table = |at: u32, first: u32, kept: u32, out: u32| -> Vec<(usize, usize, u32)> {
                (0..out as u64).map(|i| {
                    let v = ((2 * i + 1) * d * 128 / n + (at - first) as u64 * 256).saturating_sub(128).min((kept as u64 - 1) * 256);
                    ((v / 256) as usize, ((v / 256 + 1).min(kept as u64 - 1)) as usize, (v % 256) as u32)
                }).collect()
            };
            let (cols, rows) = (table(p.0, k.part.0, k.w, w), table(p.1, k.part.1, k.h, h));
            let row = |y: usize| &k.px[y * k.w as usize * 3..][..k.w as usize * 3];
            for (y0, y1, ty) in rows {
                let (a, b) = (row(y0), row(y1));
                px.extend(cols.iter().map(|&(x0, x1, tx)| {
                    let one = |c: usize| {
                        let along = |r: &[u8]| r[x0 * 3 + c] as u32 * (256 - tx) + r[x1 * 3 + c] as u32 * tx;
                        (along(a) * (256 - ty) + along(b) * ty + (1 << 15)) >> 16
                    };
                    one(0) << 16 | one(1) << 8 | one(2)
                }));
            }
            return (w as usize, h as usize, px);
        }
        for y in 0..h {
            let row = &k.px[from(p.1, k.part.1, k.h, y) * k.w as usize * 3..][..k.w as usize * 3];
            px.extend((0..w).map(|x| { let c = &row[from(p.0, k.part.0, k.w, x) * 3..][..3]; (c[0] as u32) << 16 | (c[1] as u32) << 8 | c[2] as u32 }));
        }
        (w as usize, h as usize, px)
    }

    /// The next larger or smaller size; what is in the middle stays there. Past the size that fits, going smaller comes to that.
    pub fn zoom(&mut self, larger: bool, room: (u32, u32)) {
        let fit = { let mut v = *self; v.zoom = None; v.scale(room) };
        let now = self.scale(room);
        // Compared as fractions of the same bottom.
        let than = |z: u32, s: (u64, u64)| (z as u64 * s.1).cmp(&(s.0 * 100));
        let next = if larger { STEPS.into_iter().find(|z| than(*z, now).is_gt()) } else { STEPS.into_iter().rev().find(|z| than(*z, now).is_lt()) };
        self.zoom = match next { Some(z) if larger || than(z, fit).is_gt() => Some(z), Some(_) => None, None => self.zoom };
        self.settle(room);
    }
    pub fn fit(&mut self) { self.zoom = None; }
    pub fn full(&mut self, room: (u32, u32)) { self.zoom = Some(100); self.settle(room); }
    /// Moves by so many window pixels. Says whether there was somewhere to go.
    pub fn go(&mut self, dx: i32, dy: i32, room: (u32, u32)) -> bool {
        let (n, d) = self.scale(room);
        let before = self.part(room);
        self.settle(room);
        let by = |at: u32, v: i32| (at as i64 + v as i64 * d as i64 / n as i64).clamp(0, u32::MAX as i64) as u32;
        self.at = (by(self.at.0, dx), by(self.at.1, dy));
        self.settle(room);
        self.part(room) != before
    }
    /// The middle of the window is the middle of what it shows.
    fn settle(&mut self, room: (u32, u32)) { let p = self.part(room); self.at = (p.0 + p.2 / 2, p.1 + p.3 / 2); }
    /// Turned by a quarter; what was in the middle stays there.
    pub fn turn(&mut self, right: bool) {
        let (w, h) = self.size();
        self.at = if right { (h.saturating_sub(1 + self.at.1), self.at.0) } else { (self.at.1, w.saturating_sub(1 + self.at.0)) };
        self.turn = self.turn.more(if right { 1 } else { 3 });
    }
}

/// Sorts names as people do: small and capital letters alike, and numbers by what they are worth.
pub fn sorted(names: &mut [String]) { names.sort_by(|a, b| order(a, b).then_with(|| a.cmp(b))); }
/// Which of `names` (sorted) to show when the folder has changed, and whether it is still the one that was shown. If that is gone, the
/// next one has its place, or the last one if it was that.
pub fn place(names: &[String], shown: &str) -> Option<(usize, bool)> {
    if let Some(i) = names.iter().position(|n| n == shown) { return Some((i, true)); }
    let next = names.iter().position(|n| order(n, shown).is_gt());
    Some((next.unwrap_or(names.len().checked_sub(1)?), false))
}
fn order(a: &str, b: &str) -> core::cmp::Ordering {
    let (mut a, mut b) = (a.chars().flat_map(char::to_lowercase).peekable(), b.chars().flat_map(char::to_lowercase).peekable());
    loop {
        match (a.peek().copied(), b.peek().copied()) {
            (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                let number = |i: &mut dyn FnMut() -> Option<char>| { let mut s = String::new(); while let Some(c) = i() { if c != '0' || !s.is_empty() { s.push(c); } } s };
                let (p, q) = (number(&mut || a.next_if(char::is_ascii_digit)), number(&mut || b.next_if(char::is_ascii_digit)));
                let o = p.len().cmp(&q.len()).then_with(|| p.cmp(&q));
                if o.is_ne() { return o; }
            }
            (x, y) => { let o = x.cmp(&y); if o.is_ne() || x.is_none() { return o; } a.next(); b.next(); }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Format;
    use alloc::vec;
    use std::string::ToString;

    /// Reads what the view asks for from a picture whose pixel at x, y is (x, y, 7).
    fn kept(v: &View, room: (u32, u32), w: u32, h: u32) -> Kept {
        let (part, want) = v.read(room);
        assert!(want.x + want.w <= w && want.y + want.h <= h && want.to_w <= want.w && want.to_h <= want.h, "{want:?}");
        let px = (0..want.to_h).flat_map(|y| (0..want.to_w).flat_map(move |x| [(want.x + x * want.w / want.to_w) as u8, (want.y + y * want.h / want.to_h) as u8, 7])).collect();
        let (kw, kh) = v.turn.size(want.to_w, want.to_h);
        Kept { part, w: kw, h: kh, px: v.turn.apply(px, want.to_w, want.to_h) }
    }
    fn info(w: u32, h: u32) -> Info { Info { format: Format::Png, w, h, turn: Turn::NONE } }

    #[test]
    fn small_ones_are_shown_as_they_are_and_large_ones_fit() {
        let v = View::new(&info(100, 80));
        assert_eq!((v.part((640, 400)), v.percent((640, 400))), ((0, 0, 100, 80), 100));
        let v = View::new(&info(4000, 3000));
        let (part, want) = v.read((800, 500));
        assert_eq!((part, want), ((0, 0, 4000, 3000), Want { x: 0, y: 0, w: 4000, h: 3000, to_w: 666, to_h: 500 }));
        assert_eq!(v.percent((800, 500)), 17);
        for room in [(1, 1), (3, 900), (900, 3), (0, 0)] { let k = kept(&v, room, 4000, 3000); assert!(v.does(&k, room), "{room:?}"); let _ = v.draw(&k, room); }
        let long = View::new(&info(100_000, 1));
        assert_eq!(long.read((500, 500)).1, Want { x: 0, y: 0, w: 100_000, h: 1, to_w: 500, to_h: 1 });
    }

    #[test]
    fn what_is_shown_when_the_folder_changes() {
        let names = |n: &[&str]| { let mut n: Vec<String> = n.iter().map(|n| n.to_string()).collect(); sorted(&mut n); n };
        let all = names(&["b10.png", "B2.png", "a.jpg", "c.bmp"]);
        assert_eq!(all, ["a.jpg", "B2.png", "b10.png", "c.bmp"]);
        assert_eq!((place(&all, "b10.png"), place(&all, "c.bmp")), (Some((2, true)), Some((3, true))));
        assert_eq!((place(&all, "b3.png"), place(&all, "0.png"), place(&all, "z.png")), (Some((2, false)), Some((0, false)), Some((3, false))));
        assert_eq!(place(&[], "a.jpg"), None);
    }

    #[test]
    fn sizes_and_moving() {
        let room = (200, 100);
        let (w, h) = (250, 240);
        let mut v = View::new(&info(w, h));
        assert_eq!(v.percent(room), 42);
        let mut seen = vec![];
        for _ in 0..6 { v.zoom(true, room); seen.push(v.percent(room)); }
        assert_eq!(seen, [50, 75, 100, 200, 400, 800]);
        v.zoom(true, room);
        assert_eq!(v.percent(room), 800, "no further");
        let p = v.part(room);
        assert_eq!((p.2, p.3), (25, 13));
        assert!(p.0 < 125 && p.0 + 25 > 125 && p.1 < 120 && p.1 + 13 > 120, "the middle is still in the middle: {p:?}");
        for _ in 0..4 { v.zoom(false, room); }
        assert_eq!(v.percent(room), 75);
        assert!(!v.fits());
        v.zoom(false, room);
        v.zoom(false, room);
        assert!(v.fits());
        v.zoom(false, room);
        assert!(v.fits(), "nor smaller than that");
        // At full size: to the corner and back, always with the right pixels, and what is kept does for a good way.
        v.full(room);
        let mut k = kept(&v, room, w, h);
        let mut reads = 0;
        for (dx, dy) in core::iter::repeat_n((-7, -9), 40).chain(core::iter::repeat_n((11, 13), 60)) {
            v.go(dx, dy, room);
            if !v.does(&k, room) { k = kept(&v, room, w, h); reads += 1; }
            let (dw, dh, px) = v.draw(&k, room);
            let p = v.part(room);
            assert_eq!((dw, dh, px.len()), (200, 100, 20_000));
            assert_eq!((px[0], px[19_999]), (p.0 << 16 | p.1 << 8 | 7, (p.0 + 199) << 16 | (p.1 + 99) << 8 | 7));
        }
        assert!(reads < 6, "{reads}");
        assert_eq!(v.part(room), (50, 140, 200, 100));
        assert!(!v.go(5, 5, room));
        assert!(v.go(-5, 0, room));
        // Larger: each pixel is a square.
        v.zoom(true, room);
        let k = kept(&v, room, w, h);
        let (dw, _, px) = v.draw(&k, room);
        assert!(px[0] == px[1] && px[0] == px[dw] && px[2] != px[1]);
    }

    #[test]
    fn small_pixels_show_more_of_it_as_large() {
        let room = (200, 100);
        for dense in [125, 150, 200, 300] {
            let of = |v: u32| v * dense / 100;
            // One that has to be made smaller is read with more pixels, as many as there are.
            let mut v = View { dense, ..View::new(&info(250, 240)) };
            assert_eq!(v.percent(room), 42);
            let k = kept(&v, room, 250, 240);
            let (w, h, px) = v.draw(&k, room);
            assert_eq!((h, px.len(), k.h), (of(100) as usize, w * h, of(100).min(240)));
            // At full size it is as large as elsewhere, and its pixels go over into each other.
            v.full(room);
            let k = kept(&v, room, 250, 240);
            let (w, h, px) = v.draw(&k, room);
            assert_eq!((w, h, v.part(room)), (of(200) as usize, of(100) as usize, (25, 70, 200, 100)));
            for (i, p) in px.iter().enumerate() {
                let (x, y) = ((i % w) as f32, (i / w) as f32);
                let at = |v: f32, from: f32| (v + 0.5) * 100.0 / dense as f32 - 0.5 + from;
                assert!(((p >> 16) as f32 - at(x, 25.0)).abs() < 1.01 && ((p >> 8 & 255) as f32 - at(y, 70.0)).abs() < 1.01, "{dense}: {x},{y} is {p:06X}");
            }
            // Larger: squares.
            v.zoom(true, room);
            let k = kept(&v, room, 250, 240);
            let (_, _, px) = v.draw(&k, room);
            assert_eq!(px[0], px[1]);
        }
    }

    #[test]
    fn turned_ones() {
        let room = (60, 90);
        let (w, h) = (240, 100);
        let mut v = View::new(&info(w, h));
        v.full(room);
        v.go(1000, 1000, room);
        for right in [true, true, true, true, false, false] {
            v.turn(right);
            let k = kept(&v, room, w, h);
            let (dw, dh, px) = v.draw(&k, room);
            assert_eq!((dw, dh), (60, 90));
            // What was in the middle is still seen, wherever that is now.
            assert!(px.contains(&(210 << 16 | 55 << 8 | 7)), "{:?}", v.turn);
        }
        assert_eq!(v.turn.quarters, 2);
        v.fit();
        assert_eq!(v.size(), (240, 100));
        v.turn(true);
        assert_eq!((v.size(), v.part(room)), ((100, 240), (0, 0, 100, 240)));
        // Much is not kept of a very large one.
        let mut v = View::new(&info(60_000, 60_000));
        v.full((1024, 760));
        let (part, want) = v.read((1024, 760));
        assert!(part.2 >= 1024 && part.3 >= 760 && want.to_w as u64 * want.to_h as u64 <= KEPT);
    }

    #[test]
    fn names_in_order() {
        let mut n: Vec<String> = ["IMG_10.jpg", "img_9.jpg", "b.png", "A.png", "IMG_010.jpg", "img_9 (2).jpg", "a.png"].iter().map(|s| s.to_string()).collect();
        sorted(&mut n);
        assert_eq!(n, ["A.png", "a.png", "b.png", "img_9 (2).jpg", "img_9.jpg", "IMG_010.jpg", "IMG_10.jpg"]);
    }
}
