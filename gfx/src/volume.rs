//! How loud it is, on the screen: the speaker on the bar, its panel with a slider and a mute button, and the note in the middle
//! of the screen when a key changed it (`desktop/sound.rs` has what they do). The kernel keeps the volume and sets the sound card.
use crate::canvas::{Canvas, Color};
use crate::desktop::Rect;
use crate::text::{Face, Fonts};
use crate::theme::*;
use alloc::format;
use alloc::string::String;

/// The volume in percent, and whether the sound is off. `None`: nothing here has one.
pub type Volume = Option<(u8, bool)>;
/// What a key, an arrow and a step of the wheel change.
pub const STEP: u8 = 5;

/// As it is said and written: `60%`.
pub fn text(v: Volume) -> String {
    match v { None => String::from(tr("No volume control")), Some((_, true)) => String::from(tr("Muted")), Some((n, _)) => format!("{}%", n) }
}
/// As it is kept in `~/.aura-prefs`: `60`, or `60 muted`.
pub fn kept((n, muted): (u8, bool)) -> String { format!("{}{}", n, if muted { " muted" } else { "" }) }
pub fn parse(t: &str) -> Option<(u8, bool)> {
    let (n, muted) = match t.strip_suffix(" muted") { Some(n) => (n, true), None => (t, false) };
    // (`parse` takes a plus sign.)
    n.parse().ok().filter(|&v: &u8| v <= 100 && n.bytes().all(|b| b.is_ascii_digit())).map(|v| (v, muted))
}

/// A speaker `s` high around (`cx`, `cy`), with more waves the louder it is, and struck out when nothing can be heard.
pub fn speaker(cv: &mut Canvas, cx: f32, cy: f32, s: f32, v: Volume, c: Color, a: f32) {
    let off = v.is_none_or(|(n, muted)| muted || n == 0);
    let a = if v.is_none() { a * 0.45 } else { a };
    // The box, and the cone that widens to the right: one shape, so that there is no seam where they meet.
    let x = cx - s * 0.52;
    let (x0, x1, h0, h1) = (x + s * 0.18, x + s * 0.46, s * 0.17, s * 0.42);
    let slope = (h1 - h0) / (x1 - x0);
    let flat = 1.0 / libm::sqrtf(1.0 + slope * slope);
    cv.shape((x - 1.0, cy - h1 - 1.0, x1 + 1.0, cy + h1 + 1.0), |px, py| {
        let cone = ((libm::fabsf(py - cy) - h0 - (px - x0) * slope) * flat).max(px - x1).max(x0 - px);
        cone.min(crate::canvas::sd_rrect(px, py, x, cy - s * 0.17, s * 0.28, s * 0.34, s * 0.09))
    }, |_, _| c, a);
    if off {
        let (l, r, d) = (cx + s * 0.12, cx + s * 0.50, s * 0.19);
        cv.lines(&[[l, cy - d, r, cy + d], [l, cy + d, r, cy - d]], s * 0.11, c, a);
        return;
    }
    let n = v.map_or(0, |v| v.0);
    // Parts of circles around where the sound comes out.
    let from = cx - s * 0.12;
    for (r, lit) in [(s * 0.27, true), (s * 0.45, n > 33), (s * 0.62, n > 66)] {
        let e = r + 1.5;
        cv.shape((from, cy - e, from + e, cy + e),
            |px, py| {
                let (dx, dy) = (px - from, libm::fabsf(py - cy));
                (libm::fabsf(libm::sqrtf(dx * dx + dy * dy) - r) - s * 0.055).max(dy * 0.8 - dx * 0.8)
            }, |_, _| c, if lit { a } else { a * 0.28 });
    }
}

const PANEL: (f32, f32) = (280.0, 130.0);
/// Its shadow: how far below it, and how soft.
const SHADOW: (f32, f32) = (12.0, 28.0);
pub fn panel_rect(w: f32) -> Rect { Rect::new(w - PANEL.0 - 8.0, BAR_H + 6.0, PANEL.0, PANEL.1) }
/// What the panel covers, shadow included (for damage).
pub fn panel_extent(w: f32) -> Rect { panel_rect(w).with_shadow(SHADOW.0, SHADOW.1) }
pub fn mute_rect(w: f32) -> Rect { let p = panel_rect(w); Rect::new(p.x + 12.0, p.y + 44.0, 36.0, 36.0) }
/// Whether notifications make a sound: the last line of the panel.
pub fn bell_rect(w: f32) -> Rect { let p = panel_rect(w); Rect::new(p.x + 12.0, p.y + 92.0, p.w - 24.0, 28.0) }
/// The slider's line; presses count a little above and below it.
fn line(w: f32) -> Rect { let p = panel_rect(w); Rect::new(p.x + 64.0, p.y + 60.0, p.w - 64.0 - 24.0, 4.0) }
pub fn slider_rect(w: f32) -> Rect { let l = line(w); Rect::new(l.x - 10.0, l.y - 12.0, l.w + 20.0, l.h + 24.0) }
/// The volume the pointer is at.
pub fn at(w: f32, x: f32) -> u8 { let l = line(w); (((x - l.x) / l.w).clamp(0.0, 1.0) * 100.0 + 0.5) as u8 }

/// What the keyboard is on in the panel.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Spot { #[default] Slider, Mute, Bell }

pub fn panel(cv: &mut Canvas, f: &mut Fonts, v: Volume, at: Spot, bell: bool, accent: Color, w: f32) {
    let on_mute = at == Spot::Mute;
    let p = panel_rect(w);
    cv.shadow(p.x, p.y + SHADOW.0, p.w, p.h, 16.0, SHADOW.1, BLACK, 0.45);
    cv.fill_rrect(p.x, p.y, p.w, p.h, 16.0, GLASS_TINT, 0.95);
    cv.stroke_rrect(p.x, p.y, p.w, p.h, 16.0, 1.0, WHITE, 0.14);
    f.draw(cv, Face::Semibold, T_TITLE, p.x + 16.0, p.y + 30.0, tr("Volume"), ON_GLASS, 1.0, 0.0);
    let b = bell_rect(w);
    let words = f.fit(Face::Regular, T_BODY, tr("Sound with notifications"), b.w - 56.0, "\u{2026}");
    f.draw(cv, Face::Regular, T_BODY, b.x + 4.0, b.y + 19.0, &words, ON_GLASS, 0.9, 0.0);
    let (sx, sy) = (b.x + b.w - 38.0, b.y + 5.0);
    cv.fill_rrect(sx, sy, 34.0, 18.0, 9.0, if bell { accent } else { WHITE }, if bell { 0.95 } else { 0.22 });
    cv.fill_circle(if bell { sx + 25.0 } else { sx + 9.0 }, sy + 9.0, 7.0, WHITE, 1.0);
    if at == Spot::Bell { cv.stroke_rrect(b.x, b.y, b.w, b.h, 10.0, 1.5, accent, 0.9); }
    let m = mute_rect(w);
    let Some((n, muted)) = v else {
        speaker(cv, m.x + m.w * 0.5, m.y + m.h * 0.5, 18.0, v, ON_GLASS, 1.0);
        f.draw(cv, Face::Regular, T_BODY, p.x + 56.0, p.y + 67.0, &text(v), ON_GLASS, 0.75, 0.0);
        return;
    };
    let t = text(v);
    let tw = f.measure(Face::Regular, T_BODY, &t, 0.0);
    f.draw(cv, Face::Regular, T_BODY, p.x + p.w - 16.0 - tw, p.y + 29.0, &t, ON_GLASS, 0.8, 0.0);
    cv.fill_rrect(m.x, m.y, m.w, m.h, 10.0, if muted { accent } else { WHITE }, if muted { 0.45 } else { 0.10 });
    if on_mute { cv.stroke_rrect(m.x, m.y, m.w, m.h, 10.0, 1.5, accent, 0.9); }
    speaker(cv, m.x + m.w * 0.5, m.y + m.h * 0.5, 18.0, v, ON_GLASS, 1.0);
    let l = line(w);
    let to = l.w * n as f32 / 100.0;
    cv.fill_rrect(l.x, l.y, l.w, l.h, 2.0, WHITE, 0.22);
    if to > 0.0 { cv.fill_rrect(l.x, l.y, to, l.h, 2.0, accent, if muted { 0.35 } else { 1.0 }); }
    cv.fill_circle(l.x + to, l.y + 2.0, 8.0, WHITE, if muted { 0.55 } else { 1.0 });
    if at == Spot::Slider { cv.stroke_circle(l.x + to, l.y + 2.0, 10.0, 1.5, accent, 0.9); }
}

/// The note when a key changed it: in the middle of the screen, and above everything on the sign-in screen (`locked`), where the
/// people are in the middle.
pub fn note_rect(w: f32, h: f32, locked: bool) -> Rect {
    let y = if locked { (h * 0.5 - 342.0).max(8.0) } else { (h - 92.0) * 0.5 };
    Rect::new(((w - 236.0) * 0.5) as i32 as f32, y as i32 as f32, 236.0, 92.0)
}
pub fn note(cv: &mut Canvas, f: &mut Fonts, v: Volume, accent: Color, r: Rect) {
    let cx = r.x + r.w * 0.5;
    cv.fill_rrect(r.x, r.y, r.w, r.h, 16.0, BLACK, 0.80);
    speaker(cv, cx, r.y + 32.0, 30.0, v, WHITE, 1.0);
    let Some((n, muted)) = v else { f.draw_centered(cv, Face::Semibold, 13.0, cx, r.y + 74.0, &text(v), WHITE, 0.9); return };
    let l = Rect::new(r.x + 24.0, r.y + 68.0, r.w - 48.0, 6.0);
    cv.fill_rrect(l.x, l.y, l.w, l.h, 3.0, WHITE, 0.25);
    if n > 0 { cv.fill_rrect(l.x, l.y, l.w * n as f32 / 100.0, l.h, 3.0, accent, if muted { 0.35 } else { 1.0 }); }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_kept_reads_back_and_nothing_else_does() {
        for v in [(0, false), (5, true), (60, false), (100, true)] { assert_eq!(parse(&kept(v)), Some(v)); }
        for bad in ["", "101", "+5", "-5", "60%", "60 mute", " 60", "60 muted ", "muted", "1000000"] { assert_eq!(parse(bad), None, "{bad}"); }
    }

    #[test]
    fn the_slider_gives_every_percent() {
        let (w, l) = (1280.0, line(1280.0));
        assert_eq!((at(w, 0.0), at(w, l.x), at(w, l.x + l.w), at(w, w)), (0, 0, 100, 100));
        for n in 0..=100u8 { assert_eq!(at(w, l.x + l.w * n as f32 / 100.0), n); }
        let (p, e) = (panel_rect(w), panel_extent(w));
        assert!(e.x <= p.x && e.y <= p.y && e.y + e.h >= p.y + p.h);
        for r in [mute_rect(w), slider_rect(w)] { assert!(r.x >= p.x && r.x + r.w <= p.x + p.w && r.y >= p.y && r.y + r.h <= p.y + p.h); }
    }
}
