//! How a stored picture is turned to be seen.
use alloc::vec;
use alloc::vec::Vec;

/// First mirrored (left for right), then turned to the right by so many quarters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Turn { pub mirrored: bool, pub quarters: u8 }

impl Turn {
    pub const NONE: Turn = Turn { mirrored: false, quarters: 0 };
    /// What a camera writes into its files: 1 to 8.
    pub fn from_exif(n: u16) -> Turn {
        let (mirrored, quarters) = match n { 2 => (true, 0), 3 => (false, 2), 4 => (true, 2), 5 => (true, 3), 6 => (false, 1), 7 => (true, 1), 8 => (false, 3), _ => (false, 0) };
        Turn { mirrored, quarters }
    }
    /// Turned further by that many quarters to the right.
    pub fn more(self, quarters: u8) -> Turn { Turn { quarters: (self.quarters + quarters) % 4, ..self } }
    /// The size it is seen in.
    pub fn size(self, w: u32, h: u32) -> (u32, u32) { if self.quarters % 2 == 0 { (w, h) } else { (h, w) } }
    /// The place in the stored picture (`w` x `h`) of what is seen at `x`, `y`.
    pub(crate) fn stored(self, x: u32, y: u32, w: u32, h: u32) -> (u32, u32) {
        let (sx, sy) = match self.quarters % 4 { 0 => (x, y), 1 => (y, h - 1 - x), 2 => (w - 1 - x, h - 1 - y), _ => (w - 1 - y, x) };
        (if self.mirrored { w - 1 - sx } else { sx }, sy)
    }
    /// The part of the stored picture (`w` x `h`) that is seen as `(x, y, pw, ph)`, which has to be inside.
    pub fn part(self, (x, y, pw, ph): (u32, u32, u32, u32), w: u32, h: u32) -> (u32, u32, u32, u32) {
        let (a, b) = (self.stored(x, y, w, h), self.stored(x + pw - 1, y + ph - 1, w, h));
        (a.0.min(b.0), a.1.min(b.1), a.0.abs_diff(b.0) + 1, a.1.abs_diff(b.1) + 1)
    }
    /// `px` (three bytes a pixel, `w` x `h`) as it is seen.
    pub fn apply(self, px: Vec<u8>, w: u32, h: u32) -> Vec<u8> {
        if self == Turn::NONE || px.len() != w as usize * h as usize * 3 { return px; }
        let (tw, th) = self.size(w, h);
        let mut out = vec![0u8; px.len()];
        for (y, row) in out.chunks_exact_mut(tw as usize * 3).enumerate().take(th as usize) {
            for (x, o) in row.chunks_exact_mut(3).enumerate() {
                let (sx, sy) = self.stored(x as u32, y as u32, w, h);
                let at = (sy as usize * w as usize + sx as usize) * 3;
                o.copy_from_slice(&px[at..at + 3]);
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_eight_ways_a_camera_is_held() {
        // Two rows of three: 1 2 3 / 4 5 6.
        let px: Vec<u8> = (1..=6u8).flat_map(|n| [n, 0, 0]).collect();
        let seen = |n: u16| -> Vec<u8> { Turn::from_exif(n).apply(px.clone(), 3, 2).chunks(3).map(|p| p[0]).collect() };
        for (n, want) in [(1, [1, 2, 3, 4, 5, 6]), (2, [3, 2, 1, 6, 5, 4]), (3, [6, 5, 4, 3, 2, 1]), (4, [4, 5, 6, 1, 2, 3]),
                          (5, [1, 4, 2, 5, 3, 6]), (6, [4, 1, 5, 2, 6, 3]), (7, [6, 3, 5, 2, 4, 1]), (8, [3, 6, 2, 5, 1, 4]), (0, [1, 2, 3, 4, 5, 6]), (99, [1, 2, 3, 4, 5, 6])] {
            assert_eq!(seen(n), want, "{n}");
            let t = Turn::from_exif(n);
            assert_eq!(t.more(3).more(1), t);
            // Any part of what is seen comes from the part that `part` names.
            let (tw, th) = t.size(3, 2);
            let whole = t.apply(px.clone(), 3, 2);
            for x in 0..tw { for y in 0..th { for pw in 1..=tw - x { for ph in 1..=th - y {
                let (sx, sy, sw, sh) = t.part((x, y, pw, ph), 3, 2);
                let cut: Vec<u8> = (sy..sy + sh).flat_map(|r| px[(r * 3 + sx) as usize * 3..(r * 3 + sx + sw) as usize * 3].to_vec()).collect();
                let want: Vec<u8> = (y..y + ph).flat_map(|r| whole[(r * tw + x) as usize * 3..(r * tw + x + pw) as usize * 3].to_vec()).collect();
                assert_eq!(t.apply(cut, sw, sh), want);
            } } } }
        }
    }
}
