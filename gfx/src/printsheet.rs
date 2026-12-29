//! The print sheet: opened with Ctrl+P (or the Print button) in Files for the chosen file and in Notes for the open
//! one. It lists the printers the machine knows, has what the chosen one can do to choose from, and hands the file to it. The
//! sheet only asks: the session reads the file with the person's rights and `printd` does the printing.
use crate::a11y::{Node, Role, DISABLED, FOCUSED, SELECTED};
use crate::canvas::{Canvas, Color};
use crate::desktop::Rect;
use crate::provider::PrinterRow;
use crate::text::{Face, Fonts};
use crate::theme::*;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use printproto::options::{self, format_of, Can, Options, Sides, COPIES_MAX};

pub const PANEL_W: f32 = 440.0;
pub const ROW_H: f32 = 44.0;
/// Rows shown at once; more scroll with the choice.
pub const ROWS: usize = 4;
const HEAD: f32 = 76.0;
const FOOT: f32 = 62.0;
/// A line of what can be chosen: two beside each other.
const CELL_H: f32 = 42.0;
const PAGES_MAX: usize = 60;

/// What the keyboard is on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum At { #[default] Printers, Copies, Paper, Sides, Colour, Pages, Cancel, Print }
const ORDER: [At; 8] = [At::Printers, At::Copies, At::Paper, At::Sides, At::Colour, At::Pages, At::Cancel, At::Print];
/// Those that are chosen for the job, as they are laid out.
pub const CELLS: [At; 5] = [At::Copies, At::Paper, At::Sides, At::Colour, At::Pages];

#[derive(Default)]
pub struct Sheet {
    /// The file to print.
    pub path: String,
    /// The printers, the default first.
    pub printers: Vec<PrinterRow>,
    pub sel: usize,
    pub at: At,
    /// What is chosen for the job; the pages as they are typed.
    pub how: Options,
    pub pages: String,
    /// The printer that was asked what it can do, when, and when it is looked for next.
    pub asked: Option<(String, u64)>,
    pub look: u64,
    /// Why the last try was refused.
    pub msg: String,
}

impl Sheet {
    pub fn new(path: &str, printers: Vec<PrinterRow>) -> Sheet { Sheet { path: String::from(path), printers, ..Sheet::default() } }
    pub fn name(&self) -> &str { self.path.rsplit('/').next().unwrap_or("") }
    pub fn chosen(&self) -> Option<&PrinterRow> { self.printers.get(self.sel) }
    /// What the chosen printer can do with this file, once it said so.
    pub fn can(&self) -> Option<Can> { self.chosen().filter(|p| !p.can.is_empty()).and_then(|p| Can::parse(&p.can)).map(|c| c.with(format_of(&self.path))) }
    /// A printer of the network, which can be asked.
    pub fn asks(&self) -> bool { self.chosen().is_some_and(|p| p.uri.contains("://") && p.can.is_empty()) }

    pub fn step(&mut self, by: isize) { self.choose(self.sel.saturating_add_signed(by)); }
    pub fn choose(&mut self, i: usize) {
        self.sel = i.min(self.printers.len().saturating_sub(1));
        self.msg.clear();
        self.settle();
    }
    /// The printers as they are now; the chosen one stays. Whether something is different.
    pub fn reread(&mut self, now: Vec<PrinterRow>) -> bool {
        if now == self.printers { return false; }
        let name = self.chosen().map(|p| p.name.clone());
        self.printers = now;
        self.sel = name.and_then(|n| self.printers.iter().position(|p| p.name == n)).unwrap_or(0);
        self.settle();
        true
    }
    /// What the chosen printer cannot do is not asked of it.
    fn settle(&mut self) {
        let can = self.can().unwrap_or(Can { copies: 1, ..Can::default() });
        self.how.copies = self.how.copies.clamp(1, can.copies.max(1));
        if !can.two_sided { self.how.sides = None; }
        self.how.grey &= can.grey;
        if !can.papers.contains(&self.how.paper) { self.how.paper.clear(); }
        if !can.pages { self.pages.clear(); }
        if !self.has(self.at) { self.at = At::Printers; }
    }

    /// Whether the keyboard can be there now.
    pub fn has(&self, at: At) -> bool {
        let can = self.can().unwrap_or_default();
        match at {
            At::Printers | At::Cancel => true,
            At::Print => !self.printers.is_empty(),
            At::Copies => can.copies > 1,
            At::Paper => !can.papers.is_empty(),
            At::Sides => can.two_sided,
            At::Colour => can.grey,
            At::Pages => can.pages,
        }
    }
    /// Tab: the next one there is.
    pub fn go(&mut self, back: bool) {
        let (n, i) = (ORDER.len(), ORDER.iter().position(|&a| a == self.at).unwrap_or(0));
        self.at = (1..=n).map(|d| ORDER[if back { i + n - d } else { i + d } % n]).find(|&a| self.has(a)).unwrap_or_default();
    }

    pub fn label(at: At) -> &'static str { match at { At::Copies => tr("Copies"), At::Paper => tr("Paper"), At::Sides => tr("Sides"), At::Colour => tr("Colour"), At::Pages => tr("Pages"), _ => "" } }
    /// What is chosen, in words.
    pub fn value(&self, at: At) -> String {
        let can = self.can().unwrap_or_default();
        match at {
            At::Copies => self.how.copies.to_string(),
            At::Paper => if self.how.paper.is_empty() { String::from(tr("As loaded")) } else { options::paper_name(&self.how.paper) },
            At::Sides => String::from(match self.how.sides.unwrap_or(can.sides) { Sides::One => tr("One side"), Sides::Long => tr("Both sides"), Sides::Short => tr("Short edge") }),
            At::Colour => String::from(if self.how.grey { tr("Greyscale") } else if can.grey { tr("Colour") } else { tr("As it prints") }),
            At::Pages => if self.pages.is_empty() { String::from(tr("All")) } else { self.pages.clone() },
            _ => String::new(),
        }
    }
    /// The next (or the one before) of what there is to choose. Whether something is different.
    pub fn turn(&mut self, at: At, by: isize) -> bool {
        if !self.has(at) { return false; }
        let Some(can) = self.can() else { return false };
        let round = |i: usize, n: usize| (i + n).saturating_add_signed(by.signum()) % n;
        self.msg.clear();
        match at {
            At::Copies => {
                let n = self.how.copies.saturating_add_signed(by as i16).clamp(1, can.copies.min(COPIES_MAX));
                if n == self.how.copies { return false; }
                self.how.copies = n;
            }
            At::Paper => {
                // First what is in the printer, then the papers it knows.
                let i = can.papers.iter().position(|p| *p == self.how.paper).map_or(0, |i| i + 1);
                self.how.paper = round(i, can.papers.len() + 1).checked_sub(1).map(|i| can.papers[i].clone()).unwrap_or_default();
            }
            At::Sides => self.how.sides = Some(Sides::ALL[round(self.how.sides.unwrap_or(can.sides) as usize, 3)]),
            At::Colour => self.how.grey = !self.how.grey,
            _ => return false,
        }
        true
    }
    /// A letter of the pages; false for one that is in none.
    pub fn letter(&mut self, c: char) -> bool {
        let fits = self.has(At::Pages) && self.pages.len() < PAGES_MAX && (c.is_ascii_digit() || matches!(c, ',' | '-' | ' '));
        if fits { self.pages.push(c); self.msg.clear(); }
        fits
    }
    /// All of what is chosen, or why the pages do not read.
    pub fn options(&self) -> Result<Options, &'static str> { Ok(Options { pages: options::pages(&self.pages)?, ..self.how.clone() }) }

    /// What is said below the choices.
    pub fn note(&self) -> &str {
        if !self.msg.is_empty() { &self.msg }
        else if self.asks() && self.chosen().is_some_and(|p| p.heard.starts_with("not answering")) { tr("The printer does not answer now.") }
        else if self.asks() { tr("Asking the printer what it can do\u{2026}") }
        else { "" }
    }

    /// The first row on show.
    fn first(&self) -> usize { self.sel.saturating_sub(ROWS - 1) }
    /// Where printer `i` is on a `w` x `h` screen; one that is not on show, where the panel is.
    pub fn row_of(&self, w: f32, h: f32, i: usize) -> Rect {
        match i.checked_sub(self.first()) { Some(slot) if slot < ROWS => row_rect(w, h, slot), _ => panel_rect(w, h) }
    }

    /// The sheet for the accessibility tree.
    pub fn node(&self, w: f32, h: f32) -> Node {
        let panel = panel_rect(w, h);
        let k = self.printers.len();
        let on = |at: At| if self.at == at { FOCUSED } else { 0 };
        let mut list = Node::new(Role::List, "Printers", panel);
        for (i, p) in self.printers.iter().enumerate() {
            list = list.child(Node::new(Role::ListItem, p.name.clone(), self.row_of(w, h, i)).value(p.uri.clone()).pos(i, k).states(if i == self.sel { SELECTED | on(At::Printers) } else { 0 }));
        }
        if k == 0 { list = list.states(on(At::Printers)).value(tr("no printers yet")); }
        let mut d = Node::new(Role::Dialog, tf("Print {}", &[&self.name()]), panel).child(list);
        for (i, at) in CELLS.into_iter().enumerate() {
            let role = if at == At::Pages { Role::TextField } else { Role::Slider };
            d = d.child(Node::new(role, Sheet::label(at), cell_rect(w, h, i)).value(self.value(at)).states(on(at) | if self.has(at) { 0 } else { DISABLED }));
        }
        let (cancel, print) = buttons(w, h);
        d = d.child(Node::new(Role::Button, tr("Cancel"), cancel).states(on(At::Cancel)))
            .child(Node::new(Role::Button, tr("Print"), print).states(on(At::Print) | if k > 0 { 0 } else { DISABLED }));
        if !self.note().is_empty() { d = d.child(Node::new(Role::Status, self.note(), panel).live(crate::a11y::Live::Said)); }
        d
    }
}

/// The panel in a `w` x `h` screen: always the same size, so what it covers never changes while it is up.
pub fn panel_rect(w: f32, h: f32) -> Rect {
    let ph = HEAD + ROWS as f32 * ROW_H + 10.0 + 3.0 * CELL_H + FOOT + 22.0;
    Rect::new(((w - PANEL_W) * 0.5) as i32 as f32, ((h - ph) * 0.4) as i32 as f32, PANEL_W, ph)
}
/// The panel with its shadow (for damage).
pub fn extent(w: f32, h: f32) -> Rect { let p = panel_rect(w, h); Rect::new(p.x - 60.0, p.y - 48.0, p.w + 120.0, p.h + 124.0) }
pub fn row_rect(w: f32, h: f32, slot: usize) -> Rect { let p = panel_rect(w, h); Rect::new(p.x + 14.0, p.y + HEAD + slot as f32 * ROW_H, p.w - 28.0, ROW_H - 4.0) }
/// Where the `i`th of [`CELLS`] is: the pages have a line of their own.
pub fn cell_rect(w: f32, h: f32, i: usize) -> Rect {
    let p = panel_rect(w, h);
    let half = (p.w - 28.0 - 8.0) * 0.5;
    let y = p.y + HEAD + ROWS as f32 * ROW_H + 10.0 + (i / 2) as f32 * CELL_H;
    Rect::new(p.x + 14.0 + (i % 2) as f32 * (half + 8.0), y, if i == 4 { p.w - 28.0 } else { half }, CELL_H - 6.0)
}
/// Cancel and Print.
pub fn buttons(w: f32, h: f32) -> (Rect, Rect) {
    let p = panel_rect(w, h);
    let y = p.y + p.h - 50.0;
    (Rect::new(p.x + p.w - 242.0, y, 108.0, 36.0), Rect::new(p.x + p.w - 122.0, y, 108.0, 36.0))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hit {
    Row(usize),
    /// A choice, and which way: its left end goes back.
    Cell(At, isize),
    Cancel, Print, Panel,
}

pub fn hit(w: f32, h: f32, s: &Sheet, x: f32, y: f32) -> Option<Hit> {
    if !panel_rect(w, h).contains(x, y) { return None; }
    let (cancel, print) = buttons(w, h);
    if cancel.contains(x, y) { return Some(Hit::Cancel); }
    if print.contains(x, y) { return Some(Hit::Print); }
    if let Some(i) = (0..CELLS.len()).find(|&i| cell_rect(w, h, i).contains(x, y)) { let r = cell_rect(w, h, i); return Some(Hit::Cell(CELLS[i], if x < r.x + r.w * 0.6 { -1 } else { 1 })); }
    let slot = (0..ROWS).find(|&i| row_rect(w, h, i).contains(x, y));
    Some(slot.map(|i| i + s.first()).filter(|&i| i < s.printers.len()).map_or(Hit::Panel, Hit::Row))
}

pub fn panel(cv: &mut Canvas, f: &mut Fonts, s: &Sheet, accent: Color, w: f32, h: f32) {
    let p = panel_rect(w, h);
    cv.shadow(p.x, p.y + 12.0, p.w, p.h, 18.0, 36.0, BLACK, 0.5);
    cv.fill_rrect(p.x, p.y, p.w, p.h, 18.0, GLASS_TINT, 0.97);
    cv.stroke_rrect(p.x, p.y, p.w, p.h, 18.0, 1.0, WHITE, 0.14);
    f.draw(cv, Face::Semibold, T_TITLE, p.x + 22.0, p.y + 34.0, tr("Print"), ON_GLASS, 1.0, 0.0);
    let name = f.fit(Face::Regular, T_BODY, s.name(), p.w - 44.0, "\u{2026}");
    f.draw(cv, Face::Regular, T_BODY, p.x + 22.0, p.y + 56.0, &name, ON_GLASS_DIM, 1.0, 0.0);
    if s.printers.len() > ROWS {
        f.draw_right(cv, Face::Regular, T_SMALL, p.x + p.w - 22.0, p.y + 34.0, &tf("{} of {}", &[&(s.sel + 1), &s.printers.len()]), ON_GLASS_DIM, 1.0);
    }
    if s.printers.is_empty() {
        let r = row_rect(w, h, 0);
        f.draw(cv, Face::Semibold, T_BODY, r.x + 10.0, r.y + 24.0, tr("No printers yet"), ON_GLASS, 1.0, 0.0);
        f.draw(cv, Face::Regular, T_BODY, r.x + 10.0, r.y + 46.0, tr("An administrator adds them in Settings > Printers."), ON_GLASS_DIM, 1.0, 0.0);
    }
    for (slot, (i, q)) in s.printers.iter().enumerate().skip(s.first()).take(ROWS).enumerate() {
        let r = row_rect(w, h, slot);
        let on = i == s.sel;
        cv.fill_rrect(r.x, r.y, r.w, r.h, 10.0, if on { accent } else { WHITE }, if on { 0.32 } else { 0.05 });
        if on { crate::icons::tick(cv, r.x + 18.0, r.y + r.h * 0.5, 12.0, ON_GLASS, 1.0); }
        let name = f.fit(Face::Semibold, T_BODY, &q.name, 150.0, "\u{2026}");
        f.draw(cv, Face::Semibold, T_BODY, r.x + 36.0, r.y + 25.0, &name, ON_GLASS, 1.0, 0.0);
        let at = f.fit(Face::Regular, T_SMALL, &q.uri, r.w - 210.0, "\u{2026}");
        f.draw_right(cv, Face::Regular, T_SMALL, r.x + r.w - 12.0, r.y + 24.5, &at, ON_GLASS_DIM, 1.0);
    }
    for (i, at) in CELLS.into_iter().enumerate() {
        let r = cell_rect(w, h, i);
        let (on, has) = (s.at == at, s.has(at));
        cv.fill_rrect(r.x, r.y, r.w, r.h, 10.0, WHITE, if on { 0.14 } else if has { 0.08 } else { 0.03 });
        if on { cv.stroke_rrect(r.x, r.y, r.w, r.h, 10.0, 1.5, accent, 0.9); }
        let ink = if has { ON_GLASS } else { ON_GLASS_DIM };
        let y = r.y + 23.0;
        f.draw(cv, Face::Regular, T_BODY, r.x + 12.0, y, Sheet::label(at), ON_GLASS_DIM, if has { 1.0 } else { 0.6 }, 0.0);
        if !has {
            let t = if s.can().is_some() { s.value(at) } else { String::from("\u{2013}") };
            f.draw_right(cv, Face::Regular, T_BODY, r.x + r.w - 12.0, y, &t, ink, 0.6);
            continue;
        }
        if at == At::Pages {
            let t = s.value(at);
            let t = f.fit(Face::Semibold, T_BODY, &t, r.w - 90.0, "\u{2026}");
            f.draw_right(cv, Face::Semibold, T_BODY, r.x + r.w - 14.0, y, &t, ink, 1.0);
            let x = r.x + r.w - 14.0 - f.measure(Face::Semibold, T_BODY, &t, 0.0);
            if on { cv.fill_rect(f.caret_after(cv, Face::Semibold, T_BODY, x, &t) as i32, (r.y + r.h * 0.5 - 8.0) as i32, 1, 16, ON_GLASS, 1.0); }
            continue;
        }
        // The two ends say that there is more both ways.
        let (less, more) = if at == At::Copies { ("\u{2212}", "+") } else { ("\u{2190}", "\u{2192}") };
        let label = f.measure(Face::Regular, T_BODY, Sheet::label(at), 0.0);
        f.draw_right(cv, Face::Regular, T_BODY, r.x + r.w - 11.0, y, more, ON_GLASS_DIM, 1.0);
        f.draw(cv, Face::Regular, T_BODY, r.x + 20.0 + label, y, less, ON_GLASS_DIM, 1.0, 0.0);
        let room = r.w - 68.0 - label;
        let t = f.fit(Face::Semibold, T_BODY, &s.value(at), room, "\u{2026}");
        f.draw_centered(cv, Face::Semibold, T_BODY, r.x + 38.0 + label + room * 0.5, y, &t, ink, 1.0);
    }
    if !s.note().is_empty() {
        let t = f.fit(Face::Regular, T_SMALL, &told(s.note()), p.w - 44.0, "\u{2026}");
        f.draw(cv, Face::Regular, T_SMALL, p.x + 22.0, p.y + p.h - 62.0, &t, if s.msg.is_empty() { ON_GLASS_DIM } else { ROSE }, 1.0, 0.0);
    }
    let (cancel, print) = buttons(w, h);
    let can = !s.printers.is_empty();
    cv.fill_rrect(cancel.x, cancel.y, cancel.w, cancel.h, 10.0, WHITE, 0.10);
    f.draw_centered(cv, Face::Semibold, T_BODY, cancel.x + cancel.w * 0.5, cancel.y + 23.0, tr("Cancel"), ON_GLASS, 1.0);
    cv.fill_rrect(print.x, print.y, print.w, print.h, 10.0, if can { crate::canvas::mix(accent, BLACK, 0.38) } else { WHITE }, if can { 1.0 } else { 0.05 });
    f.draw_centered(cv, Face::Semibold, T_BODY, print.x + print.w * 0.5, print.y + 23.0, tr("Print"), if can { WHITE } else { ON_GLASS_DIM }, 1.0);
    for (at, r) in [(At::Cancel, cancel), (At::Print, print)] { if s.at == at { cv.stroke_rrect(r.x - 2.0, r.y - 2.0, r.w + 4.0, r.h + 4.0, 12.0, 1.5, ON_GLASS, 0.9); } }
}

/// The Print button in a window's title bar (Files with a file chosen, Notes with a file open).
pub fn title_button(w: f32) -> Rect { Rect::new(w - 176.0, TITLE_H * 0.5 - 13.0, 58.0, 26.0) }
pub fn draw_title_button(cv: &mut Canvas, f: &mut Fonts, w: f32, pal: &Pal) { title_bar_button(cv, f, title_button(w), tr("Print"), pal) }
/// The Edit button beside it (Notes with a file open).
pub fn edit_button(w: f32) -> Rect { let r = title_button(w); Rect::new(r.x - r.w - 8.0, r.y, r.w, r.h) }
pub fn draw_edit_button(cv: &mut Canvas, f: &mut Fonts, w: f32, pal: &Pal) { title_bar_button(cv, f, edit_button(w), tr("Edit"), pal) }
fn title_bar_button(cv: &mut Canvas, f: &mut Fonts, r: Rect, name: &str, pal: &Pal) {
    cv.fill_rrect(r.x, r.y, r.w, r.h, 9.0, pal.ink, 0.07);
    f.draw_centered(cv, Face::Semibold, T_BODY, r.x + r.w * 0.5, r.y + 17.5, name, pal.ink2, 1.0);
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::format;

    fn row(i: usize, can: &str) -> PrinterRow { PrinterRow { name: format!("p{i}"), uri: format!("ipp://10.0.0.{i}/"), can: can.into(), ..Default::default() } }

    #[test]
    fn rows_scroll_with_the_choice_and_hits_follow() {
        let mut s = Sheet::new("/home/a/page.txt", (0..9).map(|i| row(i, "")).collect());
        assert_eq!((s.printers.len(), s.name()), (9, "page.txt"));
        let (w, h) = (1280.0, 800.0);
        let r = row_rect(w, h, 2);
        assert_eq!(hit(w, h, &s, r.x + 4.0, r.y + 4.0), Some(Hit::Row(2)));
        s.step(-1);
        assert_eq!(s.sel, 0);
        for _ in 0..20 { s.step(1); }
        assert_eq!(s.sel, 8);
        assert_eq!(hit(w, h, &s, r.x + 4.0, r.y + 4.0), Some(Hit::Row(7)));
        let (c, p) = buttons(w, h);
        assert_eq!((hit(w, h, &s, c.x + 2.0, c.y + 2.0), hit(w, h, &s, p.x + 2.0, p.y + 2.0)), (Some(Hit::Cancel), Some(Hit::Print)));
        assert_eq!(hit(w, h, &s, 5.0, 5.0), None);
        // Nothing to pick: the rows are only the panel, and the choice stays at 0.
        let mut e = Sheet::new("/x", Vec::new());
        e.step(1);
        assert_eq!((e.sel, hit(w, h, &e, r.x + 4.0, r.y + 4.0)), (0, Some(Hit::Panel)));
        // The panel, its rows and its buttons are inside what is presented, also on a small screen.
        for (w, h) in [(1280.0, 800.0), (1024.0, 768.0), (800.0, 600.0)] {
            let (x, p) = (extent(w, h), panel_rect(w, h));
            assert!(p.y > 0.0 && p.y + p.h < h && x.x < p.x && x.y < p.y && x.x + x.w > p.x + p.w && x.y + x.h > p.y + p.h);
            assert!(row_rect(w, h, ROWS - 1).y + ROW_H < cell_rect(w, h, 0).y && cell_rect(w, h, 4).y + CELL_H < buttons(w, h).0.y);
        }
    }

    #[test]
    fn what_is_chosen_is_what_the_printer_can_do() {
        let all = "copies=99 sides=two-sided-long-edge grey pages papers=iso_a4_210x297mm,na_letter_8.5x11in";
        let mut s = Sheet::new("/a.pdf", alloc::vec![row(0, all), row(1, "copies=1"), row(2, "")]);
        let order = |s: &mut Sheet, back: bool| { let mut v = Vec::new(); s.at = At::Printers; for _ in 0..12 { s.go(back); if s.at == At::Printers { break; } v.push(s.at); } v };
        assert_eq!(order(&mut s, false), &ORDER[1..]);
        assert_eq!(order(&mut s, true), ORDER[1..].iter().rev().copied().collect::<Vec<_>>());
        for _ in 0..2 { assert!(s.turn(At::Copies, 1)); }
        assert!(s.turn(At::Paper, 1) && s.turn(At::Colour, 1) && s.turn(At::Sides, -1));
        for c in "2-3,x5".chars() { s.letter(c); }
        assert_eq!(s.options().unwrap().text(), "copies=3 sides=one-sided grey paper=iso_a4_210x297mm pages=2-3,5");
        assert_eq!([At::Copies, At::Paper, At::Sides, At::Colour, At::Pages].map(|a| s.value(a)).join("|"), "3|A4|One side|Greyscale|2-3,5");
        assert!(s.turn(At::Paper, 1) && s.turn(At::Paper, 1) && s.how.paper.is_empty() && s.turn(At::Paper, -1));
        assert_eq!(s.value(At::Paper), "Letter");
        s.how.copies = 99;
        assert!(!s.turn(At::Copies, 1) && s.turn(At::Copies, -1));
        s.pages = "3-1".into();
        assert!(s.options().is_err());
        // Another printer: what it cannot do goes.
        s.at = At::Pages;
        s.step(1);
        assert_eq!((s.options(), s.at), (Ok(Options::default()), At::Printers));
        assert_eq!(order(&mut s, false), [At::Cancel, At::Print]);
        assert!(!s.turn(At::Copies, 1) && !s.letter('1') && !s.asks());
        s.step(1);
        assert!(s.asks() && s.note().starts_with("Asking"));
        // It answers.
        assert!(s.reread(alloc::vec![row(1, "copies=1"), row(2, all)]) && s.chosen().unwrap().name == "p2" && s.has(At::Pages) && s.note().is_empty());
        assert!(!s.reread(alloc::vec![row(1, "copies=1"), row(2, all)]));
    }
}
