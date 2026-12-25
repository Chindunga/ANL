//! Notification centre and window switcher (roadmap 11.3).
//!
//! Every toast the desktop shows is kept here, newest first, up to [`HISTORY_MAX`]. Do Not Disturb keeps
//! notifications out of sight (they still land in the history); warnings, such as a program that stopped,
//! are shown anyway. A notification can carry one recovery action: reopening the program that stopped.
//! The panel opens from the clock on the bar.
//!
//! The switcher is the overlay Alt+Tab shows: one tile per open window, each with a live preview, the window
//! that will come forward highlighted. It goes by itself a moment after the last Alt+Tab.

use crate::canvas::{mix, Canvas, Color};
use crate::desktop::Rect;
use crate::icons::{self, AppIcon};
use crate::text::{Face, Fonts};
use crate::theme::*;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

pub const HISTORY_MAX: usize = 30;
pub const PANEL_W: f32 = 380.0;
pub const ROW_H: f32 = 66.0;
pub const PANEL_ROWS: usize = 7;
/// How long the switcher stays after the last Alt+Tab.
pub const SWITCHER_MS: u64 = 1200;

/// One remembered notification. `reopen`: the program a "Reopen" button starts again.
#[derive(Clone, Debug, PartialEq)]
pub struct Note { pub title: String, pub body: String, pub warn: bool, pub at: String, pub reopen: Option<String> }

#[derive(Default)]
pub struct Centre {
    pub notes: VecDeque<Note>,
    pub dnd: bool,
    pub open: bool,
    /// The first notification the panel shows.
    pub top: usize,
    /// Notifications that arrived since the panel was last opened (the bar shows a dot).
    pub unread: usize,
    /// Toasts Do Not Disturb kept out of sight since start.
    pub quieted: u64,
    /// The keyboard is in the panel: at Do Not Disturb (0), Clear (1), or a notification (2 and on).
    pub at: Option<usize>,
}

/// Before the notifications in the panel.
pub const CONTROLS: usize = 2;

impl Centre {
    /// Remembers a notification; true when it should also be shown as a toast now.
    pub fn push(&mut self, n: Note) -> bool {
        let show = !self.dnd || n.warn;
        if !show { self.quieted += 1; }
        self.notes.push_front(n);
        self.notes.truncate(HISTORY_MAX);
        if !self.open { self.unread += 1; }
        show
    }
    pub fn clear(&mut self) { self.notes.clear(); self.unread = 0; self.top = 0; }
    /// Moves what the panel shows down by `n`, or up. Whether it moved.
    pub fn scroll(&mut self, n: isize) -> bool {
        let to = self.top.saturating_add_signed(n).min(self.notes.len().saturating_sub(PANEL_ROWS));
        core::mem::replace(&mut self.top, to) != to
    }
    /// How many places the keyboard can be at: the panel's own controls, and a row for each notification.
    pub fn stops(&self) -> usize { CONTROLS + self.notes.len() }
    /// Moves the keyboard to control `to` of the panel, as far as there is one, and shows it.
    pub fn go(&mut self, to: usize) {
        let to = to.min(self.stops() - 1);
        self.at = Some(to);
        if let Some(i) = to.checked_sub(CONTROLS) {
            if i < self.top { self.top = i; }
            if i >= self.top + PANEL_ROWS { self.top = i + 1 - PANEL_ROWS; }
        }
    }
    /// The program to start again for row `i` (the row goes: its action is done).
    pub fn take_reopen(&mut self, i: usize) -> Option<String> {
        let prog = self.notes.get(i)?.reopen.clone()?;
        self.notes.remove(i);
        self.scroll(0);
        Some(prog)
    }
    /// The newest row with a reopen action.
    pub fn latest_reopen(&self) -> Option<usize> { self.notes.iter().position(|n| n.reopen.is_some()) }
    /// For `notifications` in the Terminal.
    pub fn lines(&self) -> Vec<String> {
        let mut v = alloc::vec![format!("notifications: {} kept, do not disturb {}{}", self.notes.len(), if self.dnd { "on" } else { "off" },
            if self.quieted > 0 { format!(", {} kept quiet", self.quieted) } else { String::new() })];
        for (i, n) in self.notes.iter().enumerate() {
            let body = if n.body.is_empty() { String::new() } else { format!(" \u{2014} {}", n.body) };
            let act = n.reopen.as_ref().map(|p| format!("  [reopen {}]", p)).unwrap_or_default();
            v.push(format!("  {:>2}. {}  {}{}{}{}", i + 1, n.at, if n.warn { "! " } else { "" }, n.title, body, act));
        }
        v
    }
}

// ---------------------------------------------------------------- panel layout

pub fn panel_rect(w: f32) -> Rect { Rect::new(w - PANEL_W - WINDOW_MARGIN - 4.0, BAR_H + 8.0, PANEL_W, 58.0 + PANEL_ROWS as f32 * ROW_H + 12.0) }
pub fn clear_rect(w: f32) -> Rect { let p = panel_rect(w); Rect::new(p.x + p.w - 72.0, p.y + 16.0, 58.0, 26.0) }
pub fn dnd_rect(w: f32) -> Rect { let p = panel_rect(w); Rect::new(p.x + p.w - 72.0 - 142.0, p.y + 16.0, 134.0, 26.0) }
pub fn row_rect(w: f32, i: usize) -> Rect { let p = panel_rect(w); Rect::new(p.x + 12.0, p.y + 58.0 + i as f32 * ROW_H, p.w - 24.0, ROW_H - 6.0) }
pub fn reopen_rect(w: f32, i: usize) -> Rect { let r = row_rect(w, i); Rect::new(r.x + r.w - 84.0, r.y + r.h - 30.0, 74.0, 24.0) }
/// The clock on the bar: a click opens or closes the panel.
pub fn clock_rect(w: f32) -> Rect { Rect::new(w * 0.5 - 70.0, 0.0, 140.0, BAR_H) }
/// What the panel covers, its shadow included (for damage).
/// The shadow of the panel and of the switcher: how far below them, and how soft.
const SHADOW: (f32, f32) = (14.0, 30.0);
pub fn panel_extent(w: f32) -> Rect { panel_rect(w).with_shadow(SHADOW.0, SHADOW.1) }

/// Where a control of the panel is ([`Centre::at`]); one that is scrolled away, the panel.
pub fn control_rect(w: f32, c: &Centre, at: usize) -> Rect {
    match at {
        0 => dnd_rect(w),
        1 => clear_rect(w),
        n => match (n - CONTROLS).checked_sub(c.top) { Some(slot) if slot < PANEL_ROWS => row_rect(w, slot), _ => panel_rect(w) },
    }
}

pub fn panel(cv: &mut Canvas, f: &mut Fonts, c: &Centre, accent: Color, w: f32) {
    rows(cv, f, c, accent, w);
    if let Some(at) = c.at {
        let r = control_rect(w, c, at);
        cv.stroke_rrect(r.x - 2.0, r.y - 2.0, r.w + 4.0, r.h + 4.0, 14.0, 2.0, WHITE, 1.0);
    }
}

fn rows(cv: &mut Canvas, f: &mut Fonts, c: &Centre, accent: Color, w: f32) {
    let p = panel_rect(w);
    cv.shadow(p.x, p.y + SHADOW.0, p.w, p.h, 20.0, SHADOW.1, BLACK, 0.50);
    cv.fill_rrect(p.x, p.y, p.w, p.h, 20.0, GLASS_TINT, 0.95);
    cv.stroke_rrect(p.x, p.y, p.w, p.h, 20.0, 1.0, WHITE, 0.14);
    f.draw(cv, Face::Semibold, T_TITLE, p.x + 18.0, p.y + 35.0, "Notifications", ON_GLASS, 1.0, 0.0);
    let d = dnd_rect(w);
    cv.fill_rrect(d.x, d.y, d.w, d.h, 13.0, if c.dnd { accent } else { WHITE }, if c.dnd { 0.85 } else { 0.10 });
    icons::moon(cv, d.x + 16.0, d.y + 13.0, 11.0, if c.dnd { BLACK } else { ON_GLASS }, 0.9);
    f.draw(cv, Face::Semibold, T_SMALL, d.x + 28.0, d.y + 17.5, "Do Not Disturb", if c.dnd { BLACK } else { ON_GLASS }, 1.0, 0.0);
    let k = clear_rect(w);
    cv.fill_rrect(k.x, k.y, k.w, k.h, 13.0, WHITE, 0.10);
    f.draw_centered(cv, Face::Semibold, T_SMALL, k.x + k.w * 0.5, k.y + 17.5, "Clear", ON_GLASS, 1.0);
    if c.notes.is_empty() {
        f.draw_centered(cv, Face::Regular, T_BODY, p.x + p.w * 0.5, p.y + 58.0 + 2.0 * ROW_H, "No notifications", ON_GLASS_DIM, 1.0);
        if c.dnd { f.draw_centered(cv, Face::Regular, T_SMALL, p.x + p.w * 0.5, p.y + 80.0 + 2.0 * ROW_H, "Do Not Disturb keeps new ones quiet; warnings still show", ON_GLASS_DIM, 0.9); }
        return;
    }
    for (i, n) in c.notes.iter().skip(c.top).take(PANEL_ROWS).enumerate() {
        let r = row_rect(w, i);
        cv.fill_rrect(r.x, r.y, r.w, r.h, 12.0, WHITE, 0.07);
        let dot = if n.warn { ROSE } else { accent };
        cv.fill_circle(r.x + 16.0, r.y + 20.0, 4.0, dot, 1.0);
        let room = r.w - 40.0 - 54.0;
        let title = f.fit(Face::Semibold, T_BODY, &n.title, room, "\u{2026}");
        f.draw(cv, Face::Semibold, T_BODY, r.x + 30.0, r.y + 24.0, &title, ON_GLASS, 1.0, 0.0);
        f.draw_right(cv, Face::Regular, T_LABEL, r.x + r.w - 12.0, r.y + 22.0, &n.at, ON_GLASS_DIM, 1.0);
        let body_room = if n.reopen.is_some() { r.w - 40.0 - 92.0 } else { r.w - 44.0 };
        let body = f.fit(Face::Regular, T_SMALL, &n.body, body_room, "\u{2026}");
        f.draw(cv, Face::Regular, T_SMALL, r.x + 30.0, r.y + 44.0, &body, ON_GLASS_DIM, 1.0, 0.0);
        if n.reopen.is_some() {
            let b = reopen_rect(w, i);
            cv.fill_rrect(b.x, b.y, b.w, b.h, 12.0, accent, 0.9);
            f.draw_centered(cv, Face::Semibold, T_SMALL, b.x + b.w * 0.5, b.y + 16.5, "Reopen", BLACK, 1.0);
        }
    }
    if c.notes.len() > PANEL_ROWS {
        let below = c.notes.len().saturating_sub(c.top + PANEL_ROWS);
        let t = match (c.top, below) { (0, n) => format!("{} older", n), (n, 0) => format!("{} newer", n), (a, b) => format!("{} newer \u{b7} {} older", a, b) };
        f.draw_centered(cv, Face::Regular, T_LABEL, p.x + p.w * 0.5, p.y + p.h - 4.0, &t, ON_GLASS_DIM, 1.0);
    }
}

// ---------------------------------------------------------------- switcher

pub const TILE_W: f32 = 176.0;
pub const TILE_H: f32 = 138.0;
const TILE_GAP: f32 = 12.0;

/// One window in the switcher: icon, title, and its picture (the window's last drawn body), if any.
pub struct Tile<'a> { pub icon: AppIcon, pub title: String, pub pixels: Option<&'a Canvas> }

/// How many tiles fit on one row of a screen `w` wide.
pub fn per_row(w: f32) -> usize { (((w - 80.0) + TILE_GAP) / (TILE_W + TILE_GAP)).max(1.0) as usize }

/// The switcher's rectangle for `n` tiles.
pub fn switcher_rect(w: f32, h: f32, n: usize) -> Rect {
    let cols = n.clamp(1, per_row(w));
    let rows = n.max(1).div_ceil(cols);
    let pw = cols as f32 * (TILE_W + TILE_GAP) - TILE_GAP + 32.0;
    let ph = rows as f32 * (TILE_H + TILE_GAP) - TILE_GAP + 32.0;
    Rect::new(libm::roundf((w - pw) * 0.5), libm::roundf((h - ph) * 0.5), pw, ph)
}
pub fn switcher_extent(w: f32, h: f32, n: usize) -> Rect { switcher_rect(w, h, n).with_shadow(SHADOW.0, SHADOW.1) }

/// Fits `src` into `r`, letterboxed (nearest sample).
fn picture(cv: &mut Canvas, src: &Canvas, r: Rect) {
    if src.w == 0 || src.h == 0 { return; }
    let scale = (r.w / src.w as f32).min(r.h / src.h as f32);
    let (w, h) = ((src.w as f32 * scale) as usize, (src.h as f32 * scale) as usize);
    if w == 0 || h == 0 { return; }
    let (x, y) = ((r.x + (r.w - w as f32) * 0.5) as i32, (r.y + (r.h - h as f32) * 0.5) as i32);
    for dy in 0..h {
        let sy = (dy * src.h + src.h / 2) / h;
        for dx in 0..w {
            let sx = (dx * src.w + src.w / 2) / w;
            cv.blend(x + dx as i32, y + dy as i32, src.px[sy * src.w + sx], 1.0);
        }
    }
}

pub fn switcher(cv: &mut Canvas, f: &mut Fonts, tiles: &[Tile], sel: usize, accent: Color, w: f32, h: f32) {
    let r = switcher_rect(w, h, tiles.len());
    cv.shadow(r.x, r.y + SHADOW.0, r.w, r.h, 22.0, SHADOW.1, BLACK, 0.5);
    cv.fill_rrect(r.x, r.y, r.w, r.h, 22.0, GLASS_TINT, 0.94);
    cv.stroke_rrect(r.x, r.y, r.w, r.h, 22.0, 1.0, WHITE, 0.14);
    let cols = per_row(w).min(tiles.len().max(1));
    for (i, t) in tiles.iter().enumerate() {
        let (cx, cy) = ((i % cols) as f32, (i / cols) as f32);
        let x = r.x + 16.0 + cx * (TILE_W + TILE_GAP);
        let y = r.y + 16.0 + cy * (TILE_H + TILE_GAP);
        if i == sel {
            cv.fill_rrect(x - 4.0, y - 4.0, TILE_W + 8.0, TILE_H + 8.0, 14.0, accent, 0.30);
            cv.stroke_rrect(x - 4.0, y - 4.0, TILE_W + 8.0, TILE_H + 8.0, 14.0, 2.0, accent, 1.0);
        }
        let pane = Rect::new(x + 6.0, y + 6.0, TILE_W - 12.0, TILE_H - 40.0);
        cv.fill_rrect(pane.x, pane.y, pane.w, pane.h, 8.0, mix(GLASS_TINT, WHITE, 0.08), 1.0);
        match t.pixels { Some(src) => picture(cv, src, pane), None => icons::app(cv, t.icon, pane.x + pane.w * 0.5, pane.y + pane.h * 0.5, 40.0) }
        icons::app(cv, t.icon, x + 16.0, y + TILE_H - 17.0, 18.0);
        let title = f.fit(if i == sel { Face::Semibold } else { Face::Regular }, T_SMALL, &t.title, TILE_W - 40.0, "\u{2026}");
        f.draw(cv, if i == sel { Face::Semibold } else { Face::Regular }, T_SMALL, x + 30.0, y + TILE_H - 13.0, &title, ON_GLASS, 1.0, 0.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(t: &str, warn: bool, reopen: Option<&str>) -> Note {
        Note { title: t.into(), body: String::new(), warn, at: "12:00".into(), reopen: reopen.map(String::from) }
    }

    #[test]
    fn history_is_newest_first_bounded_and_counts_unread() {
        let mut c = Centre::default();
        for i in 0..HISTORY_MAX + 5 { assert!(c.push(note(&format!("n{}", i), false, None))); }
        assert_eq!(c.notes.len(), HISTORY_MAX);
        assert_eq!(c.notes[0].title, format!("n{}", HISTORY_MAX + 4));
        assert_eq!(c.unread, HISTORY_MAX + 5);
        c.clear();
        assert!(c.notes.is_empty() && c.unread == 0);
    }

    #[test]
    fn do_not_disturb_quiets_all_but_warnings() {
        let mut c = Centre { dnd: true, ..Default::default() };
        assert!(!c.push(note("quiet", false, None)));
        assert!(c.push(note("stopped", true, Some("demo"))));
        assert_eq!((c.notes.len(), c.quieted), (2, 1));
        assert!(c.lines()[0].contains("do not disturb on, 1 kept quiet"));
    }

    #[test]
    fn reopen_actions_are_taken_once() {
        let mut c = Centre::default();
        c.push(note("a", false, None));
        c.push(note("demo quit", true, Some("demo")));
        c.push(note("b", false, None));
        assert_eq!(c.latest_reopen(), Some(1));
        assert_eq!(c.take_reopen(0), None);
        assert_eq!(c.take_reopen(1).as_deref(), Some("demo"));
        assert_eq!(c.latest_reopen(), None);
        assert!(c.lines().iter().all(|l| !l.contains("[reopen")));
    }

    #[test]
    fn layout_stays_on_screen_and_below_the_bar() {
        for w in [800.0, 1280.0, 1920.0] {
            let p = panel_rect(w);
            assert!(p.x > 0.0 && p.x + p.w < w && p.y > BAR_H);
            assert!(row_rect(w, PANEL_ROWS - 1).y + ROW_H <= p.y + p.h);
            let r = reopen_rect(w, 0);
            assert!(row_rect(w, 0).contains(r.x + 1.0, r.y + 1.0));
            assert!(!dnd_rect(w).contains(clear_rect(w).x + 1.0, clear_rect(w).y + 1.0));
            for n in [1, 3, 9, 20] {
                let s = switcher_rect(w, 800.0, n);
                assert!(s.x >= 0.0 && s.x + s.w <= w);
            }
        }
    }
}
