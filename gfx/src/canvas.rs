//! Software rasteriser. Colours are 0x00RRGGBB; shapes are anti-aliased via
//! signed distance fields.
use alloc::vec;
use alloc::vec::Vec;
use libm::{ceilf, fabsf, floorf, sqrtf};

pub type Color = u32;

pub const fn rgb(r: u8, g: u8, b: u8) -> Color {
    ((r as u32) << 16) | ((g as u32) << 8) | b as u32
}

#[inline]
pub fn mix(a: Color, b: Color, t: f32) -> Color {
    let t = t.clamp(0.0, 1.0);
    let ch = |s: u32| {
        let x = ((a >> s) & 0xFF) as f32;
        let y = ((b >> s) & 0xFF) as f32;
        ((x + (y - x) * t + 0.5) as u32).min(255) << s
    };
    ch(16) | ch(8) | ch(0)
}

/// Integer blend, a in 0..=255.
#[inline]
pub fn blend_u8(d: u32, s: u32, a: u32) -> u32 {
    let a = a.min(255);
    let ia = 255 - a;
    // Exact rounded division by 255, preserving both alpha endpoints.
    let channel = |shift: u32| {
        let n = ((d >> shift) & 255) * ia + ((s >> shift) & 255) * a;
        let t = n + 128;
        ((t + (t >> 8)) >> 8) << shift
    };
    channel(16) | channel(8) | channel(0)
}

/// Additive "screen" blend used for light (aurora glow).
#[inline]
pub fn screen(a: Color, b: Color, t: f32) -> Color {
    let ch = |s: u32| {
        let x = ((a >> s) & 0xFF) as f32 / 255.0;
        let y = ((b >> s) & 0xFF) as f32 / 255.0 * t;
        (((1.0 - (1.0 - x) * (1.0 - y)) * 255.0 + 0.5) as u32).min(255) << s
    };
    ch(16) | ch(8) | ch(0)
}

#[inline]
pub fn sd_rrect(px: f32, py: f32, x: f32, y: f32, w: f32, h: f32, r: f32) -> f32 {
    let (hx, hy) = (w * 0.5, h * 0.5);
    let r = r.min(hx).min(hy);
    let qx = fabsf(px - (x + hx)) - (hx - r);
    let qy = fabsf(py - (y + hy)) - (hy - r);
    let (ox, oy) = (qx.max(0.0), qy.max(0.0));
    sqrtf(ox * ox + oy * oy) + qx.max(qy).min(0.0) - r
}

#[inline]
fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

pub struct Canvas {
    pub w: usize,
    pub h: usize,
    pub px: Vec<u32>,
    /// Drawing is limited to `[x0, x1) x [y0, y1)` (the whole canvas unless [`Canvas::set_clip`] narrowed it).
    /// Every drawing operation below honours it, pixel for pixel: a clipped draw leaves the same pixels inside
    /// the clip as an unclipped one, and touches none outside it. Reads (`blur_region`) are not clipped.
    clip: (usize, usize, usize, usize),
    /// Turned round (see [`Canvas::turn`]): the columns that are, from the left; 0: none.
    turned: usize,
    /// Effects turned off for what is drawn here: `flat` draws glass as a plain tint over what is beneath (no
    /// blur), `no_shadows` skips soft shadows.
    pub flat: bool,
    pub no_shadows: bool,
}

impl Canvas {
    pub fn new(w: usize, h: usize, c: Color) -> Self {
        Self { w, h, px: vec![c; w * h], clip: (0, 0, w, h), turned: 0, flat: false, no_shadows: false }
    }

    /// Limits drawing to the rectangle `(x0, y0, x1, y1)` (clamped to the canvas), or lifts the limit.
    pub fn set_clip(&mut self, r: Option<(usize, usize, usize, usize)>) {
        self.clip = match r {
            Some((x0, y0, x1, y1)) => {
                let (x1, y1) = (x1.min(self.wide()), y1.min(self.h));
                let (x0, y0) = (x0.min(x1), y0.min(y1));
                if self.turned == 0 { (x0, y0, x1, y1) } else { (self.turned - x1, y0, self.turned - x0, y1) }
            }
            None => (0, 0, self.w, self.h),
        };
    }
    pub fn clip(&self) -> (usize, usize, usize, usize) {
        let ((x0, y0, x1, y1), t) = (self.clip, self.turned);
        if t == 0 { self.clip } else { (t.saturating_sub(x1), y0, t.saturating_sub(x0), y1) }
    }
    fn clipped(&self) -> bool { self.clip != (0, 0, self.w, self.h) }

    /// Turns what is drawn from here on round, for a language written from the right: over the first `w` columns what is said to
    /// go at x goes as far from the right end as x is from the left one. Shapes come out as their mirror images; text and sprites stay
    /// the right way round, in the place that is turned ([`Canvas::upright`] does the same for other things). Clips count the same
    /// way as what is drawn. 0 for a canvas that is not turned.
    pub fn turn(&mut self, w: usize) { self.turned = w.min(self.w); }
    pub fn is_turned(&self) -> bool { self.turned != 0 }
    /// Draws with the first `w` columns turned round, and after that as before.
    pub fn turned<R>(&mut self, w: usize, draw: impl FnOnce(&mut Canvas) -> R) -> R {
        let was = (self.turned, self.clip);
        self.turn(w);
        let r = draw(self);
        (self.turned, self.clip) = was;
        r
    }
    /// Draws inside `r`, and after that inside what it was before. (`clip` does not tell all of that while only a part of a wider
    /// canvas is turned: what lies beside the part has no place counted from its right side.)
    pub fn within<R>(&mut self, r: (usize, usize, usize, usize), draw: impl FnOnce(&mut Canvas) -> R) -> R {
        let was = self.clip;
        self.set_clip(Some(r));
        let out = draw(self);
        self.clip = was;
        out
    }
    /// Draws something `w` wide at `x` the right way round also when the canvas is turned; `draw` is given where that is.
    pub fn upright<R>(&mut self, x: f32, w: f32, draw: impl FnOnce(&mut Canvas, f32) -> R) -> R {
        let was = core::mem::take(&mut self.turned);
        let r = draw(self, if was == 0 { x } else { was as f32 - x - w });
        self.turned = was;
        r
    }
    /// The columns that can be drawn to.
    fn wide(&self) -> usize { if self.turned == 0 { self.w } else { self.turned } }
    /// Where in a row what is drawn at `x` goes.
    #[inline]
    fn col(&self, x: usize) -> usize { if self.turned == 0 { x } else { self.turned - 1 - x } }

    #[inline]
    pub fn blend(&mut self, x: i32, y: i32, c: Color, a: f32) {
        let (cx0, cy0, cx1, cy1) = self.clip();
        if x < cx0 as i32 || y < cy0 as i32 || x >= cx1 as i32 || y >= cy1 as i32 || a <= 0.0 {
            return;
        }
        let i = y as usize * self.w + self.col(x as usize);
        self.px[i] = if a >= 1.0 { c } else { mix(self.px[i], c, a) };
    }

    pub fn fill_rect(&mut self, x: i32, y: i32, w: i32, h: i32, c: Color, a: f32) {
        let (cx0, cy0, cx1, cy1) = self.clip();
        for yy in y.max(cy0 as i32)..(y + h).min(cy1 as i32) {
            self.span(yy, x.max(cx0 as i32), (x + w).min(cx1 as i32), c, a);
        }
    }

    /// Generic SDF shape fill within a bounding box.
    pub fn shape(
        &mut self,
        bx: (f32, f32, f32, f32),
        sdf: impl Fn(f32, f32) -> f32,
        color: impl Fn(f32, f32) -> Color,
        a: f32,
    ) {
        let (cx0, cy0, cx1, cy1) = self.clip();
        let y0 = floorf(bx.1).max(cy0 as f32) as i32;
        let y1 = ceilf(bx.3).min(cy1 as f32) as i32;
        let x0 = floorf(bx.0).max(cx0 as f32) as i32;
        let x1 = ceilf(bx.2).min(cx1 as f32) as i32;
        for py in y0..y1 {
            for px in x0..x1 {
                let (fx, fy) = (px as f32 + 0.5, py as f32 + 0.5);
                let cov = (0.5 - sdf(fx, fy)).clamp(0.0, 1.0);
                if cov > 0.0 {
                    self.blend(px, py, color(fx, fy), a * cov);
                }
            }
        }
    }

    /// Pixels `x0..x1` of row `y`, which are inside the clip, all with one colour and alpha.
    fn span(&mut self, y: i32, x0: i32, x1: i32, c: Color, a: f32) {
        if x1 <= x0 || a <= 0.0 { return; }
        let (x0, x1) = if self.turned == 0 { (x0, x1) } else { (self.turned as i32 - x1, self.turned as i32 - x0) };
        let at = y as usize * self.w;
        let row = &mut self.px[at + x0 as usize..at + x1 as usize];
        if a >= 1.0 { return row.fill(c); }
        // Neighbours mostly have the same colour, so the last answer mostly serves.
        let (mut was, mut is) = (row[0], mix(row[0], c, a));
        for p in row {
            if *p != was { (was, is) = (*p, mix(*p, c, a)); }
            *p = is;
        }
    }

    /// Draws by the distance to the edge of a rounded rectangle, up to `out` pixels outside it: `alpha` says how much
    /// of the row's `color` each distance gets, which from `deep` pixels inside on is always `within`. Only corners need
    /// a distance for every pixel: along a straight side it is one for the row, or the same in each row. The result is
    /// what a distance for every pixel gives. (Under emulation every float operation costs, and windows and cards are
    /// filled, outlined and shaded on every redraw.)
    fn rrect(&mut self, (x, y, w, h, r): (f32, f32, f32, f32, f32), out: f32, color: impl Fn(f32) -> Color, alpha: impl Fn(f32) -> f32, deep: f32, within: f32) {
        let (cx0, cy0, cx1, cy1) = self.clip();
        let y0 = floorf(y - out).max(cy0 as f32) as i32;
        let y1 = ceilf(y + h + out).min(cy1 as f32) as i32;
        let x0 = floorf(x - out).max(cx0 as f32) as i32;
        let x1 = ceilf(x + w + out).min(cx1 as f32) as i32;
        if x1 <= x0 || y1 <= y0 { return; }
        // A little deeper than needed, so that rounding cannot matter.
        let deep = deep + 1.0 / 64.0;
        let rr = r.min(w * 0.5).min(h * 0.5).max(0.0);
        // What the pixels left and right of the span get, the same in every row clear of the corners.
        let mut sides: Vec<f32> = Vec::new();
        for py in y0..y1 {
            let fy = py as f32 + 0.5;
            let c = color(fy);
            let down = (fy - y).min(y + h - fy);
            let clear = down >= rr.max(deep) + 1.0 / 64.0;
            // The span of one alpha: what lies deep enough, or is nearest to the top or bottom side.
            let from = if clear { deep } else { rr.max(down.min(deep)) + 1.0 / 64.0 };
            let s0 = ceilf(x + from - 0.5).clamp(x0 as f32, x1 as f32) as i32;
            let s1 = (floorf(x + w - from - 0.5) + 1.0).clamp(s0 as f32, x1 as f32) as i32;
            let at = |px: i32| alpha(sd_rrect(px as f32 + 0.5, fy, x, y, w, h, r));
            if clear {
                if sides.is_empty() { sides.extend((x0..s0).chain(s1..x1).map(at)); }
                for (px, &a) in (x0..s0).chain(s1..x1).zip(&sides) { self.blend(px, py, c, a); }
            } else {
                for px in (x0..s0).chain(s1..x1) { self.blend(px, py, c, at(px)); }
            }
            if s0 < s1 { self.span(py, s0, s1, c, if down >= deep { within } else { at(s0) }); }
        }
    }

    pub fn fill_rrect(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, c: Color, a: f32) {
        self.rrect((x, y, w, h, r), 0.0, |_| c, |d| a * (0.5 - d).clamp(0.0, 1.0), 0.5, a);
    }

    pub fn fill_rrect_vgrad(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, top: Color, bot: Color, a: f32) {
        self.rrect((x, y, w, h, r), 0.0, |py| mix(top, bot, (py - y) / h), |d| a * (0.5 - d).clamp(0.0, 1.0), 0.5, a);
    }

    /// Inner stroke of a rounded rectangle.
    pub fn stroke_rrect(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, sw: f32, c: Color, a: f32) {
        let hw = sw * 0.5;
        self.rrect((x, y, w, h, r), 0.0, |_| c, |d| a * (0.5 - (fabsf(d + hw) - hw)).clamp(0.0, 1.0), sw.max(0.0) + 0.5, 0.0);
    }

    pub fn fill_circle(&mut self, cx: f32, cy: f32, r: f32, c: Color, a: f32) {
        self.shape((cx - r, cy - r, cx + r, cy + r),
            |px, py| sqrtf((px - cx) * (px - cx) + (py - cy) * (py - cy)) - r, |_, _| c, a);
    }

    pub fn fill_circle_grad(&mut self, cx: f32, cy: f32, r: f32, c0: Color, c1: Color, a: f32) {
        self.shape((cx - r, cy - r, cx + r, cy + r),
            |px, py| sqrtf((px - cx) * (px - cx) + (py - cy) * (py - cy)) - r,
            |px, py| mix(c0, c1, ((px - cx) + (py - cy)) / (4.0 * r) + 0.5), a);
    }

    pub fn stroke_circle(&mut self, cx: f32, cy: f32, r: f32, sw: f32, c: Color, a: f32) {
        let e = r + sw;
        self.shape((cx - e, cy - e, cx + e, cy + e),
            |px, py| fabsf(sqrtf((px - cx) * (px - cx) + (py - cy) * (py - cy)) - r) - sw * 0.5,
            |_, _| c, a);
    }

    /// Capsule-shaped line segment.
    pub fn line(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, sw: f32, c: Color, a: f32) {
        let e = sw;
        let (dx, dy) = (x1 - x0, y1 - y0);
        let len2 = (dx * dx + dy * dy).max(1e-6);
        self.shape((x0.min(x1) - e, y0.min(y1) - e, x0.max(x1) + e, y0.max(y1) + e),
            |px, py| {
                let t = (((px - x0) * dx + (py - y0) * dy) / len2).clamp(0.0, 1.0);
                let (qx, qy) = (px - x0 - dx * t, py - y0 - dy * t);
                sqrtf(qx * qx + qy * qy) - sw * 0.5
            }, |_, _| c, a);
    }

    /// Soft drop shadow for a rounded rectangle.
    pub fn shadow(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, blur: f32, c: Color, a: f32) {
        if self.no_shadows { return; }
        let alpha = |d: f32| { let t = 1.0 - smoothstep(-blur * 0.4, blur * 1.5, d); if t > 0.0 { a * t * t } else { 0.0 } };
        self.rrect((x, y, w, h, r), blur * 1.5, |_| c, alpha, blur * 0.4, a);
    }

    /// Frosted glass: blur what is underneath, clip to a rounded rect, tint.
    pub fn glass(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, radius: usize, tint: Color, ta: f32) {
        let x0 = (floorf(x).max(0.0) as usize).min(self.wide());
        let y0 = (floorf(y).max(0.0) as usize).min(self.h);
        let x1 = (ceilf(x + w) as usize).min(self.wide());
        let y1 = (ceilf(y + h) as usize).min(self.h);
        if x1 <= x0 || y1 <= y0 { return; }
        let tmp = self.blur_region(x0, y0, x1, y1, radius);
        self.glass_pre(x, y, w, h, r, &tmp, x0, y0, x1 - x0, tint, ta);
    }

    /// Copy of a region, box-blurred three times (approximately Gaussian).
    pub fn blur_region(&self, x0: usize, y0: usize, x1: usize, y1: usize, radius: usize) -> Vec<u32> {
        let (x1, y1) = (x1.min(self.wide()), y1.min(self.h));
        let (rw, rh) = (x1.saturating_sub(x0), y1.saturating_sub(y0));
        let mut tmp = Vec::with_capacity(rw * rh);
        for yy in y0..y1 {
            let row = &self.px[yy * self.w..(yy + 1) * self.w];
            if self.turned == 0 { tmp.extend_from_slice(&row[x0..x1.max(x0)]); } else { tmp.extend((x0..x1).map(|x| row[self.col(x)])); }
        }
        if !self.flat { for _ in 0..3 { box_blur(&mut tmp, rw, rh, radius); } }
        tmp
    }

    /// Glass using an already-blurred backdrop (`blurred` covers a region
    /// starting at bx0,by0 with row width bw).
    pub fn glass_pre(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, blurred: &[u32], bx0: usize, by0: usize, bw: usize,
                     tint: Color, ta: f32) {
        let (cx0, cy0, cx1, cy1) = self.clip();
        let x0 = (floorf(x).max(bx0 as f32) as usize).max(cx0).min(cx1);
        let y0 = (floorf(y).max(by0 as f32) as usize).max(cy0).min(cy1);
        let x1 = (ceilf(x + w) as usize).min(cx1).min(bx0 + bw);
        let bh = if bw == 0 { 0 } else { blurred.len() / bw };
        let y1 = (ceilf(y + h) as usize).min(cy1).min(by0 + bh);
        let ia = (ta.clamp(0.0, 1.0) * 255.0) as u32;
        let inner = r + 1.0;
        for yy in y0..y1 {
            let fy = yy as f32 + 0.5;
            let row_inner = fy > y + inner && fy < y + h - inner;
            for xx in x0..x1 {
                let fx = xx as f32 + 0.5;
                let cov = if row_inner && fx > x + 1.0 && fx < x + w - 1.0 { 1.0 }
                    else { (0.5 - sd_rrect(fx, fy, x, y, w, h, r)).clamp(0.0, 1.0) };
                if cov > 0.0 {
                    let b = blurred[(yy - by0) * bw + (xx - bx0)];
                    let g = blend_u8(b, tint, ia);
                    let i = yy * self.w + self.col(xx);
                    self.px[i] = if cov >= 1.0 { g } else { blend_u8(self.px[i], g, (cov * 255.0) as u32) };
                }
            }
        }
    }

    /// Copies `src` onto this canvas at (dx, dy), using `mask` (0..255) as
    /// coverage. Used to composite cached window bodies with rounded corners.
    pub fn blit_masked(&mut self, src: &Canvas, mask: &[u8], dx: i32, dy: i32) {
        debug_assert!(self.turned == 0, "layers are put together as they are");
        let (cx0, cy0, cx1, cy1) = self.clip;
        for sy in 0..src.h {
            let ty = dy + sy as i32;
            if ty < cy0 as i32 || ty >= cy1 as i32 { continue; }
            let sx0 = (cx0 as i32 - dx).max(0) as usize;
            let sx1 = (cx1 as i32 - dx).min(src.w as i32).max(0) as usize;
            if sx0 >= sx1 { continue; }
            let drow = ty as usize * self.w;
            let srow = sy * src.w;
            for sx in sx0..sx1 {
                let m = mask[srow + sx] as u32;
                if m == 0 { continue; }
                let di = drow + (dx + sx as i32) as usize;
                let sp = src.px[srow + sx];
                self.px[di] = if m == 255 { sp } else { blend_u8(self.px[di], sp, m) };
            }
        }
    }

    /// Darkens by an alpha map (window shadows). Skips the hole rectangle,
    /// which is covered by the window body anyway.
    pub fn shade(&mut self, alpha: &[u8], aw: usize, dx: i32, dy: i32, hole: (usize, usize, usize, usize)) {
        let ah = if aw == 0 { 0 } else { alpha.len() / aw };
        let (cx0, cy0, cx1, cy1) = self.clip;
        for sy in 0..ah {
            let ty = dy + sy as i32;
            if ty < cy0 as i32 || ty >= cy1 as i32 { continue; }
            let in_hole_row = sy >= hole.1 && sy < hole.3;
            let drow = ty as usize * self.w;
            let sx0 = (cx0 as i32 - dx).max(0) as usize;
            let sx1 = (cx1 as i32 - dx).min(aw as i32).max(0) as usize;
            let mut sx = sx0;
            while sx < sx1 {
                if in_hole_row && sx >= hole.0 && sx < hole.2 { sx = hole.2; continue; }
                let a = alpha[sy * aw + sx] as u32;
                if a != 0 {
                    let di = drow + (dx + sx as i32) as usize;
                    self.px[di] = blend_u8(self.px[di], 0, a);
                }
                sx += 1;
            }
        }
    }

    /// Composites a premultiplied sprite.
    pub fn draw_sprite(&mut self, premul: &[u32], alpha: &[u8], sw: usize, dx: i32, dy: i32) {
        let sh = if sw == 0 { 0 } else { alpha.len() / sw };
        let dx = if self.turned == 0 { dx } else { self.turned as i32 - dx - sw as i32 };
        for sy in 0..sh {
            let ty = dy + sy as i32;
            if ty < self.clip.1 as i32 || ty >= self.clip.3 as i32 { continue; }
            for sx in 0..sw {
                let tx = dx + sx as i32;
                if tx < self.clip.0 as i32 || tx >= self.clip.2 as i32 { continue; }
                let a = alpha[sy * sw + sx] as u32;
                if a == 0 { continue; }
                let i = ty as usize * self.w + tx as usize;
                let d = self.px[i];
                let ia = 255 - a;
                let ch = |s: u32| ((((d >> s) & 255) * ia + 127) / 255 + ((premul[sy * sw + sx] >> s) & 255)).min(255) << s;
                self.px[i] = ch(16) | ch(8) | ch(0);
            }
        }
    }

    pub fn copy_rect_from(&mut self, src: &Canvas, x0: usize, y0: usize, x1: usize, y1: usize) {
        debug_assert!(self.turned == 0, "a copy is as it is");
        let (x0, y0) = (x0.max(self.clip.0), y0.max(self.clip.1));
        let (x1, y1) = (x1.min(self.clip.2).min(src.w), y1.min(self.clip.3).min(src.h));
        if x0 >= x1 { return; }
        for y in y0..y1 {
            let o = y * self.w;
            self.px[o + x0..o + x1].copy_from_slice(&src.px[y * src.w + x0..y * src.w + x1]);
        }
    }

    pub fn blit_from(&mut self, src: &Canvas) {
        if self.clipped() { let (x0, y0, x1, y1) = self.clip; return self.copy_rect_from(src, x0, y0, x1, y1); }
        self.px.copy_from_slice(&src.px);
    }
}

/// Separable box blur, in place.
pub fn box_blur(buf: &mut [u32], w: usize, h: usize, r: usize) {
    if r == 0 || w == 0 || h == 0 { return; }
    let d = (2 * r + 1) as u32;
    // Division by the window's width as a multiplication: exact for sums up to 255 * d while 255 * d * d < 2^24.
    if d <= 255 { let m = (1u32 << 24).div_ceil(d); blur_with(buf, w, h, r, |s| (s * m) >> 24) } else { blur_with(buf, w, h, r, |s| s / d) }
}

#[inline]
fn channels(c: u32) -> [u32; 3] { [(c >> 16) & 0xFF, (c >> 8) & 0xFF, c & 0xFF] }

/// `box_blur` with the division by the window's width given. The columns are done a row at a time, with one running
/// sum per column: going down each column on its own missed the cache at every pixel.
fn blur_with(buf: &mut [u32], w: usize, h: usize, r: usize, div: impl Fn(u32) -> u32 + Copy) {
    let out = |s: [u32; 3]| (div(s[0]) << 16) | (div(s[1]) << 8) | div(s[2]);
    let step = |s: &mut [u32; 3], add: u32, sub: u32| {
        let (a, b) = (channels(add), channels(sub));
        for k in 0..3 { s[k] = s[k] + a[k] - b[k]; }
    };
    let mut line = vec![0u32; w];
    for row in buf.chunks_exact_mut(w).take(h) {
        line.copy_from_slice(row);
        let at = |i: isize| line[i.clamp(0, w as isize - 1) as usize];
        let mut s = [0u32; 3];
        for i in -(r as isize)..=(r as isize) { step(&mut s, at(i), 0); }
        for (i, px) in row.iter_mut().enumerate() {
            *px = out(s);
            step(&mut s, at(i as isize + r as isize + 1), at(i as isize - r as isize));
        }
    }
    let mut sums = vec![[0u32; 3]; w];
    for i in -(r as isize)..=(r as isize) {
        let y = i.clamp(0, h as isize - 1) as usize;
        for (s, &c) in sums.iter_mut().zip(&buf[y * w..(y + 1) * w]) { step(s, c, 0); }
    }
    // The rows as they were, from `r` above the current one: they still have to leave the sums.
    let kept = (r + 1).min(h);
    let mut ring = vec![0u32; kept * w];
    for y in 0..h {
        let slot = y % kept * w;
        ring[slot..slot + w].copy_from_slice(&buf[y * w..(y + 1) * w]);
        let gone = y.saturating_sub(r) % kept * w;
        let (done, rest) = buf.split_at_mut((y + 1) * w);
        let row = &mut done[y * w..];
        let next = (y + r + 1).min(h - 1);
        let add = if next == y { &ring[slot..slot + w] } else { &rest[(next - y - 1) * w..(next - y) * w] };
        for (((px, s), &a), &b) in row.iter_mut().zip(sums.iter_mut()).zip(add).zip(&ring[gone..gone + w]) {
            *px = out(*s);
            step(s, a, b);
        }
    }
}

/// Mixes every pixel of `px` with `b` at `t`, as `mix` does it, by table: the same for each of the 256 values.
pub fn mix_all(px: &mut [u32], b: Color, t: f32) {
    let table: Vec<u32> = (0..256u32).map(|v| mix(v * 0x01_0101, b, t)).collect();
    for p in px.iter_mut() {
        let [r, g, b] = channels(*p);
        *p = (table[r as usize] & 0xFF0000) | (table[g as usize] & 0x00FF00) | (table[b as usize] & 0x0000FF);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Turned round, every shape is the mirror image of what it is otherwise, in parts and next to columns that are not turned.
    #[test]
    fn a_turned_canvas_is_a_mirror() {
        let draw = |cv: &mut Canvas| {
            cv.fill_rect(3, 2, 20, 9, 0x123456, 1.0);
            cv.fill_rect(-4, 30, 9, 5, 0x654321, 0.5);
            cv.fill_rrect(10.5, 8.0, 40.0, 22.0, 6.0, 0x20A0F0, 0.8);
            cv.fill_rrect_vgrad(60.0, 4.0, 30.0, 30.0, 8.0, 0xFF0000, 0x0000FF, 1.0);
            cv.stroke_rrect(8.0, 40.0, 60.0, 14.0, 5.0, 2.0, 0x00FF00, 1.0);
            cv.fill_circle(80.0, 44.0, 9.0, 0x777777, 1.0);
            cv.stroke_circle(20.0, 44.0, 7.0, 2.0, 0xABCDEF, 0.9);
            cv.line(5.0, 50.0, 90.0, 12.0, 3.0, 0xFFFF00, 1.0);
            cv.shadow(30.0, 20.0, 20.0, 10.0, 4.0, 6.0, 0, 0.6);
            cv.glass(12.0, 12.0, 50.0, 30.0, 8.0, 4, 0x808080, 0.3);
            let was = cv.clip();
            cv.set_clip(Some((40, 10, 70, 90)));
            assert_eq!(cv.clip(), (40, 10, 70, 60));
            cv.fill_rrect(30.0, 0.0, 30.0, 40.0, 3.0, 0xDDDDDD, 0.4);
            cv.set_clip(Some(was));
            cv.blend(97, 58, 0x010203, 1.0);
        };
        let (mut one, mut two) = (Canvas::new(100, 60, 0x303030), Canvas::new(130, 60, 0x303030));
        draw(&mut one);
        two.turned(100, draw);
        assert!(!two.is_turned() && two.clip() == (0, 0, 130, 60));
        for y in 0..60 { for x in 0..130 {
            let (a, b) = (if x < 100 { one.px[y * 100 + 99 - x] } else { 0x303030 }, two.px[y * 130 + x]);
            // (Half a pixel is rounded to the other side in places.)
            assert!((0..3).all(|k| ((a >> (8 * k)) & 255).abs_diff((b >> (8 * k)) & 255) <= 2), "{x},{y}: {a:06x} {b:06x}");
        } }
    }

    #[test]
    fn sprites_and_what_is_upright_keep_their_sides() {
        let mut cv = Canvas::new(20, 1, 0);
        cv.turn(20);
        // Three pixels from the third column on, so that they end before the third from the right.
        cv.draw_sprite(&[1, 2, 3], &[255; 3], 3, 2, 0);
        assert_eq!(cv.px[15..18], [1, 2, 3]);
        let at = cv.upright(2.0, 3.0, |cv, x| { assert!(!cv.is_turned()); cv.fill_rect(x as i32, 0, 1, 1, 9, 1.0); x });
        assert!(cv.is_turned() && at == 15.0 && cv.px[15] == 9);
        cv.set_clip(Some((0, 0, 4, 1)));
        assert_eq!(cv.clip(), (0, 0, 4, 1));
        cv.upright(0.0, 20.0, |cv, _| assert_eq!(cv.clip(), (16, 0, 20, 1)));
    }

    /// The blur as first written, a pixel at a time.
    fn plain_blur(buf: &mut [u32], w: usize, h: usize, r: usize) {
        if r == 0 || w == 0 || h == 0 { return; }
        let mut line: Vec<u32> = vec![0; w.max(h)];
        let pass = |get: &dyn Fn(usize) -> u32, n: usize, out: &mut [u32]| {
            let (mut sr, mut sg, mut sb) = (0u32, 0u32, 0u32);
            let at = |i: isize| get(i.clamp(0, n as isize - 1) as usize);
            for i in -(r as isize)..=(r as isize) {
                let c = at(i);
                sr += (c >> 16) & 0xFF; sg += (c >> 8) & 0xFF; sb += c & 0xFF;
            }
            let d = (2 * r + 1) as u32;
            for i in 0..n {
                out[i] = ((sr / d) << 16) | ((sg / d) << 8) | (sb / d);
                let add = at(i as isize + r as isize + 1);
                let sub = at(i as isize - r as isize);
                sr = sr + ((add >> 16) & 0xFF) - ((sub >> 16) & 0xFF);
                sg = sg + ((add >> 8) & 0xFF) - ((sub >> 8) & 0xFF);
                sb = sb + (add & 0xFF) - (sub & 0xFF);
            }
        };
        for y in 0..h {
            let row: Vec<u32> = buf[y * w..(y + 1) * w].to_vec();
            pass(&|i| row[i], w, &mut line[..w]);
            buf[y * w..(y + 1) * w].copy_from_slice(&line[..w]);
        }
        for x in 0..w {
            let col: Vec<u32> = (0..h).map(|y| buf[y * w + x]).collect();
            pass(&|i| col[i], h, &mut line[..h]);
            for y in 0..h { buf[y * w + x] = line[y]; }
        }
    }

    /// Rounded rectangles as first written, a distance for every pixel.
    fn plain(cv: &mut Canvas, how: u32, (x, y, w, h, r): (f32, f32, f32, f32, f32), v: f32, c: Color, d: Color, a: f32) {
        let sd = |px, py| sd_rrect(px, py, x, y, w, h, r);
        match how {
            0 => cv.shape((x, y, x + w, y + h), sd, |_, _| c, a),
            1 => cv.shape((x, y, x + w, y + h), sd, |_, py| mix(c, d, (py - y) / h), a),
            2 => cv.shape((x, y, x + w, y + h), |px, py| fabsf(sd(px, py) + v * 0.5) - v * 0.5, |_, _| c, a),
            _ => {
                let e = v * 1.5;
                let (cx0, cy0, cx1, cy1) = cv.clip;
                for py in floorf(y - e).max(cy0 as f32) as i32..ceilf(y + h + e).min(cy1 as f32) as i32 {
                    for px in floorf(x - e).max(cx0 as f32) as i32..ceilf(x + w + e).min(cx1 as f32) as i32 {
                        let t = 1.0 - smoothstep(-v * 0.4, v * 1.5, sd(px as f32 + 0.5, py as f32 + 0.5));
                        if t > 0.0 { cv.blend(px, py, c, a * t * t); }
                    }
                }
            }
        }
    }

    /// Knowing the inside changes no pixel: any place and size (also outside the picture), radii larger than the shape,
    /// strokes thicker than it, gradients, shadows and clips.
    #[test]
    fn rounded_rectangles_match_per_pixel() {
        let mut n = 0x9E37_79B9u32;
        let mut next = move |k: u32| { n ^= n << 13; n ^= n >> 17; n ^= n << 5; n % k };
        for round in 0..3000 {
            let (w, h) = (1 + next(90) as usize, 1 + next(90) as usize);
            let mut cv = Canvas::new(w, h, 0);
            for p in cv.px.iter_mut() { *p = if next(4) == 0 { next(1 << 24) } else { 0x20_4060 }; }
            if next(3) == 0 { let (x, y) = (next(90) as usize, next(90) as usize); cv.set_clip(Some((x, y, x + next(60) as usize, y + next(60) as usize))); }
            // Whole and half pixels as the desktop has them, and any fraction.
            let mut at = |k: u32| match next(3) { 0 => next(k) as f32, 1 => next(k) as f32 + 0.5, _ => next(k * 64) as f32 / 61.0 };
            let (x, y, rw, rh, r, v) = (at(110) - 20.0, at(110) - 20.0, at(120), at(120), at(24), at(14));
            let (how, c, d) = (next(4), next(1 << 24), next(1 << 24));
            let a = [1.0, 0.97, 0.38, 0.06, 0.0][next(5) as usize];
            let mut want = Canvas { px: cv.px.clone(), ..Canvas::new(w, h, 0) };
            want.clip = cv.clip;
            plain(&mut want, how, (x, y, rw, rh, r), v, c, d, a);
            match how {
                0 => cv.fill_rrect(x, y, rw, rh, r, c, a), 1 => cv.fill_rrect_vgrad(x, y, rw, rh, r, c, d, a),
                2 => cv.stroke_rrect(x, y, rw, rh, r, v, c, a), _ => cv.shadow(x, y, rw, rh, r, v, c, a),
            }
            assert!(cv.px == want.px, "round {round}: how {how} at {:?} v {v} a {a}, clip {:?}", (x, y, rw, rh, r), cv.clip);
        }
    }

    /// The faster blur and tint give the same bytes as the plain ones: small and odd sizes, windows wider than the
    /// picture, and radii on both sides of the exact multiplication.
    #[test]
    fn blur_and_tint_match_per_pixel() {
        let mut x = 0x1234_5678u32;
        let mut noise = |i: usize| { x ^= x << 13; x ^= x >> 17; x ^= x << 5; if i % 7 == 0 { 0xFF_FFFF } else { x & 0xFF_FFFF } };
        for (w, h) in [(1, 1), (1, 40), (40, 1), (2, 3), (33, 17), (64, 48), (90, 301)] {
            for r in [1, 2, 5, 16, 22, 60, 127, 128, 150] {
                let pic: Vec<u32> = (0..w * h).map(&mut noise).collect();
                let (mut a, mut b) = (pic.clone(), pic);
                box_blur(&mut a, w, h, r);
                plain_blur(&mut b, w, h, r);
                assert!(a == b, "{}x{} radius {}", w, h, r);
            }
        }
        // Full windows of white: the largest sums.
        for r in 1..=140 { let mut a = vec![0xFF_FFFFu32; 300]; box_blur(&mut a, 300, 1, r); assert!(a.iter().all(|&c| c == 0xFF_FFFF)); }
        let mut a: Vec<u32> = (0..5000).map(&mut noise).collect();
        let b: Vec<u32> = a.iter().map(|&c| mix(c, 0x0B_1020, 0.38)).collect();
        mix_all(&mut a, 0x0B_1020, 0.38);
        assert!(a == b);
    }

    /// The rounded rectangles that skip the distance function where coverage is known draw exactly what the
    /// plain per-pixel version draws, at fractional places, sizes, radii, strokes and clips.
    #[test]
    fn rrect_shortcuts_match_per_pixel() {
        let cases = [(0.0, 0.0, 600.0, 430.0, 12.0, 1.0), (3.3, 7.6, 41.2, 19.9, 8.0, 1.5), (10.5, 2.25, 5.0, 60.0, 30.0, 2.0),
            (-4.0, -3.0, 50.0, 40.0, 0.0, 1.0), (20.7, 11.1, 1.2, 0.8, 4.0, 0.5), (5.0, 5.0, 90.0, 90.0, 45.0, 6.0),
            // Wholly outside the canvas or the clip, and empty.
            (200.0, 10.0, 40.0, 30.0, 8.0, 1.0), (-90.0, -80.0, 40.0, 30.0, 8.0, 1.0), (60.0, 60.0, 30.0, 30.0, 6.0, 1.0),
            (10.0, 10.0, 0.0, 0.0, 4.0, 1.0), (10.0, 10.0, -5.0, 8.0, 4.0, 1.0)];
        for &(x, y, w, h, r, sw) in &cases {
            for clip in [None, Some((8, 6, 33, 29))] {
                let mut a = Canvas::new(120, 100, 0); let mut b = Canvas::new(120, 100, 0);
                for (i, p) in a.px.iter_mut().enumerate() { *p = (i as u32).wrapping_mul(2654435761) & 0xffffff; }
                b.px.copy_from_slice(&a.px);
                if let Some(c) = clip { a.clip = c; b.clip = c; }
                a.fill_rrect(x, y, w, h, r, 0x3366cc, 0.85);
                a.stroke_rrect(x, y, w, h, r, sw, 0xffffff, 0.4);
                b.shape((x, y, x + w, y + h), |px, py| sd_rrect(px, py, x, y, w, h, r), |_, _| 0x3366cc, 0.85);
                let hw = sw * 0.5;
                b.shape((x, y, x + w, y + h), |px, py| fabsf(sd_rrect(px, py, x, y, w, h, r) + hw) - hw, |_, _| 0xffffff, 0.4);
                assert!(a.px == b.px, "differs for {:?} clip {:?}", (x, y, w, h, r, sw), clip);
            }
        }
    }

    /// One scene of every drawing operation the compositor uses.
    fn scene(cv: &mut Canvas, base: &Canvas, body: &Canvas, mask: &[u8], shadow: &[u8]) {
        cv.blit_from(base);
        cv.shade(shadow, 60, 10, 12, (8, 8, 52, 40));
        cv.blit_masked(body, mask, 18, 20);
        cv.fill_rect(0, 0, 200, 16, 0x203040, 0.9);
        cv.fill_rrect(30.5, 70.2, 90.0, 30.0, 8.0, 0xff8800, 0.8);
        cv.stroke_rrect(25.0, 65.0, 100.0, 40.0, 10.0, 3.0, 0xffffff, 1.0);
        cv.fill_circle(150.0, 90.0, 20.0, 0x00ff00, 0.6);
        cv.line(5.0, 110.0, 190.0, 30.0, 2.5, 0x0000ff, 1.0);
        cv.shadow(120.0, 20.0, 50.0, 30.0, 6.0, 10.0, 0, 0.4);
        cv.glass(100.0, 60.0, 80.0, 40.0, 12.0, 4, 0x808080, 0.5);
        cv.draw_sprite(&[0x40_40_40; 64], &[128; 64], 8, 60, 50);
    }

    #[test]
    fn clipped_drawing_matches_unclipped_inside_and_touches_nothing_outside() {
        let (w, h) = (200, 120);
        let mut base = Canvas::new(w, h, 0);
        for (i, p) in base.px.iter_mut().enumerate() { *p = (i as u32).wrapping_mul(2654435761) & 0xffffff; }
        let mut body = Canvas::new(40, 30, 0x334455);
        for (i, p) in body.px.iter_mut().enumerate() { *p ^= i as u32 * 7; }
        let mask: Vec<u8> = (0..40 * 30).map(|i| [0u8, 255, 128, 255][i % 4]).collect();
        let shadow: Vec<u8> = (0..60 * 50).map(|i| (i % 251) as u8).collect();
        let mut full = Canvas::new(w, h, 0);
        scene(&mut full, &base, &body, &mask, &shadow);
        for clip in [(0, 0, w, h), (13, 7, 97, 61), (90, 50, 200, 120), (0, 100, 200, 120), (55, 0, 56, 120), (199, 119, 200, 120)] {
            let mut part = Canvas::new(w, h, 0xdead);
            part.set_clip(Some(clip));
            scene(&mut part, &base, &body, &mask, &shadow);
            // glass() blurs what is under its rectangle: that must be composed already, as the compositor ensures
            // by growing the clip to cover it. Compare outside the glass rectangle unless the clip covers it.
            let covers_glass = clip.0 <= 100 && clip.1 <= 60 && clip.2 >= 180 && clip.3 >= 100;
            for y in 0..h {
                for x in 0..w {
                    let inside = x >= clip.0 && x < clip.2 && y >= clip.1 && y < clip.3;
                    let glass = (100..180).contains(&x) && (60..100).contains(&y);
                    let i = y * w + x;
                    if !inside { assert_eq!(part.px[i], 0xdead, "drawn outside the clip at {},{} (clip {:?})", x, y, clip); }
                    else if covers_glass || !glass { assert_eq!(part.px[i], full.px[i], "differs at {},{} (clip {:?})", x, y, clip); }
                }
            }
        }
    }

    #[test]
    fn clip_is_clamped_and_lifted() {
        let mut c = Canvas::new(10, 10, 0);
        c.set_clip(Some((5, 5, 50, 50)));
        assert_eq!(c.clip(), (5, 5, 10, 10));
        c.set_clip(Some((20, 20, 30, 30)));
        c.fill_rect(0, 0, 10, 10, 1, 1.0);
        assert!(c.px.iter().all(|p| *p == 0));
        c.set_clip(None);
        c.fill_rect(0, 0, 10, 10, 1, 1.0);
        assert!(c.px.iter().all(|p| *p == 1));
    }
}

#[cfg(test)]
mod blend_accuracy_tests {
    use super::blend_u8;
    #[test]
    fn blend_matches_rounded_reference() {
        for d in 0..=255u32 {
            for s in 0..=255u32 {
                for a in [0, 1, 64, 127, 128, 192, 254, 255] {
                    let expected = (d * (255 - a) + s * a + 127) / 255;
                    assert_eq!(blend_u8(d * 0x010101, s * 0x010101, a), expected * 0x010101);
                }
            }
        }
        assert_eq!(blend_u8(0x123456, 0xABCDEF, 255), 0xABCDEF);
        assert_eq!(blend_u8(0x123456, 0xABCDEF, 0), 0x123456);
    }
}
