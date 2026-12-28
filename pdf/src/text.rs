//! The words of a page and where they are: for search, copying and the screen reader. A document only says which letter goes
//! where; the spaces and lines between them are found by how far apart the letters are.
use alloc::string::String;
use alloc::vec::Vec;
use hayro_interpret::font::{Glyph, GlyphRun};
use hayro_interpret::hayro_cmap::BfString;
use hayro_interpret::{BlendMode, ClipPath, Device, DrawMode, DrawProps, Image, ImageDrawProps, SoftMask};
use hayro_syntax::object::dict::keys::ACTUAL_TEXT;
use hayro_syntax::object::{Dict, String as PdfString};
use kurbo::{Affine, BezPath, Point, Rect, Vec2};

/// A letter and the place it takes, in points from the page's upper left corner. Spaces and ends of lines have the place
/// between their neighbours, or none.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Letter { pub c: char, pub x0: f32, pub y0: f32, pub x1: f32, pub y1: f32 }

/// More letters than this are not taken from one page.
pub const LETTERS_MAX: usize = 100_000;
/// In parts of the letters' size: from this gap on there is a space; so far off the line, another one begins; and so far back.
const SPACE: f64 = 0.17;
const OFF: f64 = 0.45;
const BACK: f64 = 0.6;

/// Where the last letter ended, which way the line runs, and how large the letters are.
struct Pen { end: Point, along: Vec2, size: f64 }

pub struct Words { letters: Vec<Letter>, pen: Option<Pen>, page: Rect, last: Option<(char, Point)>, marks: Vec<Option<String>> }

impl Words {
    /// `page`: letters outside of it are left out.
    pub fn new(page: Rect) -> Self { Words { letters: Vec::new(), pen: None, page, last: None, marks: Vec::new() } }
    pub fn done(mut self) -> Vec<Letter> {
        while self.letters.last().is_some_and(|l| l.c.is_whitespace()) { self.letters.pop(); }
        self.letters
    }

    fn gap(&mut self, c: char) {
        let Some(l) = self.letters.last() else { return };
        if l.c == '\n' || (l.c == ' ' && c == ' ') { return; }
        let at = Letter { c, x0: l.x1, x1: l.x1, ..*l };
        if l.c == ' ' { *self.letters.last_mut().unwrap() = at; } else { self.letters.push(at); }
    }

    /// One letter of the document, whose outline has a thousand units to its size and is `wide` of them wide.
    fn letter(&mut self, text: &str, t: Affine, wide: f64) {
        if self.letters.len() >= LETTERS_MAX || !t.is_finite() { return; }
        let origin = t * Point::ZERO;
        let (across, up) = (t * Point::new(1000.0, 0.0) - origin, t * Point::new(0.0, 1000.0) - origin);
        let size = up.hypot();
        if size < 0.1 || across.hypot() < 0.01 { return; }
        let place = t.transform_rect_bbox(Rect::new(0.0, -220.0, wide.max(1.0), 780.0));
        if !place.center().is_finite() || !self.page.contains(place.center()) { return; }
        let along = across.normalize();
        let first = text.chars().next().unwrap_or(' ');
        // Some documents write bold letters twice, a little to the side.
        if let Some((c, p)) = self.last { if c == first && !c.is_whitespace() && (origin - p).hypot() < size * 0.12 { return; } }
        self.last = Some((first, origin));
        if let Some(pen) = &self.pen {
            let step = origin - pen.end;
            let size = size.max(pen.size);
            let (on, off) = (step.dot(pen.along), step.cross(pen.along).abs());
            if off > size * OFF || on < -size * BACK || along.dot(pen.along) < 0.9 { self.gap('\n'); } else if on > size.min(pen.size) * SPACE { self.gap(' '); }
        }
        let end = t * Point::new(wide, 0.0);
        self.pen = Some(Pen { end, along, size });
        let n = text.chars().filter(|c| !gone(*c)).count().max(1);
        for (i, c) in text.chars().filter(|c| !gone(*c)).enumerate() {
            if c.is_whitespace() { self.gap(' '); continue; }
            // (Several letters in one, such as "ffi": each has its part.)
            let part = |k: usize| place.x0 + place.width() * k as f64 / n as f64;
            self.letters.push(Letter { c, x0: part(i) as f32, x1: part(i + 1) as f32, y0: place.y0 as f32, y1: place.y1 as f32 });
        }
    }
}
/// Letters that are none: control characters, marks for the direction of writing, soft hyphens, and what has no meaning.
fn gone(c: char) -> bool { (c.is_control() && !c.is_whitespace()) || matches!(c, '\u{AD}' | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}' | '\u{FEFF}' | '\u{FFFD}' | '\u{E000}'..='\u{F8FF}') }

/// Text as a document writes it down by itself (titles, what a drawing says): UTF-16 or UTF-8 with a mark, or the format's own letters.
pub fn plain(b: &[u8]) -> String {
    match b {
        [0xFE, 0xFF, rest @ ..] => char::decode_utf16(rest.as_chunks::<2>().0.iter().map(|c| u16::from_be_bytes(*c))).map(|c| c.unwrap_or('\u{FFFD}')).collect(),
        [0xFF, 0xFE, rest @ ..] => char::decode_utf16(rest.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c))).map(|c| c.unwrap_or('\u{FFFD}')).collect(),
        [0xEF, 0xBB, 0xBF, rest @ ..] => String::from_utf8_lossy(rest).into_owned(),
        _ => b.iter().map(|&c| own(c)).collect(),
    }
}
/// PDFDocEncoding (the format's table D.2) where it is not Latin-1.
fn own(c: u8) -> char {
    const LOW: [char; 8] = ['˘', 'ˇ', 'ˆ', '˙', '˝', '˛', '˚', '˜'];
    const HIGH: [char; 33] = ['•', '†', '‡', '…', '—', '–', 'ƒ', '⁄', '‹', '›', '−', '‰', '„', '“', '”', '‘', '’', '‚', '™', 'ﬁ', 'ﬂ', 'Ł', 'Œ', 'Š', 'Ÿ', 'Ž', 'ı', 'ł', 'œ', 'š', 'ž', '\u{FFFD}', '€'];
    match c { 0x18..=0x1F => LOW[c as usize - 0x18], 0x80..=0xA0 => HIGH[c as usize - 0x80], _ => c as char }
}

impl<'a> Device<'a> for Words {
    fn draw_glyph_run(&mut self, run: &GlyphRun<'_, 'a>, props: DrawProps<'a>, _: &DrawMode) {
        for g in run.glyphs() {
            let (wide, t) = match &**g {
                Glyph::Outline(o) => (o.advance_width().unwrap_or(500.0) as f64, props.transform * g.transform()),
                Glyph::Type3(o) => (o.advance_width().unwrap_or(500.0) as f64, props.transform * g.transform()),
            };
            // The document may say itself what a few letters mean together: the first of them stands for all.
            if let Some(Some(said)) = self.marks.last_mut() {
                let s = core::mem::take(said);
                if !s.is_empty() { self.letter(&s, t, wide); } else if let Some(p) = &mut self.pen { p.end = t * Point::new(wide, 0.0); }
                continue;
            }
            match g.as_unicode() {
                Some(BfString::Char(c)) => self.letter(c.encode_utf8(&mut [0; 4]), t, wide),
                Some(BfString::String(s)) => self.letter(&s, t, wide),
                None => {}
            }
        }
    }
    fn begin_marked_content(&mut self, _: &[u8], p: Option<&Dict<'_>>) {
        let said = p.and_then(|p| p.get::<PdfString<'_>>(ACTUAL_TEXT)).map(|s| plain(s.as_bytes()));
        // (Inside of one that says it, nothing else counts.)
        let said = if let Some(Some(_)) = self.marks.last() { Some(String::new()) } else { said };
        self.marks.push(said);
    }
    fn end_marked_content(&mut self) { self.marks.pop(); }
    fn draw_path(&mut self, _: &BezPath, _: DrawProps<'a>, _: &DrawMode) {}
    fn push_clip_path(&mut self, _: &ClipPath) {}
    fn push_clip_rect(&mut self, _: &Rect) {}
    fn push_transparency_group(&mut self, _: f32, _: Option<SoftMask<'a>>, _: BlendMode, _: bool, _: bool) {}
    fn draw_image(&mut self, _: Image<'a, '_>, _: ImageDrawProps<'a>) {}
    fn pop_clip(&mut self) {}
    fn pop_transparency_group(&mut self) {}
}

/// Where `what` is found: from letter to letter. Large and small letters are the same, and so are all gaps.
pub fn find(letters: &[Letter], what: &str) -> Vec<(usize, usize)> {
    let want: Vec<char> = {
        let mut v: Vec<char> = Vec::new();
        for c in what.trim().chars() { if c.is_whitespace() { if v.last() != Some(&' ') { v.push(' '); } } else { v.extend(c.to_lowercase()); } }
        v
    };
    let mut hits = Vec::new();
    if want.is_empty() { return hits; }
    // The page the same way, and which letter each came from.
    let mut have: Vec<(char, u32)> = Vec::with_capacity(letters.len());
    for (i, l) in letters.iter().enumerate() {
        if l.c.is_whitespace() { if have.last().is_some_and(|h| h.0 != ' ') { have.push((' ', i as u32)); } } else { have.extend(l.c.to_lowercase().map(|c| (c, i as u32))); }
    }
    let mut at = 0;
    while at + want.len() <= have.len() {
        if want.iter().zip(&have[at..]).all(|(w, h)| *w == h.0) {
            hits.push((have[at].1 as usize, have[at + want.len() - 1].1 as usize + 1));
            at += want.len();
        } else { at += 1; }
    }
    hits
}

#[cfg(test)]
mod tests {
    use super::*;
    fn at(w: &mut Words, s: &str, x: f64, y: f64) { for (i, c) in s.chars().enumerate() { w.letter(c.encode_utf8(&mut [0; 4]), Affine::new([0.01, 0.0, 0.0, -0.01, x + i as f64 * 5.0, y]), 500.0); } }
    fn text(l: &[Letter]) -> String { l.iter().map(|l| l.c).collect() }

    #[test] fn gaps_become_spaces_and_lines() {
        let mut w = Words::new(Rect::new(0.0, 0.0, 200.0, 200.0));
        at(&mut w, "Two", 10.0, 50.0); at(&mut w, "words", 28.0, 50.0); at(&mut w, "below", 10.0, 62.0); at(&mut w, "away", 10.0, 400.0);
        at(&mut w, "x", 35.0, 59.0);
        let l = w.done();
        assert_eq!(text(&l), "Two words\nbelowx");
        assert_eq!((l[0].x0, l[0].x1), (10.0, 15.0));
        assert!((l[0].y0 - 42.2).abs() < 0.01 && (l[0].y1 - 52.2).abs() < 0.01);
    }

    #[test] fn bold_by_writing_twice_is_read_once() {
        let mut w = Words::new(Rect::new(0.0, 0.0, 200.0, 200.0));
        for c in ["a", "l", "l"].iter().enumerate() { for d in [0.0, 0.3] { w.letter(c.1, Affine::new([0.01, 0.0, 0.0, -0.01, 10.0 + c.0 as f64 * 5.0 + d, 50.0]), 500.0); } }
        assert_eq!(text(&w.done()), "all");
    }

    #[test] fn finds_across_lines_and_cases() {
        let mut w = Words::new(Rect::new(0.0, 0.0, 200.0, 200.0));
        at(&mut w, "The", 10.0, 50.0); at(&mut w, "Fox", 28.0, 50.0); at(&mut w, "jumps", 10.0, 62.0);
        let l = w.done();
        assert_eq!(find(&l, "fox  JUMPS"), [(4, 13)]);
        assert_eq!(find(&l, "e"), [(2, 3)]);
        assert_eq!(find(&l, " "), []);
        assert_eq!(find(&l, "foxes"), []);
    }

    #[test] fn a_documents_own_words() {
        assert_eq!(plain(b"\xFE\xFF\0A\x20\xAC"), "A€");
        assert_eq!(plain(b"caf\xE9 \x84 \xA0"), "café — €");
        assert_eq!(plain(b"\xEF\xBB\xBF\xC3\xA9"), "é");
    }
}
