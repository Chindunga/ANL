//! The signs of the pages in Settings: small tiles like those of the apps, each with a colour of its own.
use super::identity::{app, tile, AppIcon};
use super::{contrast, shield, tick, wifi_expressive};
use crate::canvas::{mix, Canvas, Color};
use crate::theme::WHITE;
use libm::{fabsf, sqrtf};

/// Around a point, `d` points across; `i` counts as `sysui::SETTINGS_PAGES` does. None of them is turned round.
pub fn page(cv: &mut Canvas, i: usize, cx: f32, cy: f32, d: f32) {
    if cv.is_turned() { return cv.upright(cx, 0.0, |cv, cx| page(cv, i, cx, cy, d)); }
    let (top, bottom): (Color, Color) = match i {
        1 => (0xF7B463, 0xC05A24), 2 => (0xC3A6F7, 0x6440BC), 3 => (0x86DFA6, 0x1D8455), 4 => (0x82B6FF, 0x2B5FC6),
        5 => (0x6FDCD0, 0x14747A), 6 => (0x74CBF6, 0x1C70B2), 7 => (0xF5A3B8, 0xB23C68), 8 => (0xA3B2C9, 0x4C5C78),
        _ => return app(cv, AppIcon::System, cx, cy, d),
    };
    // (On black the words beside them are white: so are the signs, on darker tiles.)
    let dark = if cv.strong { 0.4 } else { 0.0 };
    let (top, bottom) = (mix(top, 0, dark), mix(bottom, 0, dark));
    tile(cv, cx, cy, d, top, bottom);
    // As if it were 22 points large.
    let u = d / 22.0;
    let lines = |cv: &mut Canvas, all: &[[f32; 4]], wide: f32| {
        let all: alloc::vec::Vec<_> = all.iter().map(|l| [cx + l[0] * u, cy + l[1] * u, cx + l[2] * u, cy + l[3] * u]).collect();
        cv.lines(&all, wide * u, WHITE, 1.0);
    };
    match i {
        // Permissions: a shield with a tick.
        1 => {
            shield(cv, cx, cy + 0.2 * u, 13.4 * u, WHITE, 1.0);
            tick(cv, cx, cy - 0.6 * u, 7.4 * u, mix(top, bottom, 0.8), 1.0);
        }
        // Appearance: light and dark.
        2 => contrast(cv, cx, cy, 15.0 * u, WHITE, 1.0),
        // Status: a pulse.
        3 => lines(cv, &[[-6.4, 0.4, -3.4, 0.4], [-3.4, 0.4, -1.4, -4.8], [-1.4, -4.8, 1.5, 4.8], [1.5, 4.8, 3.2, 0.4], [3.2, 0.4, 6.4, 0.4]], 1.7),
        // Accessibility: a person with open arms.
        4 => {
            cv.fill_circle(cx, cy - 5.0 * u, 1.8 * u, WHITE, 1.0);
            lines(cv, &[[-5.2, -2.2, 0.0, -1.4], [0.0, -1.4, 5.2, -2.2], [0.0, -1.4, 0.0, 1.4], [0.0, 1.4, -2.5, 6.0], [0.0, 1.4, 2.5, 6.0]], 1.9);
        }
        // Backups: a clock that goes back.
        5 => {
            super::arc(cv, cx, cy, 5.4 * u, 1.7 * u, core::f32::consts::PI * 1.13, 0.9, WHITE, 1.0);
            lines(cv, &[[-7.4, -2.6, -5.1, 0.6], [-5.1, 0.6, -2.4, -2.2], [0.0, -2.9, 0.0, 0.3], [0.0, 0.3, 2.3, 1.6]], 1.6);
        }
        6 => wifi_expressive(cv, cx - 6.6 * u, cy - 6.4 * u, 13.2 * u, 3.0, WHITE, 1.0),
        // Region: a globe.
        7 => {
            cv.stroke_circle(cx, cy, 5.9 * u, 1.4 * u, WHITE, 1.0);
            let (a, b) = (2.6 * u, 5.9 * u);
            cv.shape((cx - a - u, cy - b, cx + a + u, cy + b), |x, y| {
                let (dx, dy) = ((x - cx) / a, (y - cy) / b);
                let r = sqrtf(dx * dx + dy * dy).max(1e-3);
                // How steep it is there makes a distance of it.
                let steep = sqrtf(dx * dx / (a * a) + dy * dy / (b * b)) / r;
                fabsf(r - 1.0) / steep.max(1e-3) - 0.6 * u
            }, |_, _| WHITE, 1.0);
            lines(cv, &[[-5.6, 0.0, 5.6, 0.0]], 1.2);
        }
        // Printers: paper goes in at the top and comes out below.
        _ => {
            let part = |cv: &mut Canvas, x: f32, y: f32, w: f32, h: f32, r: f32, c: Color, a: f32| cv.fill_rrect(cx + x * u, cy + y * u, w * u, h * u, r * u, c, a);
            part(cv, -3.4, -6.2, 6.8, 4.4, 0.8, WHITE, 0.72);
            part(cv, -6.2, -2.6, 12.4, 6.2, 1.5, WHITE, 1.0);
            part(cv, -4.2, 0.4, 8.4, 6.4, 0.9, mix(top, bottom, 0.7), 1.0);
            part(cv, -3.4, 1.2, 6.8, 5.0, 0.7, WHITE, 1.0);
        }
    }
}
