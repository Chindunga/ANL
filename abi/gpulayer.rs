//! A GPU layer: a picture of which the display driver shows parts over the desktop, each at a place, a size and an opacity of its
//! own. A window that is dragged, opens, closes or goes to the shelf is on one, and with it the pointer, which is over the window. A
//! step of its way then changes only these numbers: nothing under it is composed, copied or sent to the device again.
//!
//! `desktopd` says what is to be seen ([`Layer`], in its answer to `Render`), the kernel checks it and hands it with the pixels to the
//! driver (`video::layer`), and the driver blends it (`virtio-gpu`). All three use this file, and so do the tests, which look
//! with [`Layer::show`] at what comes out.

/// The most parts: a window, and the pointer over it.
pub const PARTS: usize = 2;
/// A layer as the kernel writes it for the driver.
pub const WORDS: usize = 3 + 9 * PARTS;
/// Farther than this from its corner is nothing on a screen (four of 7680 pixels beside each other, and a little).
const FAR: u32 = 7680 * 4 + 1024;

/// Left, top, right and bottom of an area of the screen.
pub type Area = (u32, u32, u32, u32);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Part {
    /// Left, top, width and height in the picture.
    pub from: (u32, u32, u32, u32),
    /// The same on the screen, which it may reach out of. It is never larger there than in the picture. No width: there is no such part.
    pub to: (i32, i32, u32, u32),
    /// How much of it shows: 255 is all.
    pub opacity: u8,
}

impl Part {
    /// Its pixels are those of the picture, one for one; otherwise the driver smooths.
    pub fn plain(&self) -> bool { (self.from.2, self.from.3) == (self.to.2, self.to.3) }
    fn fits(&self, w: u32, h: u32) -> bool {
        let ((x, y, fw, fh), (l, t, tw, th)) = (self.from, self.to);
        x.checked_add(fw).is_some_and(|r| r <= w) && y.checked_add(fh).is_some_and(|b| b <= h) && tw <= fw && th <= fh
            && l.unsigned_abs() <= FAR && t.unsigned_abs() <= FAR
    }
    /// What of it is in `area`, and the edges of the same in the picture, in pixels. None: nothing.
    pub fn within(&self, area: Area) -> Option<(Area, [f32; 4])> {
        let (l, t, w, h) = self.to;
        if self.opacity == 0 || w == 0 || h == 0 { return None; }
        // (Those of a layer that `pixels` let through are far from the ends of these numbers.)
        let edge = |at: i32, by: u32| i64::from(at) + i64::from(by);
        let (x0, y0) = (i64::from(area.0).max(i64::from(l)), i64::from(area.1).max(i64::from(t)));
        let (x1, y1) = (i64::from(area.2).min(edge(l, w)), i64::from(area.3).min(edge(t, h)));
        if x0 >= x1 || y0 >= y1 { return None; }
        let x = |v: i64| self.from.0 as f32 + (v - i64::from(l)) as f32 * self.from.2 as f32 / w as f32;
        let y = |v: i64| self.from.1 as f32 + (v - i64::from(t)) as f32 * self.from.3 as f32 / h as f32;
        Some(((x0 as u32, y0 as u32, x1 as u32, y1 as u32), [x(x0), y(y0), x(x1), y(y1)]))
    }
}

/// What the layer shows. The picture has premultiplied B8G8R8A8 pixels, row after row.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Layer {
    /// Another one whenever the pixels are others: only then are they copied.
    pub seq: u32,
    /// The picture's size.
    pub w: u32,
    pub h: u32,
    /// The later over the earlier.
    pub parts: [Part; PARTS],
}

/// The largest picture on a screen of `w` x `h` pixels. A window that fits the screen has its shadow around it and the pointer below.
pub const fn room(w: u32, h: u32) -> (u32, u32) { (w + w / 16, h + h / 8) }

impl Layer {
    /// How many pixels its picture has. None: it is larger than `room`, or a part is nowhere in it or on any screen.
    pub fn pixels(&self, room: (u32, u32)) -> Option<usize> {
        let ok = (1..=room.0.min(FAR)).contains(&self.w) && (1..=room.1.min(FAR)).contains(&self.h) && self.parts.iter().all(|p| p.fits(self.w, self.h));
        if ok { (self.w as usize).checked_mul(self.h as usize) } else { None }
    }

    pub fn words(&self) -> [u32; WORDS] {
        let mut v = [0; WORDS];
        (v[0], v[1], v[2]) = (self.w, self.h, self.seq);
        for (v, p) in v[3..].chunks_exact_mut(9).zip(&self.parts) {
            v.copy_from_slice(&[p.from.0, p.from.1, p.from.2, p.from.3, p.to.0 as u32, p.to.1 as u32, p.to.2, p.to.3, u32::from(p.opacity)]);
        }
        v
    }
    /// None: there is no layer.
    pub fn of(v: &[u32; WORDS]) -> Option<Layer> {
        if v[0] == 0 { return None; }
        let mut l = Layer { w: v[0], h: v[1], seq: v[2], ..Layer::default() };
        for (v, p) in v[3..].chunks_exact(9).zip(&mut l.parts) {
            *p = Part { from: (v[0], v[1], v[2], v[3]), to: (v[4] as i32, v[5] as i32, v[6], v[7]), opacity: u8::try_from(v[8]).ok()? };
        }
        Some(l)
    }

    /// Draws it over a screen of `w` x `h` pixels as the driver has it done (for tests and previews: slow).
    pub fn show(&self, picture: &[u32], screen: &mut [u32], w: u32, h: u32) {
        for p in &self.parts {
            let Some(((x0, y0, x1, y1), _)) = p.within((0, 0, w, h)) else { continue };
            for (y, x) in (y0..y1).flat_map(|y| (x0..x1).map(move |x| (y, x))) {
                // The middle of the pixel, in the picture.
                let at = |v: u32, to: i32, size: u32, from: u32, of: u32| from as f32 + ((v as i32 - to) as f32 + 0.5) * of as f32 / size as f32;
                let (u, v) = (at(x, p.to.0, p.to.2, p.from.0, p.from.2), at(y, p.to.1, p.to.3, p.from.1, p.from.3));
                let texel = |x: u32, y: u32| picture[(y.min(self.h - 1) * self.w + x.min(self.w - 1)) as usize].to_le_bytes();
                let c: [f32; 4] = if p.plain() { texel(u as u32, v as u32).map(f32::from) } else {
                    let (u, v) = ((u - 0.5).max(0.0), (v - 0.5).max(0.0));
                    let (x, y, fx, fy) = (u as u32, v as u32, u - u as u32 as f32, v - v as u32 as f32);
                    let (a, b, c, d) = (texel(x, y), texel(x + 1, y), texel(x, y + 1), texel(x + 1, y + 1));
                    core::array::from_fn(|i| {
                        let mix = |a: u8, b: u8, f: f32| f32::from(a) * (1.0 - f) + f32::from(b) * f;
                        mix(a[i], b[i], fx) * (1.0 - fy) + mix(c[i], d[i], fx) * fy
                    })
                };
                let c = c.map(|v| v * f32::from(p.opacity) / 255.0);
                let on = &mut screen[(y * w + x) as usize];
                let under = on.to_le_bytes();
                let over = |i: usize| (c[i] + f32::from(under[i]) * (255.0 - c[3]) / 255.0 + 0.5).min(255.0) as u8;
                *on = u32::from_le_bytes([over(0), over(1), over(2), 0]);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    extern crate std;
    use std::vec;

    fn window() -> Layer {
        let whole = Part { from: (0, 0, 40, 30), to: (-10, 5, 20, 15), opacity: 200 };
        Layer { seq: 7, w: 40, h: 36, parts: [whole, Part { from: (0, 30, 8, 6), to: (3, 4, 8, 6), opacity: 255 }] }
    }

    #[test]
    fn a_layer_arrives_as_it_was_sent() {
        assert_eq!(Layer::of(&window().words()), Some(window()));
        assert_eq!(Layer::of(&[0; WORDS]), None);
        let mut v = window().words();
        v[3 + 8] = 256;
        assert_eq!(Layer::of(&v), None);
    }

    #[test]
    fn what_is_nowhere_is_refused() {
        let ok = window();
        assert_eq!(ok.pixels((40, 36)), Some(40 * 36));
        assert_eq!((ok.pixels((39, 36)), ok.pixels((40, 35))), (None, None));
        assert_eq!(Layer { h: 0, ..ok }.pixels((99, 99)), None);
        assert_eq!(Layer { w: u32::MAX, h: 1, ..ok }.pixels((u32::MAX, u32::MAX)), None);
        let bad = |change: fn(&mut Part)| { let mut l = window(); change(&mut l.parts[0]); assert_eq!(l.pixels((99, 99)), None, "{l:?}"); };
        bad(|p| p.from.0 = 1);
        bad(|p| p.from.1 = u32::MAX);
        bad(|p| p.from.2 = 41);
        bad(|p| p.to.2 = 41);
        bad(|p| p.to.3 = u32::MAX);
        bad(|p| p.to.0 = i32::MIN);
        bad(|p| p.to.1 = FAR as i32 + 1);
    }

    #[test]
    fn an_area_gets_its_piece_of_the_picture() {
        let p = window().parts[0];
        // Half of it is left of the screen; it is half as large as in the picture.
        assert_eq!(p.within((0, 0, 100, 100)), Some(((0, 5, 10, 20), [20.0, 0.0, 40.0, 30.0])));
        assert_eq!(p.within((4, 8, 6, 9)), Some(((4, 8, 6, 9), [28.0, 6.0, 32.0, 8.0])));
        assert_eq!(p.within((10, 0, 100, 100)), None);
        assert_eq!(p.within((0, 20, 100, 100)), None);
        assert_eq!(Part { opacity: 0, ..p }.within((0, 0, 100, 100)), None);
        assert_eq!(Part::default().within((0, 0, 100, 100)), None);
        // At the ends of the numbers nothing goes wrong either.
        let far = Part { from: (0, 0, u32::MAX, 1), to: (i32::MAX, i32::MIN, u32::MAX, 1), opacity: 1 };
        assert_eq!(far.within((0, 0, u32::MAX, u32::MAX)), None);
    }

    #[test]
    fn parts_lie_over_each_other() {
        // A window of one colour at half its size and opacity, and a pixel of the pointer.
        let mut picture = vec![0xFF80_4020u32; 8 * 8];
        picture.extend([0xFFFF_FFFF; 8]);
        let l = Layer { seq: 1, w: 8, h: 9, parts: [
            Part { from: (0, 0, 8, 8), to: (2, 2, 4, 4), opacity: 128 },
            Part { from: (0, 8, 1, 1), to: (3, 3, 1, 1), opacity: 255 }] };
        let mut screen = vec![0u32; 64];
        l.show(&picture, &mut screen, 8, 8);
        assert_eq!((screen[0], screen[2 * 8 + 2], screen[3 * 8 + 3], screen[5 * 8 + 5], screen[6 * 8 + 5]), (0, 0x0040_2010, 0x00FF_FFFF, 0x0040_2010, 0));
    }
}
