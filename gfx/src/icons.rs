//! Aurora's own icon set, drawn as vectors.
use crate::canvas::{mix, Canvas, Color};
use crate::theme::*;

pub fn magnifier(cv: &mut Canvas, cx: f32, cy: f32, s: f32, c: Color, a: f32) {
    let r = s * 0.32;
    cv.stroke_circle(cx - s * 0.08, cy - s * 0.08, r, s * 0.12, c, a);
    cv.line(cx + s * 0.16, cy + s * 0.16, cx + s * 0.38, cy + s * 0.38, s * 0.13, c, a);
}

/// Signal bars (network).
pub fn signal(cv: &mut Canvas, x: f32, y: f32, s: f32, c: Color, a: f32) {
    let bw = s * 0.16;
    for i in 0..4 {
        let h = s * (0.3 + 0.23 * i as f32);
        let bx = x + i as f32 * (bw + s * 0.1);
        cv.fill_rrect(bx, y + s - h, bw, h, bw * 0.5, c, if i < 3 { a } else { a * 0.45 });
    }
}

pub fn battery(cv: &mut Canvas, x: f32, y: f32, w: f32, h: f32, level: f32, c: Color, a: f32) {
    cv.stroke_rrect(x, y, w, h, h * 0.35, 1.3, c, a * 0.9);
    cv.fill_rrect(x + w + 1.0, y + h * 0.3, 2.0, h * 0.4, 1.0, c, a * 0.7);
    cv.fill_rrect(x + 2.5, y + 2.5, (w - 5.0) * level, h - 5.0, (h - 5.0) * 0.3, c, a);
}

/// Aurora mark: a split ring, teal to violet.
pub fn aurora_mark(cv: &mut Canvas, cx: f32, cy: f32, r: f32) {
    cv.shape((cx - r - 2.0, cy - r - 2.0, cx + r + 2.0, cy + r + 2.0),
        |px, py| {
            let d = libm::sqrtf((px - cx) * (px - cx) + (py - cy) * (py - cy));
            libm::fabsf(d - r * 0.72) - r * 0.26
        },
        |px, py| mix(ACCENT, VIOLET, ((px - cx) - (py - cy)) / (4.0 * r) + 0.5), 1.0);
    cv.fill_circle(cx + r * 0.55, cy - r * 0.55, r * 0.22, WHITE, 0.95);
}

/// Folder: rounded body with a tab, two-tone.
pub fn folder(cv: &mut Canvas, x: f32, y: f32, s: f32, top: Color, bot: Color) {
    let (w, h) = (s, s * 0.78);
    let y = y + s * 0.12;
    cv.fill_rrect(x, y, w * 0.45, h * 0.3, s * 0.06, mix(top, crate::theme::BLACK, 0.12), 1.0);
    cv.fill_rrect_vgrad(x, y + h * 0.12, w, h * 0.88, s * 0.1, top, bot, 1.0);
    cv.fill_rrect(x, y + h * 0.12, w, s * 0.05, s * 0.02, WHITE, 0.25);
}

/// Document: page with folded corner and text lines.
pub fn document(cv: &mut Canvas, x: f32, y: f32, s: f32, accent: Color) {
    let w = s * 0.74;
    let x = x + (s - w) * 0.5;
    cv.shadow(x, y + 1.0, w, s, s * 0.08, 4.0, BLACK, 0.12);
    cv.fill_rrect(x, y, w, s, s * 0.08, WHITE, 1.0);
    cv.stroke_rrect(x, y, w, s, s * 0.08, 1.0, HAIRLINE, 1.0);
    cv.fill_rrect(x + w - s * 0.24, y, s * 0.24, s * 0.24, s * 0.06, SURFACE_2, 1.0);
    for i in 0..4 {
        let lw = if i == 3 { w * 0.4 } else { w * 0.62 };
        cv.fill_rrect(x + w * 0.18, y + s * (0.36 + 0.13 * i as f32), lw, s * 0.05, s * 0.025,
            if i == 0 { accent } else { INK_3 }, if i == 0 { 0.9 } else { 0.5 });
    }
}

pub fn lock(cv: &mut Canvas, x: f32, y: f32, s: f32, c: Color, a: f32) {
    cv.stroke_rrect(x + s * 0.22, y, s * 0.56, s * 0.6, s * 0.28, s * 0.12, c, a);
    cv.fill_rrect(x + s * 0.1, y + s * 0.4, s * 0.8, s * 0.6, s * 0.14, c, a);
}

pub fn sliders(cv: &mut Canvas, cx: f32, cy: f32, s: f32, c: Color) {
    for (i, k) in [0.3f32, 0.7, 0.45].iter().enumerate() {
        let y = cy + (i as f32 - 1.0) * s * 0.3;
        cv.line(cx - s * 0.4, y, cx + s * 0.4, y, s * 0.09, c, 0.9);
        cv.fill_circle(cx - s * 0.4 + s * 0.8 * k, y, s * 0.13, c, 1.0);
    }
}

pub fn people(cv: &mut Canvas, cx: f32, cy: f32, s: f32, c: Color) {
    cv.fill_circle(cx - s * 0.18, cy - s * 0.15, s * 0.16, c, 1.0);
    cv.fill_rrect(cx - s * 0.46, cy + s * 0.06, s * 0.56, s * 0.34, s * 0.17, c, 1.0);
    cv.fill_circle(cx + s * 0.22, cy - s * 0.1, s * 0.13, c, 0.75);
    cv.fill_rrect(cx + s * 0.02, cy + s * 0.1, s * 0.44, s * 0.3, s * 0.15, c, 0.75);
}

pub fn home(cv: &mut Canvas, cx: f32, cy: f32, s: f32, c: Color, a: f32) {
    cv.line(cx - s * 0.42, cy - s * 0.02, cx, cy - s * 0.4, s * 0.12, c, a);
    cv.line(cx, cy - s * 0.4, cx + s * 0.42, cy - s * 0.02, s * 0.12, c, a);
    cv.fill_rrect(cx - s * 0.3, cy - s * 0.08, s * 0.6, s * 0.48, s * 0.08, c, a);
}

pub fn disk(cv: &mut Canvas, cx: f32, cy: f32, s: f32, c: Color, a: f32) {
    cv.stroke_rrect(cx - s * 0.45, cy - s * 0.3, s * 0.9, s * 0.6, s * 0.14, s * 0.11, c, a);
    cv.fill_circle(cx + s * 0.22, cy, s * 0.07, c, a);
}

pub fn glyph_dot(cv: &mut Canvas, cx: f32, cy: f32, s: f32, c: Color, a: f32) {
    cv.fill_rrect(cx - s * 0.36, cy - s * 0.3, s * 0.72, s * 0.6, s * 0.12, c, a);
}

#[derive(Clone, Copy)]
pub enum AppIcon { Files, Terminal, Find, Settings, Notes, Public }

/// Circular app icon with a diagonal gradient (shelf + Find results).
pub fn app(cv: &mut Canvas, fonts: &mut crate::text::Fonts, which: AppIcon, cx: f32, cy: f32, d: f32) {
    let r = d * 0.5;
    let (c0, c1) = match which {
        AppIcon::Files => (crate::canvas::rgb(0x5E, 0xEA, 0xD4), crate::canvas::rgb(0x0E, 0x74, 0x90)),
        AppIcon::Terminal => (crate::canvas::rgb(0x33, 0x3B, 0x4C), crate::canvas::rgb(0x0B, 0x0F, 0x17)),
        AppIcon::Find => (crate::canvas::rgb(0xA7, 0x8B, 0xFA), INDIGO),
        AppIcon::Settings => (crate::canvas::rgb(0xCB, 0xD5, 0xE1), crate::canvas::rgb(0x47, 0x55, 0x69)),
        AppIcon::Notes => (crate::canvas::rgb(0xFD, 0xE6, 0x8A), crate::canvas::rgb(0xEA, 0x58, 0x0C)),
        AppIcon::Public => (crate::canvas::rgb(0x86, 0xEF, 0xAC), crate::canvas::rgb(0x15, 0x80, 0x3D)),
    };
    cv.shadow(cx - r, cy - r + 2.0, d, d, r, 6.0, BLACK, 0.35);
    cv.fill_circle_grad(cx, cy, r, c0, c1, 1.0);
    cv.stroke_circle(cx, cy, r - 0.6, 1.2, WHITE, 0.18);
    let s = d * 0.5;
    match which {
        AppIcon::Files => {
            cv.fill_rrect(cx - s * 0.5, cy - s * 0.36, s * 0.42, s * 0.2, s * 0.06, WHITE, 0.75);
            cv.fill_rrect(cx - s * 0.5, cy - s * 0.24, s, s * 0.66, s * 0.12, WHITE, 0.95);
        }
        AppIcon::Terminal => {
            fonts.draw_centered(cv, crate::text::Face::Mono, d * 0.36, cx, cy + d * 0.13, ">_", ACCENT, 1.0);
        }
        AppIcon::Find => magnifier(cv, cx, cy, s * 1.05, WHITE, 1.0),
        AppIcon::Settings => sliders(cv, cx, cy, s, WHITE),
        AppIcon::Notes => {
            for i in 0..3 {
                let w = if i == 2 { s * 0.5 } else { s * 0.85 };
                cv.fill_rrect(cx - s * 0.42, cy - s * 0.3 + i as f32 * s * 0.3, w, s * 0.13, s * 0.06, WHITE, 0.95);
            }
        }
        AppIcon::Public => people(cv, cx, cy, s * 1.1, WHITE),
    }
}

// ---------------------------------------------------------------- 0.9 set

/// Hue pair (front top, front bottom) for a folder by name: well-known
/// folders get their own colour, everything else follows the accent.
pub fn folder_hue(name: &str, accent: Color) -> (Color, Color) {
    use crate::canvas::rgb;
    match name {
        "Documents" | "Reports" => (rgb(0x8F, 0xB4, 0xFF), rgb(0x4F, 0x7C, 0xF7)),
        "Downloads" => (rgb(0x86, 0xEF, 0xC4), rgb(0x10, 0xA3, 0x7F)),
        "Pictures" => (rgb(0xFF, 0xB4, 0x9A), rgb(0xF0, 0x5D, 0x5E)),
        "Projects" | "aurora-os" => (rgb(0xC4, 0xB5, 0xFD), rgb(0x7C, 0x5C, 0xF0)),
        "Public" | "public" | "Team" => (rgb(0xFD, 0xE0, 0x7A), rgb(0xF5, 0xA5, 0x0B)),
        "tmp" | "Temporary" | "var" | "log" => (rgb(0xD5, 0xDB, 0xE5), rgb(0x8E, 0x9A, 0xAE)),
        _ => (mix(accent, WHITE, 0.35), mix(accent, rgb(0x0E, 0x74, 0x90), 0.5)),
    }
}

/// Layered folder: back plate with a tab, two paper sheets peeking out, and
/// a frosted front pocket. `w` x `h` is the art box (about 4:3).
pub fn folder_rich(cv: &mut Canvas, x: f32, y: f32, w: f32, h: f32, hue: (Color, Color), papers: usize) {
    let (top, bot) = hue;
    let back = mix(bot, BLACK, 0.22);
    let r = w * 0.09;
    cv.shadow(x + w * 0.04, y + h * 0.2, w * 0.92, h * 0.8, r, 8.0, mix(bot, BLACK, 0.4), 0.30);
    // Back plate with tab.
    cv.fill_rrect(x, y + h * 0.04, w * 0.42, h * 0.24, r * 0.8, back, 1.0);
    cv.fill_rrect(x, y + h * 0.12, w, h * 0.86, r, back, 1.0);
    // Paper sheets.
    let sheets = papers.min(2);
    for i in 0..sheets {
        let (sx, sy) = if i == 0 { (x + w * 0.14, y + h * 0.02) } else { (x + w * 0.44, y + h * 0.08) };
        let (sw, sh) = (w * 0.42, h * 0.62);
        cv.shadow(sx, sy, sw, sh, w * 0.04, 3.0, BLACK, 0.12);
        cv.fill_rrect(sx, sy, sw, sh, w * 0.04, WHITE, 1.0);
        for k in 0..3 {
            let lw = if k == 2 { sw * 0.4 } else { sw * 0.68 };
            cv.fill_rrect(sx + sw * 0.14, sy + sh * (0.18 + 0.13 * k as f32), lw, h * 0.035, h * 0.02, INK_3, 0.45);
        }
    }
    // Front pocket: frosted gradient with a highlight edge.
    let fy = y + h * 0.36;
    cv.fill_rrect_vgrad(x, fy, w, h - (fy - y), r, top, bot, 0.9);
    cv.fill_rrect(x + r, fy + 1.0, w - 2.0 * r, 1.4, 0.7, WHITE, 0.55);
    cv.fill_rrect(x + w * 0.12, y + h * 0.86, w * 0.76, 1.2, 0.6, WHITE, 0.22);
}

/// Small file-type glyph for list rows.
pub fn doc_small(cv: &mut Canvas, x: f32, y: f32, s: f32, c: Color, a: f32) {
    let w = s * 0.76;
    cv.stroke_rrect(x + (s - w) * 0.5, y, w, s, s * 0.14, s * 0.1, c, a);
    cv.fill_rrect(x + s * 0.32, y + s * 0.42, s * 0.36, s * 0.08, s * 0.04, c, a);
    cv.fill_rrect(x + s * 0.32, y + s * 0.62, s * 0.26, s * 0.08, s * 0.04, c, a);
}

/// Round avatar with a gradient seeded by the name and its initial.
pub fn avatar(cv: &mut Canvas, f: &mut crate::text::Fonts, cx: f32, cy: f32, r: f32, name: &str, admin: bool) {
    use crate::canvas::rgb;
    let h = name.bytes().fold(7u32, |a, b| a.wrapping_mul(31).wrapping_add(b as u32));
    let pairs = [
        (rgb(0x5E, 0xEA, 0xD4), rgb(0x0E, 0x74, 0x90)), (rgb(0xA7, 0x8B, 0xFA), rgb(0x43, 0x38, 0xCA)),
        (rgb(0xFD, 0xA4, 0xAF), rgb(0xBE, 0x18, 0x5D)), (rgb(0x93, 0xC5, 0xFD), rgb(0x1D, 0x4E, 0xD8)),
    ];
    let (c0, c1) = if admin { (rgb(0xFD, 0xE6, 0x8A), rgb(0xD9, 0x77, 0x06)) } else { pairs[(h % 4) as usize] };
    cv.fill_circle_grad(cx, cy, r, c0, c1, 1.0);
    cv.stroke_circle(cx, cy, r - 0.6, 1.2, WHITE, 0.25);
    let ini: alloc::string::String = name.chars().next().map(|c| c.to_ascii_uppercase()).into_iter().collect();
    f.draw_centered(cv, crate::text::Face::Semibold, r * 0.9, cx, cy + r * 0.32, &ini, WHITE, 1.0);
}

/// Crescent moon (sleep).
pub fn moon(cv: &mut Canvas, cx: f32, cy: f32, s: f32, c: Color, a: f32) {
    let r = s * 0.42;
    let (ox, oy) = (cx + r * 0.55, cy - r * 0.45);
    cv.shape((cx - r - 1.0, cy - r - 1.0, cx + r + 1.0, cy + r + 1.0), |px, py| {
        let d1 = libm::sqrtf((px - cx) * (px - cx) + (py - cy) * (py - cy)) - r;
        let d2 = libm::sqrtf((px - ox) * (px - ox) + (py - oy) * (py - oy)) - r * 0.82;
        d1.max(-d2)
    }, |_, _| c, a);
}

/// Ring with a gap around angle `gap_at` (radians, 0 = right, -pi/2 = top).
fn arc(cv: &mut Canvas, cx: f32, cy: f32, r: f32, sw: f32, gap_at: f32, gap: f32, c: Color, a: f32) {
    let e = r + sw;
    cv.shape((cx - e, cy - e, cx + e, cy + e), |px, py| {
        let (dx, dy) = (px - cx, py - cy);
        let ring = libm::fabsf(libm::sqrtf(dx * dx + dy * dy) - r) - sw * 0.5;
        let mut da = libm::atan2f(dy, dx) - gap_at;
        while da > core::f32::consts::PI { da -= 2.0 * core::f32::consts::PI; }
        while da < -core::f32::consts::PI { da += 2.0 * core::f32::consts::PI; }
        if libm::fabsf(da) < gap * 0.5 { 9.0 } else { ring }
    }, |_, _| c, a);
}

/// Power symbol (shut down).
pub fn power(cv: &mut Canvas, cx: f32, cy: f32, s: f32, c: Color, a: f32) {
    arc(cv, cx, cy + s * 0.04, s * 0.36, s * 0.1, -core::f32::consts::FRAC_PI_2, 1.4, c, a);
    cv.line(cx, cy - s * 0.42, cx, cy - s * 0.02, s * 0.1, c, a);
}

/// Circular arrow (restart).
pub fn restart(cv: &mut Canvas, cx: f32, cy: f32, s: f32, c: Color, a: f32) {
    let r = s * 0.36;
    arc(cv, cx, cy, r, s * 0.1, -core::f32::consts::FRAC_PI_2 + 0.5, 1.0, c, a);
    // Arrow head at the end of the arc (just right of the top).
    let (hx, hy) = (cx + r * 0.25, cy - r);
    cv.line(hx, hy, hx - s * 0.16, hy - s * 0.14, s * 0.1, c, a);
    cv.line(hx, hy, hx - s * 0.18, hy + s * 0.12, s * 0.1, c, a);
}

/// Right arrow in a circle (submit).
pub fn arrow_right(cv: &mut Canvas, cx: f32, cy: f32, s: f32, c: Color, a: f32) {
    cv.line(cx - s * 0.3, cy, cx + s * 0.28, cy, s * 0.12, c, a);
    cv.line(cx + s * 0.28, cy, cx + s * 0.06, cy - s * 0.22, s * 0.12, c, a);
    cv.line(cx + s * 0.28, cy, cx + s * 0.06, cy + s * 0.22, s * 0.12, c, a);
}

/// Shield with a tick (security toasts).
pub fn shield(cv: &mut Canvas, cx: f32, cy: f32, s: f32, c: Color, a: f32) {
    let (w, h) = (s * 0.8, s * 0.92);
    let (x0, y0) = (cx - w * 0.5, cy - h * 0.5);
    cv.shape((x0 - 1.0, y0 - 1.0, x0 + w + 1.0, y0 + h + 1.0), |px, py| {
        let t = ((py - y0) / h).clamp(0.0, 1.0);
        let half = if t < 0.55 { w * 0.5 } else { w * 0.5 * (1.0 - (t - 0.55) / 0.45) };
        let dx = libm::fabsf(px - cx) - half;
        let dy = (y0 - py).max(py - (y0 + h));
        dx.max(dy)
    }, |_, _| c, a);
}

pub fn tick(cv: &mut Canvas, cx: f32, cy: f32, s: f32, c: Color, a: f32) {
    cv.line(cx - s * 0.3, cy, cx - s * 0.08, cy + s * 0.22, s * 0.14, c, a);
    cv.line(cx - s * 0.08, cy + s * 0.22, cx + s * 0.32, cy - s * 0.22, s * 0.14, c, a);
}

/// Half-filled circle (appearance).
pub fn contrast(cv: &mut Canvas, cx: f32, cy: f32, s: f32, c: Color, a: f32) {
    cv.stroke_circle(cx, cy, s * 0.38, s * 0.1, c, a);
    let r = s * 0.38;
    cv.shape((cx, cy - r, cx + r, cy + r), |px, py| libm::sqrtf((px - cx) * (px - cx) + (py - cy) * (py - cy)) - r, |_, _| c, a);
}
