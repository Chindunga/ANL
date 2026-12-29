//! What Files asks the person before it does something with a file: the name of a new folder, another name, and whether
//! something is to be deleted for good. The sheet only asks; `desktop::filework` does it.
use crate::canvas::{Canvas, Color};
use crate::desktop::{Key, Rect};
use crate::text::{caret_x, from_right, line_start, stretches, Face, Fonts};
use crate::theme::*;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

const PANEL_W: f32 = 440.0;
const PANEL_H: f32 = 196.0;
/// The longest name that can be typed, in bytes (what file systems take).
const NAME_MAX: usize = 255;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ask { Folder, Rename, Delete, /** Everything in the trash can. */ Empty }
impl Ask {
    /// Whether something goes for good.
    fn deletes(self) -> bool { matches!(self, Ask::Delete | Ask::Empty) }
}
/// What the keyboard is on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stop { Name, Cancel, Go }

pub struct Sheet {
    pub ask: Ask,
    /// The folder the item is in, or the new one will be.
    pub dir: String,
    /// The item it is about, and whether that is a folder.
    pub old: String,
    pub folder: bool,
    /// All that is to be deleted.
    pub all: Vec<String>,
    /// The name as it is typed, where the caret is, and how much from the start on the next key replaces (bytes).
    pub name: String,
    pub caret: usize,
    pub marked: usize,
    pub at: Stop,
    /// Why it could not be done.
    pub msg: String,
}

impl Sheet {
    pub fn new(ask: Ask, dir: &str, old: &str, folder: bool, name: &str) -> Sheet {
        // Of a file's name the part before the ending is likely to change.
        let marked = if folder { name.len() } else { name.rfind('.').filter(|&i| i > 0).unwrap_or(name.len()) };
        // What cannot be undone is not one key away.
        let at = if ask.deletes() { Stop::Cancel } else { Stop::Name };
        Sheet { ask, dir: String::from(dir), old: String::from(old), folder, all: Vec::new(), name: String::from(name), caret: marked, marked, at, msg: String::new() }
    }
    /// Asks whether to delete `all` in `dir`; `folder`: the first of them is one.
    pub fn deleting(ask: Ask, dir: &str, all: Vec<String>, folder: bool) -> Sheet {
        let mut s = Sheet::new(ask, dir, all.first().map_or("", |n| n.as_str()), folder, "");
        s.all = all;
        s
    }
    pub fn title(&self) -> &'static str { tr(match self.ask { Ask::Folder => "New Folder", Ask::Rename => "Rename", Ask::Delete => "Delete", Ask::Empty => "Empty Trash" }) }
    /// What the button that does it says.
    pub fn go(&self) -> &'static str { tr(match self.ask { Ask::Folder => "Create", Ask::Rename => "Rename", Ask::Delete => "Delete", Ask::Empty => "Empty" }) }
    pub fn question(&self) -> String {
        if self.ask == Ask::Empty { return String::from(tr("Delete everything in the Trash?")); }
        if self.all.len() > 1 { return tr("Delete {} items and everything in them?").replace("{}", &format!("{}", self.all.len())); }
        tr(if self.folder { "Delete “{}” and everything in it?" } else { "Delete “{}”?" }).replace("{}", &self.old)
    }
    fn stops(&self) -> &'static [Stop] { if self.ask.deletes() { &[Stop::Cancel, Stop::Go] } else { &[Stop::Name, Stop::Cancel, Stop::Go] } }
    pub fn step(&mut self, back: bool) {
        let all = self.stops();
        let i = all.iter().position(|s| *s == self.at).unwrap_or(0);
        self.at = all[if back { (i + all.len() - 1) % all.len() } else { (i + 1) % all.len() }];
    }
    /// A key while the keyboard is on the name. False: it does nothing there.
    pub fn typed(&mut self, k: Key) -> bool {
        let (gone, k) = (core::mem::take(&mut self.marked), k.read(from_right(&self.name)));
        if gone > 0 && matches!(k, Key::Char(_) | Key::Backspace | Key::Delete) {
            self.name.replace_range(..gone, "");
            self.caret = 0;
            if !matches!(k, Key::Char(_)) { self.msg.clear(); return true; }
        }
        let done = matches!(k, Key::Char(_) | Key::Backspace | Key::Delete | Key::Left | Key::Right | Key::Home | Key::End)
            && crate::apps::edit_line(&mut self.name, &mut self.caret, NAME_MAX, k);
        if done { self.msg.clear(); } else { self.marked = gone; }
        done
    }
}

/// The panel in a `w` x `h` screen.
pub fn panel_rect(w: f32, h: f32) -> Rect { Rect::new(((w - PANEL_W) * 0.5) as i32 as f32, ((h - PANEL_H) * 0.36) as i32 as f32, PANEL_W, PANEL_H) }
/// With its shadow (for damage).
pub fn extent(w: f32, h: f32) -> Rect { panel_rect(w, h).with_shadow(SHADOW.0, SHADOW.1) }
const SHADOW: (f32, f32) = (12.0, 36.0);
pub fn field(w: f32, h: f32) -> Rect { let p = panel_rect(w, h); Rect::new(p.x + 22.0, p.y + 56.0, p.w - 44.0, 38.0) }
/// Cancel, and the one that does it.
pub fn buttons(w: f32, h: f32) -> (Rect, Rect) {
    let p = panel_rect(w, h);
    let y = p.y + p.h - 52.0;
    (Rect::new(p.x + p.w - 258.0, y, 114.0, 36.0), Rect::new(p.x + p.w - 136.0, y, 114.0, 36.0))
}
/// What is there. None: beside the panel; `Some(None)`: nothing to press.
pub fn hit(w: f32, h: f32, s: &Sheet, x: f32, y: f32) -> Option<Option<Stop>> {
    if !panel_rect(w, h).contains(x, y) { return None; }
    let (cancel, go) = buttons(w, h);
    Some(if cancel.contains(x, y) { Some(Stop::Cancel) } else if go.contains(x, y) { Some(Stop::Go) } else if !s.ask.deletes() && field(w, h).contains(x, y) { Some(Stop::Name) } else { None })
}

pub fn panel(cv: &mut Canvas, f: &mut Fonts, s: &Sheet, accent: Color, w: f32, h: f32) {
    let p = panel_rect(w, h);
    cv.shadow(p.x, p.y + SHADOW.0, p.w, p.h, 18.0, SHADOW.1, BLACK, 0.5);
    cv.fill_rrect(p.x, p.y, p.w, p.h, 18.0, GLASS_TINT, 0.97);
    cv.stroke_rrect(p.x, p.y, p.w, p.h, 18.0, 1.0, WHITE, 0.14);
    f.draw(cv, Face::Semibold, T_TITLE, p.x + 22.0, p.y + 36.0, s.title(), ON_GLASS, 1.0, 0.0);
    if s.ask.deletes() {
        let q = f.fit(Face::Regular, T_BODY, &s.question(), p.w - 44.0, "\u{2026}");
        f.draw(cv, Face::Regular, T_BODY, p.x + 22.0, p.y + 66.0, &q, ON_GLASS, 1.0, 0.0);
        f.draw(cv, Face::Regular, T_BODY, p.x + 22.0, p.y + 88.0, tr("This can’t be undone."), ON_GLASS_DIM, 1.0, 0.0);
    } else {
        let r = field(w, h);
        let on = s.at == Stop::Name;
        cv.fill_rrect(r.x, r.y, r.w, r.h, 9.0, WHITE, 0.08);
        cv.stroke_rrect(r.x, r.y, r.w, r.h, 9.0, if on { 1.6 } else { 1.0 }, if on { accent } else { WHITE }, if on { 0.9 } else { 0.16 });
        // A name stands as its own language has it, also in a sheet from the right.
        cv.upright(r.x, r.w, |cv, left| {
        // Of a long name that part is shown where the caret is. (Names may be written from the right.)
        let (right, was) = (from_right(&s.name), cv.clip());
        let (cells, wide) = f.cells(Face::Regular, T_BODY, &s.name, right);
        let at = caret_x(&cells, s.caret);
        let x = left + 12.0 + line_start(wide, right, r.w - 26.0, Some(at));
        cv.set_clip(Some((was.0.max(left as usize + 8), was.1, was.2.min((left + r.w) as usize - 8), was.3)));
        for (a, b) in stretches(&cells, 0, s.marked) { cv.fill_rrect(x + a - 2.0, r.y + 9.0, b - a + 4.0, 20.0, 4.0, accent, if on { 0.45 } else { 0.2 }); }
        f.draw_line(cv, Face::Regular, T_BODY, x, r.y + 23.5, &s.name, right, ON_GLASS);
        if on { cv.fill_rect((x + at) as i32, r.y as i32 + 10, 2, 18, ON_GLASS, 0.95); }
        cv.set_clip(Some(was));
        });
    }
    if !s.msg.is_empty() {
        let t = f.fit(Face::Regular, T_SMALL, &told(&s.msg), p.w - 44.0, "\u{2026}");
        f.draw(cv, Face::Regular, T_SMALL, p.x + 22.0, p.y + 116.0, &t, ROSE, 1.0, 0.0);
    }
    let (cancel, go) = buttons(w, h);
    let main = if s.ask.deletes() { ROSE } else { accent };
    cv.fill_rrect(cancel.x, cancel.y, cancel.w, cancel.h, 10.0, WHITE, 0.10);
    f.draw_centered(cv, Face::Semibold, T_BODY, cancel.x + cancel.w * 0.5, cancel.y + 23.0, tr("Cancel"), ON_GLASS, 1.0);
    cv.fill_rrect(go.x, go.y, go.w, go.h, 10.0, crate::canvas::mix(main, BLACK, 0.38), 1.0);
    f.draw_centered(cv, Face::Semibold, T_BODY, go.x + go.w * 0.5, go.y + 23.0, s.go(), WHITE, 1.0);
    for (r, stop) in [(cancel, Stop::Cancel), (go, Stop::Go)] { if s.at == stop { cv.stroke_rrect(r.x - 3.0, r.y - 3.0, r.w + 6.0, r.h + 6.0, 12.0, 2.0, WHITE, 0.75); } }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(s: &mut Sheet, t: &str) { for c in t.chars() { assert!(s.typed(Key::Char(c))); } }

    #[test]
    fn typing_replaces_the_name_but_not_the_ending() {
        let mut s = Sheet::new(Ask::Rename, "/home/a", "Rechnung.pdf", false, "Rechnung.pdf");
        assert_eq!((s.marked, s.caret, s.at), (8, 8, Stop::Name));
        assert!(!s.typed(Key::Up) && s.marked == 8);
        keys(&mut s, "Brief über");
        assert_eq!(s.name, "Brief über.pdf");
        // Once the caret has moved nothing is replaced; letters of several bytes go whole.
        let mut s = Sheet::new(Ask::Rename, "/", "aü.txt", false, "aü.txt");
        s.typed(Key::Left);
        assert_eq!((s.caret, s.marked), (1, 0));
        s.typed(Key::Delete);
        keys(&mut s, "é");
        assert_eq!(s.name, "aé.txt");
        s.typed(Key::End);
        s.typed(Key::Backspace);
        s.typed(Key::Home);
        keys(&mut s, "x");
        assert_eq!(s.name, "xaé.tx");
        // A name that begins with the dot is all name, as a folder's is; one key empties it.
        for (n, folder) in [(".hidden", false), ("Fotos 2.0", true)] {
            let mut s = Sheet::new(Ask::Rename, "/", n, folder, n);
            assert_eq!(s.marked, n.len());
            s.typed(Key::Backspace);
            assert_eq!((s.name.as_str(), s.caret), ("", 0));
            for _ in 0..200 { keys(&mut s, "ü"); }
            assert_eq!(s.name.len(), 254);
        }
    }

    #[test]
    fn deleting_begins_at_cancel() {
        let mut s = Sheet::new(Ask::Delete, "/", "Trip", true, "");
        assert_eq!((s.at, s.question().as_str()), (Stop::Cancel, "Delete “Trip” and everything in it?"));
        s.step(false);
        assert_eq!(s.at, Stop::Go);
        s.step(false);
        assert_eq!(s.at, Stop::Cancel);
        let (w, h) = (1280.0, 800.0);
        let (c, g) = buttons(w, h);
        let mid = |r: Rect| (r.x + r.w * 0.5, r.y + r.h * 0.5);
        let at = |s: &Sheet, (x, y)| hit(w, h, s, x, y);
        assert_eq!((at(&s, mid(c)), at(&s, mid(g)), at(&s, mid(field(w, h))), at(&s, (3.0, 3.0))), (Some(Some(Stop::Cancel)), Some(Some(Stop::Go)), Some(None), None));
        s.ask = Ask::Folder;
        assert_eq!(at(&s, mid(field(w, h))), Some(Some(Stop::Name)));
        let p = panel_rect(w, h);
        assert!(g.x + g.w < p.x + p.w && c.x > p.x && field(w, h).y + 38.0 < c.y);
    }

    #[test]
    fn a_name_from_the_right_is_edited_where_it_is_read() {
        let mut s = Sheet::new(Ask::Rename, "/home/alice", "\u{5D0}\u{5D1}\u{5D2}.txt", false, "\u{5D0}\u{5D1}\u{5D2}.txt");
        assert_eq!(s.caret, 6);
        s.typed(Key::Right);
        assert_eq!((s.caret, s.marked), (4, 0));
        s.typed(Key::Left); s.typed(Key::Left);
        assert_eq!(s.caret, 7);
        // It is drawn at the right end of its field, with the caret in it, and nothing beside the field, however long it is.
        let mut f = Fonts::new(include_bytes!("../../assets/fonts/Inter-Regular-sub.ttf"), include_bytes!("../../assets/fonts/Inter-SemiBold-sub.ttf"), include_bytes!("../../assets/fonts/JetBrainsMono-Regular-sub.ttf"));
        f.add_fallback(crate::text::Script::Hebrew, include_bytes!("../../assets/fonts/NotoSansHebrew-sub.ttf"));
        let (w, h) = (700usize, 400usize);
        let r = field(w as f32, h as f32);
        let lit = |s: &Sheet, f: &mut Fonts| -> (usize, usize) {
            let mut cv = Canvas::new(w, h, 0);
            panel(&mut cv, f, s, crate::rgb(80, 160, 240), w as f32, h as f32);
            let bright = |x: usize| (r.y as usize + 12..r.y as usize + 27).any(|y| cv.px[y * w + x] & 0xFF > 0xC0 && cv.px[y * w + x] >> 8 & 0xFF > 0xC0);
            let on: Vec<usize> = (r.x as usize + 4..(r.x + r.w) as usize - 4).filter(|&x| bright(x)).collect();
            (on[0], on[on.len() - 1])
        };
        let (from, to) = lit(&s, &mut f);
        assert!(to as f32 > r.x + r.w - 20.0 && from as f32 > r.x + r.w - 100.0, "{from} to {to} in {r:?}");
        s.name = "\u{5D3}".repeat(120); s.caret = s.name.len();
        let (from, to) = lit(&s, &mut f);
        assert!(from as f32 >= r.x + 8.0 && to as f32 <= r.x + r.w - 8.0, "{from} to {to} in {r:?}");
    }
}
