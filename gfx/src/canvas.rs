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
    let ia = 255 - a;
    let rb = (((d & 0xFF00FF) * ia + (s & 0xFF00FF) * a + 0x0080_0080) >> 8) & 0xFF00FF;
    let g = (((d & 0x00FF00) * ia + (s & 0x00FF00) * a + 0x0000_8000) >> 8) & 0x00FF00;
    rb | g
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
}

impl Canvas {
    pub fn new(w: usize, h: usize, c: Color) -> Self {
        Self { w, h, px: vec![c; w * h] }
    }

    #[inline]
    pub fn blend(&mut self, x: i32, y: i32, c: Color, a: f32) {
        if x < 0 || y < 0 || x as usize >= self.w || y as usize >= self.h || a <= 0.0 {
            return;
        }
        let i = y as usize * self.w + x as usize;
        self.px[i] = if a >= 1.0 { c } else { mix(self.px[i], c, a) };
    }

    pub fn fill_rect(&mut self, x: i32, y: i32, w: i32, h: i32, c: Color, a: f32) {
        for yy in y.max(0)..(y + h).min(self.h as i32) {
            for xx in x.max(0)..(x + w).min(self.w as i32) {
                self.blend(xx, yy, c, a);
            }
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
        let y0 = floorf(bx.1).max(0.0) as i32;
        let y1 = ceilf(bx.3).min(self.h as f32) as i32;
        let x0 = floorf(bx.0).max(0.0) as i32;
        let x1 = ceilf(bx.2).min(self.w as f32) as i32;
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

    pub fn fill_rrect(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, c: Color, a: f32) {
        self.shape((x, y, x + w, y + h), |px, py| sd_rrect(px, py, x, y, w, h, r), |_, _| c, a);
    }

    pub fn fill_rrect_vgrad(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, top: Color, bot: Color, a: f32) {
        self.shape((x, y, x + w, y + h), |px, py| sd_rrect(px, py, x, y, w, h, r),
            |_, py| mix(top, bot, (py - y) / h), a);
    }

    /// Inner stroke of a rounded rectangle.
    pub fn stroke_rrect(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, sw: f32, c: Color, a: f32) {
        let hw = sw * 0.5;
        self.shape((x, y, x + w, y + h),
            |px, py| fabsf(sd_rrect(px, py, x, y, w, h, r) + hw) - hw, |_, _| c, a);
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
        let e = blur * 1.5;
        let y0 = floorf(y - e).max(0.0) as i32;
        let y1 = ceilf(y + h + e).min(self.h as f32) as i32;
        let x0 = floorf(x - e).max(0.0) as i32;
        let x1 = ceilf(x + w + e).min(self.w as f32) as i32;
        for py in y0..y1 {
            for px in x0..x1 {
                let d = sd_rrect(px as f32 + 0.5, py as f32 + 0.5, x, y, w, h, r);
                let t = 1.0 - smoothstep(-blur * 0.4, blur * 1.5, d);
                if t > 0.0 { self.blend(px, py, c, a * t * t); }
            }
        }
    }

    /// Frosted glass: blur what is underneath, clip to a rounded rect, tint.
    pub fn glass(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, radius: usize, tint: Color, ta: f32) {
        let x0 = (floorf(x).max(0.0) as usize).min(self.w);
        let y0 = (floorf(y).max(0.0) as usize).min(self.h);
        let x1 = (ceilf(x + w) as usize).min(self.w);
        let y1 = (ceilf(y + h) as usize).min(self.h);
        if x1 <= x0 || y1 <= y0 { return; }
        let tmp = self.blur_region(x0, y0, x1, y1, radius);
        self.glass_pre(x, y, w, h, r, &tmp, x0, y0, x1 - x0, tint, ta);
    }

    /// Copy of a region, box-blurred three times (approximately Gaussian).
    pub fn blur_region(&self, x0: usize, y0: usize, x1: usize, y1: usize, radius: usize) -> Vec<u32> {
        let (x1, y1) = (x1.min(self.w), y1.min(self.h));
        let (rw, rh) = (x1.saturating_sub(x0), y1.saturating_sub(y0));
        let mut tmp = Vec::with_capacity(rw * rh);
        for yy in y0..y1 { tmp.extend_from_slice(&self.px[yy * self.w + x0..yy * self.w + x1]); }
        for _ in 0..3 { box_blur(&mut tmp, rw, rh, radius); }
        tmp
    }

    /// Glass using an already-blurred backdrop (`blurred` covers a region
    /// starting at bx0,by0 with row width bw).
    pub fn glass_pre(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, blurred: &[u32], bx0: usize, by0: usize, bw: usize,
                     tint: Color, ta: f32) {
        let x0 = (floorf(x).max(bx0 as f32) as usize).min(self.w);
        let y0 = (floorf(y).max(by0 as f32) as usize).min(self.h);
        let x1 = (ceilf(x + w) as usize).min(self.w).min(bx0 + bw);
        let bh = if bw == 0 { 0 } else { blurred.len() / bw };
        let y1 = (ceilf(y + h) as usize).min(self.h).min(by0 + bh);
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
                    let i = yy * self.w + xx;
                    self.px[i] = if cov >= 1.0 { g } else { blend_u8(self.px[i], g, (cov * 255.0) as u32) };
                }
            }
        }
    }

    /// Copies `src` onto this canvas at (dx, dy), using `mask` (0..255) as
    /// coverage. Used to composite cached window bodies with rounded corners.
    pub fn blit_masked(&mut self, src: &Canvas, mask: &[u8], dx: i32, dy: i32) {
        for sy in 0..src.h {
            let ty = dy + sy as i32;
            if ty < 0 || ty >= self.h as i32 { continue; }
            let sx0 = (-dx).max(0) as usize;
            let sx1 = (self.w as i32 - dx).min(src.w as i32).max(0) as usize;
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
        for sy in 0..ah {
            let ty = dy + sy as i32;
            if ty < 0 || ty >= self.h as i32 { continue; }
            let in_hole_row = sy >= hole.1 && sy < hole.3;
            let drow = ty as usize * self.w;
            let sx0 = (-dx).max(0) as usize;
            let sx1 = (self.w as i32 - dx).min(aw as i32).max(0) as usize;
            let mut sx = sx0;
            while sx < sx1 {
                if in_hole_row && sx == hole.0 { sx = hole.2.max(sx + 1); continue; }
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
        for sy in 0..sh {
            let ty = dy + sy as i32;
            if ty < 0 || ty >= self.h as i32 { continue; }
            for sx in 0..sw {
                let tx = dx + sx as i32;
                if tx < 0 || tx >= self.w as i32 { continue; }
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
        let (x1, y1) = (x1.min(self.w).min(src.w), y1.min(self.h).min(src.h));
        if x0 >= x1 { return; }
        for y in y0..y1 {
            let o = y * self.w;
            self.px[o + x0..o + x1].copy_from_slice(&src.px[y * src.w + x0..y * src.w + x1]);
        }
    }

    pub fn blit_from(&mut self, src: &Canvas) {
        self.px.copy_from_slice(&src.px);
    }
}

/// Separable box blur, in place.
pub fn box_blur(buf: &mut [u32], w: usize, h: usize, r: usize) {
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
