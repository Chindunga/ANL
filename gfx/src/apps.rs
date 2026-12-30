//! Window bodies for the built-in apps. Each renders into its own cached
//! surface at the origin; the window manager composites the surfaces.
use crate::canvas::{mix, rgb, Canvas, Color};
use crate::chrome::controls;
use crate::desktop::Rect;
use crate::desktop::previews::Previews;
use crate::filelist::{self, By, How, View};
use crate::icons;
use crate::provider::{style, Item, Vol, TRASH};
use crate::text::{direction, Face, Fonts};
use crate::theme::*;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

pub const PROMPT: char = '\u{6}';

// ---------------------------------------------------------------- Terminal

/// A place in the Terminal's text: a line, counted from the first there ever was, and how many characters into it.
/// Lines that go at the top leave it where it is.
pub type TermPos = (u64, usize);

pub struct TermState {
    pub lines: Vec<String>,
    /// How many lines went at the top so far.
    pub gone: u64,
    /// What is selected: where that began, and where it goes to now. Only what was written is, never the command line.
    pub sel: Option<(TermPos, TermPos)>,
    pub input: String,
    /// From which character of `input` on it is a PIN or passphrase, and shows as dots.
    pub secret: Option<usize>,
    /// Where typing goes in `input` (a byte offset on a character boundary).
    pub cursor: usize,
    pub history: Vec<String>,
    pub hist_pos: usize,
    pub prompt: String,
    pub scroll: usize,
}

/// Lines the Terminal keeps to scroll back through.
pub const SCROLLBACK: usize = 2000;
/// Longest line that can be typed.
pub const INPUT_MAX: usize = 240;

impl TermState {
    pub fn new(lines: Vec<String>, prompt: String) -> Self {
        TermState { lines, gone: 0, sel: None, input: String::new(), secret: None, cursor: 0, history: Vec::new(), hist_pos: 0, prompt, scroll: 0 }
    }
    pub fn push(&mut self, s: String) {
        self.lines.push(clean_line(&s));
        let n = self.lines.len();
        if n > SCROLLBACK { self.lines.drain(..n - SCROLLBACK); self.gone += (n - SCROLLBACK) as u64; }
    }
    /// Takes away everything written so far.
    pub fn clear(&mut self) {
        self.gone += self.lines.len() as u64;
        self.lines.clear();
        (self.sel, self.scroll) = (None, 0);
    }
    /// Just after the last line.
    pub fn end(&self) -> TermPos { (self.gone + self.lines.len() as u64, 0) }
    /// The text of a line, without its style.
    pub fn line(&self, n: u64) -> &str {
        let l = n.checked_sub(self.gone).and_then(|i| self.lines.get(i as usize)).map_or("", String::as_str);
        &l[marked(l)..]
    }
    /// What is selected and still there, first place first. None: nothing.
    pub fn span(&self) -> Option<(TermPos, TermPos)> {
        let (a, b) = self.sel?;
        let (a, b) = (a.min(b).max((self.gone, 0)), a.max(b).min(self.end()));
        (a < b).then_some((a, b))
    }
    /// The text that is selected: a line that was wrapped is one line, and blanks at the end of a line stay out.
    pub fn selected(&self) -> Option<String> {
        let (a, b) = self.span()?;
        let mut out = String::new();
        for n in a.0..=b.0 {
            let from = if n == a.0 { a.1 } else { 0 };
            let to = if n == b.0 { b.1 } else { usize::MAX };
            let line = self.line(n);
            let part: String = line.chars().take(to).skip(from).collect();
            out.push_str(if to >= line.chars().count() { part.trim_end() } else { &part });
            // The line's own end is selected with it, but nothing after it.
            if n < b.0 && (n + 1, 0) != b { out.push('\n'); }
        }
        (!out.is_empty()).then_some(out)
    }
    /// The word around a place: what stands between blanks and quotes, so a path or an address is one.
    pub fn word(&self, at: TermPos) -> (TermPos, TermPos) {
        let cs: Vec<char> = self.line(at.0).chars().collect();
        let apart = |c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '`' | '(' | ')' | '[' | ']' | '{' | '}' | '<' | '>' | '|' | ',' | ';');
        if cs.is_empty() { return (at, at); }
        let i = at.1.min(cs.len() - 1);
        if apart(cs[i]) { return ((at.0, i), (at.0, i + 1)); }
        let from = cs[..i].iter().rposition(|&c| apart(c)).map_or(0, |k| k + 1);
        let to = cs[i..].iter().position(|&c| apart(c)).map_or(cs.len(), |k| i + k);
        ((at.0, from), (at.0, to))
    }
    /// Replaces the typed line; the cursor goes to its end.
    pub fn set_input(&mut self, s: String) { self.input = s; self.cursor = self.input.len(); }
    /// The typed line as it may be seen.
    pub fn shown_input(&self) -> String {
        match self.secret { Some(n) => self.input.chars().enumerate().map(|(i, c)| if i < n { c } else { '\u{2022}' }).collect(), None => self.input.clone() }
    }
    /// How many characters the command line holds.
    pub fn input_len(&self) -> usize { self.input.chars().count() }
    /// Where the caret is, in characters from the start of the command line.
    pub fn caret(&self) -> usize { self.input[..self.at()].chars().count() }
    pub fn take_input(&mut self) -> String { (self.cursor, self.secret) = (0, None); core::mem::take(&mut self.input) }
    fn at(&self) -> usize { let mut c = self.cursor.min(self.input.len()); while !self.input.is_char_boundary(c) { c -= 1; } c }
    /// Line editing: true if the key was one of these.
    pub fn edit(&mut self, k: crate::desktop::Key) -> bool { self.cursor = self.at(); edit_line(&mut self.input, &mut self.cursor, INPUT_MAX, k) }
}

/// Edits a line of at most `most` bytes with the caret at byte `at` of it: true if the key was one for that.
pub fn edit_line(line: &mut String, at: &mut usize, most: usize, k: crate::desktop::Key) -> bool {
    use crate::desktop::Key;
    let i = *at;
    let prev = line[..i].char_indices().next_back().map_or(0, |(k, _)| k);
    let next = line[i..].chars().next().map_or(i, |c| i + c.len_utf8());
    match k {
        Key::Char(c) => { if line.len() + c.len_utf8() <= most { line.insert(i, c); *at = i + c.len_utf8(); } }
        Key::Backspace => { line.replace_range(prev..i, ""); *at = prev; }
        Key::Delete | Key::Ctrl('d') => line.replace_range(i..next, ""),
        Key::Left | Key::Ctrl('b') => *at = prev,
        Key::Right | Key::Ctrl('f') => *at = next,
        Key::Home | Key::Ctrl('a') => *at = 0,
        Key::End | Key::Ctrl('e') => *at = line.len(),
        Key::Escape => { line.clear(); *at = 0; }
        // Cut to the start, to the end, or the word before the caret.
        Key::Ctrl('u') => { line.replace_range(..i, ""); *at = 0; }
        Key::Ctrl('k') => line.truncate(i),
        Key::Ctrl('w') => {
            let start = line[..i].trim_end().rfind(' ').map_or(0, |p| p + 1);
            line.replace_range(start..i, "");
            *at = start;
        }
        _ => return false,
    }
    true
}

/// Program output as the Terminal shows it: ANSI colour codes (SGR) become the line's style, other escape
/// sequences and control characters are dropped, and tabs become spaces.
pub fn clean_line(s: &str) -> String {
    let mut chars = s.chars().peekable();
    let mut out = String::with_capacity(s.len());
    // A leading style mark of our own stays.
    if let Some(&c) = chars.peek() { if matches!(c, style::ACCENT | style::DIM | style::ERR | style::OK | style::HEAD | PROMPT) { out.push(c); chars.next(); } }
    let marked = !out.is_empty();
    let mut mark: Option<char> = None;
    let mut col = 0usize;
    while let Some(c) = chars.next() {
        match c {
            '\u{1b}' => {
                // Operating-system commands (titles and the like) run to BEL or ESC \\ and are dropped whole.
                if chars.peek() == Some(&']') {
                    while let Some(d) = chars.next() { if d == '\u{7}' || (d == '\u{1b}' && chars.next_if_eq(&'\\').is_some()) { break; } }
                    continue;
                }
                if chars.peek() != Some(&'[') { chars.next(); continue; }
                chars.next();
                let mut params = String::new();
                let mut fin = '\0';
                for d in chars.by_ref() { if ('\u{40}'..='\u{7e}').contains(&d) { fin = d; break; } params.push(d); }
                if fin != 'm' || mark.is_some() { continue; }
                for p in params.split(';') {
                    mark = match p.trim_start_matches('0') {
                        "1" => Some(style::HEAD), "2" | "90" => Some(style::DIM),
                        "31" | "91" => Some(style::ERR), "32" | "92" => Some(style::OK),
                        "33" | "93" | "34" | "94" | "35" | "95" | "36" | "96" => Some(style::ACCENT),
                        _ => None,
                    };
                    if mark.is_some() { break; }
                }
            }
            '\t' => { let n = 8 - col % 8; for _ in 0..n { out.push(' '); } col += n; }
            c if c.is_control() => {}
            c => { out.push(c); col += 1; }
        }
    }
    match mark { Some(m) if !marked => { let mut o = String::with_capacity(out.len() + 1); o.push(m); o.push_str(&out); o } _ => out }
}

/// 1 if a line begins with a style mark (one byte).
fn marked(l: &str) -> usize { l.as_bytes().first().is_some_and(|&c| c < 0x20) as usize }

fn wrap_mono(line: &str, cols: usize) -> Vec<String> {
    let chars: Vec<char> = line.chars().collect();
    if chars.len() <= cols || cols == 0 { return alloc::vec![line.to_string()]; }
    chars.chunks(cols).map(|c| c.iter().collect()).collect()
}

/// How high a row of the Terminal is, with letters as they are made.
const TERM_LINE: f32 = 18.0;

/// How many characters fit in a row of a Terminal window `w` x `h`, how wide one is, and how many rows show.
fn term_grid(f: &mut Fonts, w: f32, h: f32) -> (usize, f32, usize) {
    f.reading(|f| {
        let adv = f.measure(Face::Mono, T_MONO, "M", 0.0).max(1.0);
        (((w - 36.0) / adv) as usize, adv, ((h - TITLE_H - 22.0) / (TERM_LINE * f.scale)) as usize)
    })
}

/// All rows the Terminal has in a window `w` x `h`, the command line's included, and how many show.
pub fn term_extent(f: &mut Fonts, t: &TermState, w: f32, h: f32) -> (usize, usize) {
    let (cols, _, rows) = term_grid(f, w, h);
    let cols = cols.max(1);
    let history: usize = t.lines.iter().map(|l| (l.chars().count() - marked(l)).div_ceil(cols).max(1)).sum();
    (history + (t.prompt.chars().count() + t.input.chars().count()).div_ceil(cols).max(1), rows)
}

/// A row of the Terminal: a piece of a line, from the character `from` on.
struct TermRow { mark: char, text: String, line: u64, from: usize }

/// The rows a Terminal window has to show: of the written lines as many as are needed, those of the command line,
/// and which of them all show.
/// `s`: how large the letters are.
struct TermView { rows: Vec<TermRow>, input: Vec<String>, show: core::ops::Range<usize>, cols: usize, adv: f32, s: f32 }
impl TermView {
    fn line(&self) -> f32 { TERM_LINE * self.s }
    /// Where the first row begins from above, and how far below that its letters stand.
    fn first(&self) -> (f32, f32) { (TITLE_H + 11.0, 13.0 * self.s) }
}

/// Where a row begins from the left.
const TERM_LEFT: f32 = 18.0;

fn term_view(f: &mut Fonts, t: &TermState, w: f32, h: f32) -> TermView {
    let (cols, adv, shown) = term_grid(f, w, h);
    // Wrap only the lines that can show: from the newest back until the visible rows and the scroll offset are
    // covered. The history can hold thousands of lines, and wrapping all of them for every frame (a caret move or
    // one new line) made each redraw of this window cost more the longer the session ran.
    let want = shown + t.scroll;
    let mut tail: Vec<Vec<TermRow>> = Vec::new();
    let mut have = 0;
    for (k, l) in t.lines.iter().enumerate().rev() {
        if have >= want { break; }
        let m = marked(l);
        let st = if m > 0 { l.as_bytes()[0] as char } else { ' ' };
        let parts: Vec<TermRow> = wrap_mono(&l[m..], cols).into_iter().enumerate()
            .map(|(i, text)| TermRow { mark: if i > 0 && st == PROMPT { ' ' } else { st }, text, line: t.gone + k as u64, from: i * cols }).collect();
        have += parts.len();
        tail.push(parts);
    }
    let rows: Vec<TermRow> = tail.into_iter().rev().flatten().collect();
    let input = wrap_mono(&format!("{}{}", t.prompt, t.shown_input()), cols);
    let end = (rows.len() + input.len()).saturating_sub(t.scroll);
    TermView { show: end.saturating_sub(shown)..end, rows, input, cols, adv, s: f.reading(|f| f.scale) }
}

/// The row of the command line the caret is in, and how far along: the prompt and the typed characters before it,
/// wrapped like the line. At the very end of a full row it stays after the last character.
fn term_caret(t: &TermState, v: &TermView) -> (usize, usize) {
    let at = t.prompt.chars().count() + t.input[..t.cursor.min(t.input.len())].chars().count();
    let (c, last) = (v.cols.max(1), v.input.len().max(1) - 1);
    if at / c > last { (last, at - last * c) } else { (at / c, at % c) }
}

/// Where the caret shows in a Terminal window `w` x `h`, or the written line `line`; None when it is scrolled away.
pub fn term_spot(f: &mut Fonts, t: &TermState, w: f32, h: f32, line: Option<u64>) -> Option<Rect> {
    let v = term_view(f, t, w, h);
    let (row, x, wide) = match line {
        Some(n) => { let k = v.rows.iter().position(|r| r.line == n)?; (k, 0.0, v.rows[k].text.chars().count() as f32 * v.adv) }
        None => { let (row, col) = term_caret(t, &v); (v.rows.len() + row, col as f32 * v.adv, v.adv) }
    };
    v.show.contains(&row).then(|| Rect::new(TERM_LEFT + x, v.first().0 + (row - v.show.start) as f32 * v.line(), wide, v.line()))
}

/// The place in the Terminal's text nearest to (`x`, `y`) in its window; `whole`: the character under it, not the gap
/// between two. On the command line and below it, the end of the text.
pub fn term_at(f: &mut Fonts, t: &TermState, w: f32, h: f32, x: f32, y: f32, whole: bool) -> TermPos {
    let v = term_view(f, t, w, h);
    let row = v.show.start + ((y - v.first().0) / v.line()).max(0.0) as usize;
    let Some(r) = v.rows.get(row).filter(|_| row < v.show.end) else { return t.end() };
    let col = ((x - TERM_LEFT) / v.adv + if whole { 0.0 } else { 0.5 }).max(0.0) as usize;
    (r.line, r.from + col.min(r.text.chars().count()))
}

/// How far the Terminal has to be scrolled up to show the line `n` in a window `w` x `h`, when it is at `t.scroll`.
pub fn term_reveal(f: &mut Fonts, t: &TermState, w: f32, h: f32, n: u64) -> usize {
    let (cols, _, shown) = term_grid(f, w, h);
    let rows = |c: usize| c.div_ceil(cols.max(1)).max(1);
    let from = n.saturating_sub(t.gone) as usize;
    let below = rows(t.prompt.chars().count() + t.input.chars().count()) + t.lines.iter().skip(from).map(|l| rows(l.chars().count() - marked(l))).sum::<usize>();
    // What shows with the command line shows so.
    if below <= shown { return 0; }
    let own = t.lines.get(from).map_or(0, |l| rows(l.chars().count() - marked(l)));
    t.scroll.clamp(below - shown, (below - own).max(below - shown))
}

/// Where a scroll bar stands in a window's body: its track, 6 px wide at the right edge.
fn bar_track(w: f32, y0: f32, y1: f32) -> Rect { Rect::new(w - 14.0, y0 + 4.0, 6.0, (y1 - y0 - 8.0).max(0.0)) }

/// The handle in `track` when `shown` of `total` can be seen from `at`; none when all of it shows.
pub fn bar_handle(track: Rect, total: f32, shown: f32, at: f32) -> Option<Rect> {
    if total <= shown || track.h <= 0.0 { return None; }
    let h = (track.h * shown / total).max(24.0).min(track.h);
    Some(Rect::new(track.x, track.y + (track.h - h) * (at / (total - shown)).clamp(0.0, 1.0), track.w, h))
}

pub(crate) fn draw_handle(cv: &mut Canvas, handle: Option<Rect>, c: Color) {
    if let Some(b) = handle { cv.fill_rrect(b.x, b.y, b.w, b.h, 3.0, c, 0.45); }
}

pub fn term_track(w: f32, h: f32) -> Rect { bar_track(w, TITLE_H, h - 8.0) }
pub fn notes_track(w: f32, h: f32) -> Rect { bar_track(w, TITLE_H + NOTES_HEAD, h - 8.0) }

/// The title is the prompt's first word: who works on which computer.
pub fn terminal(cv: &mut Canvas, f: &mut Fonts, t: &TermState, accent: Color) {
    let (w, h) = (cv.w as f32, cv.h as f32);
    let (ground, bar, line) = if cv.strong { (BLACK, BLACK, 1.0) } else { (TERM_BG, TERM_BAR, 0.06) };
    cv.fill_rrect(0.0, 0.0, w, h, WIN_R, ground, 1.0);
    cv.fill_rect(0, 0, w as i32, TITLE_H as i32, bar, 1.0);
    cv.fill_rect(0, TITLE_H as i32, w as i32, 1, WHITE, line);
    cv.window_edge(true);
    let title = t.prompt.split(' ').next().unwrap_or("");
    let tw = f.measure(Face::Semibold, T_BODY, title, 0.0);
    cv.raised(14.0, 9.0, tw + 44.0, 28.0, 14.0, 0.07);
    icons::app(cv, icons::AppIcon::Terminal, 28.0, 23.0, 18.0);
    cv.title_sign(28.0, 23.0, 18.0, bar);
    f.draw(cv, Face::Semibold, T_BODY, 42.0, 27.5, title, cv.title_ink(ON_GLASS, ON_GLASS_DIM), 1.0, 0.0);
    f.draw(cv, Face::Regular, T_SMALL, tw + 72.0, 27.0, "Aura Shell", ON_GLASS_DIM, 1.0, 0.0);
    controls(cv, w - 8.0, TITLE_H * 0.5, true);
    f.reading(|f| cv.upright(0.0, w, |cv, _| term_text(cv, f, t, accent)));
}

/// What stands in the Terminal: from the left in every language.
fn term_text(cv: &mut Canvas, f: &mut Fonts, t: &TermState, accent: Color) {
    let (w, h) = (cv.w as f32, cv.h as f32);
    let v = term_view(f, t, w, h);
    let (lh, s) = (v.line(), v.s);
    // The bar shows while something older is looked at; at the prompt it would only be in the way.
    if t.scroll > 0 {
        let (total, rows) = term_extent(f, t, w, h);
        draw_handle(cv, bar_handle(term_track(w, h), total as f32, rows as f32, total.saturating_sub(rows + t.scroll) as f32), WHITE);
    }
    let sel = t.span();
    let mut by = v.first().0 + v.first().1;
    let lx = TERM_LEFT;
    let plen = t.prompt.chars().count();
    let (row, col) = term_caret(t, &v);
    for idx in v.show {
        if idx >= v.rows.len() {
            let k = idx - v.rows.len();
            let part = &v.input[k];
            if k == 0 {
                let pp: String = part.chars().take(plen).collect();
                let rest: String = part.chars().skip(plen).collect();
                let a = f.draw(cv, Face::Mono, T_MONO, lx, by, &pp, accent, 1.0, 0.0);
                f.draw(cv, Face::Mono, T_MONO, lx + a, by, &rest, WHITE, 1.0, 0.0);
            } else {
                f.draw(cv, Face::Mono, T_MONO, lx, by, part, WHITE, 1.0, 0.0);
            }
            if k == row {
                let cx = lx + col as f32 * v.adv + 1.0;
                // (Only a frame while what is typed goes to another window.)
                let (x, y, w, h) = (cx as i32, (by - 12.0 * s) as i32, (8.0 * s) as i32, (15.0 * s) as i32);
                if cv.away.is_some() { cv.stroke_rrect(x as f32, y as f32, w as f32, h as f32, 0.0, 1.0, accent, 0.85); } else { cv.fill_rect(x, y, w, h, accent, 0.85); }
            }
            by += lh;
            continue;
        }
        let TermRow { mark, text: line, line: n, from } = &v.rows[idx];
        if let Some((a, b)) = sel {
            let len = line.chars().count();
            let col = |p: TermPos| if p.0 < *n { 0 } else if p.0 > *n { len } else { p.1.saturating_sub(*from).min(len) };
            // An empty line that is selected shows as one blank.
            let (c0, c1) = (col(a), if len == 0 && a.0 <= *n && b.0 > *n { 1 } else { col(b) });
            if c1 > c0 { cv.fill_rect((lx + c0 as f32 * v.adv) as i32, (by - 13.0 * s) as i32, ((c1 - c0) as f32 * v.adv + 0.5) as i32, lh as i32, accent, 0.42); }
        }
        match *mark {
            PROMPT => {
                if let Some(i) = line.find(" $ ") {
                    let a = f.draw(cv, Face::Mono, T_MONO, lx, by, &line[..i + 3], accent, 1.0, 0.0);
                    f.draw(cv, Face::Mono, T_MONO, lx + a, by, &line[i + 3..], WHITE, 1.0, 0.0);
                } else {
                    f.draw(cv, Face::Mono, T_MONO, lx, by, line, WHITE, 1.0, 0.0);
                }
            }
            style::ACCENT => { f.draw(cv, Face::Mono, T_MONO, lx, by, line, mix(accent, WHITE, 0.15), 1.0, 0.0); }
            style::DIM => { f.draw(cv, Face::Mono, T_MONO, lx, by, line, ON_GLASS_DIM, 1.0, 0.0); }
            style::ERR => { f.draw(cv, Face::Mono, T_MONO, lx, by, line, ROSE, 1.0, 0.0); }
            style::OK => { f.draw(cv, Face::Mono, T_MONO, lx, by, line, GREEN, 1.0, 0.0); }
            style::HEAD => { f.draw(cv, Face::Mono, T_MONO, lx, by, line, WHITE, 1.0, 0.0); }
            _ => {
                if let Some(rest) = line.strip_prefix("[ ok ]") {
                    let a = f.draw(cv, Face::Mono, T_MONO, lx, by, "[ ok ]", GREEN, 1.0, 0.0);
                    f.draw(cv, Face::Mono, T_MONO, lx + a, by, rest, ON_GLASS, 0.92, 0.0);
                } else if let Some(rest) = line.strip_prefix("[fail]") {
                    let a = f.draw(cv, Face::Mono, T_MONO, lx, by, "[fail]", ROSE, 1.0, 0.0);
                    f.draw(cv, Face::Mono, T_MONO, lx + a, by, rest, ON_GLASS, 0.92, 0.0);
                } else {
                    f.draw(cv, Face::Mono, T_MONO, lx, by, line, ON_GLASS, 0.92, 0.0);
                }
            }
        }
        by += lh;
    }
}

// ---------------------------------------------------------------- Files

pub struct FilesState {
    pub path: String,
    /// The folders on the way to it and itself, as the title bar shows them.
    pub trail: Vec<Crumb>,
    pub items: Vec<Item>,
    /// In which order they are and how they show; what kinds of file there are; and the time and the time zone they were read in.
    pub view: View,
    pub kinds: Vec<&'static str>,
    pub now: i64,
    pub zone: String,
    /// The headings of its columns, where they are in the window.
    pub heads: Vec<(By, Rect)>,
    /// The item the keyboard is on; it is chosen, and with it those in `more`. With Shift, all from `from` on are.
    pub sel: Option<usize>,
    pub more: Vec<usize>,
    pub from: Option<usize>,
    pub error: Option<String>,
    pub free: String,
    pub note: String,
    /// Entries inside each folder item (None: a file, or not readable).
    pub sub: Vec<Option<usize>>,
    /// Entries in each sidebar place, in `rail_rows()` order.
    pub rail_counts: Vec<Option<usize>>,
    /// Disks the user may open (root first), from the provider.
    pub devices: Vec<Vol>,
    /// How far the folder's content is scrolled down, in pixels.
    pub scroll: f32,
    /// Copying, moving or deleting that goes on.
    pub work: Option<FilesWork>,
    /// What was cut and waits to be put somewhere.
    pub cut: Vec<String>,
    /// The folder or place something is dragged over (where it is in the window).
    pub over: Option<Rect>,
    /// The box being drawn around items.
    pub band: Option<Band>,
    /// Something in it changed since it was read: when to read it again. And when it was read.
    pub stale: Option<u64>,
    pub read_at: u64,
    /// The small pictures it has, for everything as cards.
    pub small: Previews,
}

impl FilesState {
    /// At a folder of which nothing is known yet.
    pub fn at(path: String) -> FilesState {
        FilesState { path, trail: Vec::new(), items: Vec::new(), view: View::default(), kinds: Vec::new(), now: 0, zone: String::new(), heads: Vec::new(), sel: None, more: Vec::new(), from: None,
            error: None, free: String::new(), note: String::new(), sub: Vec::new(), rail_counts: Vec::new(), devices: Vec::new(), scroll: 0.0, work: None, cut: Vec::new(), over: None, band: None, stale: None, read_at: 0, small: Previews::default() }
    }
}

/// A folder in the title bar: what it is called and what is written for it, where it is, and from where to where that stands.
pub struct Crumb { pub name: String, pub text: String, pub path: String, pub x: (f32, f32) }

impl Crumb { pub fn rect(&self) -> Rect { Rect::new(self.x.0 - 4.0, TITLE_H * 0.5 - 13.0, self.x.1 - self.x.0 + 8.0, 26.0) } }

/// Who can read a file, in full and in short.
pub(crate) const ACCESS: [(&str, &str); 3] = [("System", "System"), ("Public", "Public"), ("Private · encrypted", "Private")];

/// A box drawn with the pointer: from where to where in the folder's content (not scrolled), and what was chosen before.
pub struct Band { pub from: (f32, f32), pub to: (f32, f32), pub was: Vec<usize>, pub moved: bool }

impl Band {
    /// Where it is in the window.
    pub fn rect(&self, scroll: f32) -> Rect {
        let (x, y) = (self.from.0.min(self.to.0), self.from.1.min(self.to.1));
        Rect::new(x, y - scroll, (self.from.0 - self.to.0).abs().max(1.0), (self.from.1 - self.to.1).abs().max(1.0))
    }
}

/// Work that goes on for Files: what is done with which file or folder, where to, and how far it is, in words and, if
/// that is known, as a part of the whole.
#[derive(Default)]
pub struct FilesWork {
    pub what: crate::provider::FileDo,
    /// What waits, the next one last: (which, where to); how many there were; and whether the provider is at one.
    pub todo: Vec<(String, String)>,
    pub all: usize,
    pub going: bool,
    /// What came of those before: gone from where they were, new in the folder that is open, and not done, with why.
    pub gone: Vec<String>,
    pub made: Vec<String>,
    pub failed: Vec<(String, String)>,
    /// What is done: (where it was, where it is now). And what this work is: something new, or something taken back.
    pub done: Vec<(String, String)>,
    pub turn: Turn,
    /// The end is said wherever the person is; it took a while.
    pub say: bool,
    pub long: bool,
    pub name: String,
    pub path: String,
    pub to: String,
    pub text: String,
    pub how: String,
    pub part: Option<f32>,
    /// When to ask again.
    pub look: u64,
    pub stopping: bool,
}
/// Whether work in Files is new, takes the last back (Undo), or does that again (Redo).
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub enum Turn { #[default] New, Undo, Redo }

/// The button that ends it, in the bottom bar.
pub fn files_stop(w: f32, h: f32) -> Rect { Rect::new(w - 76.0, h - FOOT + 6.0, 58.0, 23.0) }

/// What stands before a row of the sidebar, and large where there is nothing to show of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlaceIcon { Home, Folder, Documents, Downloads, Pictures, Projects, Trash, Public, Team, Temporary, Disk, Removable }

/// Sidebar rows: (label, path, icon). Paths starting with `~` are home-relative.
/// The DEVICES section is built from [`Provider::volumes`] at run time.
pub const RAIL_ITEMS: [(&str, &[(&str, &str, PlaceIcon)]); 2] = [
    ("PLACES", &[("Home", "~", PlaceIcon::Home), ("Documents", "~/Documents", PlaceIcon::Documents), ("Downloads", "~/Downloads", PlaceIcon::Downloads),
        ("Pictures", "~/Pictures", PlaceIcon::Pictures), ("Projects", "~/Projects", PlaceIcon::Projects), ("Trash", TRASH, PlaceIcon::Trash)]),
    ("SHARED", &[("Public", "/public", PlaceIcon::Public), ("Team", "/public/Team", PlaceIcon::Team), ("Temporary", "/tmp", PlaceIcon::Temporary)]),
];

pub const RAIL_TOP: f32 = 98.0;
/// How far apart the rows of the places are, and how near they come to each other to leave room for disks.
const RAIL_STEP: (f32, f32) = (28.0, 24.0);
/// Whether this is one of the folders for a person's own things that the sidebar has. One that is missing (an account from before they were
/// made with it, or somebody deleted it) is not a mistake: it is empty, and made when somebody goes there.
pub fn own_place(path: &str, home: &str) -> bool { RAIL_ITEMS[0].1.iter().any(|(_, p, _)| p.starts_with("~/") && *p != TRASH && expand(p, home) == path) }
/// Search pill in the sidebar (opens Find).
pub const RAIL_SEARCH: (f32, f32, f32, f32) = (12.0, 54.0, RAIL_W - 24.0, 30.0);

/// One sidebar row in window-local coordinates.
#[derive(Clone, Debug, PartialEq)]
pub struct RailRow { pub section: Option<&'static str>, pub name: String, pub path: String, pub icon: PlaceIcon, pub y: f32, pub h: f32 }

impl RailRow { pub fn rect(&self) -> Rect { Rect::new(10.0, self.y, RAIL_W - 20.0, self.h - 2.0) } }

/// Every rail row for a window `h` high. Devices share what room is left
/// below SHARED (all rows shrink to 24 px, then the rest are left out).
pub fn rail_rows(devices: &[Vol], h: f32) -> Vec<RailRow> {
    let mut out = Vec::new();
    let mut ry = RAIL_TOP;
    let places: usize = RAIL_ITEMS.iter().map(|(_, rows)| rows.len()).sum();
    let left = h - 8.0 - RAIL_TOP - 30.0 * RAIL_ITEMS.len() as f32 - 20.0 - RAIL_STEP.1 * devices.len() as f32;
    let step = (left / places as f32).clamp(RAIL_STEP.1, RAIL_STEP.0);
    for (title, items) in RAIL_ITEMS.iter() {
        let mut first = true;
        ry += 20.0;
        for (n, p, ic) in items.iter() {
            out.push(RailRow { section: if first { Some(tr(title)) } else { None }, name: String::from(tr(n)), path: String::from(*p), icon: *ic, y: ry, h: step });
            first = false;
            ry += step;
        }
        ry += 10.0;
    }
    ry += 20.0;
    let room = (h - 8.0 - ry).max(0.0);
    let n = devices.len().max(1) as f32;
    let pitch = (room / n).clamp(24.0, 32.0);
    for (i, d) in devices.iter().enumerate() {
        if ry + pitch > h - 4.0 { break; }
        out.push(RailRow { section: if i == 0 { Some(tr("DEVICES")) } else { None }, name: d.name.clone(), path: d.path.clone(), icon: device_icon(d), y: ry, h: pitch });
        ry += pitch;
    }
    out
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Slot { pub item: usize, pub x: f32, pub y: f32, pub w: f32, pub h: f32, pub card: bool }

impl Slot { pub fn contains(&self, x: f32, y: f32) -> bool { x >= self.x && y >= self.y && x < self.x + self.w && y < self.y + self.h } }

/// Geometry of the Files body, shared by rendering, clicks and the keyboard.
pub struct FilesGeo {
    pub slots: Vec<Slot>,
    pub cards: usize,
    pub cols: usize,
    pub folders_y: Option<f32>,
    pub files_y: Option<f32>,
    /// Where what scrolls begins, and before that the headings of a list that has them always in sight.
    pub top: f32,
    /// How high all of it is, how much of that the window shows, and how far it is scrolled.
    pub height: f32, pub view: f32, pub scroll: f32,
}

impl FilesGeo {
    /// The item at (x, y), if that is where the folder's content shows.
    pub fn at(&self, x: f32, y: f32) -> Option<usize> {
        self.slots.iter().find(|s| y > self.top && y < self.top + self.view && s.contains(x, y)).map(|s| s.item)
    }
    /// How far to scroll so that slot `i` shows whole; the first ones bring their heading along.
    pub fn reveal(&self, i: usize) -> f32 {
        let Some(s) = self.slots.get(i) else { return self.scroll };
        let head = if s.card { if i < self.cols && self.folders_y.is_some() { 46.0 } else { 0.0 } } else if i == self.cards && self.files_y.is_some() { 52.0 } else { 0.0 };
        let (top, bottom) = (s.y - self.top - 8.0 - head, s.y + s.h - self.top - self.view + 8.0);
        if top < 0.0 { (self.scroll + top).max(0.0) } else if bottom > 0.0 { self.scroll + bottom } else { self.scroll }
    }
    /// The line with the headings of the columns, if there is one: where its upper edge is.
    pub fn heads_y(&self) -> Option<f32> { self.files_y.map(|y| y + 30.0).or((self.top > TITLE_H).then_some(TITLE_H + 6.0)) }
    pub fn track(&self, w: f32) -> Rect { bar_track(w, self.top, self.top + self.view) }
}

/// The status line at the bottom of Files.
const FOOT: f32 = 34.0;

pub const CARD_H: f32 = 128.0;
/// Where files are cards, too.
pub const TALL_CARD_H: f32 = 144.0;
pub const CARD_GAP: f32 = 12.0;
pub const ROW_H: f32 = 32.0;

/// How high the headings are over a list.
const LIST_HEAD: f32 = 30.0;

/// Lays out every item; `scroll` is brought back to what there is to scroll.
pub fn files_layout(s: &FilesState, w: f32, h: f32, scroll: f32) -> FilesGeo {
    let (items, rows, all) = (&s.items, s.view.how == How::List && !s.items.is_empty(), s.view.how == How::Cards);
    let card_h = if all { TALL_CARD_H } else { CARD_H };
    let x0 = RAIL_W + 20.0;
    let cw = w - RAIL_W - 40.0;
    let folders: Vec<usize> = (0..items.len()).filter(|&i| all || items[i].folder && !rows).collect();
    let files: Vec<usize> = (0..items.len()).filter(|&i| !all && (!items[i].folder || rows)).collect();
    let top = TITLE_H + if rows { LIST_HEAD } else { 0.0 };
    let cols = (((cw + CARD_GAP) / (118.0 + CARD_GAP)) as usize).max(1);
    let card_w = (cw - (cols - 1) as f32 * CARD_GAP) / cols as f32;
    let mut g = FilesGeo { slots: Vec::new(), cards: folders.len(), cols, folders_y: None, files_y: None, top, height: 0.0, view: (h - FOOT - top).max(1.0), scroll: 0.0 };
    let mut y = if rows { top + 4.0 } else { TITLE_H + 16.0 };
    if !folders.is_empty() {
        if !all {
            g.folders_y = Some(y);
            y += 30.0;
        }
        for (k, &i) in folders.iter().enumerate() {
            let (c, r) = (k % cols, k / cols);
            g.slots.push(Slot { item: i, x: x0 + c as f32 * (card_w + CARD_GAP), y: y + r as f32 * (card_h + CARD_GAP), w: card_w, h: card_h, card: true });
        }
        y += folders.len().div_ceil(cols) as f32 * (card_h + CARD_GAP) + 4.0;
    }
    if !files.is_empty() {
        if !rows {
            g.files_y = Some(y);
            y += 30.0 + 22.0;
        }
        for (k, &i) in files.iter().enumerate() {
            g.slots.push(Slot { item: i, x: x0, y: y + k as f32 * ROW_H, w: cw, h: ROW_H, card: false });
        }
        y += files.len() as f32 * ROW_H + 8.0;
    }
    g.height = y - top;
    g.scroll = scroll.clamp(0.0, (g.height - g.view).max(0.0));
    for s in &mut g.slots { s.y -= g.scroll; }
    for y in [&mut g.folders_y, &mut g.files_y].into_iter().flatten() { *y -= g.scroll; }
    g
}

pub fn expand(p: &str, home: &str) -> String {
    if p == "~" { return home.to_string(); }
    match p.strip_prefix("~/") { Some(r) => format!("{}/{}", home, r), None => p.to_string() }
}

fn cap(s: &str) -> String {
    let mut c = s.chars();
    match c.next() { Some(f) => f.to_uppercase().chain(c).collect(), None => String::new() }
}

/// The disk under /media holding `path`: (label, mount point).
fn device_of<'a>(path: &str, devs: &'a [Vol]) -> Option<&'a Vol> {
    devs.iter().filter(|d| d.path != "/").find(|d| path == d.path || path.starts_with(&format!("{}/", d.path)))
}

impl FilesState {
    /// The chosen item, if it is a file (a folder does not print).
    pub fn printable(&self) -> Option<&Item> { self.sel.filter(|_| self.more.is_empty()).and_then(|i| self.items.get(i)).filter(|i| !i.folder) }
    /// Chooses one item, or none.
    pub fn choose(&mut self, i: Option<usize>) { (self.sel, self.from) = (i, i); self.more.clear(); }
    pub fn is_chosen(&self, i: usize) -> bool { self.sel == Some(i) || self.more.contains(&i) }
    /// What is chosen, in the order of the folder.
    pub fn chosen(&self) -> Vec<usize> {
        let mut v = self.more.clone();
        v.extend(self.sel);
        v.sort_unstable();
        v.dedup();
        v.retain(|i| *i < self.items.len());
        v
    }
    /// Chooses `i` as well, or not any more.
    pub fn toggle(&mut self, i: usize) {
        if !self.is_chosen(i) { self.more.extend(self.sel); (self.sel, self.from) = (Some(i), Some(i)); return; }
        self.more.retain(|k| *k != i);
        if self.sel == Some(i) { self.sel = self.more.pop(); }
        self.from = self.sel;
    }
    /// Chooses all from where the choosing began to `i`, as they stand in the window.
    pub fn extend(&mut self, i: usize, slots: &[Slot]) {
        let from = self.from.or(self.sel).unwrap_or(i);
        let at = |k: usize| slots.iter().position(|s| s.item == k);
        let (Some(a), Some(b)) = (at(from), at(i)) else { return self.choose(Some(i)) };
        self.more = slots[a.min(b)..=a.max(b)].iter().map(|s| s.item).filter(|k| *k != i).collect();
        (self.sel, self.from) = (Some(i), Some(from));
    }
    pub fn choose_all(&mut self) {
        let Some(last) = self.items.len().checked_sub(1) else { return };
        let on = self.sel.unwrap_or(last);
        self.more = (0..=last).filter(|k| *k != on).collect();
        (self.sel, self.from) = (Some(on), Some(on));
    }
    /// How many are chosen, if there are several.
    pub fn several(&self) -> Option<String> {
        let n = self.chosen().len();
        (n > 1).then(|| crate::theme::tr("{} of {} items chosen").replacen("{}", &format!("{n}"), 1).replacen("{}", &format!("{}", self.items.len()), 1))
    }
}

pub fn files_title(path: &str, home: &str, devs: &[Vol]) -> String {
    if path == home { return String::from(tr("Home")); }
    if path == expand(TRASH, home) { return String::from(tr("Trash")); }
    if path == "/" { return devs.first().map(|d| d.name.clone()).unwrap_or_else(|| String::from(tr("Aurora Disk"))); }
    if let Some(d) = device_of(path, devs) { if d.path == path { return d.name.clone(); } }
    cap(path.rsplit('/').next().unwrap_or(path))
}

/// Breadcrumb segments: (label, path). Home-relative paths start at Home.
pub fn crumbs(path: &str, home: &str, devs: &[Vol]) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let bin = expand(TRASH, home);
    let (mut cur, rest) = if path == bin || path.starts_with(&format!("{}/", bin)) {
        // The trash can is a place of its own.
        out.push((String::from(tr("Trash")), bin.clone()));
        let rest = &path[bin.len()..];
        (bin, rest)
    } else if path == home || path.starts_with(&format!("{}/", home)) {
        out.push((String::from(tr("Home")), home.to_string()));
        (home.to_string(), &path[home.len()..])
    } else if let Some(d) = device_of(path, devs) {
        // A disk under /media starts its own trail, named by its label.
        out.push((d.name.clone(), d.path.clone()));
        (d.path.clone(), &path[d.path.len()..])
    } else {
        out.push((devs.first().map(|d| d.name.clone()).unwrap_or_else(|| String::from(tr("Aurora Disk"))), String::from("/")));
        (String::new(), path)
    };
    for seg in rest.split('/').filter(|s| !s.is_empty()) {
        cur = format!("{}/{}", cur, seg);
        out.push((cap(seg), cur.clone()));
    }
    out
}

pub const CRUMB_X: f32 = RAIL_W + 92.0;
pub const CRUMB_GAP: f32 = 26.0;

/// The button to the folder this one is in.
pub fn up_button() -> Rect { Rect::new(RAIL_W + 16.0, TITLE_H * 0.5 - 14.0, 30.0, 28.0) }

/// The breadcrumbs as the title bar shows them, up to `end`. The folder that is open always shows; when there is no room for
/// all before it, three dots stand for the first ones and lead to the last of them.
pub fn trail(f: &mut Fonts, path: &str, home: &str, devs: &[Vol], end: f32) -> Vec<Crumb> {
    let cs = crumbs(path, home, devs);
    let n = cs.len();
    let mut wide = |t: &str, last: bool| if last { f.measure(Face::Semibold, T_TITLE, t, 0.0) } else { f.measure(Face::Regular, T_BODY + 0.5, t, 0.0) };
    let each: Vec<f32> = cs.iter().enumerate().map(|(i, c)| wide(&c.0, i + 1 == n)).collect();
    let (dots, room) = (wide(DOTS, false), end - CRUMB_X);
    let mut from = n - 1;
    let mut all = each[from];
    while from > 0 {
        let more = each[from - 1] + CRUMB_GAP;
        if all + more + if from > 1 { dots + CRUMB_GAP } else { 0.0 } > room { break; }
        (from, all) = (from - 1, all + more);
    }
    let mut out: Vec<Crumb> = Vec::new();
    let mut x = CRUMB_X;
    for (i, (name, path)) in cs.into_iter().enumerate().skip(from.saturating_sub(1)) {
        let (text, w) = if i < from { (String::from(DOTS), dots) } else if i + 1 == n && x + each[i] > end { let t = f.fit(Face::Semibold, T_TITLE, &name, (end - x).max(40.0), DOTS); (t, end - x) } else { (name.clone(), each[i]) };
        out.push(Crumb { name, text, path, x: (x, x + w) });
        x += w + CRUMB_GAP;
    }
    out
}
const DOTS: &str = "\u{2026}";
/// How far to the right they can go, before the buttons.
pub fn trail_end(w: f32, printable: bool) -> f32 { w - 120.0 - crate::filelist::view_room(w) - if printable { 68.0 } else { 0.0 } }

pub(crate) fn size_text(n: u64) -> String {
    if n < 1024 { format!("{} B", n) } else if n < 1024 * 1024 { format!("{}.{} KB", n / 1024, (n % 1024) * 10 / 1024) }
    else { format!("{}.{} MB", n >> 20, ((n >> 10) & 1023) * 10 / 1024) }
}

/// The sign of a place around a point, `s` points across.
pub fn place_icon(cv: &mut Canvas, icon: PlaceIcon, x: f32, y: f32, s: f32, c: Color) {
    match icon {
        PlaceIcon::Home => icons::home(cv, x, y, s * 0.94, c, 1.0),
        PlaceIcon::Folder => icons::folder(cv, x - s * 0.5, y - s * 0.57, s, mix(c, WHITE, 0.15), c),
        PlaceIcon::Documents => icons::documents(cv, x, y, s, c, 1.0),
        PlaceIcon::Downloads => icons::downloads(cv, x, y, s, c, 1.0),
        PlaceIcon::Pictures => icons::pictures(cv, x, y, s, c, 1.0),
        PlaceIcon::Projects => icons::projects(cv, x, y, s, c, 1.0),
        PlaceIcon::Trash => icons::bin(cv, x, y, s, c, 1.0),
        PlaceIcon::Public => icons::people(cv, x, y, s, c),
        PlaceIcon::Team => icons::team(cv, x, y, s, c, 1.0),
        PlaceIcon::Temporary => icons::temporary(cv, x, y, s, c, 1.0),
        PlaceIcon::Disk => icons::disk(cv, x, y, s, c, 1.0),
        PlaceIcon::Removable => icons::stick(cv, x, y, s, c, 1.0),
    }
}

/// What stands for the folder at `path`: the sign it has in the sidebar, or that of any folder.
fn place_of(path: &str, home: &str, devs: &[Vol]) -> PlaceIcon {
    RAIL_ITEMS.iter().flat_map(|(_, rows)| rows.iter()).find(|(_, p, _)| expand(p, home) == path).map(|r| r.2)
        .or_else(|| devs.iter().find(|d| d.path == path).map(device_icon)).unwrap_or(PlaceIcon::Folder)
}

fn device_icon(d: &Vol) -> PlaceIcon { if d.path == "/" { PlaceIcon::Disk } else { PlaceIcon::Removable } }

fn chevron(cv: &mut Canvas, x: f32, y: f32, c: Color, right: bool) {
    let d = if right { 1.0 } else { -1.0 };
    cv.line(x - 2.5 * d, y - 4.0, x + 1.5 * d, y, 1.5, c, 1.0);
    cv.line(x + 1.5 * d, y, x - 2.5 * d, y + 4.0, 1.5, c, 1.0);
}

/// How the folder shows: the button of the one in use is in the accent colour.
fn draw_view_buttons(cv: &mut Canvas, all: [Rect; 3], how: How, acc: Color, pal: &Pal) {
    let [a, b, e] = all;
    let wide = e.x + e.w - a.x;
    if cv.strong { cv.raised(a.x, a.y, wide, a.h, 9.0, 0.07); } else { cv.fill_rrect(a.x, a.y, wide, a.h, 9.0, pal.ink, 0.07); }
    let on = all[How::ALL.iter().position(|h| *h == how).unwrap_or(0)];
    let ink = cv.accented(on.x + 2.0, on.y + 2.0, on.w - 4.0, on.h - 4.0, 7.0, acc, 0.30);
    let c = |h: How| if h == how { ink } else { pal.ink2 };
    let (mx, my) = (a.x + a.w * 0.5, a.y + a.h * 0.5);
    for (dx, dy) in [(-5.5, -5.5), (0.8, -5.5), (-5.5, 0.8), (0.8, 0.8)] { cv.fill_rrect(mx + dx, my + dy, 4.7, 4.7, 1.4, c(How::Folders), 1.0); }
    let mx = b.x + b.w * 0.5;
    for k in [-1.0, 0.0, 1.0] {
        cv.fill_rrect(mx - 6.0, my + k * 4.4 - 0.8, 2.2, 1.6, 0.8, c(How::List), 1.0);
        cv.fill_rrect(mx - 2.2, my + k * 4.4 - 0.8, 8.2, 1.6, 0.8, c(How::List), 1.0);
    }
    // A picture: the sun over hills.
    let (mx, c) = (e.x + e.w * 0.5, c(How::Cards));
    cv.stroke_rrect(mx - 7.0, my - 5.5, 14.0, 11.0, 2.4, 1.4, c, 1.0);
    cv.fill_circle(mx - 2.8, my - 1.9, 1.3, c, 1.0);
    cv.lines(&[[mx - 5.0, my + 3.2, mx - 1.6, my + 0.6], [mx - 1.6, my + 0.6, mx - 0.2, my + 1.8], [mx - 0.2, my + 1.8, mx + 2.4, my - 1.0], [mx + 2.4, my - 1.0, mx + 5.0, my + 1.6]], 1.3, c, 1.0);
}

/// The headings of the columns, and at the one the folder is sorted by which way.
fn draw_heads(cv: &mut Canvas, f: &mut Fonts, s: &FilesState, cols: &filelist::Columns, g: &FilesGeo, pal: &Pal) {
    let Some(y) = g.heads_y() else { return };
    let (x0, base) = (RAIL_W + 20.0, y + 14.0);
    let mark = |cv: &mut Canvas, x: f32| {
        let d = if s.view.down { -1.0 } else { 1.0 };
        cv.lines(&[[x - 3.0, base - 3.5 + 1.8 * d, x, base - 3.5 - 1.8 * d], [x, base - 3.5 - 1.8 * d, x + 3.0, base - 3.5 + 1.8 * d]], 1.4, pal.ink, 1.0);
    };
    for by in By::ALL {
        let (on, t) = (s.view.by == by, tr(by.title()));
        let c = if on { pal.ink } else { pal.ink3 };
        let x = match by {
            By::Name => filelist::NAME_X,
            By::Changed => match cols.changed { Some(x) => x, None => continue },
            By::Kind => match cols.kind { Some(x) => x, None => continue },
            By::Size => {
                let w = f.draw_right(cv, Face::Semibold, T_LABEL, x0 + cols.end, base, t, c, 1.0);
                if on { mark(cv, x0 + cols.end - w - 8.0); }
                continue;
            }
        };
        let w = f.draw(cv, Face::Semibold, T_LABEL, x0 + x, base, t, c, 1.0, 0.8);
        if on { mark(cv, x0 + x + w + 7.0); }
    }
    f.draw(cv, Face::Semibold, T_LABEL, x0 + cols.access, base, tr("ACCESS"), pal.ink3, 1.0, 0.8);
    let w = cols.end + filelist::END;
    cv.fill_rect(x0 as i32, (base + 7.0) as i32, w as i32, 1, pal.hairline, 1.0);
}

pub fn files(cv: &mut Canvas, f: &mut Fonts, s: &FilesState, user: &str, admin: bool, home: &str, acc: Color, pal: &Pal) {
    let (w, h) = (cv.w as f32, cv.h as f32);
    cv.fill_rrect(0.0, 0.0, w, h, WIN_R, pal.rail, 1.0);
    let cx0 = RAIL_W;
    cv.fill_rrect(cx0, 0.0, w - RAIL_W, h, WIN_R, pal.surface, 1.0);
    cv.fill_rect(cx0 as i32, 0, 20, h as i32, pal.surface, 1.0);
    cv.fill_rect(cx0 as i32, 0, 1, h as i32, pal.hairline, 1.0);
    cv.window_edge(pal.dark);

    let chosen = cv.chosen(acc, pal);
    // Signed-in user chip.
    icons::avatar(cv, f, 30.0, 25.0, 13.0, user, admin);
    let k = f.apart();
    f.draw(cv, Face::Semibold, T_BODY, 52.0, 22.0 - k, user, pal.ink, 1.0, 0.0);
    f.draw(cv, Face::Regular, T_SMALL, 52.0, 37.0 + k * 0.4, if admin { tr("Administrator") } else { tr("Standard user") }, pal.ink3, 1.0, 0.0);

    // Search pill with its shortcut keycap.
    let (sx, sy, sw, sh) = RAIL_SEARCH;
    cv.card(sx, sy, sw, sh, 10.0, pal);
    cv.stroke_rrect(sx, sy, sw, sh, 10.0, 1.0, pal.hairline, 1.0);
    icons::magnifier(cv, sx + 16.0, sy + sh * 0.5, 12.0, pal.ink3, 1.0);
    f.draw(cv, Face::Regular, T_BODY, sx + 30.0, sy + 19.5, tr("Search"), pal.ink3, 1.0, 0.0);
    let kw = f.measure(Face::Semibold, 10.0, tr("Ctrl Space"), 0.0) + 10.0;
    // (With large letters there is no room for it.)
    if 36.0 + f.measure(Face::Regular, T_BODY, tr("Search"), 0.0) + kw + 6.0 <= sw {
        cv.fill_rrect(sx + sw - kw - 6.0, sy + 7.0, kw, 16.0, 5.0, pal.surface2, 1.0);
        cv.stroke_rrect(sx + sw - kw - 6.0, sy + 7.0, kw, 16.0, 5.0, 1.0, pal.hairline, 1.0);
        f.draw(cv, Face::Semibold, 10.0, sx + sw - kw - 1.0, sy + 18.5, tr("Ctrl Space"), pal.ink3, 1.0, 0.0);
    }

    for (k, row) in rail_rows(&s.devices, h).iter().enumerate() {
        let ry = row.y;
        if let Some(t) = row.section { f.draw(cv, Face::Semibold, T_LABEL, 20.0, ry - 10.0, t, pal.ink3, 1.0, 0.8); }
        let rh = row.h - 2.0;
        let mid = ry + rh * 0.5;
        let sel = expand(&row.path, home) == s.path;
        if sel { cv.fill_rrect(10.0, ry, RAIL_W - 20.0, rh, 10.0, chosen, if pal.dark { 0.20 } else { 0.18 }); }
        let ic = if sel { if pal.dark { mix(chosen, WHITE, 0.2) } else { mix(chosen, INK, 0.45) } } else { pal.ink2 };
        place_icon(cv, row.icon, 30.0, mid, 15.0, ic);
        let maxw = RAIL_W - 46.0 - 40.0;
        let name = f.fit(Face::Regular, T_BODY, &row.name, maxw, "...");
        f.draw(cv, if sel { Face::Semibold } else { Face::Regular }, T_BODY, 46.0, mid + 4.5, &name, if sel { pal.ink } else { pal.ink2 }, 1.0, 0.0);
        match s.rail_counts.get(k).copied().flatten() {
            Some(n) => { f.draw_right(cv, Face::Regular, T_SMALL, RAIL_W - 22.0, mid + 4.0, &format!("{}", n), if sel { pal.ink2 } else { pal.ink3 }, 1.0); }
            None => icons::lock(cv, RAIL_W - 32.0, mid - 6.0, 10.0, pal.ink3, 0.8),
        }
    }

    // Header: back/forward and the breadcrumb.
    let hy = TITLE_H * 0.5;
    let can_up = s.path != "/";
    cv.fill_rrect(cx0 + 16.0, hy - 14.0, 60.0, 28.0, 14.0, pal.ink, 0.06);
    chevron(cv, cx0 + 33.0, hy, if can_up { pal.ink2 } else { pal.ink3 }, false);
    chevron(cv, cx0 + 59.0, hy, pal.ink3, true);
    let trail = trail(f, &s.path, home, &s.devices, trail_end(w, s.printable().is_some()));
    for (i, c) in trail.iter().enumerate() {
        if i + 1 == trail.len() { f.draw(cv, Face::Semibold, T_TITLE, c.x.0, hy + 5.5, &c.text, cv.title_ink(pal.ink, pal.ink3), 1.0, 0.0); }
        else {
            f.draw(cv, Face::Regular, T_BODY + 0.5, c.x.0, hy + 5.0, &c.text, pal.ink3, 1.0, 0.0);
            chevron(cv, c.x.1 + CRUMB_GAP * 0.5, hy + 0.5, pal.ink3, true);
        }
    }
    if s.printable().is_some() { crate::printsheet::draw_title_button(cv, f, w - filelist::view_room(w), pal); }
    if let Some(both) = filelist::view_buttons(w) { draw_view_buttons(cv, both, s.view.how, chosen, pal); }
    controls(cv, w - 8.0, hy, pal.dark);
    cv.fill_rect(cx0 as i32, TITLE_H as i32, (w - RAIL_W) as i32, 1, pal.hairline, 1.0);

    let empty = Rect::new(cx0, TITLE_H, w - cx0, h - TITLE_H - 34.0);
    if let Some(e) = &s.error {
        crate::chrome::nothing(cv, f, empty, (tr("You can't open this folder"), &told(e)), pal, |cv, x, y, s, c| icons::lock(cv, x - s * 0.4, y - s * 0.4, s * 0.8, c, 1.0));
    } else if s.items.is_empty() {
        let (place, why) = (place_of(&s.path, home, &s.devices), if s.path == expand(TRASH, home) { crate::theme::tr("The Trash is empty") } else { tr("This folder is empty") });
        crate::chrome::nothing(cv, f, empty, ("", why), pal, |cv, x, y, s, c| place_icon(cv, place, x, y, s, c));
    }

    let g = files_layout(s, w, h, s.scroll);
    let cols = filelist::columns(f, s, w - RAIL_W - 40.0);
    if g.top > TITLE_H { draw_heads(cv, f, s, &cols, &g, pal); }
    // What is scrolled stays between the header and the status line.
    let clip = cv.clip();
    let (y0, y1) = (g.top as usize + 1, (g.top + g.view) as usize);
    cv.set_clip(Some((clip.0, y0.clamp(clip.1, clip.3), clip.2, y1.clamp(clip.1, clip.3))));
    let x0 = RAIL_W + 20.0;
    let cw = w - RAIL_W - 40.0;
    if let Some(y) = g.folders_y {
        f.draw(cv, Face::Semibold, T_SECTION, x0, y + 16.0, tr("Folders"), pal.ink, 1.0, 0.0);
        let nf = s.items.iter().filter(|i| i.folder).count();
        f.draw_right(cv, Face::Regular, T_SMALL, x0 + cw, y + 15.0, &tf(if nf == 1 { "{} folder" } else { "{} folders" }, &[&nf]), pal.ink3, 1.0);
    }
    if let Some(y) = g.files_y {
        f.draw(cv, Face::Semibold, T_SECTION, x0, y + 16.0, crate::theme::tr("Files"), pal.ink, 1.0, 0.0);
        draw_heads(cv, f, s, &cols, &g, pal);
    }
    let in_public = s.path.starts_with("/public") || s.path == "/tmp"
        || device_of(&s.path, &s.devices).map(|d| d.shared).unwrap_or(false);
    for sl in g.slots.iter().filter(|s| s.y + s.h > g.top && s.y < g.top + g.view) {
        let it = &s.items[sl.item];
        let sel = s.is_chosen(sl.item);
        if sl.card {
            if !pal.dark { cv.shadow(sl.x, sl.y + 2.0, sl.w, sl.h, 14.0, 6.0, BLACK, 0.06); }
            cv.card(sl.x, sl.y, sl.w, sl.h, 14.0, pal);
            if sel {
                cv.fill_rrect(sl.x, sl.y, sl.w, sl.h, 14.0, chosen, 0.12);
                cv.stroke_rrect(sl.x, sl.y, sl.w, sl.h, 14.0, 1.6, chosen, 0.9);
            } else {
                cv.stroke_rrect(sl.x, sl.y, sl.w, sl.h, 14.0, 1.0, pal.hairline, 1.0);
            }
            let inside = s.sub.get(sl.item).copied().flatten();
            if it.folder { icons::folder_rich(cv, sl.x + 14.0, sl.y + 14.0 + (sl.h - CARD_H) * 0.5, 66.0, 52.0, &it.name, acc, inside.unwrap_or(0)); }
            else {
                // On a ground of its own: a small picture, or the sign of its kind.
                let r = Rect::new(sl.x + 6.0, sl.y + 6.0, sl.w - 12.0, sl.h - 58.0);
                cv.fill_rrect(r.x, r.y, r.w, r.h, 9.0, pal.surface2, if sel { 0.6 } else { 1.0 });
                let (cx, cy) = (r.x + r.w * 0.5, r.y + r.h * 0.5);
                match (s.small.of(&s.path, it, cv.scale()), icons::AppIcon::launcher(&it.name).filter(|_| s.path.ends_with("/Applications"))) {
                    (Some(pic), _) => cv.centred(pic, (r.x, r.y, r.w, r.h)),
                    (_, Some(icon)) => icons::app(cv, icon, cx, cy, 54.0),
                    _ => icons::file(cv, icons::FileIcon::for_name(&it.name, s.path == "/bin").0, cx, cy, 56.0),
                }
            }
            // Badge: Public pill, or a lock for folders you cannot open.
            let readable = !it.folder || inside.is_some();
            if it.public && !in_public {
                let bw = f.measure(Face::Semibold, 10.0, tr("Public"), 0.0) + 14.0;
                let ink = cv.tinted(sl.x + sl.w - bw - 10.0, sl.y + 12.0, bw, 18.0, 9.0, AMBER, 0.18, pal);
                f.draw(cv, Face::Semibold, 10.0, sl.x + sl.w - bw - 3.0, sl.y + 24.5, tr("Public"), ink, 1.0, 0.0);
            } else if !readable {
                cv.fill_circle(sl.x + sl.w - 20.0, sl.y + 21.0, 10.0, pal.surface2, 1.0);
                icons::lock(cv, sl.x + sl.w - 25.0, sl.y + 15.5, 10.0, pal.ink3, 1.0);
            }
            let label = f.fit(Face::Semibold, T_BODY, &it.name, sl.w - 24.0, DOTS);
            f.draw(cv, Face::Semibold, T_BODY, sl.x + 14.0, sl.y + sl.h - 36.0 - f.apart(), &label, pal.ink, 1.0, 0.0);
            // (Of a file what the folder is sorted by.)
            let sub = match (inside, s.view.by) {
                _ if !it.folder => match s.view.by { By::Changed => s.when(it.changed), By::Kind => String::from(tr(filelist::kind(&it.name, false, s.path == "/bin"))), _ => size_text(it.size) },
                (Some(0), _) => told("Empty"), (Some(n), _) => crate::theme::items(n as u64), _ => String::from(tr("Private")),
            };
            let sub = f.fit(Face::Regular, T_SMALL, &sub, sl.w - 24.0, DOTS);
            f.draw(cv, Face::Regular, T_SMALL, sl.x + 14.0, sl.y + sl.h - 18.0 + f.apart() * 0.4, &sub, pal.ink3, 1.0, 0.0);
        } else {
            let cy = sl.y + sl.h * 0.5;
            if sel { cv.fill_rrect(sl.x, sl.y + 1.0, sl.w, sl.h - 2.0, 9.0, chosen, if pal.dark { 0.22 } else { 0.14 }); }
            else { cv.fill_rect(sl.x as i32, (sl.y + sl.h) as i32 - 1, sl.w as i32, 1, pal.hairline, 0.7); }
            let inside = s.sub.get(sl.item).copied().flatten();
            let what = filelist::kind(&it.name, it.folder, s.path == "/bin");
            if it.folder { let (top, deep) = icons::folder_hue(&it.name, acc); icons::folder(cv, sl.x + 11.5, cy - 10.5, 19.0, top, deep); }
            else if let Some(icon) = icons::AppIcon::launcher(&it.name).filter(|_| s.path.ends_with("/Applications")) {
                icons::app(cv, icon, sl.x + 21.0, cy, 19.0);
            } else {
                icons::file(cv, icons::FileIcon::for_name(&it.name, s.path == "/bin").0, sl.x + 21.0, cy, 20.0);
            }
            let face = if sel { Face::Semibold } else { Face::Regular };
            let label = f.fit(face, T_BODY, &it.name, cols.name, DOTS);
            f.draw(cv, face, T_BODY, sl.x + filelist::NAME_X, cy + 4.5, &label, pal.ink, 1.0, 0.0);
            let quiet = if sel { pal.ink2 } else { pal.ink3 };
            if let Some(x) = cols.changed { f.draw(cv, Face::Regular, T_SMALL, x0 + x, cy + 4.0, &s.when(it.changed), quiet, 1.0, 0.0); }
            if let Some(x) = cols.kind { f.draw(cv, Face::Regular, T_SMALL, x0 + x, cy + 4.0, tr(what), quiet, 1.0, 0.0); }
            let (words, cc) = if it.system { (ACCESS[0], pal.ink3) } else if it.public { (ACCESS[1], AMBER) } else { (ACCESS[2], acc) };
            let chip = tr(if cols.full { words.0 } else { words.1 });
            let bw = f.measure(Face::Semibold, 10.0, chip, 0.0) + 14.0;
            let bx = x0 + cols.access;
            let ink = cv.tinted(bx, cy - 9.0, bw, 18.0, 9.0, cc, if pal.dark { 0.22 } else { 0.15 }, pal);
            f.draw(cv, Face::Semibold, 10.0, bx + 7.0, cy + 3.5, chip, ink, 1.0, 0.0);
            let size = match (it.folder, inside) { (false, _) => size_text(it.size), (_, Some(0)) => told("Empty"), (_, Some(n)) => crate::theme::items(n as u64), _ => String::new() };
            f.draw_right(cv, Face::Regular, T_SMALL, x0 + cols.end, cy + 4.0, &size, pal.ink2, 1.0);
            // (A folder that cannot be opened.)
            if it.folder && inside.is_none() { icons::lock(cv, x0 + cols.end - 10.0, cy - 5.5, 10.0, pal.ink3, 1.0); }
        }
        // Cut: it is on its way.
        if s.cut.iter().filter_map(|c| c.rsplit_once('/')).any(|(d, n)| n == it.name && d == s.path.trim_end_matches('/')) { cv.fill_rrect(sl.x, sl.y, sl.w, sl.h - if sl.card { 0.0 } else { 1.0 }, 14.0, pal.surface, 0.55); }
    }
    if let Some(r) = s.band.as_ref().filter(|b| b.moved).map(|b| b.rect(g.scroll)) {
        cv.fill_rrect(r.x, r.y, r.w, r.h, 3.0, acc, 0.14);
        cv.stroke_rrect(r.x, r.y, r.w, r.h, 3.0, 1.0, acc, 0.8);
    }
    draw_handle(cv, bar_handle(g.track(w), g.height, g.view, g.scroll), pal.ink3);
    if let Some(r) = s.over.filter(|r| r.x >= RAIL_W) { cv.stroke_rrect(r.x - 2.0, r.y - 2.0, r.w + 4.0, r.h + 4.0, 13.0, 2.0, acc, 1.0); }
    cv.set_clip(Some(clip));
    if let Some(r) = s.over.filter(|r| r.x < RAIL_W) { cv.stroke_rrect(r.x, r.y, r.w, r.h, 9.0, 2.0, acc, 1.0); }

    let fy = h - FOOT;
    cv.fill_rect(cx0 as i32, fy as i32, (w - RAIL_W) as i32, 1, pal.hairline, 1.0);
    if let Some(k) = &s.work {
        let b = files_stop(w, h);
        let mut end = b.x - 16.0;
        if let Some(part) = k.part {
            let r = Rect::new(end - 120.0, fy + 14.5, 120.0, 6.0);
            cv.fill_rrect(r.x, r.y, r.w, r.h, 3.0, pal.ink, if cv.strong { 0.4 } else { 0.12 });
            cv.fill_rrect(r.x, r.y, (r.w * part).max(6.0), r.h, 3.0, acc, 1.0);
            end = r.x - 14.0;
        }
        if !k.how.is_empty() { end -= f.draw_right(cv, Face::Regular, T_SMALL, end, fy + 21.5, &k.how, pal.ink3, 1.0) + 14.0; }
        let t = f.fit(Face::Regular, T_SMALL, &k.text, end - cx0 - 22.0, "\u{2026}");
        f.draw(cv, Face::Regular, T_SMALL, cx0 + 22.0, fy + 21.5, &t, pal.ink2, 1.0, 0.0);
        if cv.strong { cv.raised(b.x, b.y, b.w, b.h, 8.0, 0.0); } else { cv.fill_rrect(b.x, b.y, b.w, b.h, 8.0, pal.ink, if k.stopping { 0.03 } else { 0.08 }); }
        f.draw_in(cv, Face::Semibold, T_SMALL, (b.x, b.w), b.y + 15.5, crate::theme::tr("Stop"), if k.stopping { pal.ink3 } else { pal.ink }, 1.0);
        return;
    }
    let status = match s.several() {
        Some(n) => {
            let bytes: u64 = s.chosen().iter().map(|&i| &s.items[i]).filter(|i| !i.folder).map(|i| i.size as u64).sum();
            if bytes > 0 { format!("{}  ·  {}", n, size_text(bytes)) } else { n }
        }
        None => format!("{}  ·  {}", crate::theme::items(s.items.len() as u64), told(&s.free)),
    };
    let nw = f.draw_right(cv, Face::Regular, T_SMALL, w - 20.0, fy + 21.5, &told(&s.note), pal.ink3, 1.0);
    let status = f.fit(Face::Regular, T_SMALL, &status, w - 60.0 - nw - cx0 - 22.0, "\u{2026}");
    f.draw(cv, Face::Regular, T_SMALL, cx0 + 22.0, fy + 21.5, &status, pal.ink3, 1.0, 0.0);
    icons::lock(cv, w - 38.0 - nw, fy + 11.0, 12.0, pal.ink3, 1.0);
}

// ---------------------------------------------------------------- Notes

/// `line`: the one the screen reader is at (it goes through all of them; without it only `scroll` moves).
#[derive(Default)]
pub struct NotesState { pub path: String, pub text: String, pub note: String, pub scroll: usize, pub line: usize,
    /// It cannot be read, and `text` says why.
    pub unread: bool }
impl NotesState {
    /// The document that can be printed or copied.
    pub fn document(&self) -> Option<&str> { (!self.path.is_empty() && !self.unread).then_some(&self.path) }
    /// Where Edit is in a title bar `w` wide: beside Print, or in its place.
    pub fn edit_button(&self, w: f32) -> Rect { if self.unread { crate::printsheet::title_button(w) } else { crate::printsheet::edit_button(w) } }
}

/// Another program's window: a title bar, then its surface's pixels (`w` x `h`, row by row).
/// `px`: the program's picture of `w` x `h` points, drawn with the scale `of`.
pub fn client(cv: &mut Canvas, f: &mut Fonts, sign: &icons::Sign, title: &str, px: &[u32], (w, h): (usize, usize), of: crate::scale::Scale, pal: &Pal) {
    let (cw, ch) = (cv.w as f32, cv.h as f32);
    cv.fill_rrect(0.0, 0.0, cw, ch, WIN_R, pal.surface, 1.0);
    let hy = TITLE_H * 0.5;
    sign.draw(cv, f, 30.0, hy, 26.0);
    cv.title_sign(30.0, hy, 26.0, pal.surface);
    f.draw(cv, Face::Semibold, T_TITLE, 52.0, hy + 5.5, title, cv.title_ink(pal.ink, pal.ink3), 1.0, 0.0);
    controls(cv, cw - 8.0, hy, pal.dark);
    let top = TITLE_H as usize;
    let s = cv.scale();
    let top = s.px(top);
    let (pw, ph) = (of.px(w), of.px(h));
    if s == of {
        let cols = pw.min(cv.pw);
        for y in 0..ph.min(cv.ph.saturating_sub(top)) {
            let d = (top + y) * cv.pw;
            cv.px[d..d + cols].copy_from_slice(&px[y * pw..y * pw + cols]);
        }
    } else { cv.stretch(px, (pw, ph), (0, top, s.px(w), s.px(h)), None); }
    cv.window_edge(pal.dark);
}

/// Above a document's text: its path, and who can read it.
const NOTES_HEAD: f32 = 46.0;

/// How high a line of a document is with letters of size `s` (1: as they are made): a heading's more.
fn note_line(l: &str, s: f32) -> f32 { s * if l.starts_with("# ") { 36.0 } else { 22.0 } }

/// The lines of the document as a window `w` wide breaks them, and the first line of the last screenful.
pub fn notes_extent(f: &mut Fonts, s: &NotesState, w: f32, h: f32) -> (usize, usize) {
    f.reading(|f| {
        let lines = f.wrap(Face::Regular, 14.0, &s.text, w - 56.0);
        (lines.len(), last_screen(&lines, s, h, f.scale))
    })
}
fn last_screen(lines: &[String], s: &NotesState, h: f32, scale: f32) -> usize { last_first(lines, h - 20.0 - TITLE_H - 26.0 - if s.path.is_empty() { 0.0 } else { NOTES_HEAD }, scale) }
/// The line that is first when the last one just shows in so much room.
pub(crate) fn last_first(lines: &[String], mut room: f32, s: f32) -> usize {
    let fit = lines.iter().rev().take_while(|l| { room -= note_line(l, s); room >= -22.0 * s }).count();
    lines.len() - fit.max(1).min(lines.len())
}

pub fn notes(cv: &mut Canvas, f: &mut Fonts, s: &NotesState, user: &str, acc: Color, pal: &Pal) {
    let (w, h) = (cv.w as f32, cv.h as f32);
    cv.fill_rrect(0.0, 0.0, w, h, WIN_R, pal.surface, 1.0);
    cv.fill_rect(0, TITLE_H as i32, w as i32, 1, pal.hairline, 1.0);
    cv.window_edge(pal.dark);
    let hy = TITLE_H * 0.5;
    icons::app(cv, icons::AppIcon::Notes, 30.0, hy, 26.0);
    cv.title_sign(30.0, hy, 26.0, pal.surface);
    let name = if s.path.is_empty() { String::from(crate::theme::tr("Notes")) } else { s.path.rsplit('/').next().unwrap_or("").to_string() };
    f.draw(cv, Face::Semibold, T_TITLE, 52.0, hy + 5.5, &name, cv.title_ink(pal.ink, pal.ink3), 1.0, 0.0);
    if !s.path.is_empty() { if !s.unread { crate::printsheet::draw_title_button(cv, f, w, pal); } crate::printsheet::draw_edit_button(cv, f, s.edit_button(w), pal); }
    controls(cv, w - 8.0, hy, pal.dark);

    let mut y = TITLE_H + 26.0;
    if !s.path.is_empty() {
        let sub = crate::chrome::tilde(&s.path, user);
        f.draw(cv, Face::Regular, T_SMALL, 24.0, y, &sub, pal.ink3, 1.0, 0.0);
        let bc = if s.note.starts_with("Public") { AMBER } else if s.note.starts_with("Private") { acc } else { pal.ink3 };
        let note = told(&s.note);
        let bw = f.measure(Face::Semibold, 11.0, &note, 0.0) + 18.0;
        let ink = cv.tinted(w - 24.0 - bw, y - 15.0, bw, 22.0, 11.0, bc, 0.16, pal);
        f.draw(cv, Face::Semibold, 11.0, w - 24.0 - bw + 9.0, y, &note, ink, 1.0, 0.0);
        y += 18.0;
        cv.fill_rect(24, y as i32, (w - 48.0) as i32, 1, pal.hairline, 1.0);
        y += 28.0;
    }
    if s.unread { return crate::chrome::nothing(cv, f, Rect::new(0.0, y - 28.0, w, h - y), ("", &s.text), pal, |cv, x, y, s, c| icons::documents(cv, x, y, s, c, 1.0)); }
    f.reading(|f| {
        let lines = f.wrap(Face::Regular, 14.0, &s.text, w - 56.0);
        let (total, last) = (lines.len(), last_screen(&lines, s, h, f.scale));
        let first = s.scroll.min(last);
        draw_handle(cv, bar_handle(notes_track(w, h), total as f32, (total - last) as f32, first as f32), pal.ink3);
        // (Larger letters begin as far below the line as small ones.)
        written(cv, f, &lines, first, Rect::new(0.0, 0.0, w, h - 16.0), y + 10.0 * (f.scale - 1.0), acc, pal);
    });
}

/// A document's lines from the `first` on, across `r` and down to its end, the first of them standing on `y`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn written(cv: &mut Canvas, f: &mut Fonts, lines: &[String], first: usize, r: Rect, mut y: f32, acc: Color, pal: &Pal) {
    let (w, s) = (r.w, f.scale);
    // Each line is on the side its own language begins, one without letters where the lines before it are.
    let mut right = lines.iter().take(first + 1).rev().find_map(|l| direction(l)).unwrap_or(cv.is_turned());
    cv.upright(r.x, w, |cv, left| for l in lines.iter().skip(first) {
        if y > r.y + r.h - 4.0 { break; }
        right = direction(l).unwrap_or(right);
        let line = |cv: &mut Canvas, f: &mut Fonts, face, size, x: f32, base, s: &str, c| { if right { f.draw_right(cv, face, size, left + w - x, base, s, c, 1.0); } else { f.draw(cv, face, size, left + x, base, s, c, 1.0, 0.0); } };
        if let Some(hd) = l.strip_prefix("# ") {
            line(cv, f, Face::Semibold, 19.0, 24.0, y + 10.0 * s, hd, pal.ink);
        } else if let Some(item) = l.trim_start_matches(' ').strip_prefix("- ") {
            // (One in another begins further in.)
            let x = 30.0 + (l.len() - item.len() - 2).min(24) as f32 * 7.0;
            cv.fill_circle(left + if right { w - x } else { x }, y - 4.5 * s, 2.6 * s, acc, 1.0);
            line(cv, f, Face::Regular, 14.0, x + 12.0, y, item, pal.ink2);
        } else {
            line(cv, f, Face::Regular, 14.0, 24.0, y, l, pal.ink2);
        }
        y += note_line(l, s);
    });
}

// ---------------------------------------------------------------- Settings

#[derive(Default)]
pub struct SettingsState { pub rows: Vec<(String, String)>, pub page: usize, pub perms: crate::sysui::PermsState, pub look: crate::sysui::LookState, pub health: Vec<crate::provider::Health>,
    /// Settings > Accessibility: its rows and the one the keyboard is on.
    pub access: Vec<crate::sysui::AccessRow>, pub access_sel: usize,
    /// Settings > Backups.
    pub backups: crate::backups::State,
    /// Settings > Wi-Fi.
    pub wifi: crate::sysui::WifiPage,
    /// Settings > Region.
    pub region: crate::region::RegionState,
    /// Settings > Printers.
    pub printers: crate::printers::PrintersState }

/// A row of Settings > About.
pub fn about_row_rect(w: f32, i: usize) -> Rect { Rect::new(20.0, TITLE_H + 162.0 + i as f32 * 34.0, w - 40.0, 34.0) }

/// `typing`: which of two fields on the page the keyboard is in.
pub fn settings(cv: &mut Canvas, f: &mut Fonts, s: &SettingsState, admin: bool, typing: Option<bool>, acc: Color, pal: &Pal) {
    crate::sysui::settings(cv, f, s.page, acc, pal, |cv, f| {
        let acc = cv.chosen(acc, pal);
        match s.page {
            1 => crate::sysui::permissions(cv, f, &s.perms, admin, acc, pal),
            2 => crate::sysui::appearance(cv, f, &s.look, pal.dark, acc, pal),
            3 => crate::sysui::status(cv, f, &s.health, acc, pal),
            4 => crate::sysui::accessibility(cv, f, &s.access, s.access_sel, acc, pal),
            crate::backups::PAGE => crate::backups::draw(cv, f, &s.backups, admin, typing, acc, pal),
            6 => crate::sysui::wifi(cv, f, &s.wifi, s.wifi.status.starts_with("Connected"), acc, pal),
            crate::region::PAGE => crate::region::draw(cv, f, &s.region, admin, acc, pal),
            crate::printers::PAGE => crate::printers::draw(cv, f, &s.printers, admin, acc, pal),
            _ => about(cv, f, s, acc, pal),
        }
    });
}

fn about(cv: &mut Canvas, f: &mut Fonts, s: &SettingsState, acc: Color, pal: &Pal) {
    let (w, h) = (cv.w as f32, cv.h as f32);
    let top = TITLE_H + 44.0;

    // Hero card.
    if cv.strong { cv.card(16.0, top, w - 32.0, 96.0, 18.0, pal); } else { cv.fill_rrect(16.0, top, w - 32.0, 96.0, 18.0, NIGHT, 1.0); }
    if !cv.strong { cv.fill_rrect_vgrad(16.0, top, w - 32.0, 96.0, 18.0, mix(NIGHT, acc, 0.10), mix(NIGHT, VIOLET, 0.18), 1.0); }
    icons::aurora_mark(cv, 62.0, top + 48.0, 22.0);
    f.draw(cv, Face::Semibold, 22.0, 100.0, top + 44.0, "AuroraOS", WHITE, 1.0, 0.0);
    f.draw(cv, Face::Regular, T_BODY, 100.0, top + 66.0, &tf("{}  ·  Rust microkernel", &[&RELEASE]), ON_GLASS_DIM, 1.0, 0.0);

    let mut y = top + 114.0;
    cv.card(16.0, y, w - 32.0, s.rows.len() as f32 * 34.0 + 8.0, 16.0, pal);
    y += 4.0;
    for (i, (k, v)) in s.rows.iter().enumerate() {
        if y + 30.0 > h - 8.0 { break; }
        if i > 0 { cv.fill_rect(32, y as i32, (w - 64.0) as i32, 1, pal.hairline, 1.0); }
        f.draw(cv, Face::Regular, T_BODY, 32.0, y + 21.5, &told(k), pal.ink3, 1.0, 0.0);
        let mut val = told(v);
        while f.measure(Face::Semibold, T_BODY, &val, 0.0) > w - 190.0 && val.len() > 4 { val.pop(); }
        f.draw_right(cv, Face::Semibold, T_BODY, w - 32.0, y + 21.5, &val, pal.ink, 1.0);
        y += 34.0;
    }
}

// ---------------------------------------------------------------- Player

/// Media player state. The kernel decodes; the desktop only draws.
#[derive(Default)]
pub struct PlayerState {
    pub path: String,
    pub title: String,
    /// e.g. "Motion JPEG 320x240, 25 fps"; empty for audio files.
    pub video_info: String,
    /// e.g. "MP3 44.1 kHz stereo, played at 48 kHz"
    pub audio_info: String,
    pub audio_failed: bool,
    /// e.g. "HD Audio, line out"
    pub output: String,
    /// Current picture (0x00RRGGBB) and its size.
    pub frame: Vec<u32>, pub fw: usize, pub fh: usize,
    /// Recent loudness, oldest first, 0..1 (audio-only files).
    pub levels: Vec<f32>,
    pub pos_ms: u64, pub dur_ms: u64,
    /// Where the person is taking it: it shows there until it has come (or this time, once the button is up).
    pub aim: Option<(u64, u64)>,
    pub playing: bool, pub ended: bool,
    pub presented: u64, pub dropped: u64,
    pub error: Option<String>,
}

pub fn fmt_time(ms: u64) -> String {
    let s = ms / 1000;
    if s < 3600 { format!("{}:{:02}", s / 60, s % 60) } else { format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60) }
}

impl PlayerState {
    /// The moment that is shown.
    pub fn at(&self) -> u64 { self.aim.map_or(self.pos_ms, |a| a.0) }
    /// Whether it can be taken elsewhere.
    pub fn seekable(&self) -> bool { self.dur_ms > 0 && self.error.is_none() && self.dur_ms != u64::MAX }
    /// Whether there is something to play.
    pub fn playable(&self) -> bool { self.error.is_none() && !(self.title.is_empty() && self.path.is_empty()) }
    /// So much earlier, or `on` later.
    pub fn step(&self, on: bool, ms: u64) -> u64 { if on { (self.at() + ms).min(self.dur_ms) } else { self.at().saturating_sub(ms) } }
}

/// Where the picture goes inside the Player window.
pub fn player_stage(w: f32, h: f32) -> (f32, f32, f32, f32) { (14.0, TITLE_H, w - 28.0, h - TITLE_H - 104.0) }
/// Centre of the play / pause button.
pub fn player_button(w: f32, h: f32) -> (f32, f32) { (w * 0.5, h - 38.0) }
/// The moment under the pointer at `x`, for a track of `dur` ms.
pub fn player_moment(w: f32, h: f32, x: f32, dur: u64) -> u64 { let (tx, _, tw) = player_track(w, h); (((x - tx) / tw).clamp(0.0, 1.0) as f64 * dur as f64) as u64 }
/// Where a press takes the Player to another moment: the track, with its handle at either end.
pub fn player_bar(w: f32, h: f32) -> Rect { let (x, y, tw) = player_track(w, h); Rect::new(x - 8.0, y - 12.0, tw + 16.0, 24.0) }
/// The seek track: (x, y, width).
pub fn player_track(w: f32, h: f32) -> (f32, f32, f32) { (24.0, h - 86.0, w - 48.0) }

/// The middle of the button that goes ten seconds back, or `on`.
pub fn player_skip(w: f32, h: f32, on: bool) -> (f32, f32) { let (x, y) = player_button(w, h); (if on { x + 50.0 } else { x - 50.0 }, y) }

fn player_ground(cv: &Canvas) -> Color { if cv.strong { BLACK } else { rgb(0x0C, 0x10, 0x1A) } }
/// What there is on the stage when there is no picture.
fn player_wall(cv: &Canvas) -> Color { if cv.strong { BLACK } else { rgb(0x14, 0x19, 0x26) } }

pub fn player(cv: &mut Canvas, f: &mut Fonts, s: &PlayerState, acc: Color) {
    let (w, h) = (cv.w as f32, cv.h as f32);
    let bg = player_ground(cv);
    cv.fill_rrect(0.0, 0.0, w, h, WIN_R, bg, 1.0);
    cv.window_edge(true);
    let hy = TITLE_H * 0.5;
    icons::app(cv, icons::AppIcon::Player, 28.0, hy, 25.0);
    cv.title_sign(28.0, hy, 25.0, bg);
    let title = f.fit(Face::Semibold, T_TITLE, if s.title.is_empty() { crate::theme::tr("Player") } else { s.title.as_str() }, w - 180.0, "\u{2026}");
    f.draw(cv, Face::Semibold, T_TITLE, 50.0, hy + 5.5, &title, cv.title_ink(ON_GLASS, ON_GLASS_DIM), 1.0, 0.0);
    controls(cv, w - 8.0, hy, true);

    cv.upright(0.0, w, |cv, _| { player_picture(cv, f, s, acc); player_controls(cv, f, s, acc); });
}

/// Redraws only the stage (the picture, or the level meter).
pub fn player_picture(cv: &mut Canvas, f: &mut Fonts, s: &PlayerState, acc: Color) {
    let (w, h) = (cv.w as f32, cv.h as f32);
    let (sx, sy, sw, sh) = player_stage(w, h);
    let wall = player_wall(cv);
    if let Some(e) = &s.error {
        cv.fill_rrect(sx, sy, sw, sh, 12.0, wall, 1.0);
        let (which, _) = icons::FileIcon::for_name(&s.path, false);
        let pal = crate::theme::Pal { ink: ON_GLASS, ink3: ON_GLASS_DIM, surface: wall, ..crate::theme::DARK };
        crate::chrome::nothing(cv, f, Rect::new(sx, sy, sw, sh), (tr("Cannot play this file"), &crate::theme::capital(&told(e))), &pal, |cv, x, y, s, _| icons::file(cv, which, x, y, s * 1.2));
    } else if s.fw > 0 && s.fh > 0 && s.frame.len() >= s.fw * s.fh {
        // Fit the picture inside the stage, keeping its shape.
        let k = cv.scale().times();
        let (px, py, pw, ph) = (sx * k, sy * k, sw * k, sh * k);
        let scale = (pw / s.fw as f32).min(ph / s.fh as f32);
        let (dw, dh) = ((s.fw as f32 * scale) as usize, (s.fh as f32 * scale) as usize);
        let (dx, dy) = ((px + (pw - dw as f32) * 0.5) as usize, (py + (ph - dh as f32) * 0.5) as usize);
        if dw < pw as usize - 1 || dh < ph as usize - 1 { cv.fill_rrect(sx, sy, sw, sh, 12.0, BLACK, 1.0); }
        cv.stretch(&s.frame, (s.fw, s.fh), (dx, dy, dw, dh), Some(((px, py, pw, ph), 12.0 * k)));
    } else if !s.playable() {
        cv.fill_rrect(sx, sy, sw, sh, 12.0, wall, 1.0);
        let pal = crate::theme::Pal { ink: ON_GLASS, ink3: ON_GLASS_DIM, surface: wall, ..crate::theme::DARK };
        crate::chrome::nothing(cv, f, Rect::new(sx, sy, sw, sh), (tr("Nothing is open"), tr("Sounds and films from Files are played here.")), &pal, |cv, x, y, s, c| icons::note(cv, x, y, s, c, 1.0));
    } else {
        // Sound alone: its sign, and a level meter that goes with it.
        cv.fill_rrect(sx, sy, sw, sh, 12.0, wall, 1.0);
        let art = (sh * 0.36).min(sw * 0.4).clamp(32.0, 140.0);
        let (ax, ay) = (sx + sw * 0.5, sy + sh * 0.34);
        let (from, to) = (mix(ROSE, VIOLET, 0.25), mix(VIOLET, wall, 0.45));
        cv.shape((ax - art * 0.5, ay - art * 0.5, ax + art * 0.5, ay + art * 0.5), |x, y| crate::canvas::sd_rrect(x, y, ax - art * 0.5, ay - art * 0.5, art, art, art * 0.17), |_, y| mix(from, to, (y - ay) / art + 0.5), 1.0);
        icons::note(cv, ax, ay, art * 0.62, WHITE, 0.95);
        let n = s.levels.len().max(1);
        let gap = 4.0;
        let bw = ((sw - 80.0) / n as f32 - gap).max(2.0);
        let base = sy + sh * 0.77;
        for (i, &l) in s.levels.iter().enumerate() {
            let x = sx + 40.0 + i as f32 * (bw + gap);
            let bh = (l.clamp(0.0, 1.0) * (sh * 0.36)).max(3.0);
            cv.fill_rrect(x, base - bh * 0.5, bw, bh, bw.min(6.0) * 0.5, mix(acc, VIOLET, i as f32 / n as f32), 0.9);
        }
        // (Nothing was heard yet.)
        if s.levels.is_empty() { cv.fill_rrect(sx + 40.0, base - 1.5, sw - 80.0, 3.0, 1.5, mix(acc, VIOLET, 0.5), 0.4); }
    }
}

/// Rows the controls occupy: (top, bottom) in body pixels.
pub fn player_controls_rows(h: f32) -> (f32, f32) { let (_, sy, _, sh) = player_stage(0.0, h); (sy + sh + 1.0, h - WIN_R - 1.0) }

/// Redraws only the controls under the stage (time, seek track, buttons, state).
pub fn player_controls(cv: &mut Canvas, f: &mut Fonts, s: &PlayerState, acc: Color) {
    let (w, h) = (cv.w as f32, cv.h as f32);
    let bg = player_ground(cv);
    let (r0, r1) = player_controls_rows(h);
    cv.fill_rect(1, r0 as i32, cv.w as i32 - 2, (r1 - r0) as i32, bg, 1.0);
    // Seek track.
    let (tx, ty, tw) = player_track(w, h);
    let frac = if s.dur_ms > 0 { (s.at() as f64 / s.dur_ms as f64).clamp(0.0, 1.0) as f32 } else { 0.0 };
    cv.fill_rrect(tx, ty - 2.0, tw, 4.0, 2.0, WHITE, if cv.strong { 0.5 } else { 0.14 });
    let can = s.playable();
    if can {
        if frac > 0.0 { cv.fill_rrect(tx, ty - 2.0, (tw * frac).max(4.0), 4.0, 2.0, acc, 1.0); }
        cv.fill_circle(tx + tw * frac, ty, if s.aim.is_some_and(|a| a.1 == u64::MAX) { 8.0 } else { 6.0 }, WHITE, 1.0);
        f.draw(cv, Face::Regular, T_SMALL, tx, ty + 22.0, &fmt_time(s.at()), ON_GLASS_DIM, 1.0, 0.0);
        f.draw_right(cv, Face::Regular, T_SMALL, tx + tw, ty + 22.0, &fmt_time(s.dur_ms), ON_GLASS_DIM, 1.0);
    }

    // Play or pause, and a step back or on.
    let (bx, by) = player_button(w, h);
    let ink = if can { cv.accented(bx - 22.0, by - 22.0, 44.0, 44.0, 22.0, acc, 0.38) } else { cv.fill_circle(bx, by, 22.0, WHITE, 0.08); mix(ON_GLASS_DIM, bg, 0.4) };
    if s.playing && can { for x in [bx - 7.0, bx + 2.0] { cv.fill_rrect(x, by - 8.0, 5.0, 16.0, 1.5, ink, 1.0); } } else { icons::play(cv, bx + 1.0, by, 20.0, ink); }
    for on in [false, true] {
        let (x, y) = player_skip(w, h, on);
        let c = if s.seekable() { ON_GLASS } else { crate::surface::readable(mix(ON_GLASS_DIM, bg, 0.5), bg, crate::surface::FAIR) };
        icons::skip(cv, x, y, 25.0, on, c, 1.0);
        f.draw_centered(cv, Face::Semibold, 9.0, x, y + 3.4, "10", c, 1.0);
    }
    if !can { return; }

    // What it is on the left, how it goes on the right, each as far as the buttons.
    let room = player_skip(w, h, false).0 - 20.0 - 24.0;
    let film = !s.video_info.is_empty();
    let mut what = if film { s.video_info.clone() } else { s.audio_info.clone() };
    if s.dropped > 0 { what = tf("{} · {} skipped", &[&what, &s.dropped]); }
    let how = if s.audio_failed { tr("The sound failed; playing silently") } else if film { s.audio_info.as_str() } else { s.output.as_str() };
    let (what, how) = (f.fit(Face::Regular, T_SMALL, &what, room, "\u{2026}"), f.fit(Face::Regular, T_LABEL, how, room, "\u{2026}"));
    f.draw(cv, Face::Regular, T_SMALL, 24.0, by - 4.0, &what, ON_GLASS, 1.0, 0.0);
    f.draw(cv, Face::Regular, T_LABEL, 24.0, by + 12.0, &how, ON_GLASS_DIM, 1.0, 0.0);
    let (state, cc) = if s.ended { (tr("Finished"), ON_GLASS_DIM) } else if s.playing { (tr("Playing"), GREEN) } else { (tr("Paused"), ON_GLASS_DIM) };
    let state = f.fit(Face::Semibold, 11.0, state, room - 20.0, "\u{2026}");
    let cw = f.measure(Face::Semibold, 11.0, &state, 0.0) + 20.0;
    // (With the name of the output under it for a film; for sound that is on the left.)
    let cy = if film { by - 9.0 } else { by };
    cv.fill_rrect(w - 24.0 - cw, cy - 10.0, cw, 20.0, 10.0, cc, 0.16);
    f.draw(cv, Face::Semibold, 11.0, w - 24.0 - cw + 10.0, cy + 4.0, &state, mix(cc, WHITE, 0.35), 1.0, 0.0);
    if film {
        let output = f.fit(Face::Regular, T_LABEL, &s.output, room, "\u{2026}");
        f.draw_right(cv, Face::Regular, T_LABEL, w - 24.0, by + 16.0, &output, ON_GLASS_DIM, 1.0);
    }
}

#[cfg(test)]
mod term_tests {
    use super::*;
    use crate::desktop::Key;
    extern crate std;

    fn typed(t: &mut TermState, s: &str) { for c in s.chars() { t.edit(Key::Char(c)); } }

    #[test]
    fn backup_list_rows_are_read_newest_first() {
        let lines: Vec<String> = ["   #  time                files       size", "   1  2026-12-22 11:29       48     1.2 MiB", "   2  2026-12-22 12:29       50     1.3 MiB", "   3  2026-12-22 13:29 damaged", "  no snapshots yet"]
            .iter().map(|s| String::from(*s)).collect();
        let v = crate::backups::State::parse_list(&lines);
        assert_eq!(v.len(), 3);
        assert_eq!((v[0].n, v[0].files.as_str()), (3, "damaged"));
        assert_eq!((v[1].n, v[1].when.as_str(), v[1].files.as_str(), v[1].size.as_str()), (2, "2026-12-22 12:29", "50", "1.3 MiB"));
        assert_eq!(v[2].n, 1);
    }

    #[test]
    fn line_editing_moves_the_cursor_and_cuts() {
        let mut t = TermState::new(Vec::new(), String::from("$ "));
        typed(&mut t, "look /hme");
        for _ in 0..2 { t.edit(Key::Left); }
        typed(&mut t, "o");
        assert_eq!(t.input, "look /home");
        t.edit(Key::Home); t.edit(Key::Delete); typed(&mut t, "L");
        assert_eq!(t.input, "Look /home");
        t.edit(Key::Ctrl('e')); t.edit(Key::Ctrl('w'));
        assert_eq!((t.input.as_str(), t.cursor), ("Look ", 5));
        typed(&mut t, "/tmp é"); t.edit(Key::Left); t.edit(Key::Backspace);
        assert_eq!(t.input, "Look /tmpé");
        t.edit(Key::Ctrl('a')); t.edit(Key::Right); t.edit(Key::Ctrl('k'));
        assert_eq!(t.input, "L");
        t.edit(Key::Ctrl('u'));
        assert!(t.input.is_empty() && t.cursor == 0);
        for _ in 0..300 { t.edit(Key::Char('x')); }
        assert_eq!(t.input.len(), INPUT_MAX);
        assert!(!t.edit(Key::Ctrl('z')), "keys the editor does not use are left to the caller");
    }

    #[test]
    fn program_colours_become_line_styles_and_escapes_are_dropped() {
        assert_eq!(clean_line("\u{1b}[31merror: bad\u{1b}[0m"), format!("{}error: bad", style::ERR));
        assert_eq!(clean_line("\u{1b}[1;32mok\u{1b}[m"), format!("{}ok", style::HEAD));
        assert_eq!(clean_line("\u{1b}[0;32mok"), format!("{}ok", style::OK));
        assert_eq!(clean_line("a\tb\u{7}\u{1b}[2Jc\u{1b}]0;title\u{7}d"), "a       bcd");
        assert_eq!(clean_line(&format!("{}fine", style::DIM)), format!("{}fine", style::DIM));
        let mut t = TermState::new(Vec::new(), String::new());
        for i in 0..SCROLLBACK + 50 { t.push(format!("{}", i)); }
        assert_eq!(t.lines.len(), SCROLLBACK);
        assert_eq!(t.lines[0], "50");
    }
}
