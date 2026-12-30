//! Aurora's own icon set, drawn as vectors. What shows a thing or a sign (an app, a file, a tick) looks the same in every
//! language; what points somewhere is turned with the window it is in.
use crate::canvas::{mix, sd_rrect, Canvas, Color};
use crate::theme::*;
#[path = "icons/identity.rs"]
mod identity;
pub use identity::{app, file, hue, play, AppIcon, FileIcon};
#[path = "icons/page.rs"]
mod page;
pub use page::page;
#[path = "icons/sign.rs"]
mod sign;
pub use sign::Sign;

pub fn magnifier(cv: &mut Canvas, cx: f32, cy: f32, s: f32, c: Color, a: f32) {
    if cv.is_turned() { return cv.upright(cx, 0.0, |cv, cx| magnifier(cv, cx, cy, s, c, a)); }
    let r = s * 0.32;
    cv.stroke_circle(cx - s * 0.08, cy - s * 0.08, r, s * 0.12, c, a);
    cv.line(cx + s * 0.16, cy + s * 0.16, cx + s * 0.38, cy + s * 0.38, s * 0.13, c, a);
}

/// Compact Aurora status Wi-Fi glyph, inspired by filled mobile status symbols.
/// A dim fan is always present; signal strength lights concentric sections
/// continuously, so an interrupted animation never jumps between icons.
/// With no strength at all it is struck out, so that "not connected" does not look like a weak network.
pub fn wifi_expressive(cv: &mut Canvas, x: f32, y: f32, s: f32, strength: f32, c: Color, a: f32) {
    let (cx, cy) = (x + s * 0.5, y + s * 0.90);
    let bounds = (x - 1.0, y - 1.0, x + s + 1.0, y + s + 1.0);
    let fan = |px: f32, py: f32, r: f32| {
        let dx = px - cx;
        let dy = cy - py;
        let radial = libm::sqrtf(dx * dx + dy * dy) - r;
        // Broad angular fan with slightly rounded, antialiased ends.
        radial.max((libm::fabsf(dx) - dy * 0.84) * 0.765).max(-dy)
    };
    let r = s * 0.86;
    let off = (1.0 - strength).clamp(0.0, 1.0);
    // The stroke across it, from the upper left to the lower right, with a gap at both sides.
    let (ax, ay, bx, by, sw) = (x + s * 0.17, y + s * 0.10, x + s * 0.83, y + s * 0.90, (s * 0.10).max(1.1));
    let across = |px: f32, py: f32| {
        let (dx, dy) = (bx - ax, by - ay);
        let t = (((px - ax) * dx + (py - ay) * dy) / (dx * dx + dy * dy)).clamp(0.0, 1.0);
        let (qx, qy) = (px - ax - dx * t, py - ay - dy * t);
        libm::sqrtf(qx * qx + qy * qy)
    };
    // (It closes as the strength comes: no pixel jumps.)
    let gap = sw * 1.15 * off - 0.5 * (1.0 - off);
    cv.shape(bounds, |px, py| fan(px, py, r).max(gap - across(px, py)), |_, _| c, a * (0.20 + 0.20 * off));
    if off > 0.0 { cv.shape(bounds, |px, py| across(px, py) - sw * 0.5, |_, _| c, a * 0.78 * off); }
    // Three non-overlapping radial sections: lower, middle and outer.
    for i in 0..3 {
        let opacity = a * 0.82 * (strength - i as f32).clamp(0.0, 1.0);
        if opacity <= 0.0 { continue; }
        let inner = r * i as f32 / 3.0;
        let outer = r * (i + 1) as f32 / 3.0;
        cv.shape(bounds, |px, py| {
            let dx = px - cx;
            let dy = cy - py;
            let distance = libm::sqrtf(dx * dx + dy * dy);
            let d = fan(px, py, outer);
            if i == 0 { d } else { d.max(inner - distance) }
        }, |_, _| c, opacity);
    }
}

/// Named motion profiles, normalized to unit mass.
#[derive(Clone, Copy, Debug)]
pub enum MotionProfile { Precise, Responsive, Expressive, Elastic, Spatial, Gentle }
impl MotionProfile {
    pub fn parameters(self) -> (f32, f32) {
        match self {
            Self::Precise => (576.0, 1.0),
            Self::Responsive => (800.0, 0.85),
            Self::Expressive => (400.0, 0.75),
            Self::Elastic => (300.0, 0.55),
            Self::Spatial => (250.0, 0.85),
            Self::Gentle => (150.0, 1.0),
        }
    }
}

/// Analytic spring solution, retaining velocity across target changes.
#[derive(Clone, Copy, Debug)]
pub struct StatusSpring { pub value: f32, pub velocity: f32 }
impl StatusSpring {
    pub const fn new(value: f32) -> Self { Self { value, velocity: 0.0 } }
    pub fn advance(&mut self, target: f32, elapsed_ms: u64, animations: bool) {
        self.advance_profile(target, elapsed_ms, animations, MotionProfile::Precise);
    }
    pub fn advance_profile(&mut self, target: f32, elapsed_ms: u64, animations: bool, profile: MotionProfile) {
        if !animations || elapsed_ms >= 1000 {
            *self = Self::new(target);
            return;
        }
        let t = elapsed_ms as f32 * 0.001;
        let (k, z) = profile.parameters();
        let omega = libm::sqrtf(k);
        let d = self.value - target;
        let v = self.velocity;
        let alpha = z * omega;
        let decay = libm::expf(-alpha * t);
        if z == 1.0 {
            let b = v + omega * d;
            self.value = target + (d + b * t) * decay;
            self.velocity = (v - omega * b * t) * decay;
        } else {
            let beta = omega * libm::sqrtf(1.0 - z * z);
            let b = (v + alpha * d) / beta;
            let c = libm::cosf(beta * t);
            let s = libm::sinf(beta * t);
            let q = d * c + b * s;
            self.value = target + decay * q;
            self.velocity = decay * (beta * (-d * s + b * c) - alpha * q);
        }
        if (self.value - target).abs() < 0.005 && self.velocity.abs() < 0.05 {
            *self = Self::new(target);
        }
    }
    pub fn settled(&self, target: f32) -> bool { self.value == target && self.velocity == 0.0 }
}

/// Finite settling curve shared by shell motion. Critically damped,
/// normalized to finish at the deadline; no overshoot or endless wake-ups.
pub fn settle_motion(progress: f32) -> f32 {
    let p = progress.clamp(0.0, 1.0);
    if p == 0.0 || p == 1.0 { return p; }
    let t = 7.0 * p;
    (1.0 - (1.0 + t) * libm::expf(-t)) / (1.0 - 8.0 * libm::expf(-7.0))
}

/// Finite expressive transition; callers supply elapsed milliseconds and accessibility preference.
pub fn status_motion(from: f32, to: f32, elapsed_ms: u32, animations: bool) -> f32 {
    if !animations || elapsed_ms >= 240 { return to; }
    let t = elapsed_ms as f32 / 240.0;
    let k = 1.0 - (1.0 - t) * (1.0 - t) * (1.0 - t);
    from + (to - from) * k
}

/// A battery with so many percent; one that is being charged has a flash of lightning over it.
pub fn battery(cv: &mut Canvas, x: f32, y: f32, w: f32, h: f32, (percent, charging): (u8, bool), c: Color, a: f32) {
    let level = percent as f32 / 100.0;
    cv.fill_rrect(x, y, w, h, h * 0.38, c, a * 0.24);
    cv.stroke_rrect(x, y, w, h, h * 0.38, 1.2, c, a * 0.85);
    cv.fill_rrect(x + w + 1.0, y + h * 0.3, 2.0, h * 0.4, 1.0, c, a * 0.85);
    let fill = (w - 3.6) * level.clamp(0.0, 1.0);
    if fill > 0.0 { cv.fill_rrect(x + 1.8, y + 1.8, fill, h - 3.6, (h * 0.19).min(fill * 0.5), c, a); }
    if charging {
        let (cx, cy) = (x + w * 0.5, y + h * 0.5);
        for (sw, c, a) in [(3.4, BLACK, a * 0.75), (1.6, c, a)] {
            cv.line(cx + h * 0.16, cy - h * 0.48, cx - h * 0.18, cy + h * 0.06, sw, c, a);
            cv.line(cx - h * 0.18, cy + h * 0.06, cx + h * 0.18, cy - h * 0.06, sw, c, a);
            cv.line(cx + h * 0.18, cy - h * 0.06, cx - h * 0.16, cy + h * 0.48, sw, c, a);
        }
    }
}

/// Aurora mark: a split ring, teal to violet.
pub fn aurora_mark(cv: &mut Canvas, cx: f32, cy: f32, r: f32) {
    if cv.is_turned() { return cv.upright(cx, 0.0, |cv, cx| aurora_mark(cv, cx, cy, r)); }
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
    let y = y + s * 0.14;
    let back = mix(bot, BLACK, 0.15);
    cv.fill_rrect(x + s * 0.025, y, s * 0.47, s * 0.36, s * 0.13, back, 1.0);
    cv.fill_rrect(x + s * 0.025, y + s * 0.15, s * 0.95, s * 0.59, s * 0.13, back, 1.0);
    cv.fill_rrect_vgrad(x, y + s * 0.24, s, s * 0.51, s * 0.13, top, bot, 1.0);
    cv.line(x + s * 0.13, y + s * 0.29, x + s * 0.87, y + s * 0.29, (s * 0.04).max(0.65), WHITE, 0.47);
}

pub fn lock(cv: &mut Canvas, x: f32, y: f32, s: f32, c: Color, a: f32) {
    cv.stroke_rrect(x + s * 0.22, y, s * 0.56, s * 0.6, s * 0.28, s * 0.12, c, a);
    cv.fill_rrect(x + s * 0.1, y + s * 0.4, s * 0.8, s * 0.6, s * 0.14, c, a);
}

/// A bell, for notifications.
pub fn bell(cv: &mut Canvas, cx: f32, cy: f32, s: f32, c: Color, a: f32) {
    cv.shape((cx - s * 0.5, cy - s * 0.5, cx + s * 0.5, cy + s * 0.5), |px, py| {
        let (x, y) = ((px - cx) / s, (py - cy) / s);
        let round = |ox: f32, oy: f32, r: f32| libm::sqrtf((x - ox) * (x - ox) + (y - oy) * (y - oy)) - r;
        let dome = round(0.0, -0.09, 0.27).min(sd_rrect(x, y, -0.27, -0.09, 0.54, 0.31, 0.02));
        let rim = sd_rrect(x, y, -0.39, 0.13, 0.78, 0.12, 0.06);
        // What rings hangs below, with a gap.
        let tongue = round(0.0, 0.29, 0.13).max(0.31 - y);
        dome.min(rim).min(tongue).min(round(0.0, -0.37, 0.065)) * s
    }, |_, _| c, a);
}

/// A line that beats, for what is at work.
pub fn pulse(cv: &mut Canvas, cx: f32, cy: f32, s: f32, c: Color) {
    let at = [(-0.46, 0.0), (-0.22, 0.0), (-0.09, -0.32), (0.10, 0.30), (0.22, 0.0), (0.46, 0.0)].map(|(x, y): (f32, f32)| (cx + x * s, cy + y * s));
    for p in at.windows(2) { cv.line(p[0].0, p[0].1, p[1].0, p[1].1, s * 0.085, c, 1.0); }
}
/// Two windows, one before the other.
pub fn windows(cv: &mut Canvas, cx: f32, cy: f32, s: f32, c: Color) {
    let line = s * 0.075;
    let (x, y, w, h) = (cx - s * 0.44, cy - s * 0.20, s * 0.62, s * 0.52);
    // (Only what of the one behind can be seen.)
    let (bx, by) = (x + s * 0.24, y - s * 0.18);
    cv.line(bx + s * 0.08, by, bx + w - s * 0.08, by, line, c, 1.0);
    cv.line(bx + w, by + s * 0.08, bx + w, by + h - s * 0.08, line, c, 1.0);
    for (px, py, dx, dy) in [(bx + s * 0.08, by, -0.08, 0.08), (bx + w - s * 0.08, by, 0.08, 0.08), (bx + w - s * 0.08, by + h, 0.08, -0.08)] { cv.line(px, py, px + dx * s, py + dy * s, line, c, 1.0); }
    cv.stroke_rrect(x, y, w, h, s * 0.09, line, c, 1.0);
    cv.line(x, y + s * 0.15, x + w, y + s * 0.15, line, c, 1.0);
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

/// A trash can: the lid with its handle, and the body with two lines down it.
pub fn bin(cv: &mut Canvas, cx: f32, cy: f32, s: f32, c: Color, a: f32) {
    let line = (s * 0.09).max(0.8);
    cv.line(cx - s * 0.4, cy - s * 0.3, cx + s * 0.4, cy - s * 0.3, line, c, a);
    cv.line(cx - s * 0.13, cy - s * 0.43, cx + s * 0.13, cy - s * 0.43, line, c, a);
    cv.fill_rrect(cx - s * 0.3, cy - s * 0.2, s * 0.6, s * 0.66, s * 0.12, c, a * 0.24);
    cv.stroke_rrect(cx - s * 0.3, cy - s * 0.2, s * 0.6, s * 0.66, s * 0.12, line, c, a);
    for x in [-0.1, 0.1] { cv.line(cx + s * x, cy - s * 0.02, cx + s * x, cy + s * 0.28, line * 0.8, c, a); }
}

/// A page with lines of writing: Documents.
pub fn documents(cv: &mut Canvas, cx: f32, cy: f32, s: f32, c: Color, a: f32) {
    let line = (s * 0.087).max(0.8);
    let (x, y, w, h) = (cx - s * 0.36, cy - s * 0.46, s * 0.72, s * 0.92);
    cv.fill_rrect(x, y, w, h, s * 0.15, c, a * 0.24);
    cv.stroke_rrect(x, y, w, h, s * 0.15, line, c, a);
    for (dy, k) in [(-0.17, 0.19), (0.03, 0.19), (0.23, 0.04)] { cv.line(cx - s * 0.19, cy + s * dy, cx + s * k, cy + s * dy, line, c, a); }
}

/// An arrow coming down into a tray: Downloads.
pub fn downloads(cv: &mut Canvas, cx: f32, cy: f32, s: f32, c: Color, a: f32) {
    let line = (s * 0.105).max(0.9);
    let all = [[0.0, -0.44, 0.0, 0.14], [-0.22, -0.07, 0.0, 0.15], [0.22, -0.07, 0.0, 0.15], [-0.40, 0.16, -0.40, 0.40], [-0.40, 0.40, 0.40, 0.40], [0.40, 0.40, 0.40, 0.16]];
    cv.lines(&all.map(|[x0, y0, x1, y1]| [cx + s * x0, cy + s * y0, cx + s * x1, cy + s * y1]), line, c, a);
}

/// The sun over two hills, in a frame: Pictures.
pub fn pictures(cv: &mut Canvas, cx: f32, cy: f32, s: f32, c: Color, a: f32) {
    if cv.is_turned() { return cv.upright(cx, 0.0, |cv, cx| pictures(cv, cx, cy, s, c, a)); }
    let line = (s * 0.087).max(0.8);
    cv.fill_rrect(cx - s * 0.48, cy - s * 0.40, s * 0.96, s * 0.80, s * 0.17, c, a * 0.24);
    cv.stroke_rrect(cx - s * 0.48, cy - s * 0.40, s * 0.96, s * 0.80, s * 0.17, line, c, a);
    cv.fill_circle(cx - s * 0.20, cy - s * 0.13, s * 0.09, c, a);
    cv.lines(&[[cx - s * 0.36, cy + s * 0.25, cx - s * 0.13, cy + s * 0.05], [cx - s * 0.13, cy + s * 0.05, cx + s * 0.01, cy + s * 0.17],
        [cx + s * 0.01, cy + s * 0.17, cx + s * 0.18, cy - s * 0.06], [cx + s * 0.18, cy - s * 0.06, cx + s * 0.37, cy + s * 0.17]], line, c, a);
}

/// A window with a prompt in it: Projects.
pub fn projects(cv: &mut Canvas, cx: f32, cy: f32, s: f32, c: Color, a: f32) {
    if cv.is_turned() { return cv.upright(cx, 0.0, |cv, cx| projects(cv, cx, cy, s, c, a)); }
    let line = (s * 0.087).max(0.8);
    cv.fill_rrect(cx - s * 0.48, cy - s * 0.40, s * 0.96, s * 0.80, s * 0.17, c, a * 0.24);
    cv.stroke_rrect(cx - s * 0.48, cy - s * 0.40, s * 0.96, s * 0.80, s * 0.17, line, c, a);
    cv.lines(&[[cx - s * 0.25, cy - s * 0.15, cx - s * 0.07, cy], [cx - s * 0.07, cy, cx - s * 0.25, cy + s * 0.15],
        [cx + s * 0.05, cy + s * 0.17, cx + s * 0.25, cy + s * 0.17]], line, c, a);
}

/// One in front and one at each side: Team.
pub fn team(cv: &mut Canvas, cx: f32, cy: f32, s: f32, c: Color, a: f32) {
    for side in [-1.0, 1.0] {
        cv.fill_circle(cx + side * s * 0.33, cy - s * 0.13, s * 0.12, c, a * 0.62);
        cv.fill_rrect(cx + side * s * 0.36 - s * 0.14, cy + s * 0.06, s * 0.28, s * 0.27, s * 0.13, c, a * 0.62);
    }
    cv.fill_circle(cx, cy - s * 0.21, s * 0.165, c, a);
    cv.fill_rrect(cx - s * 0.245, cy + s * 0.02, s * 0.49, s * 0.40, s * 0.19, c, a);
}

/// A clock: what is in Temporary goes again.
pub fn temporary(cv: &mut Canvas, cx: f32, cy: f32, s: f32, c: Color, a: f32) {
    if cv.is_turned() { return cv.upright(cx, 0.0, |cv, cx| temporary(cv, cx, cy, s, c, a)); }
    let line = (s * 0.087).max(0.8);
    cv.fill_circle(cx, cy, s * 0.44, c, a * 0.24);
    cv.stroke_circle(cx, cy, s * 0.42, line, c, a);
    cv.lines(&[[cx, cy - s * 0.22, cx, cy + s * 0.01], [cx, cy + s * 0.01, cx + s * 0.16, cy + s * 0.11]], line, c, a);
}

/// A USB stick: a disk that can be taken out.
pub fn stick(cv: &mut Canvas, cx: f32, cy: f32, s: f32, c: Color, a: f32) {
    let line = (s * 0.087).max(0.8);
    cv.stroke_rrect(cx - s * 0.17, cy - s * 0.48, s * 0.34, s * 0.36, s * 0.05, line, c, a);
    cv.fill_rrect(cx - s * 0.28, cy - s * 0.17, s * 0.56, s * 0.64, s * 0.14, c, a);
}

pub fn disk(cv: &mut Canvas, cx: f32, cy: f32, s: f32, c: Color, a: f32) {
    let (x, y) = (cx - s * 0.46, cy - s * 0.36);
    cv.fill_rrect(x, y, s * 0.92, s * 0.72, s * 0.17, c, a * 0.24);
    cv.stroke_rrect(x, y, s * 0.92, s * 0.72, s * 0.17, (s * 0.087).max(0.7), c, a);
    cv.line(x + s * 0.14, cy, x + s * 0.78, cy, (s * 0.07).max(0.65), c, a);
    cv.fill_circle(cx + s * 0.23, cy + s * 0.16, s * 0.064, c, a);
}

// ---------------------------------------------------------------- 0.9 set

/// Hue pair (front top, front bottom) for a folder by name: well-known
/// folders get their own colour, everything else follows the accent.
pub fn folder_hue(name: &str, accent: Color) -> (Color, Color) {
    use crate::canvas::rgb;
    match name {
        "Documents" | "Reports" => (rgb(0x8F, 0xB4, 0xFF), rgb(0x4F, 0x7C, 0xF7)),
        "Downloads" => (rgb(0x86, 0xEF, 0xC4), rgb(0x10, 0xA3, 0x7F)),
        "Pictures" | "Photos" => (rgb(0xFF, 0xB4, 0x9A), rgb(0xDF, 0x59, 0x69)),
        "Music" => (0xF1ABD6, 0xA34AA6),
        "Videos" => (0xA7B9FB, 0x5365BF),
        "Projects" | "aurora-os" => (rgb(0xC4, 0xB5, 0xFD), rgb(0x7C, 0x5C, 0xF0)),
        "Public" | "public" | "Team" => (rgb(0xFD, 0xE0, 0x7A), rgb(0xF5, 0xA5, 0x0B)),
        "tmp" | "Temporary" | "var" | "log" => (rgb(0xD5, 0xDB, 0xE5), rgb(0x8E, 0x9A, 0xAE)),
        _ => (mix(accent, WHITE, 0.35), mix(accent, rgb(0x0E, 0x74, 0x90), 0.5)),
    }
}

/// Layered folder: back plate with a tab, two paper sheets peeking out, and
/// a frosted front pocket. `w` x `h` is the art box (about 4:3).
pub fn folder_rich(cv: &mut Canvas, x: f32, y: f32, w: f32, h: f32, name: &str, accent: Color, papers: usize) {
    if cv.is_turned() { return cv.upright(x, w, |cv, x| folder_rich(cv, x, y, w, h, name, accent, papers)); }
    let (top, bot) = folder_hue(name, accent);
    let back = mix(bot, BLACK, 0.22);
    let r = w * 0.135;
    cv.shadow(x + w * 0.04, y + h * 0.24, w * 0.92, h * 0.8, r, w * 0.09, mix(bot, BLACK, 0.4), 0.38);
    // Back plate with tab.
    cv.fill_rrect_vgrad(x, y + h * 0.04, w * 0.47, h * 0.35, r, mix(top, bot, 0.58), back, 1.0);
    cv.fill_rrect_vgrad(x, y + h * 0.16, w, h * 0.80, r, mix(top, bot, 0.70), back, 1.0);
    // Paper sheets.
    let sheets = papers.min(2);
    for i in 0..sheets {
        let (sx, sy) = if i == 0 { (x + w * 0.14, y + h * 0.02) } else { (x + w * 0.44, y + h * 0.08) };
        let (sw, sh) = (w * 0.42, h * 0.62);
        if w > 40.0 { cv.shadow(sx, sy, sw, sh, w * 0.05, w * 0.045, BLACK, 0.15); }
        cv.fill_rrect_vgrad(sx, sy, sw, sh, w * 0.05, WHITE, mix(WHITE, bot, 0.16), 1.0);
        for k in 0..3 {
            let lw = if k == 2 { sw * 0.4 } else { sw * 0.68 };
            cv.fill_rrect(sx + sw * 0.14, sy + sh * (0.18 + 0.13 * k as f32), lw, h * 0.035, h * 0.02, 0x8A96A8, 0.45);
        }
    }
    // Front pocket: frosted gradient with a highlight edge.
    let fy = y + h * 0.36;
    cv.fill_rrect_vgrad(x, fy, w, h - (fy - y), r, mix(top, WHITE, 0.13), bot, 0.97);
    cv.stroke_rrect(x, fy, w, h - (fy - y), r, (w * 0.019).max(0.65), WHITE, 0.39);
    let (gx, gy, gs) = (x + w * 0.5, y + h * 0.69, w * 0.30);
    match name {
        "Public" | "public" | "Team" => people(cv, gx, gy, gs, WHITE),
        "Documents" | "Reports" | "Projects" | "Pictures" | "Photos" | "Music" | "Videos" => {
            identity::folder_mark(cv, name, gx, gy, gs);
        }
        "Downloads" => {
            let tip = gy + gs * 0.18;
            cv.lines(&[[gx, gy - gs * 0.35, gx, tip], [gx, tip, gx + gs * 0.2, gy - gs * 0.02], [gx, tip, gx - gs * 0.2, gy - gs * 0.02]], gs * 0.095, WHITE, 0.93);
        }
        _ if w > 40.0 => cv.fill_rrect(gx - gs * 0.30, gy, gs * 0.60, gs * 0.13, gs * 0.065, WHITE, 0.46),
        _ => {}
    }
}

/// Circular account portrait with a stable name palette, initial and administrator shield.
pub fn avatar(cv: &mut Canvas, f: &mut crate::text::Fonts, cx: f32, cy: f32, r: f32, name: &str, admin: bool) {
    if cv.is_turned() { return cv.upright(cx, 0.0, |cv, cx| avatar(cv, f, cx, cy, r, name, admin)); }
    use crate::canvas::rgb;
    let h = name.bytes().fold(0x811c9dc5u32, |a, b| (a ^ u32::from(b)).wrapping_mul(0x01000193));
    let pairs = [
        (rgb(0x5E, 0xEA, 0xD4), rgb(0x0E, 0x74, 0x90)), (rgb(0xA7, 0x8B, 0xFA), rgb(0x43, 0x38, 0xCA)),
        (rgb(0xFD, 0xA4, 0xAF), rgb(0xBE, 0x18, 0x5D)), (rgb(0x93, 0xC5, 0xFD), rgb(0x1D, 0x4E, 0xD8)),
        (0xBFE78F, 0x4D8037), (0xFFA292, 0xA84A42), (0xA7CDFE, 0x3E58A4), (0xEFACE4, 0x903F87),
    ];
    let (c0, c1) = if admin { (0xFFE4A3, 0xBA713C) } else { pairs[((h >> 16) as usize) % pairs.len()] };
    cv.fill_circle_grad(cx, cy, r * 0.91, c0, c1, 1.0);
    cv.stroke_circle(cx, cy, r * 0.86, r * 0.065, WHITE, 0.32);
    cv.fill_circle(cx, cy, r * 0.62, BLACK, if cv.strong { 0.55 } else { 0.37 });
    let mut ini = [0; 4];
    let initial = name.chars().next().unwrap_or('?').to_ascii_uppercase().encode_utf8(&mut ini);
    f.draw_centered(cv, crate::text::Face::Semibold, r * 1.04, cx, cy + r * 0.35, initial, WHITE, 1.0);
    if admin {
        let (bx, by) = (cx + r * 0.58, cy + r * 0.59);
        cv.fill_circle(bx, by, r * 0.36, 0x472C33, 1.0);
        shield(cv, bx, by, r * 0.46, 0xFFE5A8, 1.0);
    }
}

/// Crescent moon (sleep).
pub fn moon(cv: &mut Canvas, cx: f32, cy: f32, s: f32, c: Color, a: f32) {
    if cv.is_turned() { return cv.upright(cx, 0.0, |cv, cx| moon(cv, cx, cy, s, c, a)); }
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
    if cv.is_turned() { return cv.upright(cx, 0.0, |cv, cx| restart(cv, cx, cy, s, c, a)); }
    let r = s * 0.36;
    arc(cv, cx, cy, r, s * 0.1, -core::f32::consts::FRAC_PI_2 + 0.5, 1.0, c, a);
    // Arrow head at the end of the arc (just right of the top).
    let (hx, hy) = (cx + r * 0.25, cy - r);
    cv.line(hx, hy, hx - s * 0.16, hy - s * 0.14, s * 0.1, c, a);
    cv.line(hx, hy, hx - s * 0.18, hy + s * 0.12, s * 0.1, c, a);
}

/// A turn of ten seconds back or `on`, around the number, which is written there after this.
pub fn skip(cv: &mut Canvas, cx: f32, cy: f32, s: f32, on: bool, c: Color, a: f32) {
    if cv.is_turned() { return cv.upright(cx, 0.0, |cv, cx| skip(cv, cx, cy, s, on, c, a)); }
    let (r, sw, way) = (s * 0.44, (s * 0.07).max(1.0), if on { 1.0 } else { -1.0 });
    arc(cv, cx, cy, r, sw, -core::f32::consts::FRAC_PI_2 + way * 0.42, 0.84, c, a);
    // The head is where the ring begins, right at the top, and points the way it turns.
    let (hx, hy) = (cx + way * s * 0.17, cy - r);
    cv.line(hx, hy, hx - way * s * 0.17, hy - s * 0.15, sw, c, a);
    cv.line(hx, hy, hx - way * s * 0.17, hy + s * 0.15, sw, c, a);
}

/// Two notes with a beam (music).
pub fn note(cv: &mut Canvas, cx: f32, cy: f32, s: f32, c: Color, a: f32) {
    let (l, r, top, foot, sw) = (cx - s * 0.17, cx + s * 0.33, cy - s * 0.32, cy + s * 0.24, s * 0.075);
    cv.shape((cx - s * 0.5, cy - s * 0.5, cx + s * 0.5, cy + s * 0.5), |x, y| {
        // One outline for all of it, so that nothing shows where parts meet.
        let head = |hx: f32, hy: f32| { let (dx, dy) = ((x - hx) / 1.2, y - hy); libm::sqrtf(dx * dx + dy * dy) - s * 0.115 };
        let stem = |sx: f32, y0: f32, y1: f32| (libm::fabsf(x - sx) - sw * 0.5).max(y0 - y).max(y - y1);
        let slope = top - (x - l) / (r - l) * s * 0.10;
        let beam = (slope - y).max(y - slope - s * 0.16).max(l - sw * 0.5 - x).max(x - r - sw * 0.5);
        head(l - s * 0.10, foot + s * 0.06).min(head(r - s * 0.10, foot - s * 0.04)).min(stem(l, top, foot + s * 0.06)).min(stem(r, top - s * 0.10, foot - s * 0.04)).min(beam)
    }, |_, _| c, a);
}

/// Right arrow in a circle (submit).
pub fn arrow_right(cv: &mut Canvas, cx: f32, cy: f32, s: f32, c: Color, a: f32) {
    let tip = cx + s * 0.28;
    cv.lines(&[[cx - s * 0.3, cy, tip, cy], [tip, cy, cx + s * 0.06, cy - s * 0.22], [tip, cy, cx + s * 0.06, cy + s * 0.22]], s * 0.12, c, a);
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
    if cv.is_turned() { return cv.upright(cx, 0.0, |cv, cx| tick(cv, cx, cy, s, c, a)); }
    cv.lines(&[[cx - s * 0.3, cy, cx - s * 0.08, cy + s * 0.22], [cx - s * 0.08, cy + s * 0.22, cx + s * 0.32, cy - s * 0.22]], s * 0.14, c, a);
}

/// Half-filled circle (appearance).
pub fn contrast(cv: &mut Canvas, cx: f32, cy: f32, s: f32, c: Color, a: f32) {
    cv.stroke_circle(cx, cy, s * 0.38, s * 0.1, c, a);
    let r = s * 0.38;
    cv.shape((cx, cy - r, cx + r, cy + r), |px, py| libm::sqrtf((px - cx) * (px - cx) + (py - cy) * (py - cy)) - r, |_, _| c, a);
}

#[cfg(test)]
mod expressive_status_tests {
    use super::status_motion;
    #[test]
    fn motion_is_bounded_and_respects_reduced_motion() {
        assert_eq!(status_motion(0.0, 3.0, 0, true), 0.0);
        assert_eq!(status_motion(0.0, 3.0, 240, true), 3.0);
        assert_eq!(status_motion(0.0, 3.0, 0, false), 3.0);
        for ms in 0..240 { assert!((0.0..=3.0).contains(&status_motion(3.0, 0.0, ms, true))); }
    }
}

#[cfg(test)]
mod status_spring_tests {
    use super::StatusSpring;
    #[test]
    fn settles_and_preserves_velocity_on_retarget() {
        let mut s = StatusSpring::new(0.0);
        s.advance(3.0, 32, true);
        assert!(s.value > 0.0 && s.value < 3.0 && s.velocity > 0.0);
        s.advance(0.0, 0, true);
        assert!(s.velocity > 0.0);
        for _ in 0..100 { s.advance(0.0, 16, true); }
        assert!(s.settled(0.0));
        s.advance(3.0, 0, false);
        assert!(s.settled(3.0));
    }
}

#[cfg(test)]
mod motion_profile_tests {
    use super::{MotionProfile, StatusSpring};
    #[test]
    fn profiles_settle_and_elastic_overshoots() {
        for p in [MotionProfile::Precise, MotionProfile::Responsive, MotionProfile::Expressive, MotionProfile::Elastic, MotionProfile::Spatial, MotionProfile::Gentle] {
            let mut s = StatusSpring::new(0.0);
            let mut peak = 0.0f32;
            for _ in 0..250 { s.advance_profile(1.0, 16, true, p); peak = peak.max(s.value); }
            assert!(s.settled(1.0));
            if matches!(p, MotionProfile::Elastic) { assert!(peak > 1.05); }
        }
    }
}

#[cfg(test)]
mod status_refinement_tests {
    use super::*;
    /// Not connected, a weak network and a good one look different at every size, and signs that let the ground through have no
    /// denser spots where their parts meet.
    #[test]
    fn status_signs_differ_and_have_no_seams() {
        let far = |a: &[u32], b: &[u32]| a.iter().zip(b).filter(|(a, b)| (**a & 255).abs_diff(**b & 255) > 24).count();
        for s in [14usize, 19, 28] {
            let side = s + 6;
            let wifi = |k: f32| { let mut cv = Canvas::new(side, side, 0); wifi_expressive(&mut cv, 3.0, 3.0, s as f32, k, WHITE, 0.95); cv.px };
            let all = [0.0, 1.0, 2.0, 3.0].map(wifi);
            for i in 0..4 { for j in 0..i { let n = far(&all[i], &all[j]); assert!(n * 100 > s * s * 4, "{i} and {j} at {s}: {n}"); } }
            // On its way from one to the other it never jumps.
            for k in 0..60 { let n = far(&wifi(k as f32 * 0.05), &wifi(k as f32 * 0.05 + 0.05)); assert!(n * 100 < s * s * 6, "step {k} at {s}: {n}"); }
            let densest = |draw: &dyn Fn(&mut Canvas)| { let mut cv = Canvas::new(side * 2, side * 2, 0); draw(&mut cv); cv.px.iter().map(|c| c & 255).max().unwrap() };
            let mid = side as f32;
            for draw in [&(|cv: &mut Canvas| crate::volume::speaker(cv, mid, mid, s as f32, Some((40, true)), WHITE, 0.5)) as &dyn Fn(&mut Canvas),
                &|cv: &mut Canvas| arrow_right(cv, mid, mid, s as f32, WHITE, 0.5), &|cv: &mut Canvas| tick(cv, mid, mid, s as f32, WHITE, 0.5),
                &|cv: &mut Canvas| downloads(cv, mid, mid, s as f32, WHITE, 0.5)] {
                assert!((120..=129).contains(&densest(draw)), "{} at {s}", densest(draw));
            }
        }
    }
    #[test]
    fn finite_motion_is_monotone_and_settles_exactly() {
        assert_eq!(settle_motion(-1.0), 0.0);
        assert_eq!(settle_motion(2.0), 1.0);
        let mut previous = 0.0;
        for i in 0..=1000 {
            let next = settle_motion(i as f32 / 1000.0);
            assert!(next >= previous && next <= 1.0);
            previous = next;
        }
    }
    #[test]
    fn avatar_outer_corners_are_not_painted() {
        let mut cv = Canvas::new(40, 40, 0x112233);
        let r = include_bytes!("../../assets/fonts/Inter-Regular-sub.ttf");
        let s = include_bytes!("../../assets/fonts/Inter-SemiBold-sub.ttf");
        let mut fonts = crate::text::Fonts::new(r, s, r);
        avatar(&mut cv, &mut fonts, 20.0, 20.0, 10.0, "Alice", false);
        for (x,y) in [(12,12),(28,12),(12,28),(28,28)] { assert_eq!(cv.px[y*40+x], 0x112233); }
        assert_ne!(cv.px[20*40+20], 0x112233);
    }
}
