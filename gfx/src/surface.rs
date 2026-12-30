//! What other things stand on: panels, cards, buttons and fields.
//!
//! They are told apart by small differences of tone. Who chose high contrast ([`Canvas::strong`]) cannot rely on these: then
//! what lies on something else is black with a white edge, what is chosen or pressed has the accent's full colour with black
//! words on it, and words are never fainter than [`LEAST`].
use crate::canvas::{mix, Canvas, Color};
use crate::theme::{Pal, BLACK, GLASS_TINT, WHITE, WIN_R};

/// The least contrast that words have on black with high contrast (WCAG 2, level AAA).
pub const LEAST: f32 = 7.0;

/// How bright a colour is to the eye, 0 to 1 (WCAG 2).
pub fn luminance(c: Color) -> f32 {
    let part = |shift: u32| {
        let v = ((c >> shift) & 255) as f32 / 255.0;
        if v <= 0.04045 { v / 12.92 } else { libm::powf((v + 0.055) / 1.055, 2.4) }
    };
    0.2126 * part(16) + 0.7152 * part(8) + 0.0722 * part(0)
}
/// How far two colours are apart, 1 to 21 (WCAG 2).
pub fn contrast(a: Color, b: Color) -> f32 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}
/// The colour for words of colour `c`, `a` strong, with high contrast: at least [`LEAST`] on black. Dark words stand on
/// something light, and stay.
pub fn legible(c: Color, a: f32) -> Color {
    if luminance(c) < 0.02 { return c; }
    let mut c = mix(BLACK, c, a.clamp(0.0, 1.0));
    while contrast(c, BLACK) < LEAST { c = mix(c, WHITE, 0.08); }
    c
}

/// The least contrast of words with what they are on in the other looks (level AA).
pub const FAIR: f32 = 4.5;
/// `c`, or as much of a darker or lighter colour that it has at least that contrast with `ground`.
pub fn readable(mut c: Color, ground: Color, least: f32) -> Color {
    let away = if contrast(WHITE, ground) >= contrast(BLACK, ground) { WHITE } else { BLACK };
    for _ in 0..48 { if contrast(c, ground) >= least { break; } c = mix(c, away, 0.08); }
    c
}

/// Each takes a place and the radius of its corners, as [`Canvas::fill_rrect`] does.
#[allow(clippy::too_many_arguments)]
impl Canvas {
    /// A menu, a panel or a dialog above the desktop: `a` of what is beneath is covered, `edge` is how white its edge is.
    pub fn panel(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, a: f32, edge: f32) {
        if self.strong { self.fill_rrect(x, y, w, h, r, BLACK, 1.0); } else { self.fill_rrect(x, y, w, h, r, GLASS_TINT, a); }
        self.stroke_rrect(x, y, w, h, r, 1.0, WHITE, edge);
    }
    /// A button, a field or a row on such a panel: a little lighter than it.
    pub fn raised(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, a: f32) {
        if self.strong { self.stroke_rrect(x, y, w, h, r, 1.0, WHITE, 1.0); } else { self.fill_rrect(x, y, w, h, r, WHITE, a); }
    }
    /// A card, a field or a quiet button in a window.
    pub fn card(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, pal: &Pal) {
        self.fill_rrect(x, y, w, h, r, pal.card, 1.0);
        if self.strong { self.stroke_rrect(x, y, w, h, r, 1.0, WHITE, 1.0); }
    }
    /// The main button, or what is chosen: in `acc`, `deep` darker or as much as white needs to be read on it; a shade in a window behind
    /// another. Returns the colour for what is written there.
    #[must_use]
    pub fn accented(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, acc: Color, deep: f32) -> Color {
        if let Some(ink) = self.quiet() { self.fill_rrect(x, y, w, h, r, ink, 0.14); return ink; }
        let (c, ink) = if self.strong { (readable(acc, BLACK, LEAST), BLACK) } else { (readable(mix(acc, BLACK, deep), WHITE, FAIR), WHITE) };
        self.fill_rrect(x, y, w, h, r, c, 1.0);
        ink
    }
    /// One of several, or a button that can be pressed or not now: [`Canvas::accented`] if `on`, a card with words of colour
    /// `quiet` if not.
    #[must_use]
    pub fn choice(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, on: bool, acc: Color, deep: f32, quiet: Color, pal: &Pal) -> Color {
        if on { return self.accented(x, y, w, h, r, acc, deep); }
        self.card(x, y, w, h, r, pal);
        quiet
    }
    /// What is drawn quietly, because the window is behind another, is a shade of this. (Not in high contrast, whose words are all as clear as they can be.)
    pub fn quiet(&self) -> Option<Color> { self.away.filter(|_| !self.strong) }
    /// The accent for what is chosen in a window: grey if that is behind another.
    pub fn chosen(&self, acc: Color, pal: &Pal) -> Color { if self.quiet().is_some() { mix(pal.ink3, pal.surface, 0.25) } else { acc } }
    /// The colour of a window's title.
    pub fn title_ink(&self, ink: Color, quiet: Color) -> Color { if self.quiet().is_some() { quiet } else { ink } }
    /// Fades a sign of size `s` in the title bar, whose colour is `ground`, if the window is behind another.
    pub fn title_sign(&mut self, x: f32, y: f32, s: f32, ground: Color) {
        if self.quiet().is_some() { self.fill_rrect(x - s * 0.5 - 1.0, y - s * 0.5 - 1.0, s + 2.0, s + 2.0, 0.0, ground, 0.45); }
    }
    /// A small sign that says something in its colour `c`, of which it has `a` behind the words. Returns the colour for these.
    #[must_use]
    pub fn tinted(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, c: Color, a: f32, pal: &Pal) -> Color {
        if self.strong {
            let ink = readable(c, BLACK, LEAST);
            self.fill_rrect(x, y, w, h, r, BLACK, 1.0);
            self.stroke_rrect(x, y, w, h, r, 1.0, ink, 1.0);
            return ink;
        }
        self.fill_rrect(x, y, w, h, r, c, a);
        // (It is on a card or on the window itself.)
        let ground = |on: Color| mix(on, c, a);
        readable(readable(mix(c, pal.ink, 0.45), ground(pal.card), FAIR), ground(pal.surface2), FAIR)
    }
    /// A row of a list in a window, which is chosen or not.
    pub fn row(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, on: bool, acc: Color, pal: &Pal) {
        self.fill_rrect(x, y, w, h, r, if on { mix(acc, pal.card, 0.70) } else { pal.card }, 1.0);
        if on && self.strong { self.stroke_rrect(x, y, w, h, r, 1.0, acc, 1.0); }
    }
    /// The same on a panel: `lit` strong when chosen, else [`Canvas::raised`].
    pub fn raised_row(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, on: bool, acc: Color, lit: f32, a: f32) {
        if !on { return self.raised(x, y, w, h, r, a); }
        self.fill_rrect(x, y, w, h, r, acc, lit);
        if self.strong { self.stroke_rrect(x, y, w, h, r, 1.0, acc, 1.0); }
    }
    /// The frame of a window: its ground, and the edge that is drawn over what is in it. In high contrast a thick one says which window is in front.
    pub fn window_edge(&mut self, dark: bool) {
        let (w, h) = (self.w as f32, self.h as f32);
        self.stroke_rrect(0.0, 0.0, w, h, WIN_R, if !self.strong { 1.0 } else if self.away.is_some() { 1.5 } else { 3.0 }, if dark { WHITE } else { BLACK }, if dark { 0.08 } else { 0.10 });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::{CONTRAST, CONTRAST_ACCENT, DARK, INK, LIGHT, ON_GLASS_DIM, ROSE};

    #[test]
    fn contrast_as_the_standard_counts_it() {
        assert!((contrast(WHITE, BLACK) - 21.0).abs() < 0.01 && (contrast(BLACK, WHITE) - 21.0).abs() < 0.01);
        assert!((contrast(0x777777, WHITE) - 4.48).abs() < 0.01, "{}", contrast(0x777777, WHITE));
        assert_eq!(contrast(0x123456, 0x123456), 1.0);
    }

    #[test]
    fn words_can_be_read_with_high_contrast() {
        for c in [WHITE, ON_GLASS_DIM, ROSE, DARK.ink3, CONTRAST.ink3, CONTRAST_ACCENT, 0x3355FF, 0x8A2BE2] {
            for a in [1.0, 0.8, 0.62, 0.38, 0.24, 0.0] { let l = legible(c, a); assert!(contrast(l, BLACK) >= LEAST, "{c:#08x} at {a}: {l:#08x}"); }
        }
        // What is bright enough stays as it is, and so do dark words on something light.
        assert_eq!((legible(WHITE, 1.0), legible(CONTRAST_ACCENT, 1.0), legible(BLACK, 1.0), legible(INK, 1.0)), (WHITE, CONTRAST_ACCENT, BLACK, INK));
        // What is fainter is still told from what is not.
        assert!(luminance(legible(WHITE, 0.38)) < 0.6);
    }

    /// Whatever accent is chosen, the words on a button of it can be read, and so can small signs in it.
    #[test]
    fn words_can_be_read_on_every_accent() {
        let mut cv = Canvas::new(80, 40, 0);
        for acc in crate::theme::PRISM.iter().map(|p| p.1).chain([ROSE, WHITE, 0xE1E100, 0x0A0A40]) {
            for strong in [false, true] {
                cv.strong = strong;
                for deep in [0.0, 0.30, 0.38] {
                    let ink = cv.accented(0.0, 0.0, 80.0, 40.0, 0.0, acc, deep);
                    let (c, least) = (contrast(ink, cv.px[20 * 80 + 40] & 0xFF_FFFF), if strong { LEAST } else { FAIR });
                    assert!(c >= least - 0.05, "{acc:#08x}, {deep}: {c}");
                }
            }
            cv.strong = false;
            for pal in [LIGHT, DARK] { for ground in [pal.card, pal.surface2] {
                cv.px.fill(ground);
                let ink = cv.tinted(0.0, 0.0, 80.0, 40.0, 0.0, acc, 0.16, &pal);
                let c = contrast(ink, cv.px[20 * 80 + 40] & 0xFF_FFFF);
                assert!(c >= FAIR - 0.1, "{acc:#08x} on {ground:#08x}: {c}");
            } }
        }
        for pal in [LIGHT, DARK, CONTRAST] { for c in [pal.ink, pal.ink2, pal.ink3, pal.good, pal.warn, pal.bad] {
            for ground in [pal.surface, pal.surface2, pal.card, pal.rail] { assert!(contrast(c, ground) >= FAIR, "{c:#08x} on {ground:#08x}: {}", contrast(c, ground)); }
        } }
    }

    /// What a person sees of each thing: its edge, and its words against what they are written on.
    #[test]
    fn things_stand_out_with_high_contrast() {
        let mut cv = Canvas::new(80, 40, BLACK);
        cv.strong = true;
        let at = |cv: &Canvas, x: usize, y: usize| cv.px[y * 80 + x] & 0xFF_FFFF;
        type Draw = fn(&mut Canvas) -> Color;
        let all: [(&str, Draw); 5] = [
            ("panel", |cv| { cv.panel(10.0, 10.0, 60.0, 20.0, 4.0, 0.9, 0.14); WHITE }),
            ("raised", |cv| { cv.raised(10.0, 10.0, 60.0, 20.0, 4.0, 0.07); WHITE }),
            ("card", |cv| { cv.card(10.0, 10.0, 60.0, 20.0, 4.0, &CONTRAST); CONTRAST.ink3 }),
            ("on", |cv| cv.choice(10.0, 10.0, 60.0, 20.0, 4.0, true, CONTRAST_ACCENT, 0.38, CONTRAST.ink2, &CONTRAST)),
            ("off", |cv| cv.choice(10.0, 10.0, 60.0, 20.0, 4.0, false, CONTRAST_ACCENT, 0.38, CONTRAST.ink2, &CONTRAST)),
        ];
        for (name, draw) in all {
            cv.px.fill(BLACK);
            let ink = draw(&mut cv);
            assert!(contrast(at(&cv, 40, 10), BLACK) >= LEAST, "{name}: no edge ({:#08x})", at(&cv, 40, 10));
            assert!(contrast(ink, at(&cv, 40, 20)) >= LEAST, "{name}: {ink:#08x} on {:#08x}", at(&cv, 40, 20));
        }
    }
}
