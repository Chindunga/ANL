//! Pictures: pixels the app supplies, made smaller to fit.
use crate::theme::Palette;
use crate::ui::{Kind, Rect, Ui, Widget, WidgetId};
use alloc::vec::Vec;
use gfx::canvas::Canvas;
use gfx::text::{Face, Fonts};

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

fn kind(r: Rect, w: usize, h: usize, px: Vec<u32>) -> Kind {
    // Pixels there are, so the sizes are ones that can be multiplied.
    let (sw, sh) = if px.is_empty() || w.checked_mul(h) != Some(px.len()) { (0, 0) } else { fitted(w, h, r) };
    if sw == 0 || sh == 0 { return Kind::Image { px: Vec::new(), w: 0, h: 0 }; }
    let px = if (sw, sh) == (w, h) { px } else { shrink(&px, w, h, sw, sh) };
    Kind::Image { px, w: sw, h: sh }
}

impl Ui {
    /// A picture (1.2): `w` x `h` pixels, 0x00RRGGBB, row by row. It is shown whole in the middle of `r`, made smaller
    /// if it has to be. `about` says what it shows; it stands there when there is no picture (no pixels, or not
    /// `w` x `h` of them).
    pub fn image(&mut self, id: WidgetId, r: Rect, w: usize, h: usize, px: Vec<u32>, about: &str) -> WidgetId { self.add(id, kind(r, w, h, px), r, about) }
    /// Another picture in its place.
    pub fn set_image(&mut self, id: WidgetId, w: usize, h: usize, px: Vec<u32>) {
        let Some(i) = self.idx(id).filter(|&i| matches!(self.widgets[i].kind, Kind::Image { .. })) else { return };
        self.widgets[i].kind = kind(self.widgets[i].rect, w, h, px);
        self.touch(i);
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn draw(cv: &mut Canvas, fonts: &mut Fonts, at: &Widget, px: &[u32], w: usize, h: usize, size: f32, pal: &Palette) {
    let r = at.rect;
    if px.is_empty() {
        cv.stroke_rrect(r.x as f32, r.y as f32, r.w as f32, r.h as f32, 6.0, 1.0, pal.border, 1.0);
        let t = fonts.fit(Face::Regular, size, &at.text, r.w as f32 - 12.0, "\u{2026}");
        fonts.draw_centered(cv, Face::Regular, size, r.x as f32 + r.w as f32 * 0.5, r.y as f32 + r.h as f32 * 0.5 + size * 0.36, &t, pal.dim, 1.0);
        return;
    }
    let (x0, y0) = (r.x + (r.w - w as i32) / 2, r.y + (r.h - h as i32) / 2);
    let clip = cv.clip();
    let (from, to) = ((clip.0 as i32 - x0).clamp(0, w as i32), (clip.2 as i32 - x0).clamp(0, w as i32));
    if from >= to { return; }
    for (y, row) in px.chunks_exact(w).enumerate() {
        let y = y0 + y as i32;
        if y < clip.1 as i32 || y >= clip.3 as i32 { continue; }
        let start = y as usize * cv.w + (x0 + from) as usize;
        cv.px[start..start + (to - from) as usize].copy_from_slice(&row[from as usize..to as usize]);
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
        assert!(matches!(kind(r, 3, 3, vec![0; 8]), Kind::Image { w: 0, .. }), "not the pixels it says");
        assert!(matches!(kind(r, usize::MAX, 2, vec![]), Kind::Image { w: 0, .. }));
        assert!(matches!(kind(r, 200, 100, vec![7; 20_000]), Kind::Image { w: 100, h: 50, px } if px.iter().all(|p| *p == 7)));
    }
}
