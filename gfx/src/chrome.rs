//! Desktop chrome in the Aurora design language: wallpaper, pinned bar,
//! shelf, Find panel, window controls and the pointer.
use crate::desktop::Rect;
use crate::canvas::{mix, rgb, screen, Blurred, Canvas, Color};
use crate::scale::Scale;
use crate::icons::{self, AppIcon};
use crate::provider::Found;
use crate::text::{Face, Fonts};
use crate::theme::*;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use libm::{expf, sinf, sqrtf};
use intl::layout::Layout;
use udsp::{Kind, Visibility};

// ---------------------------------------------------------------- wallpaper

/// Wallpaper by index (`WALLPAPERS`): 0 Borealis, 1 Bloom, 2 Dusk. `w` x `h` pixels large, `s` of them to a point.
pub fn wallpaper_kind(kind: usize, w: usize, h: usize, s: Scale) -> Canvas {
    match kind { 1 => bloom(w, h, s), 2 => dusk(w, h, s), _ => wallpaper(w, h, s) }
}

/// "Borealis": night sky, aurora curtains, stars, a mountain ridge.
pub fn wallpaper(w: usize, h: usize, s: Scale) -> Canvas {
    let (sw, sh) = (w / 2 + 1, h / 2 + 1);
    // Every second pixel is worked out; that is so many points.
    let step = 2.0 / s.times();
    let mut small = Canvas::new(sw, sh, 0);
    let (wf, hf) = (w as f32 / s.times(), h as f32 / s.times());
    // (base y, amplitude, frequency, phase, thickness, colour, strength, centre x)
    let ribbons: [(f32, f32, f32, f32, f32, Color, f32, f32); 3] = [
        (0.66, 34.0, 0.0046, 0.6, 26.0, rgb(0x3B, 0xF7, 0xB4), 1.00, 0.22),
        (0.17, 30.0, 0.0034, 2.3, 22.0, rgb(0x2E, 0xE6, 0xC8), 0.85, 0.80),
        (0.10, 22.0, 0.0058, 4.1, 18.0, rgb(0xA7, 0x8B, 0xFA), 0.70, 0.48),
    ];
    // What depends on the column alone: each ribbon's height, rays and fade, and the ridge.
    let cols: Vec<([(f32, f32, f32); 3], f32)> = (0..sw).map(|x| {
        let fx = x as f32 * step;
        let mut i = 0.0;
        let each = ribbons.map(|r| {
            let yc = r.0 * hf + r.1 * sinf(fx * r.2 + r.3) + r.1 * 0.35 * sinf(fx * r.2 * 2.7 + r.3 * 1.9);
            let rays = 0.70 + 0.30 * sinf(fx * 0.05 + i * 1.7) * sinf(fx * 0.011 + r.3);
            i += 1.0;
            let dx = fx / wf - r.7;
            (yc, rays, 0.25 + 0.75 * expf(-(dx * dx) / 0.09))
        });
        (each, hf * 0.84 + 26.0 * sinf(fx * 0.0055 + 1.0) + 13.0 * sinf(fx * 0.017 + 0.3) + 5.0 * sinf(fx * 0.06))
    }).collect();
    for y in 0..sh {
        let fy = y as f32 * step;
        let t = fy / hf;
        let sky = mix(rgb(0x04, 0x07, 0x13), rgb(0x12, 0x1A, 0x38), t * t);
        let rock = mix(rgb(0x05, 0x08, 0x12), rgb(0x02, 0x03, 0x08), t);
        for (x, (each, ridge)) in cols.iter().enumerate() {
            let mut c = sky;
            let hash = (x as u32).wrapping_mul(73_856_093) ^ (y as u32).wrapping_mul(19_349_663);
            if hash % 1009 == 0 && t < 0.7 {
                c = screen(c, WHITE, 0.35 + (hash % 7) as f32 * 0.09);
            }
            for (r, (yc, rays, fade)) in ribbons.iter().zip(each) {
                let d = fy - yc;
                let e = if d > 0.0 { -(d / r.4) * (d / r.4) } else { d / (r.4 * 4.5) };
                // Light under 0.0015 of full moves no channel by half a step.
                if e < -6.5 { continue; }
                c = screen(c, r.5, rays * expf(e) * r.6 * fade);
            }
            if fy > ridge - 1.5 {
                let k = ((fy - ridge + 1.5) / 3.0).clamp(0.0, 1.0);
                c = mix(c, rock, k);
            }
            small.px[y * sw + x] = c;
        }
    }
    upscale2(&small, w, h).with_scale(s)
}

/// Bilinear 2x upscale of a half-resolution render.
fn upscale2(small: &Canvas, w: usize, h: usize) -> Canvas {
    let (sw, sh) = (small.w, small.h);
    let mut out = Canvas::new(w, h, 0);
    // Halfway between two colours, rounded up, in each channel: what `mix` gives at 0.5.
    let half = |a: u32, b: u32| (a | b) - (((a ^ b) >> 1) & 0x7F_7F7F);
    for (y, row) in out.px.chunks_exact_mut(w.max(1)).enumerate() {
        let (y0, y1) = (y / 2, (y / 2 + 1).min(sh - 1));
        let (upper, lower) = (&small.px[y0 * sw..(y0 + 1) * sw], &small.px[y1 * sw..(y1 + 1) * sw]);
        for (x, px) in row.iter_mut().enumerate() {
            let (x0, x1) = (x / 2, (x / 2 + 1).min(sw - 1));
            let across = |r: &[u32]| if x % 2 == 0 { r[x0] } else { half(r[x0], r[x1]) };
            *px = if y % 2 == 0 { across(upper) } else { half(across(upper), across(lower)) };
        }
    }
    out
}

fn smooth(e0: f32, e1: f32, x: f32) -> f32 { let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0); t * t * (3.0 - 2.0 * t) }

/// "Bloom": a pale sky with layered silk ribbons in blue, violet and cyan.
pub fn bloom(w: usize, h: usize, s: Scale) -> Canvas {
    let (sw, sh) = (w / 2 + 1, h / 2 + 1);
    // Every second pixel is worked out; that is so many points.
    let step = 2.0 / s.times();
    let mut small = Canvas::new(sw, sh, 0);
    let (wf, hf) = (w as f32 / s.times(), h as f32 / s.times());
    // (centre y, amplitude, frequency, phase, half thickness, deep, light)
    let ribbons: [(f32, f32, f32, f32, f32, Color, Color); 4] = [
        (0.78, 0.10, 0.0036, 0.4, 0.150, rgb(0x1E, 0x3A, 0xBA), rgb(0x7D, 0xB4, 0xFF)),
        (0.60, 0.13, 0.0030, 2.1, 0.120, rgb(0x6D, 0x3B, 0xE0), rgb(0xC0, 0xA2, 0xFF)),
        (0.42, 0.11, 0.0042, 4.0, 0.085, rgb(0x0E, 0x8F, 0xC9), rgb(0x8A, 0xF0, 0xF6)),
        (0.24, 0.09, 0.0034, 1.2, 0.060, rgb(0xE2, 0x5F, 0xB8), rgb(0xFF, 0xC4, 0xE6)),
    ];
    // What depends on the column alone: each ribbon's centre and half thickness.
    let cols: Vec<[(f32, f32); 4]> = (0..sw).map(|x| {
        let fx = x as f32 * step;
        ribbons.map(|r| ((r.0 + r.1 * sinf(fx * r.2 + r.3) + r.1 * 0.4 * sinf(fx * r.2 * 2.3 + r.3 * 1.7)) * hf,
            r.4 * hf * (0.75 + 0.25 * sinf(fx * r.2 * 1.3 + r.3 * 2.0))))
    }).collect();
    for y in 0..sh {
        for (x, each) in cols.iter().enumerate() {
            let (fx, fy) = (x as f32 * step, y as f32 * step);
            let (u, v) = (fx / wf, fy / hf);
            let glow = expf(-(((u - 0.28) * (u - 0.28)) * 5.0 + ((v - 0.18) * (v - 0.18)) * 9.0));
            let mut c = mix(rgb(0xB9, 0xD6, 0xFF), rgb(0xEA, 0xF3, 0xFF), v * 0.4 + glow * 0.6);
            for (r, (yc, half)) in ribbons.iter().zip(each) {
                let d = (fy - yc) / half; // -1 top edge .. +1 bottom edge
                let edge = 1.0 - smooth(0.92, 1.0, d.abs());
                if edge <= 0.0 { continue; }
                // Silk shading: light along the top fold, deep in the lower body, a crisp highlight line.
                let body = mix(r.6, r.5, smooth(-0.9, 0.9, d));
                let fold = 0.5 + 0.5 * sinf(fx * r.2 * 3.1 + d * 2.2 + r.3);
                let mut col = mix(body, r.6, fold * 0.28);
                col = screen(col, WHITE, expf(-((d + 0.62) * (d + 0.62)) * 40.0) * 0.55);
                c = mix(c, col, edge);
            }
            small.px[y * sw + x] = c;
        }
    }
    upscale2(&small, w, h).with_scale(s)
}

/// "Dusk": a warm gradient sky, a low sun and three ridges fading into haze.
pub fn dusk(w: usize, h: usize, s: Scale) -> Canvas {
    let (sw, sh) = (w / 2 + 1, h / 2 + 1);
    // Every second pixel is worked out; that is so many points.
    let step = 2.0 / s.times();
    let mut small = Canvas::new(sw, sh, 0);
    let (wf, hf) = (w as f32 / s.times(), h as f32 / s.times());
    let stops = [(0.00, rgb(0x1B, 0x14, 0x4F)), (0.32, rgb(0x6A, 0x2C, 0x91)), (0.52, rgb(0xD0, 0x3F, 0x84)),
                 (0.68, rgb(0xFF, 0x7A, 0x59)), (0.80, rgb(0xFF, 0xC2, 0x6B))];
    // The heights of the three ridges, column by column.
    let ridges = [(0.80f32, 0.030f32, 0.0042f32, 0.5f32), (0.87, 0.040, 0.0030, 2.4), (0.94, 0.030, 0.0050, 4.2)];
    let cols: Vec<[f32; 3]> = (0..sw).map(|x| {
        let fx = x as f32 * step;
        ridges.map(|(base, amp, fq, ph)| (base + amp * sinf(fx * fq + ph) + amp * 0.5 * sinf(fx * fq * 2.7 + ph * 1.3)) * hf)
    }).collect();
    for y in 0..sh {
        let fy = y as f32 * step;
        let v = fy / hf;
        let mut sky = stops[stops.len() - 1].1;
        for k in 1..stops.len() {
            if v <= stops[k].0 { sky = mix(stops[k - 1].1, stops[k].1, smooth(stops[k - 1].0, stops[k].0, v)); break; }
        }
        for (x, each) in cols.iter().enumerate() {
            let u = x as f32 * step / wf;
            let mut c = sky;
            let hash = (x as u32).wrapping_mul(73_856_093) ^ (y as u32).wrapping_mul(19_349_663);
            if hash % 1171 == 0 && v < 0.4 { c = screen(c, WHITE, 0.25 + (hash % 5) as f32 * 0.08); }
            let (dx, dy) = ((u - 0.66) * wf / hf, v - 0.70);
            let dist = sqrtf(dx * dx + dy * dy);
            c = screen(c, rgb(0xFF, 0xE3, 0xA0), expf(-dist * dist * 55.0) * 0.85);
            c = screen(c, rgb(0xFF, 0x9A, 0x70), expf(-dist * 5.5) * 0.28);
            if dist < 0.045 { c = mix(c, rgb(0xFF, 0xF4, 0xD6), smooth(0.045, 0.036, dist)); }
            // Three ridges, near ones darker; haze lifts the far ones toward the sky.
            for (i, &ridge) in each.iter().enumerate() {
                let cov = smooth(ridge - 1.6, ridge + 1.6, fy);
                if cov > 0.0 {
                    let deep = [rgb(0x7A, 0x2F, 0x6E), rgb(0x45, 0x1B, 0x55), rgb(0x1E, 0x0E, 0x3A)][i];
                    c = mix(c, mix(deep, rgb(0xFF, 0x8F, 0x6A), (1.0 - smooth(ridge, ridge + 90.0, fy)) * 0.20), cov);
                }
            }
            small.px[y * sw + x] = c;
        }
    }
    upscale2(&small, w, h).with_scale(s)
}

/// `src` made to cover `w` x `h` pixels: its middle, in its own proportions.
pub fn fit(src: &Canvas, w: usize, h: usize, s: Scale) -> Canvas {
    let mut out = Canvas::of_pixels(w, h, s, 0);
    let (sw, sh) = (src.pw, src.ph);
    if sw == 0 || sh == 0 || w == 0 || h == 0 { return out; }
    // The part with the new shape, and where its pixels are in 256ths of one, from the middle of the first.
    let (pw, ph) = if sw * h > sh * w { ((sh * w / h).clamp(1, sw), sh) } else { (sw, (sw * h / w).clamp(1, sh)) };
    let (x0, y0) = ((sw - pw) / 2, (sh - ph) / 2);
    let place = |i: usize, n: usize, of: usize| ((2 * i + 1) * of * 128 / n).saturating_sub(128).min((of - 1) * 256);
    for y in 0..h {
        let v = place(y, h, ph);
        let (r0, r1, fy) = (y0 + (v >> 8), y0 + ((v >> 8) + 1).min(ph - 1), (v & 255) as u32);
        for x in 0..w {
            let u = place(x, w, pw);
            let (c0, c1, fx) = (x0 + (u >> 8), x0 + ((u >> 8) + 1).min(pw - 1), (u & 255) as u32);
            let (a, b, c, d) = (src.px[r0 * sw + c0], src.px[r0 * sw + c1], src.px[r1 * sw + c0], src.px[r1 * sw + c1]);
            out.px[y * w + x] = [16u32, 8, 0].iter().fold(0, |p, &s| {
                let k = |v: u32| v >> s & 255;
                p | (((k(a) * (256 - fx) + k(b) * fx) * (256 - fy) + (k(c) * (256 - fx) + k(d) * fx) * fy + (1 << 15)) >> 16) << s
            });
        }
    }
    out
}

/// Area-averaged thumbnail of a wallpaper, `tw` x `th` points large with the wallpaper's scale.
pub fn thumbnail(src: &Canvas, tw: usize, th: usize) -> Canvas {
    let mut out = Canvas::of_points(tw, th, src.scale(), 0);
    let (tw, th) = (out.pw, out.ph);
    for y in 0..th {
        for x in 0..tw {
            let (x0, y0) = (x * src.pw / tw, y * src.ph / th);
            let (x1, y1) = (((x + 1) * src.pw / tw).max(x0 + 1).min(src.pw), ((y + 1) * src.ph / th).max(y0 + 1).min(src.ph));
            let (mut r, mut g, mut b, mut n) = (0u32, 0u32, 0u32, 0u32);
            for sy in (y0..y1).step_by(2) { for sx in (x0..x1).step_by(2) {
                let c = src.px[sy * src.pw + sx];
                r += (c >> 16) & 255; g += (c >> 8) & 255; b += c & 255; n += 1;
            } }
            let n = n.max(1);
            out.px[y * tw + x] = ((r / n) << 16) | ((g / n) << 8) | (b / n);
        }
    }
    out
}

/// A small picture of a window, whose body is `src`, in the middle of `pane`: with its corners, an edge, and a shadow on what is under it.
pub fn miniature(cv: &mut Canvas, src: &Canvas, pane: Rect, dark: bool) {
    if src.w == 0 || src.h == 0 { return; }
    let k = ((pane.w - 14.0) / src.w as f32).min((pane.h - 14.0) / src.h as f32);
    let (w, h) = (src.w as f32 * k, src.h as f32 * k);
    let (x, y) = (pane.x + (pane.w - w) * 0.5, pane.y + (pane.h - h) * 0.5);
    // (A little rounder than the window, outside of whose corners there is nothing.)
    let r = (WIN_R * k + 1.0).max(3.0);
    cv.shadow(x, y + 2.0, w, h, r, 6.0, BLACK, if dark { 0.55 } else { 0.30 });
    cv.picture(src, (x, y, w, h), r);
    cv.stroke_rrect(x, y, w, h, r, 1.0, if dark { WHITE } else { BLACK }, if cv.strong { 0.8 } else { 0.16 });
}

/// What a page shows that has nothing on it: a sign, `sign(canvas, x, y, size, colour)`, a heading (or ""), and why, in the middle of `r`.
pub fn nothing(cv: &mut Canvas, f: &mut Fonts, r: Rect, (heading, why): (&str, &str), pal: &Pal, sign: impl FnOnce(&mut Canvas, f32, f32, f32, Color)) {
    let (x, mut y) = (r.x + r.w * 0.5, libm::roundf(r.y + (r.h * 0.30).max(24.0)));
    sign(cv, x, y, 40.0, mix(pal.ink3, pal.surface, 0.35));
    if !heading.is_empty() {
        let heading = f.fit(Face::Semibold, T_TITLE, heading, r.w - 40.0, "\u{2026}");
        f.draw_centered(cv, Face::Semibold, T_TITLE, x, y + 46.0, &heading, pal.ink, 1.0);
        y += 24.0;
    }
    for (i, line) in f.wrap(Face::Regular, T_BODY, why, (r.w - 40.0).min(420.0)).iter().enumerate() {
        f.draw_centered(cv, Face::Regular, T_BODY, x, y + 44.0 + 20.0 * i as f32, line, pal.ink3, 1.0);
    }
}

/// Soft colour wash over the top of a window body in the app's own hue, so
/// every app has its own colour at a glance. Corners follow the window radius.
pub fn wash(cv: &mut Canvas, hue: Color, dark: bool) {
    let (w, rows) = (cv.w as i32, 78.min(cv.h as i32));
    let peak = if dark { 0.16 } else { 0.10 };
    let r = WIN_R;
    for y in 0..rows {
        let a = peak * { let t = 1.0 - y as f32 / rows as f32; t * t };
        let inset = if (y as f32) < r { libm::ceilf(r - sqrtf((r * r - (r - y as f32) * (r - y as f32)).max(0.0))) as i32 } else { 0 };
        cv.fill_rect(inset, y, (w - 2 * inset).max(0), 1, hue, a);
    }
}

/// Accent colour sampled from the wallpaper (saturation-weighted).
pub fn accent_from(wall: &Canvas) -> Color {
    let (mut r, mut g, mut b, mut wsum) = (0f32, 0f32, 0f32, 0f32);
    let at = |v: usize| wall.scale().first(v as i32) as usize;
    for y in (0..wall.h).step_by(6) {
        for x in (0..wall.w).step_by(6) {
            let c = wall.px[at(y) * wall.pw + at(x)];
            let (cr, cg, cb) = (((c >> 16) & 255) as f32, ((c >> 8) & 255) as f32, (c & 255) as f32);
            let mx = cr.max(cg).max(cb);
            let mn = cr.min(cg).min(cb);
            if mx < 40.0 { continue; }
            let sat = (mx - mn) / mx;
            let wt = sat * sat * sat * mx;
            r += cr * wt; g += cg * wt; b += cb * wt; wsum += wt;
        }
    }
    if wsum <= 0.0 { return ACCENT; }
    let (r, g, b) = (r / wsum, g / wsum, b / wsum);
    let mx = r.max(g).max(b).max(1.0);
    // A picture without colours gives none that would stand out.
    if (mx - r.min(g).min(b)) / mx < 0.2 { return ACCENT; }
    let k = 225.0 / mx; // normalise brightness
    rgb((r * k) as u8, (g * k) as u8, (b * k) as u8)
}

// ---------------------------------------------------------------- controls

/// Monochrome window controls on the right: minimise, maximise, close.
/// Centres are at right-16, right-44, right-72. Quiet in a window behind another.
pub fn controls(cv: &mut Canvas, right: f32, cy: f32, dark: bool) {
    let quiet = cv.quiet().is_some();
    let (fg, bg) = if cv.strong { (WHITE, WHITE) } else if dark { (if quiet { ON_GLASS_DIM } else { ON_GLASS }, WHITE) } else { (if quiet { INK_3 } else { INK_2 }, INK) };
    let disc = |cv: &mut Canvas, cx: f32, a: f32| if quiet { cv.fill_rrect(cx - 10.5, cy - 10.5, 21.0, 21.0, 10.5, bg, 0.04) } else if cv.strong { cv.stroke_circle(cx, cy, 10.0, 1.0, bg, a) } else { cv.fill_rrect(cx - 10.5, cy - 10.5, 21.0, 21.0, 10.5, bg, a) };
    let mut cx = right - 16.0;
    // close
    disc(cv, cx, if dark { 0.18 } else { 0.12 });
    cv.line(cx - 3.5, cy - 3.5, cx + 3.5, cy + 3.5, 1.6, fg, 1.0);
    cv.line(cx - 3.5, cy + 3.5, cx + 3.5, cy - 3.5, 1.6, fg, 1.0);
    cx -= 28.0;
    disc(cv, cx, if dark { 0.12 } else { 0.08 });
    cv.stroke_rrect(cx - 4.0, cy - 4.0, 8.0, 8.0, 2.0, 1.5, fg, 1.0);
    cx -= 28.0;
    disc(cv, cx, if dark { 0.12 } else { 0.08 });
    cv.line(cx - 4.0, cy + 0.5, cx + 4.0, cy + 0.5, 1.6, fg, 1.0);
}


// ---------------------------------------------------------------- bar

/// `unread`: notifications arrived since the notification centre was last opened (a dot by the clock). `net`: the
/// Wi-Fi state, 0 not connected (faint bars), 1 to 3 bars lit by signal. `battery`: what it has, in percent, and whether it is
/// being charged; a machine without one shows none.
pub struct BarInfo<'a> { pub app: &'a str, pub clock: &'a str, pub find_open: bool, pub accent: Color, pub user: &'a str, pub admin: bool, pub unread: bool, pub net: u8, pub battery: Option<(u8, bool)>, pub volume: crate::volume::Volume,
    /// The menus (see `menubar::places`).
    pub menus: &'a [(usize, crate::desktop::Rect, String)],
    /// Which desktop shows, and which have windows (bits), if there is more than one.
    pub desks: Option<(u8, u8)>,
    /// The keyboard layout in use, if the person has more than one, and whether Caps Lock is on.
    pub keys: (Option<Layout>, bool) }

/// Hit regions on the bar (for the window manager). `battery`: whether it shows one, which moves what stands left of it.
pub fn bar_find_pill(w: f32, battery: bool) -> (f32, f32, f32, f32) {
    let right = bar_speaker_right(w, battery) - 36.0 - 30.0;
    (right - 74.0, BAR_H * 0.5 - 11.0, 74.0, 22.0)
}
/// The boxes for the desktops, left of the Find button.
fn bar_desk(w: f32, battery: bool, i: u8) -> (f32, f32, f32, f32) { (bar_find_pill(w, battery).0 - 74.0 + i as f32 * 15.0, BAR_H * 0.5 - 4.5, 11.0, 9.0) }
/// The one at `x`.
pub fn bar_desk_at(w: f32, battery: bool, x: f32) -> Option<u8> { (0..crate::desktop::desks::DESKS).find(|&i| { let b = bar_desk(w, battery, i); x >= b.0 - 2.0 && x < b.0 + b.2 + 2.0 }) }
/// Where the signs for the keyboard end: left of the desktops' boxes, or of the Find button.
pub fn bar_keys_right(w: f32, battery: bool, desks: bool) -> f32 { bar_find_pill(w, battery).0 - if desks { 84.0 } else { 10.0 } }
/// The sign of the layout in use, which ends at `right`; that of Caps Lock is left of it, or in its place.
pub fn keys_rect(right: f32, y: f32) -> crate::desktop::Rect { crate::desktop::Rect::new(right - 30.0, y - 8.0, 30.0, 16.0) }
pub(crate) fn keys_signs(cv: &mut Canvas, f: &mut Fonts, right: f32, y: f32, (layout, caps): (Option<Layout>, bool)) {
    let mut right = right;
    if let Some(l) = layout {
        let r = keys_rect(right, y);
        cv.stroke_rrect(r.x, r.y, r.w, r.h, 4.5, 1.0, ON_GLASS, 0.6);
        f.draw_in(cv, Face::Semibold, 10.5, (r.x, r.w), y + 4.0, l.sign(), ON_GLASS, 1.0);
        right = r.x - 6.0;
    }
    if caps {
        let r = keys_rect(right, y);
        cv.fill_rrect(r.x, r.y, r.w, r.h, 4.5, ON_GLASS, 0.92);
        f.draw_in(cv, Face::Semibold, 9.5, (r.x, r.w), y + 3.6, "CAPS", INK, 1.0);
    }
}
/// The account avatar at the right end of the bar (click to lock the screen).
pub fn bar_avatar(w: f32) -> (f32, f32, f32, f32) {
    (bar_status_right(w) - 22.0, 0.0, 24.0, BAR_H)
}
/// Where the name of what is in front starts.
pub const BAR_NAME_X: f32 = BAR_PAD_X + 40.0;
pub fn bar_mark() -> (f32, f32, f32, f32) { (0.0, 0.0, BAR_PAD_X + 32.0, BAR_H) }
/// The signal icon (what a change of the Wi-Fi state damages).
pub fn bar_signal(w: f32, battery: bool) -> (f32, f32, f32, f32) {
    (bar_speaker_right(w, battery) - 36.0 - 22.0, 0.0, 26.0, BAR_H)
}
/// The speaker (click for the volume).
pub fn bar_speaker(w: f32, battery: bool) -> (f32, f32, f32, f32) { (bar_speaker_right(w, battery) - 25.0, 0.0, 28.0, BAR_H) }
/// The battery, on a machine that has one.
pub fn bar_battery(w: f32) -> (f32, f32, f32, f32) { (bar_status_right(w) - 60.0, 0.0, 30.0, BAR_H) }
fn bar_speaker_right(w: f32, battery: bool) -> f32 { bar_status_right(w) - 36.0 - if battery { 36.0 } else { 0.0 } }
fn bar_status_right(w: f32) -> f32 { w - BAR_PAD_X - 14.0 }

fn bar_surface(cv: &mut Canvas) {
    let (tint, a, line) = if cv.strong { (BLACK, 1.0, 1.0) } else { (GLASS_TINT, 0.94, 0.18) };
    cv.fill_rect(0, 0, cv.w as i32, BAR_H as i32, tint, a);
    cv.fill_rect(0, BAR_H as i32 - 1, cv.w as i32, 1, WHITE, line);
}

pub fn bar(cv: &mut Canvas, f: &mut Fonts, b: &BarInfo, w: f32) {
    bar_animated(cv, f, b, w, b.net.min(3) as f32);
}

pub fn bar_animated(cv: &mut Canvas, f: &mut Fonts, b: &BarInfo, w: f32, net_visual: f32) {
    bar_surface(cv);
    let x = BAR_PAD_X;
    let cy = BAR_H * 0.5;
    let base = cy + 4.5;
    icons::aurora_mark(cv, x + 20.0, cy, 9.0);
    f.draw(cv, Face::Semibold, T_BODY, BAR_NAME_X, base, b.app, ON_GLASS, 1.0, 0.0);
    for (_, r, name) in b.menus { f.draw_in(cv, Face::Regular, T_BODY, (r.x, r.w), base, name, ON_GLASS, 0.82); }
    f.draw_centered(cv, Face::Semibold, T_BODY, w * 0.5, base, b.clock, ON_GLASS, 1.0);
    if b.unread {
        let half = f.measure(Face::Semibold, T_BODY, b.clock, 0.0) * 0.5;
        cv.fill_circle(w * 0.5 + half + 9.0, cy, 3.5, b.accent, 1.0);
    }

    let mut rx = bar_status_right(w);
    let batt = b.battery.is_some();
    icons::avatar(cv, f, rx - 10.0, cy, 10.5, b.user, b.admin);
    if let Some(v) = b.battery { icons::battery(cv, rx - 58.0, cy - 6.0, 22.0, 12.0, v, ON_GLASS, 0.95); }
    rx = bar_speaker_right(w, batt);
    crate::volume::speaker(cv, rx - 11.0, cy, 16.0, b.volume, ON_GLASS, 0.95);
    rx -= 36.0;
    icons::wifi_expressive(cv, rx - 16.0, cy - 7.0, 14.0, net_visual.clamp(0.0, 3.0), ON_GLASS, 0.95);
    if let Some((on, used)) = b.desks {
        for i in 0..crate::desktop::desks::DESKS {
            let (x, y, w, h) = bar_desk(w, batt, i);
            let (c, a) = if i == on { (b.accent, 1.0) } else { (WHITE, if used >> i & 1 != 0 { 0.62 } else { 0.22 }) };
            cv.fill_rrect(x, y, w, h, 4.0, c, a);
        }
    }
    keys_signs(cv, f, bar_keys_right(w, batt, b.desks.is_some()), cy, b.keys);
    let (px, py, pw, ph) = bar_find_pill(w, batt);
    cv.raised_row(px, py, pw, ph, 11.0, b.find_open, b.accent, 0.30, 0.10);
    icons::magnifier(cv, px + pw * 0.5, cy, 16.0, ON_GLASS, 1.0);
}

#[cfg(test)]
mod bar_tests {
    use super::*;

    /// The wallpapers are the same, byte for byte, as when every pixel worked out its column's part again (`plain`).
    #[test]
    fn wallpapers_match_per_pixel() {
        for (w, h) in [(1280, 800), (1024, 768), (801, 601), (64, 40)] {
            for kind in 0..3 {
                let plain = match kind { 1 => plain::bloom(w, h), 2 => plain::dusk(w, h), _ => plain::wallpaper(w, h) };
                assert!(wallpaper_kind(kind, w, h, Scale::ONE).px == plain.px, "wallpaper {} at {}x{}", kind, w, h);
            }
        }
    }

    /// The wallpapers as first written.
    #[allow(clippy::needless_range_loop)]
    mod plain {
        use super::super::*;
        // "Borealis": night sky, aurora curtains, stars, a mountain ridge.
        pub fn wallpaper(w: usize, h: usize) -> Canvas {
            let (sw, sh) = (w / 2 + 1, h / 2 + 1);
            let mut small = Canvas::new(sw, sh, 0);
            let (wf, hf) = (w as f32, h as f32);
            // (base y, amplitude, frequency, phase, thickness, colour, strength, centre x)
            let ribbons: [(f32, f32, f32, f32, f32, Color, f32, f32); 3] = [
                (0.66, 34.0, 0.0046, 0.6, 26.0, rgb(0x3B, 0xF7, 0xB4), 1.00, 0.22),
                (0.17, 30.0, 0.0034, 2.3, 22.0, rgb(0x2E, 0xE6, 0xC8), 0.85, 0.80),
                (0.10, 22.0, 0.0058, 4.1, 18.0, rgb(0xA7, 0x8B, 0xFA), 0.70, 0.48),
            ];
            for y in 0..sh {
                for x in 0..sw {
                    let (fx, fy) = (x as f32 * 2.0, y as f32 * 2.0);
                    let t = fy / hf;
                    let mut c = mix(rgb(0x04, 0x07, 0x13), rgb(0x12, 0x1A, 0x38), t * t);
                    let hash = (x as u32).wrapping_mul(73_856_093) ^ (y as u32).wrapping_mul(19_349_663);
                    if hash % 1009 == 0 && t < 0.7 {
                        c = screen(c, WHITE, 0.35 + (hash % 7) as f32 * 0.09);
                    }
                    for (i, r) in ribbons.iter().enumerate() {
                        let yc = r.0 * hf + r.1 * sinf(fx * r.2 + r.3) + r.1 * 0.35 * sinf(fx * r.2 * 2.7 + r.3 * 1.9);
                        let d = fy - yc;
                        let rays = 0.70 + 0.30 * sinf(fx * 0.05 + i as f32 * 1.7) * sinf(fx * 0.011 + r.3);
                        let inten = rays * if d > 0.0 { expf(-(d / r.4) * (d / r.4)) } else { expf(d / (r.4 * 4.5)) };
                        let dx = fx / wf - r.7;
                        let fade = 0.25 + 0.75 * expf(-(dx * dx) / 0.09);
                        c = screen(c, r.5, inten * r.6 * fade);
                    }
                    let ridge = hf * 0.84 + 26.0 * sinf(fx * 0.0055 + 1.0) + 13.0 * sinf(fx * 0.017 + 0.3) + 5.0 * sinf(fx * 0.06);
                    if fy > ridge - 1.5 {
                        let k = ((fy - ridge + 1.5) / 3.0).clamp(0.0, 1.0);
                        c = mix(c, mix(rgb(0x05, 0x08, 0x12), rgb(0x02, 0x03, 0x08), t), k);
                    }
                    small.px[y * sw + x] = c;
                }
            }
            upscale2(&small, w, h)
        }

        // Bilinear 2x upscale of a half-resolution render.
        fn upscale2(small: &Canvas, w: usize, h: usize) -> Canvas {
            let (sw, sh) = (small.w, small.h);
            let mut out = Canvas::new(w, h, 0);
            for y in 0..h {
                let sy = y as f32 * 0.5;
                let (y0, ty) = (sy as usize, sy - (sy as usize) as f32);
                let y1 = (y0 + 1).min(sh - 1);
                for x in 0..w {
                    let sx = x as f32 * 0.5;
                    let (x0, tx) = (sx as usize, sx - (sx as usize) as f32);
                    let x1 = (x0 + 1).min(sw - 1);
                    let a = mix(small.px[y0 * sw + x0], small.px[y0 * sw + x1], tx);
                    let b = mix(small.px[y1 * sw + x0], small.px[y1 * sw + x1], tx);
                    out.px[y * w + x] = mix(a, b, ty);
                }
            }
            out
        }


        // "Bloom": a pale sky with layered silk ribbons in blue, violet and cyan.
        pub fn bloom(w: usize, h: usize) -> Canvas {
            let (sw, sh) = (w / 2 + 1, h / 2 + 1);
            let mut small = Canvas::new(sw, sh, 0);
            let (wf, hf) = (w as f32, h as f32);
            // (centre y, amplitude, frequency, phase, half thickness, deep, light)
            let ribbons: [(f32, f32, f32, f32, f32, Color, Color); 4] = [
                (0.78, 0.10, 0.0036, 0.4, 0.150, rgb(0x1E, 0x3A, 0xBA), rgb(0x7D, 0xB4, 0xFF)),
                (0.60, 0.13, 0.0030, 2.1, 0.120, rgb(0x6D, 0x3B, 0xE0), rgb(0xC0, 0xA2, 0xFF)),
                (0.42, 0.11, 0.0042, 4.0, 0.085, rgb(0x0E, 0x8F, 0xC9), rgb(0x8A, 0xF0, 0xF6)),
                (0.24, 0.09, 0.0034, 1.2, 0.060, rgb(0xE2, 0x5F, 0xB8), rgb(0xFF, 0xC4, 0xE6)),
            ];
            for y in 0..sh {
                for x in 0..sw {
                    let (fx, fy) = (x as f32 * 2.0, y as f32 * 2.0);
                    let (u, v) = (fx / wf, fy / hf);
                    let glow = expf(-(((u - 0.28) * (u - 0.28)) * 5.0 + ((v - 0.18) * (v - 0.18)) * 9.0));
                    let mut c = mix(rgb(0xB9, 0xD6, 0xFF), rgb(0xEA, 0xF3, 0xFF), v * 0.4 + glow * 0.6);
                    for r in ribbons.iter() {
                        let yc = (r.0 + r.1 * sinf(fx * r.2 + r.3) + r.1 * 0.4 * sinf(fx * r.2 * 2.3 + r.3 * 1.7)) * hf;
                        let half = r.4 * hf * (0.75 + 0.25 * sinf(fx * r.2 * 1.3 + r.3 * 2.0));
                        let d = (fy - yc) / half; // -1 top edge .. +1 bottom edge
                        let edge = 1.0 - smooth(0.92, 1.0, d.abs());
                        if edge <= 0.0 { continue; }
                        // Silk shading: light along the top fold, deep in the lower body, a crisp highlight line.
                        let body = mix(r.6, r.5, smooth(-0.9, 0.9, d));
                        let fold = 0.5 + 0.5 * sinf(fx * r.2 * 3.1 + d * 2.2 + r.3);
                        let mut col = mix(body, r.6, fold * 0.28);
                        col = screen(col, WHITE, expf(-((d + 0.62) * (d + 0.62)) * 40.0) * 0.55);
                        c = mix(c, col, edge);
                    }
                    small.px[y * sw + x] = c;
                }
            }
            upscale2(&small, w, h)
        }

        // "Dusk": a warm gradient sky, a low sun and three ridges fading into haze.
        pub fn dusk(w: usize, h: usize) -> Canvas {
            let (sw, sh) = (w / 2 + 1, h / 2 + 1);
            let mut small = Canvas::new(sw, sh, 0);
            let (wf, hf) = (w as f32, h as f32);
            let stops = [(0.00, rgb(0x1B, 0x14, 0x4F)), (0.32, rgb(0x6A, 0x2C, 0x91)), (0.52, rgb(0xD0, 0x3F, 0x84)),
                         (0.68, rgb(0xFF, 0x7A, 0x59)), (0.80, rgb(0xFF, 0xC2, 0x6B))];
            for y in 0..sh {
                for x in 0..sw {
                    let (fx, fy) = (x as f32 * 2.0, y as f32 * 2.0);
                    let (u, v) = (fx / wf, fy / hf);
                    let mut c = stops[stops.len() - 1].1;
                    for k in 1..stops.len() {
                        if v <= stops[k].0 { c = mix(stops[k - 1].1, stops[k].1, smooth(stops[k - 1].0, stops[k].0, v)); break; }
                    }
                    let hash = (x as u32).wrapping_mul(73_856_093) ^ (y as u32).wrapping_mul(19_349_663);
                    if hash % 1171 == 0 && v < 0.4 { c = screen(c, WHITE, 0.25 + (hash % 5) as f32 * 0.08); }
                    let (dx, dy) = ((u - 0.66) * wf / hf, v - 0.70);
                    let dist = sqrtf(dx * dx + dy * dy);
                    c = screen(c, rgb(0xFF, 0xE3, 0xA0), expf(-dist * dist * 55.0) * 0.85);
                    c = screen(c, rgb(0xFF, 0x9A, 0x70), expf(-dist * 5.5) * 0.28);
                    if dist < 0.045 { c = mix(c, rgb(0xFF, 0xF4, 0xD6), smooth(0.045, 0.036, dist)); }
                    // Three ridges, near ones darker; haze lifts the far ones toward the sky.
                    for (i, (base, amp, fq, ph)) in [(0.80f32, 0.030f32, 0.0042f32, 0.5f32), (0.87, 0.040, 0.0030, 2.4), (0.94, 0.030, 0.0050, 4.2)].iter().enumerate() {
                        let ridge = (base + amp * sinf(fx * fq + ph) + amp * 0.5 * sinf(fx * fq * 2.7 + ph * 1.3)) * hf;
                        let cov = smooth(ridge - 1.6, ridge + 1.6, fy);
                        if cov > 0.0 {
                            let deep = [rgb(0x7A, 0x2F, 0x6E), rgb(0x45, 0x1B, 0x55), rgb(0x1E, 0x0E, 0x3A)][i];
                            c = mix(c, mix(deep, rgb(0xFF, 0x8F, 0x6A), (1.0 - smooth(ridge, ridge + 90.0, fy)) * 0.20), cov);
                        }
                    }
                    small.px[y * sw + x] = c;
                }
            }
            upscale2(&small, w, h)
        }
    }

    #[test]
    fn what_the_machine_says_changes_only_its_icon() {
        static R: &[u8] = include_bytes!("../../assets/fonts/Inter-Regular-sub.ttf");
        static S: &[u8] = include_bytes!("../../assets/fonts/Inter-SemiBold-sub.ttf");
        let mut f = Fonts::new(R, S, R);
        let w = 1280usize;
        type Seen = (u8, Option<(u8, bool)>, crate::volume::Volume);
        let draw = |f: &mut Fonts, (net, battery, volume): Seen| {
            let mut cv = Canvas::new(w, BAR_H as usize, 0x506070);
            let b = BarInfo { app: "Terminal", clock: "Thu 10:00", find_open: false, accent: WHITE, user: "alice", admin: false, desks: Some((1, 3)), unread: false, net, battery, volume, menus: &[], keys: (None, false) };
            bar(&mut cv, f, &b, w as f32);
            cv.px
        };
        // What differs lies within the icon, and can be seen.
        let only = |a: &[u32], b: &[u32], (x, _, iw, _): (f32, f32, f32, f32), least: usize| {
            let there: Vec<f32> = a.iter().zip(b).enumerate().filter(|(_, (a, b))| a != b).map(|(i, _)| (i % w) as f32).collect();
            assert!(there.iter().all(|&px| px >= x && px < x + iw), "changed outside {x}..{}", x + iw);
            assert!(there.len() >= least, "only {} pixels changed", there.len());
        };
        let loud = Some((60, false));
        for battery in [None, Some((75, false))] {
            let batt = battery.is_some();
            let [off, full, one] = [0, 3, 1].map(|net| draw(&mut f, (net, battery, loud)));
            only(&off, &full, bar_signal(w as f32, batt), 20);
            only(&one, &full, bar_signal(w as f32, batt), 10);
            // The speaker: louder, off, and nothing to set.
            for v in [Some((100, false)), Some((20, false)), Some((60, true)), Some((0, false)), None] {
                only(&full, &draw(&mut f, (3, battery, v)), bar_speaker(w as f32, batt), 5);
            }
        }
        // The battery: how full it is, and that it is being charged. Without one there is none to see.
        let [full, low, plugged] = [(100, false), (20, false), (100, true)].map(|b| draw(&mut f, (3, Some(b), loud)));
        only(&full, &low, bar_battery(w as f32), 20);
        only(&full, &plugged, bar_battery(w as f32), 5);
    }

    #[test]
    fn bar_paints_top_edge_and_reserves_exactly_its_height() {
        for w in [800, 1280] {
            let wallpaper = 0x506070;
            let mut cv = Canvas::new(w, 64, wallpaper);
            bar_surface(&mut cv);
            for row in cv.px.chunks_exact(w).take(BAR_H as usize) {
                assert!(row.iter().all(|pixel| *pixel != wallpaper));
            }
            assert!(cv.px[BAR_H as usize * w..].iter().all(|pixel| *pixel == wallpaper));
            assert_eq!(bar_mark().1, 0.0);
            assert_eq!(bar_avatar(w as f32).1, 0.0);
            let (_, y, _, h) = bar_find_pill(w as f32, false);
            assert!(y >= 0.0 && y + h <= BAR_H);
            assert!(find_rect(w as f32, 1).1 > BAR_H);
        }
    }
}

// ---------------------------------------------------------------- shelf

/// What stands on the shelf.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ShelfItem {
    Files, Terminal, Find, Settings, Notes, Player, TaskManager, Software,
    /// The public folder, always the last.
    Public,
    /// A program, by the number the desktop has for it.
    Program(u8),
    /// A window (its slot) of one that is no app and cannot be started from here.
    Window(u8),
}

impl ShelfItem {
    /// The desktop's own: the word each is kept by, what it is called, and its icon.
    pub const OWN: [(ShelfItem, &'static str, &'static str, AppIcon); 9] = [
        (Self::Files, "files", "Files", AppIcon::Files), (Self::Terminal, "terminal", "Terminal", AppIcon::Terminal), (Self::Find, "find", "Find", AppIcon::Find),
        (Self::Settings, "settings", "Settings", AppIcon::Settings), (Self::Notes, "notes", "Notes", AppIcon::Notes), (Self::Player, "player", "Player", AppIcon::Player),
        (Self::TaskManager, "tasks", "Task Manager", AppIcon::TaskManager), (Self::Software, "software", "Software", AppIcon::Software),
        (Self::Public, "public", "Public folder", AppIcon::Public)];
    pub fn own(self) -> Option<&'static (ShelfItem, &'static str, &'static str, AppIcon)> { Self::OWN.iter().find(|o| o.0 == self) }
}

/// What is on the shelf unless somebody chose otherwise (the public folder follows).
pub const SHELF_FIRST: [ShelfItem; 5] = [ShelfItem::Files, ShelfItem::Terminal, ShelfItem::Find, ShelfItem::Settings, ShelfItem::Notes];
/// Items it has room for.
pub const SHELF_MOST: usize = 32;

/// Where the shelf is, and where on it everything is.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct ShelfPlace {
    pub x: f32, pub y: f32, pub w: f32,
    /// How wide an icon is: a full shelf has smaller ones.
    pub icon: f32,
    items: [(ShelfItem, f32); SHELF_MOST],
    n: usize,
}
impl ShelfPlace {
    /// Each with the middle of its icon, from the left.
    pub fn items(&self) -> &[(ShelfItem, f32)] { &self.items[..self.n] }
    pub fn contains(&self, x: f32, y: f32) -> bool { y >= self.y && y < self.y + SHELF_H && x >= self.x && x < self.x + self.w }
    /// What is at `x`. Between two icons it is neither.
    pub fn at(&self, x: f32) -> Option<ShelfItem> { self.items().iter().find(|i| (x - i.1).abs() <= self.icon * 0.5 + 5.0).map(|i| i.0) }
    pub fn middle_of(&self, it: ShelfItem) -> Option<f32> { self.items().iter().find(|i| i.0 == it).map(|i| i.1) }
}

pub fn shelf_top(h: f32) -> f32 { h - 12.0 - SHELF_H }

/// The shelf with these on it, from the left; the public folder stands apart.
pub fn shelf_layout(of: &[ShelfItem], w: f32, h: f32) -> ShelfPlace {
    const ENDS: f32 = 28.0;
    const APART: f32 = 18.0;
    let of = &of[..of.len().min(SHELF_MOST)];
    let n = of.len() as f32;
    let k = ((w - 24.0 - ENDS - APART) / (n * (SHELF_ICON + SHELF_GAP) - SHELF_GAP)).clamp(0.4, 1.0);
    let (icon, gap) = ((SHELF_ICON * k) as i32 as f32, SHELF_GAP * k);
    let w0 = ENDS + n * icon + (n - 1.0).max(0.0) * gap + APART;
    let (x, y) = ((w - w0) * 0.5, shelf_top(h));
    let mut out = ShelfPlace { x, y, w: w0, icon, items: [(ShelfItem::Files, 0.0); SHELF_MOST], n: of.len() };
    let mut at = x + ENDS * 0.5 + icon * 0.5;
    for (i, it) in of.iter().enumerate() {
        if *it == ShelfItem::Public { at += APART; }
        out.items[i] = (*it, at);
        at += icon + gap;
    }
    out
}

/// How an item of the shelf is drawn.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct ShelfLook {
    /// Number of live windows represented by this item (minimized ones count too).
    pub instances: usize,
    /// Its program is on its way: how bright the light is, of [`SHELF_LIGHTS`]. 0: it is not.
    pub light: u8,
    /// The button is down on it.
    pub pressed: bool,
    /// It is in the pointer's hand: its place is empty.
    pub away: bool,
    /// What is held would go there.
    pub lit: bool,
    /// On its way to its place: how far from it, and how much of its size is still missing (less than 0: it is too large).
    pub dx: f32, pub dy: f32, pub less: f32,
}
pub const SHELF_LIGHTS: u8 = 8;

/// `signs`: the icon of each item, and how it is drawn.
pub fn shelf(cv: &mut Canvas, f: &mut Fonts, place: &ShelfPlace, signs: &[(icons::Sign, ShelfLook)], accent: Color) {
    let (sx, sy, sw) = (place.x, place.y, place.w);
    cv.shadow(sx, sy + 6.0, sw, SHELF_H, SHELF_R, 18.0, BLACK, 0.45);
    cv.glass(sx, sy, sw, SHELF_H, SHELF_R, 12, GLASS_TINT, 0.64);
    cv.stroke_rrect(sx, sy, sw, SHELF_H, SHELF_R, 1.0, WHITE, 0.24);
    for (&(it, ix), (sign, look)) in place.items().iter().zip(signs) {
        let ix = ix + look.dx;
        if it == ShelfItem::Public { cv.fill_rect((ix - place.icon * 0.5 - 15.0) as i32, (sy + 14.0) as i32, 1, 36, WHITE, 0.18); }
        let (d, y) = (place.icon * (1.0 - look.less), sy + SHELF_MID + look.dy);
        if look.away || d < 1.0 { continue; }
        if look.lit { cv.fill_rrect(ix - d * 0.5 - 5.0, y - d * 0.5 - 5.0, d + 10.0, d + 10.0, d * 0.28 + 5.0, WHITE, 0.55); }
        sign.draw(cv, f, ix, y, d);
        if look.pressed { cv.fill_rrect(ix - d * 0.5, y - d * 0.5, d, d, d * 0.28, BLACK, 0.32); }
        let count = look.instances;
        let light = if count > 0 { 1.0 } else if look.light > 0 { look.light as f32 / SHELF_LIGHTS as f32 } else { continue };
        let base = sy + SHELF_H - 7.0;
        // One icon per app: up to four dots, then its exact count. Scale the
        // dots with the slot so even a densely populated shelf remains readable.
        if count > 4 {
            f.draw_centered(cv, Face::Semibold, 10.0, ix, base + 3.6, &alloc::format!("{}", count), accent, light);
        } else {
            let n = count.max(1);
            let step = (place.icon * 0.21).clamp(3.0, 6.0);
            let radius = (step * 0.31).min(2.2);
            for i in 0..n {
                cv.fill_circle(ix + (i as f32 - (n - 1) as f32 * 0.5) * step, base, radius, accent, light);
            }
        }
    }
}
/// The middle of its icons, from its upper edge.
pub const SHELF_MID: f32 = 29.0;

// ---------------------------------------------------------------- Find

pub const FIND_ROWS: usize = 6;

pub fn find_rect(w: f32, rows: usize) -> (f32, f32, f32, f32) {
    let rows = rows.max(1) as f32;
    let (pw, px, py) = (FIND_W, (w - FIND_W) * 0.5, BAR_H + 10.0);
    (px, py, pw, 60.0 + 46.0 + 24.0 + rows * 52.0 + 44.0)
}
pub fn find_row_y(w: f32, i: usize) -> f32 { find_rect(w, 1).1 + 130.0 + i as f32 * 52.0 }

pub struct FindView<'a> { pub query: &'a str, pub sel: usize, pub hits: &'a [Found], /** The icons of the apps among them, each at the hit's number; none: what is known by name. */ pub signs: &'a [icons::Sign], pub user: &'a str, pub admin: bool, pub accent: Color }

/// `backdrop` is the pre-blurred region covering the largest panel.
pub fn find_panel(cv: &mut Canvas, f: &mut Fonts, v: &FindView, backdrop: &Blurred, w: f32) {
    let (px, py, pw, ph) = find_rect(w, v.hits.len());
    let acc = v.accent;
    cv.shadow(px, py + 18.0, pw, ph, 22.0, 40.0, BLACK, 0.55);
    cv.glass_pre(px, py, pw, ph, 22.0, backdrop, GLASS_TINT, 0.88);
    cv.stroke_rrect(px, py, pw, ph, 22.0, 1.0, WHITE, 0.14);

    icons::magnifier(cv, px + 30.0, py + 30.0, 22.0, ON_GLASS, 1.0);
    let qx = px + 56.0;
    let keys = ["Space", "Super"].map(|k| (k, f.measure(Face::Semibold, 11.0, k, 0.0) + 16.0));
    // The keys that open this show where there is room for them beside what it is for.
    let (hint, all) = (tr("Find files, apps and settings"), pw - 56.0 - 28.0);
    let beside = all - keys.iter().map(|k| k.1 + 6.0).sum::<f32>();
    let with_keys = f.measure(Face::Regular, T_FIND, hint, 0.0) <= beside;
    // (Of a long one its end shows, where the caret is.)
    let room = if with_keys { beside } else { all };
    let mut query = v.query;
    while f.measure(Face::Regular, T_FIND, query, 0.0) > room { query = query.char_indices().nth(1).map_or("", |c| &query[c.0..]); }
    let caret = if query.is_empty() {
        f.largest(|f| f.measure(Face::Regular, T_FIND, hint, 0.0) <= room, |f| f.draw(cv, Face::Regular, T_FIND, qx, py + 37.0, hint, ON_GLASS_DIM, 1.0, 0.0));
        qx + 2.0
    } else {
        f.draw(cv, Face::Regular, T_FIND, qx, py + 37.0, query, WHITE, 1.0, 0.0);
        f.caret_after(cv, Face::Regular, T_FIND, qx, query)
    };
    cv.fill_rrect(caret, py + 18.0, 2.0, 24.0, 1.0, acc, 1.0);
    let mut kx = px + pw - 20.0;
    for (k, kw) in keys.into_iter().filter(|_| with_keys) {
        kx -= kw;
        cv.stroke_rrect(kx, py + 19.0, kw, 22.0, 7.0, 1.0, WHITE, 0.22);
        f.draw(cv, Face::Semibold, 11.0, kx + 8.0, py + 34.0, k, ON_GLASS_DIM, 1.0, 0.0);
        kx -= 6.0;
    }
    cv.fill_rect((px + 16.0) as i32, (py + 60.0) as i32, (pw - 32.0) as i32, 1, WHITE, 0.09);

    let mut cx = px + 20.0;
    for (i, chip) in ["All", "Home", "Public", "Apps", "Settings"].into_iter().map(tr).enumerate() {
        let cw = f.measure(Face::Semibold, 12.0, chip, 0.0) + 26.0;
        if i == 0 {
            cv.fill_rrect(cx, py + 72.0, cw, 28.0, 14.0, acc, 0.26);
            f.draw(cv, Face::Semibold, 12.0, cx + 13.0, py + 90.5, chip, mix(acc, WHITE, 0.55), 1.0, 0.0);
        } else {
            cv.stroke_rrect(cx, py + 72.0, cw, 28.0, 14.0, 1.0, WHITE, 0.16);
            f.draw(cv, Face::Semibold, 12.0, cx + 13.0, py + 90.5, chip, ON_GLASS_DIM, 1.0, 0.0);
        }
        cx += cw + 8.0;
    }

    let mut ry = py + 106.0;
    f.draw(cv, Face::Semibold, T_LABEL, px + 24.0, ry + 14.0, tr("TOP RESULTS"), ON_GLASS_DIM, 1.0, 0.8);
    ry += 24.0;
    if v.hits.is_empty() {
        let msg = if v.query.is_empty() { String::from(tr("Type to search your Home, Public folders, apps and settings")) }
                  else { tf("No results for \"{}\" in places you can access", &[&v.query]) };
        let msg = f.fit(Face::Regular, T_BODY, &msg, pw - 48.0, "…");
        f.draw(cv, Face::Regular, T_BODY, px + 24.0, ry + 30.0, &msg, ON_GLASS_DIM, 1.0, 0.0);
    }
    for (i, e) in v.hits.iter().enumerate() {
        if i == v.sel {
            cv.raised(px + 10.0, ry, pw - 20.0, 48.0, 14.0, 0.09);
            cv.fill_rrect(px + 10.0, ry + 14.0, 3.0, 20.0, 1.5, acc, 1.0);
        }
        let (icx, icy) = (px + 42.0, ry + 24.0);
        match e.kind {
            Kind::Folder => icons::folder_rich(cv, icx - 15.0, icy - 11.0, 30.0, 22.0, &e.name, acc, 0),
            Kind::Document => icons::file(cv, icons::FileIcon::for_name(&e.name, e.path.strip_prefix("/bin/").is_some_and(|p| !p.contains('/'))).0, icx, icy, 29.0),
            Kind::App => match v.signs.get(i) {
                Some(s) => s.draw(cv, f, icx, icy, 30.0),
                None => icons::app(cv, AppIcon::builtin(&e.name).or_else(|| AppIcon::launcher(&e.name)).unwrap_or(AppIcon::Program), icx, icy, 30.0),
            },
            Kind::Setting => icons::app(cv, AppIcon::Settings, icx, icy, 30.0),
        }
        let (badge, bc) = match &e.vis {
            Visibility::Private(_) => (tr("Private"), acc),
            Visibility::Public => (tr("Public"), AMBER),
            Visibility::System => if e.kind == Kind::App { (tr("App"), rgb(0xA7, 0x8B, 0xFA)) } else { (tr("System"), ON_GLASS_DIM) },
        };
        let bw = f.measure(Face::Semibold, 11.0, badge, 0.0) + 18.0;
        let bx = px + pw - 24.0 - bw;
        // Names and paths of any length end before that.
        let room = bx - 12.0 - (px + 68.0);
        let name = f.fit(Face::Semibold, 14.0, &e.name, room, "…");
        f.draw(cv, Face::Semibold, 14.0, px + 68.0, ry + 21.0 - f.apart(), &name, WHITE, 1.0, 0.0);
        let sub = match e.kind {
            Kind::App => String::from(tr("Application")),
            Kind::Setting => String::from(tr("Settings")),
            _ => tilde(&e.path, v.user),
        };
        let sub = f.fit(Face::Regular, 12.0, &sub, room, "…");
        f.draw(cv, Face::Regular, 12.0, px + 68.0, ry + 38.0 + f.apart(), &sub, ON_GLASS_DIM, 1.0, 0.0);
        cv.fill_rrect(bx, ry + 13.0, bw, 22.0, 11.0, bc, 0.20);
        f.draw(cv, Face::Semibold, 11.0, bx + 9.0, ry + 28.0, badge, mix(bc, WHITE, 0.45), 1.0, 0.0);
        ry += 52.0;
    }
    let fy = py + ph - 32.0;
    cv.fill_rect((px + 16.0) as i32, (fy - 8.0) as i32, (pw - 32.0) as i32, 1, WHITE, 0.08);
    icons::lock(cv, px + 24.0, fy + 1.0, 12.0, ON_GLASS_DIM, 1.0);
    let scope = if v.admin { String::from(tr("Admin: searching every account and public folder")) }
                else { tf("Searching {}'s files and public folders only", &[&v.user]) };
    let hint = tr("↑↓ select   Enter open   Esc close");
    let room = pw - 24.0 - f.measure(Face::Regular, T_SMALL, hint, 0.0) - 12.0 - 44.0;
    let scope = f.fit(Face::Regular, T_SMALL, &scope, room, "…");
    f.draw(cv, Face::Regular, T_SMALL, px + 44.0, fy + 11.5, &scope, ON_GLASS_DIM, 1.0, 0.0);
    f.draw_right(cv, Face::Regular, T_SMALL, px + pw - 24.0, fy + 11.5, hint, ON_GLASS_DIM, 1.0);
}

pub fn tilde(path: &str, user: &str) -> String {
    let home = format!("/home/{}", user);
    match path.strip_prefix(home.as_str()) {
        Some(rest) => format!("~{}", rest),
        None => path.to_string(),
    }
}

// ---------------------------------------------------------------- cursor

/// Premultiplied sprite with an alpha map; all in pixels.
pub struct Sprite { pub w: usize, pub h: usize, pub px: Vec<u32>, pub alpha: Vec<u8>, pub hot: (i32, i32) }

fn sd_tri(px: f32, py: f32, a: (f32, f32), b: (f32, f32), c: (f32, f32)) -> f32 {
    // Signed distance to a triangle (negative inside).
    let edge = |p0: (f32, f32), p1: (f32, f32)| {
        let (ex, ey) = (p1.0 - p0.0, p1.1 - p0.1);
        let (vx, vy) = (px - p0.0, py - p0.1);
        let t = ((vx * ex + vy * ey) / (ex * ex + ey * ey)).clamp(0.0, 1.0);
        let (dx, dy) = (vx - ex * t, vy - ey * t);
        (dx * dx + dy * dy, ex * vy - ey * vx)
    };
    let (d0, s0) = edge(a, b);
    let (d1, s1) = edge(b, c);
    let (d2, s2) = edge(c, a);
    let d = sqrtf(d0.min(d1).min(d2));
    let inside = (s0 >= 0.0 && s1 >= 0.0 && s2 >= 0.0) || (s0 <= 0.0 && s1 <= 0.0 && s2 <= 0.0);
    if inside { -d } else { d }
}

/// Aurora's pointer: a soft, rounded dart with a teal core line. Rendered
/// once against black and white to recover exact coverage (alpha matting).
pub fn cursor_sprite(accent: Color, s: Scale) -> Sprite {
    let (w, h) = (26usize, 28usize);
    let draw = |bg: Color| {
        let mut cv = Canvas::of_points(w, h, s, bg);
        let (a, b, c) = ((4.0, 3.0), (6.5, 22.5), (19.0, 15.0));
        // shadow
        cv.shape((0.0, 0.0, w as f32, h as f32), |x, y| sd_tri(x, y - 1.5, a, b, c) - 2.5, |_, _| BLACK, 0.28);
        // white rim, dark body
        cv.shape((0.0, 0.0, w as f32, h as f32), |x, y| sd_tri(x, y, a, b, c) - 2.2, |_, _| WHITE, 1.0);
        cv.shape((0.0, 0.0, w as f32, h as f32), |x, y| sd_tri(x, y, a, b, c) - 0.6, |_, _| rgb(0x11, 0x18, 0x27), 1.0);
        cv.line(5.4, 5.0, 10.5, 15.5, 1.6, accent, 1.0);
        cv
    };
    let (k, wt) = (draw(BLACK), draw(WHITE));
    let (w, h) = (k.pw, k.ph);
    let mut px = vec![0u32; w * h];
    let mut alpha = vec![0u8; w * h];
    for i in 0..w * h {
        let g0 = ((k.px[i] >> 8) & 255) as i32;
        let g1 = ((wt.px[i] >> 8) & 255) as i32;
        alpha[i] = (255 - (g1 - g0)).clamp(0, 255) as u8;
        px[i] = k.px[i];
    }
    Sprite { w, h, px, alpha, hot: (s.near(4), s.near(3)) }
}
