//! Pictures: pixels the app supplies, made smaller to fit.
use crate::theme::Palette;
use crate::ui::{Kind, Rect, Ui, WidgetId};
use alloc::vec::Vec;
use gfx::canvas::Canvas;
use gfx::scale::Scale;
use gfx::text::{Face, Fonts};

/// The pixels of a picture: the app's, or where a GPU worker put them.
#[derive(Clone, Debug, PartialEq)]
pub enum Pixels { Own(Vec<u32>), Drawn(crate::gpu::Frame) }
impl Pixels { fn is_empty(&self) -> bool { matches!(self, Pixels::Own(v) if v.is_empty()) } }

/// The size `w` x `h` is shown at in `r`: whole, in proportion, never larger than it is.
fn fitted(w: usize, h: usize, r: Rect) -> (usize, usize) {
    let (rw, rh) = (r.w.max(0) as u64, r.h.max(0) as u64);
    let (w64, h64) = (w as u64, h as u64);
    if w64 <= rw && h64 <= rh { return (w, h); }
    if w64 * rh > h64 * rw { (rw as usize, (h64 * rw / w64).max(1).min(rh) as usize) } else { ((w64 * rh / h64).max(1).min(rw) as usize, rh as usize) }
}

/// Each pixel the average of those it stands for.
fn shrink(px: &[u32], w: usize, h: usize, to_w: usize, to_h: usize) -> Vec<u32> {
    let mut out = Vec::with_capacity(to_w * to_h);
    let span = |k: usize, from: usize, to: usize| { let a = k * from / to; (a, ((k + 1) * from / to).max(a + 1)) };
    for y in 0..to_h {
        let (y0, y1) = span(y, h, to_h);
        for x in 0..to_w {
            let (x0, x1) = span(x, w, to_w);
            let mut sum = [0u64; 3];
            for row in px.chunks_exact(w).take(y1).skip(y0) { for p in &row[x0..x1] { for (s, shift) in sum.iter_mut().zip([16, 8, 0]) { *s += (p >> shift & 0xFF) as u64; } } }
            let n = ((x1 - x0) * (y1 - y0)) as u64;
            out.push(((sum[0] / n) << 16 | (sum[1] / n) << 8 | sum[2] / n) as u32);
        }
    }
    out
}

/// How large a picture is shown: so many pixels across and down, on a screen with this scale.
pub(crate) type Shown = (usize, usize, Scale);

/// What is kept of a picture, no more than the screen can show in `r`. `fine`: it was made for the screen's own pixels.
fn kind(r: Rect, w: usize, h: usize, px: Vec<u32>, on: Scale, fine: bool) -> (Kind, Shown) {
    // Pixels there are, so the sizes are ones that can be multiplied.
    let some = !px.is_empty() && w.checked_mul(h) == Some(px.len());
    let whole = |v: usize| on.first(v as i32) as usize;
    let (sw, sh) = match (some, fine) {
        (false, _) => (0, 0),
        (_, true) => fitted(w, h, Rect::new(0, 0, on.first(r.w.max(0)), on.first(r.h.max(0)))),
        _ => { let (w, h) = fitted(w, h, r); (whole(w), whole(h)) }
    };
    if sw == 0 || sh == 0 { return (Kind::Image { px: Pixels::Own(Vec::new()), w: 0, h: 0 }, (0, 0, on)); }
    let (kw, kh) = (w.min(sw), h.min(sh));
    let px = if (kw, kh) == (w, h) { px } else { shrink(&px, w, h, kw, kh) };
    (Kind::Image { px: Pixels::Own(px), w: kw, h: kh }, (sw, sh, on))
}

impl Ui {
    /// A picture (1.2): `w` x `h` pixels, 0x00RRGGBB, row by row. It is shown whole in the middle of `r`, a point for each of them, made
    /// smaller if it has to be. `about` says what it shows; it stands there when there is no picture (no pixels, or not
    /// `w` x `h` of them).
    pub fn image(&mut self, id: WidgetId, r: Rect, w: usize, h: usize, px: Vec<u32>, about: &str) -> WidgetId {
        let id = self.add(id, Kind::Image { px: Pixels::Own(Vec::new()), w: 0, h: 0 }, r, about);
        self.set_image(id, w, h, px);
        id
    }
    /// Another picture in its place.
    pub fn set_image(&mut self, id: WidgetId, w: usize, h: usize, px: Vec<u32>) { self.put_image(id, w, h, px, false); }
    /// Another picture in its place, made for the screen (1.23): each of its pixels is one of the screen, which has
    /// [`Ui::pixels`] of them for so many points. When that changes it is shown as large as before, until the app sets it anew.
    pub fn fine_image(&mut self, id: WidgetId, w: usize, h: usize, px: Vec<u32>) { self.put_image(id, w, h, px, true); }

    /// The same with a picture that a GPU worker drew ([`Queue::frame`](crate::gpu::Queue::frame), 1.25). It is drawn from where it is, so
    /// nothing of it is copied before it is seen; it is let go when another one comes.
    pub fn set_frame(&mut self, id: WidgetId, f: crate::gpu::Frame) {
        let (w, h) = f.size();
        let Some(i) = self.image_at(id) else { return };
        let r = self.widgets[i].rect;
        let room = (self.scale.first(r.w.max(0)) as usize, self.scale.first(r.h.max(0)) as usize);
        if w == 0 || h == 0 || w > room.0 || h > room.1 { return self.put_image(id, w, h, f.pixels(), true); }
        self.put(i, Kind::Image { px: Pixels::Drawn(f), w, h }, (w, h, self.scale));
    }

    fn image_at(&self, id: WidgetId) -> Option<usize> { self.idx(id).filter(|&i| matches!(self.widgets[i].kind, Kind::Image { .. })) }
    fn put_image(&mut self, id: WidgetId, w: usize, h: usize, px: Vec<u32>, fine: bool) {
        let Some(i) = self.image_at(id) else { return };
        let (kind, shown) = kind(self.widgets[i].rect, w, h, px, self.scale, fine);
        self.put(i, kind, shown);
    }
    fn put(&mut self, i: usize, kind: Kind, shown: Shown) {
        let id = self.widgets[i].id;
        self.widgets[i].kind = kind;
        match self.shown.iter_mut().find(|s| s.0 == id) { Some(s) => s.1 = shown, None => self.shown.push((id, shown)) }
        self.touch(i);
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn draw(cv: &mut Canvas, fonts: &mut Fonts, r: Rect, about: &str, (px, w, h): (&Pixels, usize, usize), shown: Option<Shown>, size: f32, pal: &Palette) {
    if px.is_empty() {
        cv.stroke_rrect(r.x as f32, r.y as f32, r.w as f32, r.h as f32, 6.0, 1.0, pal.border, 1.0);
        let t = fonts.fit(Face::Regular, size, about, r.w as f32 - 12.0, "\u{2026}");
        fonts.draw_centered(cv, Face::Regular, size, r.x as f32 + r.w as f32 * 0.5, r.y as f32 + r.h as f32 * 0.5 + size * 0.36, &t, pal.dim, 1.0);
        return;
    }
    // From here on in the canvas's pixels.
    let s = cv.scale();
    let (sw, sh, of) = shown.unwrap_or((w, h, Scale::ONE));
    let (rx, ry) = (s.near(r.x), s.near(r.y));
    let (rw, rh) = (s.near(r.x + r.w) - rx, s.near(r.y + r.h) - ry);
    let (sw, sh) = if s == of { (sw, sh) } else {
        let as_large = |v: usize| (v * s.percent() as usize / of.percent() as usize).max(1);
        fitted(as_large(sw), as_large(sh), Rect::new(0, 0, rw, rh))
    };
    let (x0, y0) = (rx + (rw - sw as i32) / 2, ry + (rh - sh as i32) / 2);
    if (sw, sh) != (w, h) {
        let all;
        let px = match px { Pixels::Own(v) => v, Pixels::Drawn(f) => { all = f.pixels(); &all } };
        if x0 >= 0 && y0 >= 0 { cv.stretch(px, (w, h), (x0 as usize, y0 as usize, sw, sh), None); }
        return;
    }
    let clip = cv.pixel_clip();
    let (from, to) = ((clip.0 as i32 - x0).clamp(0, w as i32), (clip.2 as i32 - x0).clamp(0, w as i32));
    if from >= to { return; }
    let (from, to) = (from as usize, to as usize);
    for row in 0..h {
        let y = y0 + row as i32;
        if y < clip.1 as i32 || y >= clip.3 as i32 { continue; }
        let start = (y as usize * cv.pw).wrapping_add_signed(x0 as isize) + from;
        let there = &mut cv.px[start..start + to - from];
        match px { Pixels::Own(v) => there.copy_from_slice(&v[row * w + from..row * w + to]), Pixels::Drawn(f) => f.row(from, row, there) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn pictures_fit_whole_and_in_proportion() {
        let r = Rect::new(0, 0, 100, 50);
        assert_eq!(fitted(100, 50, r), (100, 50));
        assert_eq!(fitted(30, 20, r), (30, 20), "never larger than it is");
        assert_eq!(fitted(400, 100, r), (100, 25));
        assert_eq!(fitted(100, 400, r), (12, 50));
        assert_eq!(fitted(100_000, 1, r), (100, 1));
        assert_eq!(fitted(5, 5, Rect::new(0, 0, 0, -4)), (0, 0));
        // Two pixels of each colour become one; a middle one is their average.
        assert_eq!(shrink(&[0xFF0000, 0xFF0000, 0x0000FE, 0x000000], 4, 1, 2, 1), vec![0xFF0000, 0x00007F]);
        assert_eq!(shrink(&[1, 2, 3, 4, 5, 6, 7, 8, 9], 3, 3, 2, 2), vec![1, 2, 5, 7]);
        let plain = |w: usize, h: usize, px: Vec<u32>| kind(r, w, h, px, Scale::ONE, false).0;
        assert!(matches!(plain(3, 3, vec![0; 8]), Kind::Image { w: 0, .. }), "not the pixels it says");
        assert!(matches!(plain(usize::MAX, 2, vec![]), Kind::Image { w: 0, .. }));
        assert!(matches!(plain(200, 100, vec![7; 20_000]), Kind::Image { w: 100, h: 50, px: Pixels::Own(px) } if px.iter().all(|p| *p == 7)));
    }

    #[test]
    fn a_screen_with_small_pixels_shows_more_of_a_picture() {
        let r = Rect::new(0, 0, 100, 50);
        let on = Scale::from_percent(150).unwrap();
        let kept = |w: usize, h: usize, fine: bool| { let (k, s) = kind(r, w, h, vec![7; w * h], on, fine); let Kind::Image { w, h, px: Pixels::Own(px) } = k else { panic!() }; assert_eq!(px.len(), w * h); ((w, h), (s.0, s.1)) };
        // Shown as large as elsewhere, from as many pixels as there are and as fit.
        assert_eq!(kept(20, 10, false), ((20, 10), (30, 15)));
        assert_eq!(kept(120, 60, false), ((120, 60), (150, 75)));
        assert_eq!(kept(400, 200, false), ((150, 75), (150, 75)));
        // Made for the screen: pixel for pixel, if it fits.
        assert_eq!(kept(120, 60, true), ((120, 60), (120, 60)));
        assert_eq!(kept(150, 75, true), ((150, 75), (150, 75)));
        assert_eq!(kept(300, 150, true), ((150, 75), (150, 75)));
    }
}
