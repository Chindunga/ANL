//! Text rendering with fontdue and a glyph cache.
//!
//! Plain text (no right-to-left characters, every glyph in the face asked for) takes a direct path: one
//! glyph per character, left to right. Anything else is laid out properly:
//! - **Bidirectional text.** The Unicode bidirectional algorithm (`unicode-bidi`, UAX #9) splits a line into
//!   runs and orders them for display; right-to-left runs are drawn right to left, with mirrored brackets.
//! - **Font fallback.** A character the face lacks is taken from the first fallback font that has it
//!   (Noto Sans Arabic and Hebrew in `desktopd`, added with [`Fonts::add_fallback`]).
//! - **Shaping.** Runs set in a fallback font are shaped with `rustybuzz` (HarfBuzz's algorithm), so Arabic
//!   letters take their joined forms and marks are placed. The primary faces are Latin-only subsets and are
//!   not shaped (no ligatures are needed for them).
//!
//! `scale` (Settings, `a11y text`) enlarges every size drawn or measured.
use crate::canvas::{Canvas, Color};
use alloc::collections::BTreeMap;
use alloc::vec::Vec;
use fontdue::{Font, FontSettings, Metrics};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Face { Regular = 0, Semibold = 1, Mono = 2 }

/// A fallback font: the rasteriser and the bytes `rustybuzz` shapes with.
struct Fallback { font: Font, data: &'static [u8] }

/// Cache keys: (face, code, size in tenths). For the three faces `code` is a character; for fallback `i` the
/// face is `FB + i` and `code` a glyph id.
const FB: u8 = 16;

pub struct Fonts {
    faces: Vec<Font>,
    fallbacks: Vec<Fallback>,
    cache: BTreeMap<(u8, u32, u32), (Metrics, Vec<u8>)>,
    /// Text size multiplier (1.0 = as designed).
    pub scale: f32,
}

/// One glyph placed on a line: its cache key and pen position (x from the start, y up from the baseline).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placed { pub key: (u8, u32, u32), pub x: f32, pub y: f32 }

/// True for characters that make a line need the full layout: right-to-left scripts and the bidi controls.
fn complex(ch: char) -> bool {
    matches!(ch as u32, 0x0590..=0x08FF | 0x200E..=0x200F | 0x202A..=0x202E | 0x2066..=0x2069 | 0xFB1D..=0xFDFF | 0xFE70..=0xFEFF)
}

fn mirror(ch: char) -> char {
    match ch { '(' => ')', ')' => '(', '[' => ']', ']' => '[', '{' => '}', '}' => '{', '<' => '>', '>' => '<', '«' => '»', '»' => '«', c => c }
}

impl Fonts {
    pub fn new(regular: &[u8], semibold: &[u8], mono: &[u8]) -> Self {
        let load = |b: &[u8]| Font::from_bytes(b, FontSettings::default()).expect("font");
        Self { faces: alloc::vec![load(regular), load(semibold), load(mono)], fallbacks: Vec::new(), cache: BTreeMap::new(), scale: 1.0 }
    }

    /// Adds a fallback font (tried in the order added). False if the bytes are not a font.
    pub fn add_fallback(&mut self, data: &'static [u8]) -> bool {
        if rustybuzz::Face::from_slice(data, 0).is_none() { return false; }
        let Ok(font) = Font::from_bytes(data, FontSettings::default()) else { return false };
        self.fallbacks.push(Fallback { font, data });
        true
    }

    pub fn fallback_count(&self) -> usize { self.fallbacks.len() }

    /// Sets the text scale (clamped to 1.0..=2.0) and drops the glyph cache.
    pub fn set_scale(&mut self, s: f32) {
        let s = s.clamp(1.0, 2.0);
        if (s - self.scale).abs() > f32::EPSILON { self.scale = s; self.cache.clear(); }
    }

    fn sz(&self, size: f32) -> f32 { size * self.scale }

    fn ensure_char(&mut self, f: Face, ch: char, size: f32) -> (u8, u32, u32) {
        let key = (f as u8, ch as u32, (size * 10.0) as u32);
        let faces = &self.faces;
        self.cache.entry(key).or_insert_with(|| faces[f as usize].rasterize(ch, size));
        key
    }

    fn ensure_glyph(&mut self, fb: usize, gid: u16, size: f32) -> (u8, u32, u32) {
        let key = (FB + fb as u8, gid as u32, (size * 10.0) as u32);
        let fbs = &self.fallbacks;
        self.cache.entry(key).or_insert_with(|| fbs[fb].font.rasterize_indexed(gid, size));
        key
    }

    /// The fast path applies: no right-to-left text and every glyph in face `f`.
    fn simple(&self, f: Face, s: &str) -> bool {
        s.chars().all(|ch| ch.is_ascii() || (!complex(ch) && self.faces[f as usize].lookup_glyph_index(ch) != 0))
            || self.fallbacks.is_empty() && !s.chars().any(complex)
    }

    /// Which font draws `ch`: None for face `f`, Some(i) for fallback `i`.
    fn font_for(&self, f: Face, ch: char) -> Option<usize> {
        let primary = self.faces[f as usize].lookup_glyph_index(ch) != 0;
        if primary && !complex(ch) { return None; }
        // Spaces, digits and punctuation in a right-to-left run stay with the face (no fallback has them).
        self.fallbacks.iter().position(|b| b.font.lookup_glyph_index(ch) != 0)
    }

    /// Lays out one line: glyphs in display order with their positions, and the advance.
    pub fn layout(&mut self, f: Face, size: f32, s: &str, tracking: f32) -> (Vec<Placed>, f32) {
        let size = self.sz(size);
        let mut out = Vec::new();
        let mut pen = 0.0f32;
        if self.simple(f, s) {
            for ch in s.chars() {
                let k = self.ensure_char(f, ch, size);
                out.push(Placed { key: k, x: pen, y: 0.0 });
                pen += self.cache[&k].0.advance_width + tracking;
            }
            return (out, pen);
        }
        let info = unicode_bidi::BidiInfo::new(s, None);
        for para in &info.paragraphs {
            let line = para.range.clone();
            let (levels, runs) = info.visual_runs(para, line);
            for run in runs {
                let rtl = levels[run.start].is_rtl();
                // Split the run into segments set in one font, in logical order.
                let mut segs: Vec<(Option<usize>, core::ops::Range<usize>)> = Vec::new();
                for (i, ch) in s[run.clone()].char_indices() {
                    let at = run.start + i;
                    let font = self.font_for(f, ch);
                    match segs.last_mut() {
                        Some((g, r)) if *g == font => r.end = at + ch.len_utf8(),
                        _ => segs.push((font, at..at + ch.len_utf8())),
                    }
                }
                if rtl { segs.reverse(); }
                for (font, r) in segs {
                    let text = &s[r];
                    match font {
                        None => {
                            let chars: Vec<char> = if rtl { text.chars().rev().map(mirror).collect() } else { text.chars().collect() };
                            for ch in chars {
                                let k = self.ensure_char(f, ch, size);
                                out.push(Placed { key: k, x: pen, y: 0.0 });
                                pen += self.cache[&k].0.advance_width + tracking;
                            }
                        }
                        Some(fb) => {
                            let Some(face) = rustybuzz::Face::from_slice(self.fallbacks[fb].data, 0) else { continue };
                            let per_unit = size / face.units_per_em() as f32;
                            let mut buf = rustybuzz::UnicodeBuffer::new();
                            buf.push_str(text);
                            buf.set_direction(if rtl { rustybuzz::Direction::RightToLeft } else { rustybuzz::Direction::LeftToRight });
                            buf.guess_segment_properties();
                            let shaped = rustybuzz::shape(&face, &[], buf);
                            // rustybuzz gives right-to-left runs in display order already.
                            let glyphs: Vec<(u16, i32, i32, i32)> = shaped.glyph_infos().iter().zip(shaped.glyph_positions())
                                .map(|(g, p)| (g.glyph_id as u16, p.x_advance, p.x_offset, p.y_offset)).collect();
                            for (gid, adv, xo, yo) in glyphs {
                                let k = self.ensure_glyph(fb, gid, size);
                                out.push(Placed { key: k, x: pen + xo as f32 * per_unit, y: yo as f32 * per_unit });
                                pen += adv as f32 * per_unit + if adv != 0 { tracking } else { 0.0 };
                            }
                        }
                    }
                }
            }
        }
        (out, pen)
    }

    /// Width in pixels, with optional extra tracking per glyph.
    pub fn measure(&mut self, f: Face, size: f32, s: &str, tracking: f32) -> f32 {
        if self.simple(f, s) {
            let size = self.sz(size);
            let mut w = 0.0;
            for ch in s.chars() {
                let k = self.ensure_char(f, ch, size);
                w += self.cache[&k].0.advance_width + tracking;
            }
            return w;
        }
        self.layout(f, size, s, tracking).1
    }

    fn blit(&self, cv: &mut Canvas, k: (u8, u32, u32), x: f32, baseline: f32, c: Color, a: f32) {
        let (m, bmp) = &self.cache[&k];
        let gx = (x + m.xmin as f32 + 0.5) as i32;
        let gy = (baseline - m.height as f32 - m.ymin as f32 + 0.5) as i32;
        for yy in 0..m.height {
            for xx in 0..m.width {
                let cov = bmp[yy * m.width + xx];
                if cov > 0 {
                    let t = cov as f32 / 255.0;
                    // Slight coverage lift keeps small UI text crisp.
                    let t = (t * 1.15).min(1.0);
                    cv.blend(gx + xx as i32, gy + yy as i32, c, a * t);
                }
            }
        }
    }

    /// Draws `s` with its baseline at `baseline`. Returns the advance.
    pub fn draw(&mut self, cv: &mut Canvas, f: Face, size: f32, x: f32, baseline: f32,
                s: &str, c: Color, a: f32, tracking: f32) -> f32 {
        if self.simple(f, s) {
            let size = self.sz(size);
            let mut pen = x;
            for ch in s.chars() {
                let k = self.ensure_char(f, ch, size);
                self.blit(cv, k, pen, baseline, c, a);
                pen += self.cache[&k].0.advance_width + tracking;
            }
            return pen - x;
        }
        let (glyphs, adv) = self.layout(f, size, s, tracking);
        for g in glyphs { self.blit(cv, g.key, x + g.x, baseline - g.y, c, a); }
        adv
    }

    pub fn draw_centered(&mut self, cv: &mut Canvas, f: Face, size: f32, cx: f32, baseline: f32,
                         s: &str, c: Color, a: f32) {
        let w = self.measure(f, size, s, 0.0);
        self.draw(cv, f, size, cx - w * 0.5, baseline, s, c, a, 0.0);
    }

    pub fn draw_right(&mut self, cv: &mut Canvas, f: Face, size: f32, right: f32, baseline: f32,
                      s: &str, c: Color, a: f32) -> f32 {
        let w = self.measure(f, size, s, 0.0);
        self.draw(cv, f, size, right - w, baseline, s, c, a, 0.0);
        w
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    static R: &[u8] = include_bytes!("../../assets/fonts/Inter-Regular-sub.ttf");
    static S: &[u8] = include_bytes!("../../assets/fonts/Inter-SemiBold-sub.ttf");
    static M: &[u8] = include_bytes!("../../assets/fonts/JetBrainsMono-Regular-sub.ttf");
    static AR: &[u8] = include_bytes!("../../assets/fonts/NotoSansArabic-sub.ttf");
    static HE: &[u8] = include_bytes!("../../assets/fonts/NotoSansHebrew-sub.ttf");

    fn fonts() -> Fonts {
        let mut f = Fonts::new(R, S, M);
        assert!(f.add_fallback(AR) && f.add_fallback(HE));
        f
    }
    fn gid(data: &[u8], ch: char) -> u32 { Font::from_bytes(data, FontSettings::default()).unwrap().lookup_glyph_index(ch) as u32 }

    #[test] fn latin_takes_the_fast_path_unchanged() {
        let mut f = fonts();
        let (g, w) = f.layout(Face::Regular, 13.0, "Größe", 0.0);
        assert_eq!(g.len(), 5);
        assert!(g.iter().all(|p| p.key.0 == 0));
        assert_eq!(g[1].key.1, 'r' as u32);
        assert!((w - f.measure(Face::Regular, 13.0, "Größe", 0.0)).abs() < 0.01);
    }

    #[test] fn hebrew_is_drawn_right_to_left_from_the_fallback() {
        let mut f = fonts();
        // shalom: shin lamed vav final-mem. Display order is reversed: final mem leftmost.
        let (g, _) = f.layout(Face::Regular, 13.0, "שלום", 0.0);
        assert_eq!(g.len(), 4);
        assert!(g.iter().all(|p| p.key.0 == FB + 1), "Hebrew comes from the second fallback");
        assert_eq!(g[0].key.1, gid(HE, 'ם'));
        assert_eq!(g[3].key.1, gid(HE, 'ש'));
        assert!(g.windows(2).all(|w| w[0].x < w[1].x));
    }

    #[test] fn arabic_letters_join() {
        let mut f = fonts();
        // marhaba: the shaped glyphs are joined forms, not the isolated forms the character map gives.
        let word = "مرحبا";
        let (g, w) = f.layout(Face::Regular, 20.0, word, 0.0);
        assert!(g.iter().all(|p| p.key.0 == FB));
        assert!(w > 0.0);
        let isolated: Vec<u32> = word.chars().rev().map(|c| gid(AR, c)).collect();
        let shaped: Vec<u32> = g.iter().map(|p| p.key.1).collect();
        assert_ne!(shaped, isolated, "no joining happened");
        // The first letter (meem, initial form) is drawn rightmost.
        assert!(g.last().unwrap().key.1 != gid(AR, 'م'));
    }

    #[test] fn mixed_lines_keep_latin_runs_left_to_right() {
        let mut f = fonts();
        // A left-to-right paragraph with an embedded Hebrew word: "Hi " then the word reversed, then "!".
        let (g, _) = f.layout(Face::Regular, 13.0, "Hi שלום!", 0.0);
        let keys: Vec<(u8, u32)> = g.iter().map(|p| (p.key.0, p.key.1)).collect();
        assert_eq!(keys[0], (0, 'H' as u32));
        assert_eq!(keys[1], (0, 'i' as u32));
        assert_eq!(keys[3], (FB + 1, gid(HE, 'ם')));
        assert_eq!(*keys.last().unwrap(), (0, '!' as u32));
        // A right-to-left paragraph with Latin digits: the digits stay in reading order.
        let (g, _) = f.layout(Face::Regular, 13.0, "שלום 42", 0.0);
        let latin: Vec<u32> = g.iter().filter(|p| p.key.0 == 0 && p.key.1 != ' ' as u32).map(|p| p.key.1).collect();
        assert_eq!(latin, ['4' as u32, '2' as u32]);
        assert_eq!(g[0].key.1, '4' as u32, "the number is at the left end of a right-to-left line");
    }

    #[test] fn brackets_mirror_in_right_to_left_runs() {
        let mut f = fonts();
        let (g, _) = f.layout(Face::Regular, 13.0, "שלום (א)", 0.0);
        let latin: Vec<char> = g.iter().filter(|p| p.key.0 == 0).map(|p| char::from_u32(p.key.1).unwrap()).filter(|c| *c != ' ').collect();
        assert_eq!(latin, ['(', ')'], "the closing bracket, mirrored, is on the left");
    }

    #[test] fn without_fallbacks_nothing_breaks() {
        let mut f = Fonts::new(R, S, M);
        let w = f.measure(Face::Regular, 13.0, "שלום", 0.0);
        assert!(w >= 0.0);
    }

    #[test] fn scale_enlarges_text() {
        let mut f = fonts();
        let a = f.measure(Face::Regular, 13.0, "Settings", 0.0);
        f.set_scale(1.5);
        let b = f.measure(Face::Regular, 13.0, "Settings", 0.0);
        assert!((b / a - 1.5).abs() < 0.05);
        f.set_scale(9.0);
        assert_eq!(f.scale, 2.0);
    }

    #[test] fn random_text_never_panics() {
        let mut f = fonts();
        let pool = ['a', 'ש', 'م', '(', ')', ' ', '1', '\u{200F}', '\u{202B}', '\u{202C}', 'é', '\u{064B}', 'ﻻ', '\u{2067}', '\u{2069}', '☃'];
        let mut x: u32 = 12345;
        for _ in 0..2000 {
            let mut s = alloc::string::String::new();
            for _ in 0..(x % 12) { x = x.wrapping_mul(1103515245).wrapping_add(12345); s.push(pool[(x >> 16) as usize % pool.len()]); }
            x = x.wrapping_mul(1103515245).wrapping_add(12345);
            let (_, w) = f.layout(Face::Regular, 13.0, &s, 0.0);
            assert!(w.is_finite());
        }
    }
}
