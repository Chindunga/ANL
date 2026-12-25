//! The print sheet: opened with Ctrl+P (or the Print button) in Files for the chosen file and in Notes for the open
//! one. It lists the printers the machine knows and hands the file to the one picked. The sheet only asks: the
//! session reads the file with the person's rights and `printd` does the printing.
use crate::canvas::{Canvas, Color};
use crate::desktop::Rect;
use crate::text::{Face, Fonts};
use crate::theme::*;
use alloc::string::String;
use alloc::vec::Vec;

pub const PANEL_W: f32 = 440.0;
pub const ROW_H: f32 = 44.0;
/// Rows shown at once; more scroll with the choice.
pub const ROWS: usize = 6;
const HEAD: f32 = 76.0;
const FOOT: f32 = 62.0;

#[derive(Default)]
pub struct Sheet {
    /// The file to print.
    pub path: String,
    /// The printers, the default first: (name, address).
    pub printers: Vec<(String, String)>,
    pub sel: usize,
    /// Why the last try was refused.
    pub msg: String,
}

impl Sheet {
    /// `lines`: "name<TAB>address", as the provider lists them.
    pub fn new(path: &str, lines: &[String]) -> Sheet {
        let printers = lines.iter().filter_map(|l| l.split_once('\t')).map(|(n, a)| (String::from(n), String::from(a))).collect();
        Sheet { path: String::from(path), printers, sel: 0, msg: String::new() }
    }
    pub fn name(&self) -> &str { self.path.rsplit('/').next().unwrap_or("") }
    pub fn step(&mut self, by: isize) {
        self.sel = self.sel.saturating_add_signed(by).min(self.printers.len().saturating_sub(1));
        self.msg.clear();
    }
    /// The first row on show.
    fn first(&self) -> usize { self.sel.saturating_sub(ROWS - 1) }
    /// Where printer `i` is on a `w` x `h` screen; one that is not on show, where the panel is.
    pub fn row_of(&self, w: f32, h: f32, i: usize) -> Rect {
        match i.checked_sub(self.first()) { Some(slot) if slot < ROWS => row_rect(w, h, slot), _ => panel_rect(w, h) }
    }
}

/// The panel in a `w` x `h` screen: always the same size, so what it covers never changes while it is up.
pub fn panel_rect(w: f32, h: f32) -> Rect {
    let ph = HEAD + ROWS as f32 * ROW_H + FOOT + 22.0;
    Rect::new(((w - PANEL_W) * 0.5) as i32 as f32, ((h - ph) * 0.4) as i32 as f32, PANEL_W, ph)
}
/// The panel with its shadow (for damage).
pub fn extent(w: f32, h: f32) -> Rect { let p = panel_rect(w, h); Rect::new(p.x - 60.0, p.y - 48.0, p.w + 120.0, p.h + 124.0) }
pub fn row_rect(w: f32, h: f32, slot: usize) -> Rect { let p = panel_rect(w, h); Rect::new(p.x + 14.0, p.y + HEAD + slot as f32 * ROW_H, p.w - 28.0, ROW_H - 4.0) }
/// Cancel and Print.
pub fn buttons(w: f32, h: f32) -> (Rect, Rect) {
    let p = panel_rect(w, h);
    let y = p.y + p.h - 50.0;
    (Rect::new(p.x + p.w - 242.0, y, 108.0, 36.0), Rect::new(p.x + p.w - 122.0, y, 108.0, 36.0))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hit { Row(usize), Cancel, Print, Panel }

pub fn hit(w: f32, h: f32, s: &Sheet, x: f32, y: f32) -> Option<Hit> {
    if !panel_rect(w, h).contains(x, y) { return None; }
    let (cancel, print) = buttons(w, h);
    if cancel.contains(x, y) { return Some(Hit::Cancel); }
    if print.contains(x, y) { return Some(Hit::Print); }
    let slot = (0..ROWS).find(|&i| row_rect(w, h, i).contains(x, y));
    Some(slot.map(|i| i + s.first()).filter(|&i| i < s.printers.len()).map_or(Hit::Panel, Hit::Row))
}

pub fn panel(cv: &mut Canvas, f: &mut Fonts, s: &Sheet, accent: Color, w: f32, h: f32) {
    let p = panel_rect(w, h);
    cv.shadow(p.x, p.y + 12.0, p.w, p.h, 18.0, 36.0, BLACK, 0.5);
    cv.fill_rrect(p.x, p.y, p.w, p.h, 18.0, GLASS_TINT, 0.97);
    cv.stroke_rrect(p.x, p.y, p.w, p.h, 18.0, 1.0, WHITE, 0.14);
    f.draw(cv, Face::Semibold, T_TITLE, p.x + 22.0, p.y + 34.0, "Print", ON_GLASS, 1.0, 0.0);
    let name = f.fit(Face::Regular, T_BODY, s.name(), p.w - 44.0, "");
    f.draw(cv, Face::Regular, T_BODY, p.x + 22.0, p.y + 56.0, &name, ON_GLASS_DIM, 1.0, 0.0);
    if s.printers.len() > ROWS {
        f.draw_right(cv, Face::Regular, T_SMALL, p.x + p.w - 22.0, p.y + 34.0, &alloc::format!("{} of {}", s.sel + 1, s.printers.len()), ON_GLASS_DIM, 1.0);
    }
    if s.printers.is_empty() {
        let r = row_rect(w, h, 0);
        f.draw(cv, Face::Semibold, T_BODY, r.x + 10.0, r.y + 24.0, "No printers yet", ON_GLASS, 1.0, 0.0);
        f.draw(cv, Face::Regular, T_BODY, r.x + 10.0, r.y + 46.0, "An admin adds one in the Terminal: print find,", ON_GLASS_DIM, 1.0, 0.0);
        f.draw(cv, Face::Regular, T_BODY, r.x + 10.0, r.y + 64.0, "then print add <name> <number>.", ON_GLASS_DIM, 1.0, 0.0);
    }
    for (slot, (i, (name, at))) in s.printers.iter().enumerate().skip(s.first()).take(ROWS).enumerate() {
        let r = row_rect(w, h, slot);
        let on = i == s.sel;
        cv.fill_rrect(r.x, r.y, r.w, r.h, 10.0, if on { accent } else { WHITE }, if on { 0.32 } else { 0.05 });
        if on { crate::icons::tick(cv, r.x + 18.0, r.y + r.h * 0.5, 12.0, ON_GLASS, 1.0); }
        let name = f.fit(Face::Semibold, T_BODY, name, 130.0, "");
        f.draw(cv, Face::Semibold, T_BODY, r.x + 36.0, r.y + 25.0, &name, ON_GLASS, 1.0, 0.0);
        let at = f.fit(Face::Regular, T_SMALL, at, r.w - 190.0, "");
        f.draw_right(cv, Face::Regular, T_SMALL, r.x + r.w - 12.0, r.y + 24.5, &at, ON_GLASS_DIM, 1.0);
    }
    if !s.msg.is_empty() {
        let t = f.fit(Face::Regular, T_SMALL, &s.msg, p.w - 44.0, "");
        f.draw(cv, Face::Regular, T_SMALL, p.x + 22.0, p.y + p.h - 62.0, &t, ROSE, 1.0, 0.0);
    }
    let (cancel, print) = buttons(w, h);
    let can = !s.printers.is_empty();
    cv.fill_rrect(cancel.x, cancel.y, cancel.w, cancel.h, 10.0, WHITE, 0.10);
    f.draw_centered(cv, Face::Semibold, T_BODY, cancel.x + cancel.w * 0.5, cancel.y + 23.0, "Cancel", ON_GLASS, 1.0);
    cv.fill_rrect(print.x, print.y, print.w, print.h, 10.0, if can { crate::canvas::mix(accent, BLACK, 0.38) } else { WHITE }, if can { 1.0 } else { 0.05 });
    f.draw_centered(cv, Face::Semibold, T_BODY, print.x + print.w * 0.5, print.y + 23.0, "Print", if can { WHITE } else { ON_GLASS_DIM }, 1.0);
}

/// The Print button in a window's title bar (Files with a file chosen, Notes with a file open).
pub fn title_button(w: f32) -> Rect { Rect::new(w - 176.0, TITLE_H * 0.5 - 13.0, 58.0, 26.0) }
pub fn draw_title_button(cv: &mut Canvas, f: &mut Fonts, w: f32, pal: &Pal) { title_bar_button(cv, f, title_button(w), "Print", pal) }
/// The Edit button beside it (Notes with a file open).
pub fn edit_button(w: f32) -> Rect { let r = title_button(w); Rect::new(r.x - r.w - 8.0, r.y, r.w, r.h) }
pub fn draw_edit_button(cv: &mut Canvas, f: &mut Fonts, w: f32, pal: &Pal) { title_bar_button(cv, f, edit_button(w), "Edit", pal) }
fn title_bar_button(cv: &mut Canvas, f: &mut Fonts, r: Rect, name: &str, pal: &Pal) {
    cv.fill_rrect(r.x, r.y, r.w, r.h, 9.0, pal.ink, 0.07);
    f.draw_centered(cv, Face::Semibold, T_BODY, r.x + r.w * 0.5, r.y + 17.5, name, pal.ink2, 1.0);
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::format;

    #[test]
    fn rows_scroll_with_the_choice_and_hits_follow() {
        let lines: Vec<String> = (0..9).map(|i| format!("p{}\tipp://10.0.0.{}/", i, i)).chain([String::from("no tab")]).collect();
        let mut s = Sheet::new("/home/a/page.txt", &lines);
        assert_eq!((s.printers.len(), s.name()), (9, "page.txt"));
        let (w, h) = (1280.0, 800.0);
        let r = row_rect(w, h, 2);
        assert_eq!(hit(w, h, &s, r.x + 4.0, r.y + 4.0), Some(Hit::Row(2)));
        s.step(-1);
        assert_eq!(s.sel, 0);
        for _ in 0..20 { s.step(1); }
        assert_eq!(s.sel, 8);
        assert_eq!(hit(w, h, &s, r.x + 4.0, r.y + 4.0), Some(Hit::Row(5)));
        let (c, p) = buttons(w, h);
        assert_eq!((hit(w, h, &s, c.x + 2.0, c.y + 2.0), hit(w, h, &s, p.x + 2.0, p.y + 2.0)), (Some(Hit::Cancel), Some(Hit::Print)));
        assert_eq!(hit(w, h, &s, 5.0, 5.0), None);
        // Nothing to pick: the rows are only the panel, and the choice stays at 0.
        let mut e = Sheet::new("/x", &[]);
        e.step(1);
        assert_eq!((e.sel, hit(w, h, &e, r.x + 4.0, r.y + 4.0)), (0, Some(Hit::Panel)));
        // The panel, its rows and its buttons are inside what is presented.
        let (x, p) = (extent(w, h), panel_rect(w, h));
        assert!(x.x < p.x && x.y < p.y && x.x + x.w > p.x + p.w && x.y + x.h > p.y + p.h);
        assert!(row_rect(w, h, ROWS - 1).y + ROW_H < buttons(w, h).0.y);
    }
}
