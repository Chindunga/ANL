//! Text on paper: a text file laid out in pages and drawn for a printer that takes no text files, as PWG raster
//! (`printproto::raster`). `printd` sends what comes out of [`Sheets::more`] as it comes: only a strip of the page, one
//! line of text high, is ever in memory. [`Photo`] does the same for a picture.
use crate::canvas::{Canvas, Color};
use crate::text::{from_right, hidden, Face, Fonts};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use pictures::{page::{Page as OnPage, Place}, Info};
use printproto::options::{paper_size, Kinds, Options, Raster, Sides};
use printproto::raster::{Page, Rows, SYNC};

/// The text's size and the distance of its lines, in points; what stands at the foot of a page is smaller.
const TEXT_PT: f32 = 9.5;
const LINE_PT: f32 = 12.5;
const FOOT_PT: f32 = 8.0;
/// The margins in hundredths of a millimetre: more than what printers cannot reach. A small paper has a tenth of its width.
const MARGIN: u32 = 1_500;
const PICTURE_MARGIN: u32 = 1_000;
/// Columns a tab goes on to a multiple of.
const TAB: usize = 8;
/// The most pages one file can take, and the most characters of one line (those without a width take no room).
pub const PAGES_MAX: usize = 2_000;
const LINE_MAX: usize = 1_000;
const BLACK: Color = 0;
const WHITE: Color = 0xFF_FFFF;
/// About as much is drawn in one go.
const PIECE: usize = 32 * 1024;
/// The paper if neither the person nor the printer named one.
const PAPER: &str = "iso_a4_210x297mm";

/// The paper a job goes on: its name, its size in hundredths of a millimetre and in dots, and the margins.
struct Sheet<'a> { paper: &'a str, size: (u32, u32), w: u32, h: u32, margin: u32 }

impl<'a> Sheet<'a> {
    fn of(opts: &'a Options, how: Raster, paper: Option<&'a str>, margin: u32) -> Result<Sheet<'a>, String> {
        let paper = if !opts.paper.is_empty() { opts.paper.as_str() } else { paper.filter(|p| paper_size(p).is_some()).unwrap_or(PAPER) };
        let size = paper_size(paper).ok_or("the size of that paper is not known")?;
        let dots = |mm100: u32| mm100 * how.dpi as u32 / 2_540;
        Ok(Sheet { paper, size, w: dots(size.0), h: dots(size.1), margin: dots(margin.min(size.0.min(size.1) / 10)) })
    }
}

/// A line of the text: where it ends, where the next one starts, and whether that one is on a new page.
struct Line { end: usize, next: usize, feed: bool }

/// A text file on its way to a printer. The text itself stays with the caller, who gives the same one each time.
pub struct Sheets {
    name: String,
    paper: String,
    size: (u32, u32),
    how: Raster,
    sides: Sides,
    copies: u32,
    /// The page in dots, its margins, and the height of a line.
    w: u32,
    h: u32,
    margin: u32,
    line: u32,
    /// Lines on a page.
    lines: usize,
    /// Where each page starts in the text.
    starts: Vec<u32>,
    /// The pages that are printed, from 0.
    chosen: Vec<u32>,
    /// What comes next: the copy, and which of the chosen pages (one more than there are: the empty back of the last).
    copy: u32,
    at: usize,
    now: Option<Drawing>,
    begun: bool,
}

/// The page that is being drawn.
struct Drawing {
    page: Option<u32>,
    /// Its lines: from and to in the text.
    lines: Vec<(usize, usize)>,
    turned: (bool, bool),
    /// Rows that went out.
    row: u32,
    rows: Rows,
    strip: Option<(u32, Vec<u8>)>,
}

impl Sheets {
    /// Lays `text` out as `opts` has it, for a printer that takes pages as `how` says and has `paper` in it.
    pub fn new(f: &mut Fonts, text: &str, name: &str, opts: &Options, how: Raster, paper: Option<&str>) -> Result<Sheets, String> {
        let Sheet { paper, size, w, h, margin } = Sheet::of(opts, how, paper, MARGIN)?;
        let points = |p: f32| p * how.dpi as f32 / 72.0;
        let line = points(LINE_PT) as u32 + 1;
        let mut s = Sheets {
            name: name.chars().map(|c| if hidden(c) { '?' } else { c }).collect(), paper: paper.into(), size, how, sides: opts.sides.unwrap_or_default(), copies: opts.copies.max(1) as u32, w, h, margin, line,
            lines: ((h.saturating_sub(2 * margin) / line) as usize).max(1), starts: Vec::new(), chosen: Vec::new(), copy: 0, at: 0, now: None, begun: false,
        };
        s.count(f, text)?;
        let n = s.starts.len() as u32;
        s.chosen = (0..n).filter(|p| opts.pages.is_empty() || opts.pages.iter().any(|&(a, b)| (a..=b).contains(&(p + 1)))).collect();
        if s.chosen.is_empty() { return Err(if n == 1 { String::from("it has one page only") } else { format!("it has {} pages only", n) }); }
        Ok(s)
    }

    /// The pages of the whole text, and those that come out of the printer.
    pub fn pages(&self) -> usize { self.starts.len() }
    pub fn printed(&self) -> usize { self.chosen.len() * self.copies as usize }
    pub fn paper(&self) -> &str { &self.paper }
    pub fn dpi(&self) -> u16 { self.how.dpi }

    fn px(&self, pt: f32) -> f32 { pt * self.how.dpi as f32 / 72.0 }

    /// Finds where the pages start.
    fn count(&mut self, f: &mut Fonts, text: &str) -> Result<(), String> {
        let (mut at, mut on) = (0, 0);
        self.starts.push(0);
        while at < text.len() {
            let l = self.next(f, text, at);
            (at, on) = (l.next, on + 1);
            // (The end of the last line starts no page.)
            if at < text.len() && (l.feed || on == self.lines) {
                if self.starts.len() == PAGES_MAX { return Err(format!("it is too long: more than {} pages", PAGES_MAX)); }
                self.starts.push(at as u32);
                on = 0;
            }
        }
        Ok(())
    }

    /// The line that starts at `at`: up to its end in the text, or as much as fits the page, broken between words.
    fn next(&self, f: &mut Fonts, text: &str, at: usize) -> Line {
        let size = self.px(TEXT_PT);
        let one = f.measure(Face::Mono, size, "0", 0.0);
        let room = (self.w - 2 * self.margin) as f32 + 0.5;
        let (mut x, mut col, mut word, mut gap) = (0.0f32, 0usize, false, None);
        let mut it = text[at..].char_indices().map(|(i, c)| (at + i, c)).peekable();
        let mut n = 0;
        while let Some((i, c)) = it.next() {
            let after = i + c.len_utf8();
            match c {
                '\r' if it.peek().is_some_and(|p| p.1 == '\n') => return Line { end: i, next: after + 1, feed: false },
                '\n' | '\r' => return Line { end: i, next: after, feed: false },
                '\u{c}' => return Line { end: i, next: after, feed: true },
                _ => {}
            }
            let w = match c {
                '\t' => (TAB - col % TAB) as f32 * one,
                _ if hidden(c) => 0.0,
                ' '..='~' => one,
                _ => f.measure(Face::Mono, size, c.encode_utf8(&mut [0; 4]), 0.0),
            };
            n += 1;
            if (x + w > room && i > at) || n > LINE_MAX {
                // A space that does not fit is the break itself. What starts a line is never taken for one.
                if c == ' ' && word { return Line { end: i, next: after, feed: false }; }
                let (end, next) = gap.unwrap_or((i, i));
                return Line { end, next, feed: false };
            }
            if c == ' ' || c == '\t' { if word { gap = Some((i, after)); } } else { word = true; }
            x += w;
            col += if c == '\t' { TAB - col % TAB } else { (w / one + 0.5) as usize };
        }
        Line { end: text.len(), next: text.len(), feed: false }
    }

    /// Draws on; what is new is added to `out`. False once everything is there.
    pub fn more(&mut self, f: &mut Fonts, text: &str, out: &mut Vec<u8>) -> bool {
        let start = out.len();
        if !self.begun { self.begun = true; out.extend_from_slice(SYNC); }
        while out.len() - start < PIECE {
            if self.now.is_none() && !self.turn(f, text, out) { return false; }
            let mut d = self.now.take().unwrap();
            while d.row < self.h && out.len() - start < PIECE { self.rows(f, text, &mut d, out); }
            if d.row < self.h { self.now = Some(d); } else { d.rows.flush(out); }
        }
        true
    }

    /// Starts the next page. False: there is none.
    fn turn(&mut self, f: &mut Fonts, text: &str, out: &mut Vec<u8>) -> bool {
        let duplex = self.sides != Sides::One;
        // Each copy starts on a sheet of its own.
        let all = self.chosen.len() + (duplex && self.chosen.len() % 2 == 1) as usize;
        if self.at == all { (self.at, self.copy) = (0, self.copy + 1); }
        if self.copy == self.copies { return false; }
        // (Nothing comes after the last page of all: no empty back is needed.)
        if self.at == self.chosen.len() && self.copy + 1 == self.copies { self.copy = self.copies; self.at = 0; return false; }
        let turned = if duplex && self.at % 2 == 1 { self.how.back.turned(self.sides == Sides::Short) } else { (false, false) };
        let head = Page {
            dpi: self.how.dpi as u32, width: self.w, height: self.h, paper: &self.paper, size: self.size, colour: self.how.kinds == Kinds::Colour, duplex, short: self.sides == Sides::Short, turned,
            pages: (all as u32 * self.copies) - (all - self.chosen.len()) as u32,
        };
        head.head(out);
        let rows = Rows::new(&head);
        let page = self.chosen.get(self.at).copied();
        let mut lines = Vec::new();
        if let Some(p) = page {
            let (mut at, end) = (self.starts[p as usize] as usize, self.starts.get(p as usize + 1).map_or(text.len(), |&e| e as usize));
            while at < end && lines.len() < self.lines {
                let l = self.next(f, text, at);
                lines.push((at, l.end));
                at = l.next;
            }
        }
        self.at += 1;
        self.now = Some(Drawing { page, lines, turned, row: 0, rows, strip: None });
        true
    }

    /// The next rows of a page that belong together: white ones, or one of a strip with something on it.
    fn rows(&self, f: &mut Fonts, text: &str, d: &mut Drawing, out: &mut Vec<u8>) {
        let px = if self.how.kinds == Kinds::Colour { 3 } else { 1 };
        let y = if d.turned.1 { self.h - 1 - d.row } else { d.row };
        // The strips: one for each line of text, and the foot of the page.
        let foot = (self.h - self.margin + self.line / 4).min(self.h - self.line.min(self.h));
        let (which, top) = if self.pages() > 1 && d.page.is_some() && (foot..foot + self.line).contains(&y) { (u32::MAX, foot) }
            else { let k = y.saturating_sub(self.margin) / self.line; (k, self.margin + k * self.line) };
        let words = which == u32::MAX || (y >= self.margin && d.lines.get(which as usize).is_some_and(|l| !text[l.0..l.1].trim().is_empty()));
        if !words {
            // White up to the next strip that may have something, whichever way the rows go.
            let mut n = 1;
            while d.row + n < self.h && self.white(text, d, if d.turned.1 { y - n } else { y + n }, foot) { n += 1; }
            d.rows.push(&alloc::vec![255; self.w as usize * px], n, out);
            d.row += n;
            return;
        }
        if d.strip.as_ref().is_none_or(|s| s.0 != which) {
            d.strip = Some((which, if which == u32::MAX { self.foot(f, d.page.unwrap_or(0)) } else { let l = d.lines[which as usize]; self.strip(f, &text[l.0..l.1]) }));
        }
        let Some((_, strip)) = &d.strip else { return };
        let (w, k) = (self.w as usize, (y - top) as usize);
        let grey = &strip[k * w..(k + 1) * w];
        match (d.turned.0, px) {
            (false, 1) => d.rows.push(grey, 1, out),
            (true, 1) => d.rows.push(&grey.iter().rev().copied().collect::<Vec<u8>>(), 1, out),
            (false, _) => d.rows.push(&grey.iter().flat_map(|&g| [g; 3]).collect::<Vec<u8>>(), 1, out),
            (true, _) => d.rows.push(&grey.iter().rev().flat_map(|&g| [g; 3]).collect::<Vec<u8>>(), 1, out),
        }
        d.row += 1;
    }

    fn white(&self, text: &str, d: &Drawing, y: u32, foot: u32) -> bool {
        if self.pages() > 1 && d.page.is_some() && (foot..foot + self.line).contains(&y) { return false; }
        y < self.margin || d.lines.get(((y - self.margin) / self.line) as usize).is_none_or(|l| text[l.0..l.1].trim().is_empty())
    }

    /// A line of text on white, a byte for each dot.
    fn strip(&self, f: &mut Fonts, line: &str) -> Vec<u8> {
        let mut t = String::with_capacity(line.len());
        let mut col = 0;
        for c in line.chars() {
            if c == '\t' { let n = TAB - col % TAB; for _ in 0..n { t.push(' '); } col += n; }
            else if !hidden(c) || matches!(c, '\u{200c}' | '\u{200d}') { t.push(c); col += 1; }
        }
        let mut cv = Canvas::new(self.w as usize, self.line as usize, WHITE);
        let (size, base) = (self.px(TEXT_PT), self.line as f32 * 0.78);
        if from_right(&t) { f.draw_right(&mut cv, Face::Mono, size, (self.w - self.margin) as f32, base, &t, BLACK, 1.0); }
        else { f.draw(&mut cv, Face::Mono, size, self.margin as f32, base, &t, BLACK, 1.0, 0.0); }
        grey(&cv)
    }

    /// The foot of a page: the document's name, and which page of how many it is.
    fn foot(&self, f: &mut Fonts, page: u32) -> Vec<u8> {
        let mut cv = Canvas::new(self.w as usize, self.line as usize, WHITE);
        let (size, base, left) = (self.px(FOOT_PT), self.line as f32 * 0.78, self.margin as f32);
        let right = (self.w - self.margin) as f32;
        let n = f.draw_right(&mut cv, Face::Mono, size, right, base, &format!("{} / {}", page + 1, self.pages()), BLACK, 1.0);
        let name = f.fit(Face::Mono, size, &self.name, right - left - n - size, "\u{2026}");
        f.draw(&mut cv, Face::Mono, size, left, base, &name, BLACK, 1.0, 0.0);
        grey(&cv)
    }
}

/// Black on white has the same in every colour.
fn grey(cv: &Canvas) -> Vec<u8> { cv.px.iter().map(|&p| p as u8).collect() }

/// A picture on its way to a printer that does not take its format: one page, as often as was asked.
pub struct Photo {
    paper: String,
    size: (u32, u32),
    how: Raster,
    /// Printed without its colours.
    grey: bool,
    copies: u32,
    w: u32,
    h: u32,
    on: OnPage,
    /// The copy, and its rows that went out.
    copy: u32,
    row: u32,
    rows: Option<Rows>,
}

impl Photo {
    /// Where a picture goes on the paper: what to read of it follows from that (`Place::want`).
    pub fn place(i: &Info, opts: &Options, how: Raster, paper: Option<&str>) -> Result<Place, String> {
        if !opts.pages.is_empty() && opts.pages[0].0 > 1 { return Err(String::from("it has one page only")); }
        let s = Sheet::of(opts, how, paper, PICTURE_MARGIN)?;
        Ok(Place::of(i, s.w, s.h, s.margin, how.dpi as u32))
    }

    /// The same with the picture that was read. A back is never printed on: each copy is a sheet.
    pub fn new(on: OnPage, opts: &Options, how: Raster, paper: Option<&str>) -> Result<Photo, String> {
        let s = Sheet::of(opts, how, paper, PICTURE_MARGIN)?;
        Ok(Photo { paper: s.paper.into(), size: s.size, how, grey: opts.grey || how.kinds == Kinds::Grey, copies: opts.copies.max(1) as u32, w: s.w, h: s.h, on, copy: 0, row: 0, rows: None })
    }

    pub fn printed(&self) -> usize { self.copies as usize }
    pub fn paper(&self) -> &str { &self.paper }
    pub fn dpi(&self) -> u16 { self.how.dpi }

    /// Goes on; what is new is added to `out`. False once everything is there.
    pub fn more(&mut self, out: &mut Vec<u8>) -> bool {
        let start = out.len();
        // Coloured pages for a picture with colours, or a printer that takes no others.
        let colour = !self.grey || self.how.kinds == Kinds::Colour;
        let px = if colour { 3 } else { 1 };
        let (mut dots, mut row) = (Vec::new(), Vec::new());
        while out.len() - start < PIECE {
            if self.rows.is_none() {
                if self.copy == self.copies { return false; }
                if self.copy == 0 { out.extend_from_slice(SYNC); }
                let head = Page { dpi: self.how.dpi as u32, width: self.w, height: self.h, paper: &self.paper, size: self.size, colour, duplex: false, short: false, turned: (false, false), pages: self.copies };
                head.head(out);
                (self.rows, self.row) = (Some(Rows::new(&head)), 0);
            }
            let Some(rows) = self.rows.as_mut() else { return false };
            row.clear();
            row.resize(self.w as usize * px, 255);
            let p = self.on.place;
            let mut n = 1;
            if self.on.has(self.row) {
                self.on.row(self.row, &mut dots);
                let to = &mut row[p.x as usize * px..(p.x + p.w) as usize * px];
                for (o, c) in to.chunks_exact_mut(px).zip(dots.chunks_exact(3)) {
                    if self.grey { o.fill(((c[0] as u32 * 54 + c[1] as u32 * 183 + c[2] as u32 * 19 + 128) >> 8) as u8); } else { o.copy_from_slice(c); }
                }
            } else { n = if self.row < p.y { p.y } else { self.h } - self.row; }
            rows.push(&row, n, out);
            self.row += n;
            if self.row == self.h { rows.flush(out); self.rows = None; self.copy += 1; }
        }
        true
    }
}
