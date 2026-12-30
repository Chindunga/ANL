//! Text rendering with fontdue and a glyph cache.
//!
//! Plain text (no right-to-left characters, every glyph in the face asked for) takes a direct path: one
//! glyph per character, left to right. Anything else is laid out properly:
//! - **Bidirectional text.** The Unicode bidirectional algorithm (`unicode-bidi`, UAX #9) splits a line into
//!   runs and orders them for display; right-to-left runs are drawn right to left, with mirrored brackets.
//!   The controls that turn text around by force (embeddings, overrides, isolates) are drawn as boxes and do
//!   nothing: with them a file could show under a name that is not its own.
//! - **Font fallback.** A character the face lacks is taken from the first fallback font that has it
//!   (Noto Sans Arabic and Hebrew, given with [`Fonts::add_fallback`] and read when first needed).
//! - **More characters of a face.** The main fonts hold what Western European languages need. Those of the rest of
//!   Europe, Vietnamese, Greek, Cyrillic, and frames for the Terminal are in a second font for each face
//!   ([`Fonts::add_more`]), which is unpacked when one of them is first needed: that takes a few MiB.
//! - **Shaping.** Runs set in a fallback font are shaped with `rustybuzz` (HarfBuzz's algorithm), so Arabic
//!   letters take their joined forms and marks are placed. The three faces hold no script that needs it and are
//!   not shaped (no ligatures are needed for them).
//!
//! `scale` (Settings, `a11y text`) enlarges every size drawn or measured.
use crate::canvas::{Canvas, Color};
use crate::scale::Scale;
use alloc::borrow::Cow;
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;
use fontdue::{Font, FontSettings, Metrics};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Face { Regular = 0, Semibold = 1, Mono = 2 }

/// A script the three faces lack, for which a fallback font can be given.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Script { Arabic, Hebrew }

impl Script {
    fn has(self, ch: char) -> bool {
        match self {
            Script::Arabic => matches!(ch as u32, 0x0600..=0x06FF | 0x0750..=0x077F | 0x08A0..=0x08FF | 0xFB50..=0xFDFF | 0xFE70..=0xFEFE),
            Script::Hebrew => matches!(ch as u32, 0x0590..=0x05FF | 0xFB1D..=0xFB4F),
        }
    }
}

/// A fallback font: the bytes `rustybuzz` shapes with, and the rasteriser once a character of its script was asked for.
struct Fallback { script: Script, data: &'static [u8], font: Option<Font> }

/// Cache keys: (face, code, size in tenths). For the three faces `code` is a character; for fallback `i` the
/// face is `FB + i` and `code` a glyph id.
const FB: u8 = 16;

/// Words on buttons, in rows and in title bars grow so far and no further. What a person reads grows on.
pub const CONTROLS_MOST: f32 = 1.5;

/// The second font of a face: not there, not needed yet, or unpacked.
enum More { No, Packed(&'static [u8]), Font(Font) }

pub struct Fonts {
    faces: Vec<Font>,
    more: [More; 3],
    fallbacks: Vec<Fallback>,
    cache: BTreeMap<(u8, u32, u32), (Metrics, Vec<u8>)>,
    /// Text size multiplier (1.0 = as designed), as it is now: that of the words on controls, which have only so much room
    /// ([`CONTROLS_MOST`]), or within [`Fonts::reading`] the one that was chosen (`chosen`).
    pub scale: f32,
    chosen: f32,
    reading: bool,
    /// For the tests: how all that was written since this was set stands out.
    pub written: Option<Vec<Written>>,
}

/// Words as they were written: their colour, and that of what they are on (the average of it); where they are, in points
/// (left, the top of the capitals, right, the foot of a `g`), on which canvas, and how far that let them go to the right.
#[derive(Clone, Debug, PartialEq)]
pub struct Written { pub text: String, pub size: f32, pub ink: Color, pub ground: Color, pub at: (f32, f32, f32, f32), pub on: usize, pub room: f32 }

/// One glyph placed on a line: its cache key and pen position (x from the start, y up from the baseline).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placed { pub key: (u8, u32, u32), pub x: f32, pub y: f32 }

/// Where one character of a line stands, as the line is drawn: `x0` to `x1` from the line's start. In a right-to-left part it is read
/// from `x1` to `x0`. What has no width of its own (a vowel sign, a mark of direction) has none here either.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cell { pub at: usize, pub end: usize, pub x0: f32, pub x1: f32, pub rtl: bool }

/// Where a caret at byte `at` of a line stands: after the character before it, as that is read.
pub fn caret_x(cells: &[Cell], at: usize) -> f32 {
    match cells.partition_point(|c| c.end <= at) {
        0 => cells.first().map_or(0.0, |c| if c.rtl { c.x1 } else { c.x0 }),
        n => { let c = &cells[n - 1]; if c.rtl { c.x0 } else { c.x1 } }
    }
}

/// What shows bytes `a` to `b` of a line as selected: one stretch, or several where the direction changes.
pub fn stretches(cells: &[Cell], a: usize, b: usize) -> Vec<(f32, f32)> {
    let mut v: Vec<(f32, f32)> = cells.iter().filter(|c| c.at >= a && c.end <= b && c.x1 > c.x0).map(|c| (c.x0, c.x1)).collect();
    v.sort_by(|p, q| p.0.total_cmp(&q.0));
    let mut out: Vec<(f32, f32)> = Vec::new();
    for (x0, x1) in v { match out.last_mut() { Some(l) if x0 - l.1 < 0.1 => l.1 = l.1.max(x1), _ => out.push((x0, x1)) } }
    out
}

/// Where a line `width` wide begins in the `room` there is for it: one from the right ends at the right edge. With a `caret`, at that
/// place in it, the line moves so that the caret shows.
pub fn line_start(width: f32, right: bool, room: f32, caret: Option<f32>) -> f32 {
    let x = if right { room - width } else { 0.0 };
    match caret { Some(c) if x + c < 0.0 => -c, Some(c) if x + c > room => room - c, _ => x }
}

/// Glyphs kept drawn. Text that programs and files bring could name every character there is, in every size used.
pub const GLYPHS: usize = 4096;

/// The cache code of the box that stands for every character a face lacks.
const MISSING: u32 = u32::MAX;

/// Characters that nobody sees but that change what is seen: control characters, and those that set the direction of
/// text or join and split it without a width.
pub fn hidden(c: char) -> bool {
    c.is_control() || matches!(c, '\u{ad}' | '\u{61c}' | '\u{115f}' | '\u{1160}' | '\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
        | '\u{2060}'..='\u{206f}' | '\u{3164}' | '\u{feff}' | '\u{fff9}'..='\u{fffb}' | '\u{e0000}'..='\u{e0fff}')
}

/// Somebody else's text for a sentence of the system's own, such as a permission prompt: hidden characters show as `?`,
/// and only the start and the end are given of what is longer than `max` characters.
pub fn plain(s: &str, max: usize) -> String {
    let show = |c: char| if hidden(c) { '?' } else { c };
    let n = s.chars().count();
    if n <= max { return s.chars().map(show).collect(); }
    let head = max / 3;
    s.chars().take(head).map(show).chain(['\u{2026}']).chain(s.chars().skip(n - (max - head).saturating_sub(1)).map(show)).collect()
}

/// The controls that turn the order of what follows around, whatever it is.
fn turns(ch: char) -> bool { matches!(ch, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}') }

/// True for characters that make a line need the full layout: right-to-left scripts and the bidi controls.
pub fn complex(ch: char) -> bool {
    matches!(ch as u32, 0x0590..=0x08FF | 0x200E..=0x200F | 0x202A..=0x202E | 0x2066..=0x2069 | 0xFB1D..=0xFDFF | 0xFE70..=0xFEFF)
}

/// Whether a line is written from right to left: its first letter says so.
pub fn from_right(s: &str) -> bool { direction(s) == Some(true) }
/// The same; None for a line without letters.
pub fn direction(s: &str) -> Option<bool> { s.chars().find(|c| c.is_alphabetic() || matches!(c, '\u{200E}' | '\u{200F}')).map(|c| c != '\u{200E}' && complex(c)) }
/// A sign that stands on the letter before it, such as a vowel sign or an accent that is a character of its own.
pub fn rests(c: char) -> bool { c as u32 >= 0x300 && unicode_bidi::bidi_class(c) == unicode_bidi::BidiClass::NSM }

/// The place of each character of `text` (which starts at byte `from` of its line) out of those of the groups that were drawn as one:
/// the letters of a group share its width, and a sign above or below a letter stands where that letter ends.
fn split(text: &str, from: usize, mut groups: Vec<(usize, f32, f32)>, rtl: bool, out: &mut Vec<Cell>) {
    groups.sort_by_key(|g| g.0);
    for (k, &(start, x0, x1)) in groups.iter().enumerate() {
        let Some(part) = text.get(start..groups.get(k + 1).map_or(text.len(), |g| g.0)) else { continue };
        let letter = |c: char| !rests(c) && !hidden(c);
        let n = part.chars().filter(|&c| letter(c)).count();
        // (Signs with no letter share it among them.)
        let (n, all) = if n == 0 { (part.chars().count(), true) } else { (n, false) };
        let (wide, mut gone) = ((x1 - x0) / n.max(1) as f32, 0.0);
        for (i, c) in part.char_indices() {
            let next = if all || letter(c) { gone + wide } else { gone };
            let (a, b) = if rtl { (x1 - next, x1 - gone) } else { (x0 + gone, x0 + next) };
            out.push(Cell { at: from + start + i, end: from + start + i + c.len_utf8(), x0: a, x1: b, rtl });
            gone = next;
        }
    }
}

/// May the second font of a face have it (`scripts/gen-fonts.py`)?
fn wide(ch: char) -> bool { matches!(ch as u32, 0x100..=0x58F | 0x1E00..=0x1EFF | 0x2000..=0x25FF) }

fn mirror(ch: char) -> char {
    match ch { '(' => ')', ')' => '(', '[' => ']', ']' => '[', '{' => '}', '}' => '{', '<' => '>', '>' => '<', '«' => '»', '»' => '«', c => c }
}

impl Fonts {
    pub fn new(regular: &[u8], semibold: &[u8], mono: &[u8]) -> Self {
        let load = |b: &[u8]| Font::from_bytes(b, FontSettings::default()).expect("font");
        Self { faces: alloc::vec![load(regular), load(semibold), load(mono)], more: [const { More::No }; 3], fallbacks: Vec::new(), cache: BTreeMap::new(), scale: 1.0, chosen: 1.0, reading: false, written: None }
    }

    /// Gives the font for a script the faces lack. It is not read before a character of it is asked for: that takes time and
    /// a few MiB. False if the bytes are not a font.
    pub fn add_fallback(&mut self, script: Script, data: &'static [u8]) -> bool {
        if rustybuzz::Face::from_slice(data, 0).is_none() { return false; }
        self.fallbacks.push(Fallback { script, data, font: None });
        true
    }

    /// Gives face `f` a second font, for characters the first one lacks. It is not read before one of them is asked for.
    pub fn add_more(&mut self, f: Face, data: &'static [u8]) { self.more[f as usize] = More::Packed(data); }

    /// The font of face `f` that has `ch`, and its glyph there.
    fn find(&mut self, f: Face, ch: char) -> Option<(&Font, u16)> {
        let g = self.faces[f as usize].lookup_glyph_index(ch);
        if g != 0 { return Some((&self.faces[f as usize], g)); }
        let more = &mut self.more[f as usize];
        if !wide(ch) { return None; }
        if let More::Packed(data) = *more { *more = Font::from_bytes(data, FontSettings::default()).map_or(More::No, More::Font); }
        let More::Font(font) = more else { return None };
        match font.lookup_glyph_index(ch) { 0 => None, g => Some((font, g)) }
    }

    pub fn fallback_count(&self) -> usize { self.fallbacks.len() }

    /// Sets the text scale (clamped to 1.0..=2.0) and drops the glyph cache.
    pub fn set_scale(&mut self, s: f32) {
        let s = s.clamp(1.0, 2.0);
        if (s - self.chosen).abs() > f32::EPSILON { (self.chosen, self.scale) = (s, s.min(CONTROLS_MOST)); self.cache.clear(); }
    }
    /// For what is there to be read, in the Terminal and in documents: letters in the size that was chosen, `scale`, by which
    /// whoever draws them makes the lines higher.
    pub fn reading<R>(&mut self, draw: impl FnOnce(&mut Fonts) -> R) -> R {
        let was = (self.scale, self.reading);
        (self.scale, self.reading) = (self.chosen, true);
        let r = draw(self);
        (self.scale, self.reading) = was;
        r
    }
    /// Two lines that belong together, a name and what is said of it, go so far apart from their middle when letters are larger.
    pub fn apart(&self) -> f32 { 5.0 * (self.scale - 1.0).max(0.0) }
    /// So much lower do larger letters stand on a control: their middle stays where it is.
    fn lower(&self, size: f32) -> f32 { if self.reading { 0.0 } else { size * 0.36 * (self.scale - 1.0) } }

    /// Glyphs in the cache.
    pub fn cached(&self) -> usize { self.cache.len() }

    /// Before a line: starts the cache afresh once it is full (never within a line, whose glyphs must stay).
    fn room(&mut self) { if self.cache.len() >= GLYPHS { self.cache.clear(); } }

    fn sz(&self, size: f32) -> f32 { size * self.scale }

    fn ensure_char(&mut self, f: Face, ch: char, size: f32) -> (u8, u32, u32) {
        let mut key = (f as u8, ch as u32, (size * 10.0) as u32);
        if self.cache.contains_key(&key) { return key; }
        let drawn = match self.find(f, ch) {
            Some((font, glyph)) => font.rasterize_indexed(glyph, size),
            None => {
                key.1 = MISSING;
                if self.cache.contains_key(&key) { return key; }
                self.faces[f as usize].rasterize_indexed(0, size)
            }
        };
        self.cache.insert(key, drawn);
        key
    }

    fn ensure_glyph(&mut self, fb: usize, gid: u16, size: f32) -> (u8, u32, u32) {
        let key = (FB + fb as u8, gid as u32, (size * 10.0) as u32);
        let font = self.fallbacks[fb].font.as_ref();
        self.cache.entry(key).or_insert_with(|| font.map_or_else(|| (Metrics::default(), Vec::new()), |f| f.rasterize_indexed(gid, size)));
        key
    }

    /// The fast path applies: no right-to-left text and every glyph in face `f`.
    fn simple(&mut self, f: Face, s: &str) -> bool {
        s.chars().all(|ch| ch.is_ascii() || (!complex(ch) && self.find(f, ch).is_some()))
            || self.fallbacks.is_empty() && !s.chars().any(complex)
    }

    /// Which font draws `ch`: None for face `f`, Some(i) for fallback `i`.
    fn font_for(&mut self, f: Face, ch: char) -> Option<usize> {
        let primary = self.find(f, ch).is_some();
        if primary && !complex(ch) { return None; }
        // Spaces, digits and punctuation in a right-to-left run stay with the face (no fallback has them).
        self.fallbacks.iter_mut().position(|b| {
            if !b.script.has(ch) { return false; }
            // (One that cannot be read is not tried again.)
            if b.font.is_none() && !b.data.is_empty() {
                b.font = Font::from_bytes(b.data, FontSettings::default()).ok();
                if b.font.is_none() { b.data = &[]; }
            }
            b.font.as_ref().is_some_and(|f| f.lookup_glyph_index(ch) != 0)
        })
    }

    /// Lays out one line: glyphs in display order with their positions, and the advance.
    pub fn layout(&mut self, f: Face, size: f32, s: &str, tracking: f32) -> (Vec<Placed>, f32) { self.set(f, size, s, tracking, None, None) }

    /// Where a caret (two pixels at most) goes behind what is typed: `text`, drawn with `draw` at `x`. That is where its last character
    /// ends as it is read, so on the left of Hebrew and on the right of a number, whichever way the canvas goes.
    pub fn caret_after(&mut self, cv: &Canvas, face: Face, size: f32, x: f32, text: &str) -> f32 {
        let (cells, wide) = self.cells(face, size, text, from_right(text));
        let (at, left) = (caret_x(&cells, text.len()), cells.last().is_some_and(|c| c.rtl));
        let at = if cv.is_turned() { wide - at } else { at };
        x + at + if left == cv.is_turned() { 1.0 } else { -2.0 }
    }

    /// Where each character of a line stands, in the order they are written, and how wide the line is. `right` says that the paragraph
    /// it belongs to is written from right to left ([`from_right`]); its first letter need not be such a one.
    pub fn cells(&mut self, f: Face, size: f32, s: &str, right: bool) -> (Vec<Cell>, f32) {
        let mut v = Vec::with_capacity(s.len());
        let w = self.set(f, size, s, 0.0, Some(right), Some(&mut v)).1;
        v.sort_by_key(|c| c.at);
        (v, w)
    }

    /// [`Fonts::layout`], for a line of a paragraph in the direction `right` says, if it is known, and with a note of where what stands.
    fn set(&mut self, f: Face, size: f32, s: &str, tracking: f32, right: Option<bool>, mut cells: Option<&mut Vec<Cell>>) -> (Vec<Placed>, f32) {
        self.room();
        let s: Cow<str> = if s.contains(turns) { s.replace(turns, "\u{fffd}").into() } else { s.into() };
        let s = &*s;
        let size = self.sz(size);
        let mut out = Vec::new();
        let mut pen = 0.0f32;
        // (In a right-to-left paragraph the full stop after a Latin sentence is on the left, too.)
        if right != Some(true) && self.simple(f, s) {
            for (at, ch) in s.char_indices() {
                let k = self.ensure_char(f, ch, size);
                out.push(Placed { key: k, x: pen, y: 0.0 });
                let x0 = pen;
                pen += self.cache[&k].0.advance_width + tracking;
                if let Some(v) = &mut cells { v.push(Cell { at, end: at + ch.len_utf8(), x0, x1: pen, rtl: false }); }
            }
            return (out, pen);
        }
        let info = unicode_bidi::BidiInfo::new(s, right.map(|r| if r { unicode_bidi::Level::rtl() } else { unicode_bidi::Level::ltr() }));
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
                    let (text, from) = (&s[r.clone()], r.start);
                    match font {
                        None => {
                            let mut chars: Vec<(usize, char)> = text.char_indices().collect();
                            if rtl { chars.reverse(); }
                            for (at, ch) in chars {
                                let (at, end, x0) = (from + at, from + at + ch.len_utf8(), pen);
                                // (Marks of direction and joiners the fallback fonts do not know have done their work.)
                                if ch.is_control() || !hidden(ch) {
                                    let k = self.ensure_char(f, if rtl { mirror(ch) } else { ch }, size);
                                    out.push(Placed { key: k, x: pen, y: 0.0 });
                                    pen += self.cache[&k].0.advance_width + tracking;
                                }
                                if let Some(v) = &mut cells { v.push(Cell { at, end, x0, x1: pen, rtl }); }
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
                            let glyphs: Vec<(u16, i32, i32, i32, usize)> = shaped.glyph_infos().iter().zip(shaped.glyph_positions())
                                .map(|(g, p)| (g.glyph_id as u16, p.x_advance, p.x_offset, p.y_offset, g.cluster as usize)).collect();
                            // Letters that are drawn as one, and what stands above and below them: where each such group is.
                            let mut groups: Vec<(usize, f32, f32)> = Vec::new();
                            for (gid, adv, xo, yo, group) in glyphs {
                                let k = self.ensure_glyph(fb, gid, size);
                                out.push(Placed { key: k, x: pen + xo as f32 * per_unit, y: yo as f32 * per_unit });
                                let x0 = pen;
                                pen += adv as f32 * per_unit + if adv != 0 { tracking } else { 0.0 };
                                match groups.last_mut() { Some(g) if g.0 == group => g.2 = pen, _ => groups.push((group, x0, pen)) }
                            }
                            if let Some(v) = &mut cells { split(text, from, groups, rtl, v); }
                        }
                    }
                }
            }
        }
        (out, pen)
    }

    /// Width in pixels, with optional extra tracking per glyph.
    pub fn measure(&mut self, f: Face, size: f32, s: &str, tracking: f32) -> f32 {
        self.room();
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

    /// How much of `s` (bytes) fits in `maxw`, going by the width of each character alone. Takes no longer for a long `s`.
    fn part(&mut self, f: Face, size: f32, s: &str, maxw: f32) -> usize {
        let mut w = 0.0;
        for (i, ch) in s.char_indices() {
            w += self.measure(f, size, ch.encode_utf8(&mut [0; 4]), 0.0);
            if w > maxw { return i; }
        }
        s.len()
    }

    /// `s`, or as much of it as fits in `maxw` with `end` after it (nothing, if not even one character does).
    pub fn fit(&mut self, f: Face, size: f32, s: &str, maxw: f32, end: &str) -> String {
        // (What is far too long is not measured whole: the characters alone tell.)
        let near = self.part(f, size, s, maxw * 2.0 + 64.0);
        if near == s.len() && self.measure(f, size, s, 0.0) <= maxw { return s.into(); }
        let mut t = &s[..self.part(f, size, s, maxw)];
        loop {
            t = t.trim_end();
            let Some((last, _)) = t.char_indices().next_back() else { return String::new() };
            let all: String = [t, end].concat();
            if self.measure(f, size, &all, 0.0) <= maxw { return all; }
            t = &t[..last];
        }
    }

    /// `text` in lines of at most `maxw`: broken at its line breaks and between words, and within a word only when that
    /// is longer than a line.
    pub fn wrap(&mut self, f: Face, size: f32, text: &str, maxw: f32) -> Vec<String> {
        let mut out = Vec::new();
        for para in text.split('\n') {
            // (None: the line has not begun. Spaces it begins with stay.)
            let mut line: Option<String> = None;
            for mut word in para.split(' ') {
                let cand = line.as_ref().map_or_else(|| String::from(word), |l| [l, " ", word].concat());
                if self.part(f, size, &cand, maxw * 2.0 + 64.0) == cand.len() && self.measure(f, size, &cand, 0.0) <= maxw { line = Some(cand); continue; }
                out.extend(line.take().filter(|l| !l.is_empty()));
                while self.part(f, size, word, maxw) < word.len() {
                    let first = word.chars().next().map_or(0, char::len_utf8);
                    let (a, b) = word.split_at(self.part(f, size, word, maxw).max(first));
                    out.push(a.into());
                    word = b;
                }
                line = Some(word.into());
            }
            out.push(line.unwrap_or_default());
        }
        out
    }

    /// The same letter as large as it is on a canvas with this many pixels to a point (`size`: as it was laid out).
    fn enlarged(&mut self, k: (u8, u32, u32), size: f32) -> (u8, u32, u32) {
        if k.0 >= FB { return self.ensure_glyph((k.0 - FB) as usize, k.1 as u16, size); }
        let face = [Face::Regular, Face::Semibold, Face::Mono][k.0 as usize];
        match char::from_u32(k.1) {
            Some(ch) => self.ensure_char(face, ch, size),
            None => {
                let key = (k.0, MISSING, (size * 10.0) as u32);
                if !self.cache.contains_key(&key) { let box_ = self.faces[k.0 as usize].rasterize_indexed(0, size); self.cache.insert(key, box_); }
                key
            }
        }
    }

    /// Draws a letter that was laid out with `size`.
    fn blit(&mut self, cv: &mut Canvas, k: (u8, u32, u32), size: f32, x: f32, baseline: f32, c: Color, a: f32) {
        let s = cv.scale();
        let (k, x, baseline) = if s == Scale::ONE { (k, x, baseline) } else { (self.enlarged(k, size * s.times()), x * s.times(), baseline * s.times()) };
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
                    cv.dot(gx + xx as i32, gy + yy as i32, c, a * t);
                }
            }
        }
    }

    /// Notes how the words that are about to be drawn stand out from what is there now.
    fn note(&mut self, cv: &Canvas, s: &str, size: f32, (x, baseline, w): (f32, f32, f32), c: Color, a: f32) {
        let k = cv.scale().times();
        // (Only what is drawn: beside it there may still be an older picture.)
        let (cx0, cy0, cx1, cy1) = cv.pixel_clip();
        let along = |v: f32, least: usize, most: usize| ((v * k).max(0.0) as usize).clamp(least, most.max(least));
        let (x0, x1, y0, y1) = (along(x, cx0, cx1), along(x + w, cx0, cx1), along(baseline - size * 0.72, cy0, cy1), along(baseline, cy0, cy1));
        let (mut sum, mut n) = ([0u64; 3], 0);
        for y in y0..y1 { for p in &cv.px[y * cv.pw + x0..y * cv.pw + x1.max(x0)] { for (k, v) in sum.iter_mut().enumerate() { *v += (p >> (16 - 8 * k) & 255) as u64; } n += 1; } }
        if n == 0 || s.trim().is_empty() { return; }
        let ground = sum.iter().fold(0, |c, v| c << 8 | (v / n) as u32);
        let ink = crate::canvas::mix(ground, c, a.clamp(0.0, 1.0));
        let tall = self.sz(size);
        let (at, room) = ((x, baseline - tall * 0.72, x + w, baseline + tall * 0.2), cx1 as f32 / k);
        if let Some(v) = &mut self.written { v.push(Written { text: s.into(), size, ink, ground, at, on: cv.px.as_ptr() as usize, room }); }
    }

    /// Draws `s` with its baseline at `baseline`. Returns the advance.
    pub fn draw(&mut self, cv: &mut Canvas, f: Face, size: f32, x: f32, baseline: f32,
                s: &str, c: Color, a: f32, tracking: f32) -> f32 {
        // Letters are never mirrored: the line goes where the canvas is turned to.
        if cv.is_turned() {
            // But an arrow by itself points where the window goes.
            let s = match s { "\u{2192}" => "\u{2190}", "\u{2190}" => "\u{2192}", s => s };
            let w = self.measure(f, size, s, tracking);
            return cv.upright(x, w, |cv, x| self.draw(cv, f, size, x, baseline, s, c, a, tracking));
        }
        let (c, a) = if cv.strong { (crate::surface::legible(c, a), 1.0) } else { (c, a) };
        let baseline = baseline + self.lower(size);
        if self.written.is_some() { let w = self.measure(f, size, s, tracking); self.note(cv, s, size, (x, baseline, w), c, a); }
        self.room();
        if self.simple(f, s) {
            let size = self.sz(size);
            let mut pen = x;
            for ch in s.chars() {
                let k = self.ensure_char(f, ch, size);
                self.blit(cv, k, size, pen, baseline, c, a);
                pen += self.cache[&k].0.advance_width + tracking;
            }
            return pen - x;
        }
        let (glyphs, adv) = self.layout(f, size, s, tracking);
        let size = self.sz(size);
        for g in glyphs { self.blit(cv, g.key, size, x + g.x, baseline - g.y, c, a); }
        adv
    }

    /// [`Fonts::draw`] for a line of a paragraph whose direction is known: what [`Fonts::cells`] says is where it is.
    pub fn draw_line(&mut self, cv: &mut Canvas, f: Face, size: f32, x: f32, baseline: f32, s: &str, right: bool, c: Color) {
        let (glyphs, w) = self.set(f, size, s, 0.0, Some(right), None);
        let baseline = baseline + self.lower(size);
        let (points, size, c) = (size, self.sz(size), if cv.strong { crate::surface::legible(c, 1.0) } else { c });
        cv.upright(x, w, |cv, x| {
            if self.written.is_some() { self.note(cv, s, points, (x, baseline, w), c, 1.0); }
            for g in glyphs { self.blit(cv, g.key, size, x + g.x, baseline - g.y, c, 1.0); }
        });
    }

    pub fn draw_centered(&mut self, cv: &mut Canvas, f: Face, size: f32, cx: f32, baseline: f32,
                         s: &str, c: Color, a: f32) {
        let w = self.measure(f, size, s, 0.0);
        self.draw(cv, f, size, cx - w * 0.5, baseline, s, c, a, 0.0);
    }

    /// How large letters have to be for each of these words to stay on its button (`(words, how wide)`): all alike, `size` if they do.
    pub fn alike<'a>(&mut self, f: Face, size: f32, words: impl IntoIterator<Item = (&'a str, f32)>) -> f32 {
        words.into_iter().fold(size, |s, (t, w)| s.min(size * (w - 8.0) / self.measure(f, size, t, 0.0).max(1.0)))
    }
    /// Draws with letters as large as `fits` allows: in the size that was chosen, or a smaller one, down to three fifths of that
    /// they are made in. For what has to show whole, whatever is in it.
    pub fn largest<R>(&mut self, fits: impl Fn(&mut Fonts) -> bool, draw: impl FnOnce(&mut Fonts) -> R) -> R {
        let was = self.scale;
        while self.scale > 0.6 && !fits(self) { self.scale = (self.scale - 0.1).max(0.6); }
        let r = draw(self);
        self.scale = was;
        r
    }

    /// The words on a button that is from `x` on `w` wide, in its middle. Letters are only so large that they stay on it: enlarged ones
    /// less so, and those of a language with long words down to three quarters of what they are made in.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_in(&mut self, cv: &mut Canvas, f: Face, size: f32, (x, w): (f32, f32), baseline: f32, s: &str, c: Color, a: f32) {
        let was = self.scale;
        let wide = self.measure(f, size, s, 0.0);
        if wide > w - 8.0 { self.scale = (was * (w - 8.0) / wide).clamp(was.min(0.75), was); }
        self.draw_centered(cv, f, size, x + w * 0.5, baseline, s, c, a);
        self.scale = was;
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
    static RM: &[u8] = include_bytes!("../../assets/fonts/Inter-Regular-more.ttf");
    static SM: &[u8] = include_bytes!("../../assets/fonts/Inter-SemiBold-more.ttf");
    static MM: &[u8] = include_bytes!("../../assets/fonts/JetBrainsMono-Regular-more.ttf");

    /// On a canvas that is turned round a line of text is not mirrored; it stands where it is turned to.
    #[test]
    fn text_on_a_turned_canvas() {
        let mut f = Fonts::new(R, S, M);
        f.add_fallback(Script::Hebrew, HE);
        for s in ["Files (3)", "\u{5E9}\u{5DC}\u{5D5}\u{5DD} 12"] {
            let (mut one, mut two) = (Canvas::new(200, 40, 0), Canvas::new(200, 40, 0));
            let w = f.measure(Face::Regular, 15.0, s, 0.0);
            two.turn(200);
            // The same way in from the other side, by each of the calls.
            f.draw(&mut one, Face::Regular, 15.0, 200.0 - 10.0 - w, 30.0, s, 0xFFFFFF, 1.0, 0.0);
            assert_eq!(f.draw(&mut two, Face::Regular, 15.0, 10.0, 30.0, s, 0xFFFFFF, 1.0, 0.0), w);
            assert!(one.px == two.px && one.px.iter().any(|p| *p != 0), "{s}");
            two.px.fill(0);
            f.draw_right(&mut two, Face::Regular, 15.0, 10.0 + w, 30.0, s, 0xFFFFFF, 1.0);
            assert!(one.px == two.px, "{s}, at the right");
            two.px.fill(0);
            f.draw_line(&mut two, Face::Regular, 15.0, 10.0, 30.0, s, from_right(s), 0xFFFFFF);
            assert!(one.px == two.px, "{s}, as a line");
        }
    }

    /// Behind Hebrew the caret is on its left, behind Latin letters and numbers on their right, on either canvas.
    #[test]
    fn the_caret_is_behind_what_was_typed() {
        let mut f = Fonts::new(R, S, M);
        f.add_fallback(Script::Hebrew, HE);
        let mut cv = Canvas::new(200, 40, 0);
        for (s, left) in [("report", false), ("2-4", false), ("\u{5E9}\u{5DC}\u{5D5}\u{5DD}", true), ("\u{5E9} 12", true), ("a \u{5E9}\u{5DC}", false)] {
            let w = f.measure(Face::Regular, 15.0, s, 0.0);
            cv.turn(0);
            let a = f.caret_after(&cv, Face::Regular, 15.0, 10.0, s);
            cv.turn(200);
            // (Two pixels wide, so that its other side is what the turned canvas counts from.)
            let b = 200.0 - f.caret_after(&cv, Face::Regular, 15.0, 10.0, s) - 2.0;
            assert!((a - 10.0 - (b - (200.0 - 10.0 - w))).abs() < 1.01, "{s}: {a} and {b}");
            match s.contains(' ') {
                // Where a number stands in Hebrew, or Hebrew in English, the caret is behind the last sign, inside the line.
                true => assert!(a > 10.0 && a < 10.0 + w, "{s}: {a}"),
                false => assert!(if left { a < 10.0 } else { a > 10.0 + w - 0.01 }, "{s}: {a}"),
            }
        }
    }

    fn fonts() -> Fonts {
        let mut f = Fonts::new(R, S, M);
        assert!(f.add_fallback(Script::Arabic, AR) && f.add_fallback(Script::Hebrew, HE));
        for (face, d) in [(Face::Regular, RM), (Face::Semibold, SM), (Face::Mono, MM)] { f.add_more(face, d); }
        f
    }

    /// The text has a drawing for each of its characters, that is, no box among them and no gap.
    fn all_drawn(f: &mut Fonts, face: Face, s: &str) -> bool {
        let (g, _) = f.layout(face, 14.0, s, 0.0);
        let shown = s.chars().filter(|c| !c.is_whitespace() && !hidden(*c)).count();
        !g.iter().any(|p| p.key.1 == MISSING) && (s.chars().any(complex) || g.iter().filter(|p| !f.cache[&p.key].1.is_empty()).count() == shown)
    }

    #[test] fn every_word_of_the_desktop_can_be_drawn() {
        // With the main fonts and the two for Arabic and Hebrew alone: none of it may need the second fonts.
        let mut f = Fonts::new(R, S, M);
        assert!(f.add_fallback(Script::Arabic, AR) && f.add_fallback(Script::Hebrew, HE));
        for l in crate::intl::LOCALES.iter() {
            let w = crate::intl::stopped::words(l);
            let own = [l.name, l.decimal, l.group, l.am, l.pm, w.title, w.again, w.stays, w.notice, w.notice_text];
            for s in crate::intl::catalog::all(l).iter().copied().chain(crate::intl::menus::all(l)).chain(crate::intl::news::all(l)).chain(crate::intl::words::all(l)).chain(crate::intl::system::all(l)).chain(own).chain(l.months).chain(l.weekdays) {
                for face in [Face::Regular, Face::Semibold] { assert!(all_drawn(&mut f, face, s), "{}: {s}", l.tag); }
            }
        }
        for face in [Face::Regular, Face::Semibold, Face::Mono] { assert!(all_drawn(&mut f, face, "“It’s” ‘5 €’ – 3 — ‚…„ Œuvre Š™ 2 − 1 ≠ 0")); }
        assert!(f.more.iter().all(|m| matches!(m, More::No)));
    }

    #[test] fn other_alphabets_come_from_the_second_fonts() {
        let mut f = fonts();
        assert!(all_drawn(&mut f, Face::Regular, "Größe, œuvre") && all_drawn(&mut f, Face::Regular, "שלום"));
        assert!(matches!(f.more[0], More::Packed(_)), "unpacked before it was needed");
        for s in ["Zażółć gęślą jaźń", "Příliš žluťoučký kůň", "Árvíztűrő tükörfúrógép", "İstanbul ığüş", "Tiếng Việt", "Ελληνικά", "Привет, мир", "Țară și Ștefan"] {
            for face in [Face::Regular, Face::Semibold, Face::Mono] { assert!(all_drawn(&mut f, face, s), "{s}"); }
        }
        assert!(all_drawn(&mut f, Face::Mono, "┌─┬┐│█▓░╚╝"));
        // Every character of the Terminal's font is as wide as the others.
        let w = f.measure(Face::Mono, 14.0, "x", 0.0);
        for c in ["ż", "€", "’", "Я", "Ω", "─", "█"] { assert_eq!(f.measure(Face::Mono, 14.0, c, 0.0), w, "{c}"); }
        // What no font has is still one box each.
        let (g, _) = f.layout(Face::Regular, 13.0, "中文", 0.0);
        assert!(g.len() == 2 && g.iter().all(|p| p.key.1 == MISSING));
        // Text in both directions, with letters of the second font in it.
        let (g, _) = f.layout(Face::Regular, 13.0, "שלום Łódź", 0.0);
        assert!(!g.iter().any(|p| p.key.1 == MISSING));
    }
    fn gid(data: &[u8], ch: char) -> u32 { Font::from_bytes(data, FontSettings::default()).unwrap().lookup_glyph_index(ch) as u32 }

    #[test] fn text_is_not_turned_around_by_force() {
        let mut f = fonts();
        let codes = |g: &[Placed]| g.iter().map(|p| p.key.1).collect::<Vec<_>>();
        // "gnp.exe" would have shown as "exe.png".
        let (g, _) = f.layout(Face::Regular, 13.0, "a\u{202e}gnp.exe", 0.0);
        let mut want: Vec<u32> = "a?gnp.exe".chars().map(|c| c as u32).collect();
        want[1] = MISSING;
        assert_eq!(codes(&g), want);
        let (g, _) = f.layout(Face::Regular, 13.0, "\u{2067}\u{2066}a\u{2069}\u{2066}b\u{2069}\u{2069}", 0.0);
        assert_eq!(codes(&g).into_iter().filter(|c| *c != MISSING).collect::<Vec<_>>(), ['a' as u32, 'b' as u32]);
        // A mark of direction works and has no box of its own.
        let (g, wide) = f.layout(Face::Regular, 13.0, "a\u{200e}b", 0.0);
        assert!(!codes(&g).contains(&MISSING));
        assert_eq!(wide, f.measure(Face::Regular, 13.0, "ab", 0.0));
    }

    #[test] fn the_glyph_cache_has_an_end() {
        let mut f = fonts();
        for from in (0x100..0x30000u32).step_by(0x200) {
            let s: String = (from..from + 0x200).filter_map(char::from_u32).collect();
            f.measure(Face::Regular, 13.0, &s, 0.0);
            f.layout(Face::Mono, 14.0, &s, 0.0);
            assert!(f.cached() <= GLYPHS + 0x400, "{}", f.cached());
        }
    }

    #[test] fn someone_elses_text_stays_in_its_place() {
        assert_eq!(plain("/home/a.txt", 72), "/home/a.txt");
        assert_eq!(plain("a\n\nAllow?\u{202e}x\u{200b}", 72), "a??Allow??x?");
        let long = alloc::format!("/home/alice/{}/secret.txt", "d".repeat(300));
        let p = plain(&long, 72);
        assert_eq!(p.chars().count(), 72);
        assert!(p.starts_with("/home/alice/ddd") && p.ends_with("ddd/secret.txt") && p.contains('\u{2026}'));
    }

    #[test] fn long_text_is_cut_and_wrapped() {
        let mut f = fonts();
        assert_eq!(f.fit(Face::Regular, 13.0, "short", 100.0, "..."), "short");
        assert_eq!(f.fit(Face::Regular, 13.0, "short", 1.0, "..."), "");
        let long = "word ".repeat(40_000);
        let t = f.fit(Face::Regular, 13.0, &long, 100.0, "...");
        assert!(t.starts_with("word word") && t.ends_with("..."), "{t}");
        assert!(f.measure(Face::Regular, 13.0, &t, 0.0) <= 100.0);
        assert_eq!(f.wrap(Face::Regular, 13.0, "a b\n\nc", 100.0), ["a b", "", "c"]);
        // Spaces at the start of a line stay, those where a line ends by itself do not come back on the next one.
        assert_eq!(f.wrap(Face::Regular, 13.0, "if a {\n    b c\n}", 200.0), ["if a {", "    b c", "}"]);
        assert!(f.wrap(Face::Regular, 13.0, "  some words that need more than one line of this width", 100.0).iter().skip(1).all(|l| !l.starts_with(' ')));
        // A word longer than a line goes on in the next; nothing is lost.
        let word = "x".repeat(400);
        let lines = f.wrap(Face::Regular, 13.0, &alloc::format!("see {word} end"), 100.0);
        assert_eq!(lines[0], "see");
        assert!(lines.iter().all(|l| f.measure(Face::Regular, 13.0, l, 0.0) <= 100.0), "{lines:?}");
        assert_eq!(lines.concat().replace(' ', ""), alloc::format!("see{word}end"));
    }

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

    #[test] fn each_character_has_its_place() {
        let mut f = fonts();
        let at = |f: &mut Fonts, s: &str, right: bool| { let (v, w) = f.cells(Face::Regular, 20.0, s, right); assert_eq!(v.iter().map(|c| (c.at, c.end)).collect::<Vec<_>>(), s.char_indices().map(|(i, c)| (i, i + c.len_utf8())).collect::<Vec<_>>(), "{s}"); (v, w) };
        // From the left: one after the other.
        let (v, w) = at(&mut f, "abc", false);
        assert!(v[0].x0 == 0.0 && v[0].x1 == v[1].x0 && v[2].x1 == w && !v[1].rtl);
        // From the right: the first letter ends the line on the right, the last begins it.
        let (v, w) = at(&mut f, "\u{5D0}\u{5D1}\u{5D2}", true);
        assert!((v[0].x1 - w).abs() < 0.01 && v[2].x0.abs() < 0.01 && v[0].x0 == v[1].x1 && v.iter().all(|c| c.rtl), "{v:?}");
        // A Latin word in a line from the right is read from the left; the stop after it is on its left.
        let (v, w) = at(&mut f, "\u{5D0} ab.", true);
        assert!(v[2].x0 < v[3].x0 && v[3].x1 < v[1].x1 && v[4].x0 == 0.0 && (v[0].x1 - w).abs() < 0.01, "{v:?}");
        // The same line where the paragraph is from the left: the letter comes first.
        let (v, _) = at(&mut f, "\u{5D0} ab.", false);
        assert!(v[0].x0 == 0.0 && v[0].rtl && v[4].x0 > v[3].x0, "{v:?}");
        // A line of a right-to-left paragraph that has only Latin words in it.
        let (v, _) = at(&mut f, "ab.", true);
        assert!(v[2].x0 == 0.0 && v[0].x0 == v[2].x1 && v[0].x0 < v[1].x0, "{v:?}");
        // Two letters drawn as one have half of it each.
        let mut v = Vec::new();
        split("\u{644}\u{64E}\u{627}\u{628}", 5, alloc::vec![(6, 0.0, 9.0), (0, 9.0, 19.0)], true, &mut v);
        assert_eq!(v.iter().map(|c| (c.at, c.end, c.x0, c.x1)).collect::<Vec<_>>(), [(5, 7, 14.0, 19.0), (7, 9, 14.0, 14.0), (9, 11, 9.0, 14.0), (11, 13, 0.0, 9.0)]);
        // A vowel sign has no width, and stands where its letter ends.
        let (v, _) = at(&mut f, "\u{628}\u{64E}\u{628}", true);
        assert!(v[1].x0 == v[1].x1 && v[1].x0 == v[0].x0 && v[2].x1 == v[0].x0, "{v:?}");
        assert_eq!(f.cells(Face::Regular, 20.0, "", true), (Vec::new(), 0.0));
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
        // On controls they grow so far; what is read, as far as was chosen, and then all is as before.
        f.set_scale(9.0);
        assert_eq!(f.scale, 1.5);
        assert_eq!(f.measure(Face::Regular, 13.0, "Settings", 0.0), b);
        let c = f.reading(|f| { assert_eq!(f.scale, 2.0); f.measure(Face::Regular, 13.0, "Settings", 0.0) });
        assert!((c / a - 2.0).abs() < 0.05);
        assert_eq!(f.scale, 1.5);
    }

    /// Words on a button grow until they fill it.
    #[test] fn words_stay_on_their_button() {
        let mut f = fonts();
        f.written = Some(Vec::new());
        let mut cv = Canvas::new(200, 40, 0);
        let own = f.measure(Face::Semibold, 14.0, "Restart", 0.0);
        f.set_scale(1.5);
        for w in [200.0, own * 1.2 + 8.0, own * 0.9 + 8.0, own * 0.5] { f.draw_in(&mut cv, Face::Semibold, 14.0, (0.0, w), 25.0, "Restart", 0xFFFFFF, 1.0); }
        let wide: Vec<f32> = f.written.take().unwrap().iter().map(|w| w.at.2 - w.at.0).collect();
        assert!((wide[0] - own * 1.5).abs() < 2.0 && (wide[1] - own * 1.2).abs() < 2.0 && (wide[2] - own * 0.9).abs() < 2.0 && (wide[3] - own * 0.75).abs() < 2.0, "{own}: {wide:?}");
        assert_eq!(f.scale, 1.5);
    }

    /// Larger letters keep their middle on a control: as much is added above as below.
    #[test] fn larger_letters_stay_in_the_middle() {
        let rows = |s: f32| {
            let mut f = fonts();
            f.set_scale(s);
            let mut cv = Canvas::new(80, 60, 0);
            f.draw(&mut cv, Face::Regular, 14.0, 4.0, 35.0, "H", 0xFFFFFF, 1.0, 0.0);
            let lit: Vec<usize> = (0..60).filter(|y| cv.px[y * 80..(y + 1) * 80].iter().any(|p| *p != 0)).collect();
            (lit[0] as f32, *lit.last().unwrap() as f32)
        };
        let ((a, b), (c, d)) = (rows(1.0), rows(1.5));
        assert!(d - c > (b - a) * 1.4 && ((a + b) - (c + d)).abs() <= 2.0, "{a} to {b}, then {c} to {d}");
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
            // Each character is somewhere in the line, whichever way the paragraph goes, and together they fill it.
            for right in [false, true] {
                let (v, w) = f.cells(Face::Regular, 13.0, &s, right);
                assert_eq!(v.iter().map(|c| c.at).collect::<Vec<_>>(), s.char_indices().map(|c| c.0).collect::<Vec<_>>(), "{s:?}");
                assert!(v.iter().all(|c| c.x0 <= c.x1 && c.x0 >= -0.01 && c.x1 <= w + 0.01), "{s:?}: {v:?}");
                assert!((v.iter().map(|c| c.x1 - c.x0).sum::<f32>() - w).abs() < 0.1, "{s:?}: {w}: {v:?}");
            }
        }
    }
}
