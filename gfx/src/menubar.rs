//! The menus on the bar (File, Edit, View, Go, Window, Help), the one for what is under the pointer, and the list of
//! keys Help shows. What a menu has comes from the window in front; `desktop::menus` makes it and does what is chosen.
use crate::canvas::{Canvas, Color};
use crate::desktop::{App, Rect};
use crate::text::{Face, Fonts};
use crate::theme::*;
use alloc::borrow::Cow;
use alloc::string::String;
use alloc::vec::Vec;

pub const TITLES: [&str; 6] = ["File", "Edit", "View", "Go", "Window", "Help"];
/// In place of one of them: the menu of the other button.
pub const HERE: usize = usize::MAX;
/// The first of a program's own menus (`progmenu`), which stand in place of the first four.
pub const OWN: usize = 100;
const ROW_H: f32 = 26.0;
/// Above an item that begins a new part.
const GAP: f32 = 9.0;
const PAD: f32 = 6.0;
/// Room for a tick on the left.
const LEFT: f32 = 30.0;
/// The longest name an item shows, and the longest keys of a program's.
const NAME_MAX: f32 = 280.0;
const KEYS_MAX: f32 = 130.0;

/// What an item does.
#[derive(Clone, PartialEq)]
pub enum Cmd {
    /// Of a program's own: which menu, and which item.
    Own(usize, usize),
    /// How Files shows folders.
    Files(crate::filelist::View),
    NewText, File(crate::filesheet::Ask), Open, Glance, EditFile, EditNotes, Wallpaper, Print, Trash, PutBack, Undo, Redo, Cut, Copy, Paste, SelectAll, CopyPath, CopyAll, Clear, Tasks(crate::task_manager::View), Dark, Zoom(i8), Smooth,
    Up, Folder(&'static str), App(App), Page(usize), Minimise, Maximise, Half(bool), Move, Size, Close, Next, Window(App), Shelf(crate::chrome::ShelfItem, crate::desktop::Do), Find, Keys, Notifications, Wifi, Volume, Lock, SignOut, Shot(crate::desktop::Shot), Desk(crate::desktop::desks::To),
}

#[derive(Clone)]
pub struct Item {
    /// The English name (tests and the log). A window's title is not in it.
    pub name: &'static str,
    pub text: String,
    /// The keys that do the same.
    pub keys: Cow<'static, str>,
    pub cmd: Cmd,
    pub on: bool,
    pub tick: bool,
    /// It begins a new part of the menu.
    pub part: bool,
}

impl Item {
    pub fn new(name: &'static str, cmd: Cmd) -> Item { Item { name, text: String::from(tr(name)), keys: Cow::Borrowed(""), cmd, on: true, tick: false, part: false } }
    pub fn keys(mut self, k: impl Into<Cow<'static, str>>) -> Item { self.keys = k.into(); self }
    pub fn on(mut self, on: bool) -> Item { self.on = on; self }
    pub fn tick(mut self, t: bool) -> Item { self.tick = t; self }
    pub fn part(mut self) -> Item { self.part = true; self }
}

/// An open menu.
pub struct Menu {
    /// Which of [`TITLES`], from [`OWN`] on, or [`HERE`]; what it is called, and where its title is on the bar.
    pub title: usize,
    pub name: String,
    pub spot: Rect,
    /// The display it shows on (0 the primary).
    pub on: usize,
    pub items: Vec<Item>,
    pub sel: Option<usize>,
    /// The window it was made for.
    pub front: Option<App>,
    pub panel: Rect,
    /// The button that opened it is still down: letting go over an item chooses that.
    pub held: bool,
}

impl Menu {
    /// `items` under the title `name` at `spot`, on a screen of `w` x `h`. Items there is no room for are left out. In a
    /// language from the `right` its right edge is the title's.
    pub fn new(f: &mut Fonts, title: usize, name: String, spot: Rect, mut items: Vec<Item>, front: Option<App>, w: f32, h: f32, right: bool) -> Menu {
        let top = BAR_H + 4.0;
        let (pw, high) = Menu::fit(f, &mut items, h - 8.0 - top);
        Menu { title, name, spot, on: 0, items, sel: None, front, panel: Rect::new(if right { (spot.x + spot.w - pw).max(8.0).min(w - pw) } else { spot.x.min(w - pw - 8.0).max(0.0) }, top, pw, high), held: false }
    }

    /// `items` for what is called `name` and is at (`x`, `y`): beside that point, inside `room`, which is on display `on`.
    pub fn here(f: &mut Fonts, name: String, (x, y): (f32, f32), mut items: Vec<Item>, front: Option<App>, on: usize, room: Rect, from_right: bool) -> Menu {
        let (pw, high) = Menu::fit(f, &mut items, room.h);
        let (right, low) = (room.x + room.w, room.y + room.h);
        let px = if from_right { if x - pw >= room.x { x - pw } else { x } } else if x + pw <= right { x } else { x - pw };
        let panel = Rect::new(px.min(right - pw).max(room.x), y.min(low - high).max(room.y), pw, high).snap();
        Menu { title: HERE, name, spot: Rect::new(panel.x, panel.y, 0.0, 0.0), on, items, sel: None, front, panel, held: false }
    }

    /// Cuts what the items say to what a menu shows, and leaves out those that do not fit into `room` below each other.
    /// How wide and high the menu is.
    fn fit(f: &mut Fonts, items: &mut Vec<Item>, room: f32) -> (f32, f32) {
        let mut wide = 150f32;
        for it in items.iter_mut() {
            it.text = f.fit(Face::Regular, T_BODY, &it.text, NAME_MAX, "\u{2026}");
            if let Cow::Owned(k) = &mut it.keys { *k = f.fit(Face::Regular, T_SMALL, k, KEYS_MAX, "\u{2026}"); }
            let keys = if it.keys.is_empty() { 0.0 } else { f.measure(Face::Regular, T_SMALL, &it.keys, 0.0) + 28.0 };
            wide = wide.max(f.measure(Face::Regular, T_BODY, &it.text, 0.0) + keys);
        }
        let (mut high, mut n) = (2.0 * PAD, 0);
        for (i, it) in items.iter().enumerate() {
            let more = ROW_H + if it.part && i > 0 { GAP } else { 0.0 };
            if high + more > room { break; }
            high += more;
            n += 1;
        }
        items.truncate(n);
        ((wide + LEFT + 16.0 + 2.0 * PAD) as i32 as f32, high)
    }

    /// Where item `i` is.
    pub fn row(&self, i: usize) -> Rect {
        let gaps = self.items.iter().take(i + 1).skip(1).filter(|it| it.part).count();
        Rect::new(self.panel.x + PAD, self.panel.y + PAD + i as f32 * ROW_H + gaps as f32 * GAP, self.panel.w - 2.0 * PAD, ROW_H)
    }

    pub fn at(&self, x: f32, y: f32) -> Option<usize> { (0..self.items.len()).find(|&i| self.row(i).contains(x, y)) }

    /// The next item that can be chosen from the one the keyboard is on, `back` for the one before; around the ends.
    pub fn step(&self, back: bool) -> Option<usize> {
        let n = self.items.len();
        let from = self.sel.unwrap_or(if back { 0 } else { n.saturating_sub(1) });
        (1..=n).map(|k| if back { (from + n * 2 - k) % n } else { (from + k) % n }).find(|&i| self.items[i].on)
    }

    /// The next item that begins with this letter.
    pub fn typed(&self, c: char) -> Option<usize> {
        let n = self.items.len();
        let low = |c: char| c.to_lowercase().next();
        let from = self.sel.map_or(0, |s| s + 1);
        (0..n).map(|k| (from + k) % n).find(|&i| self.items[i].on && self.items[i].text.chars().next().and_then(low) == low(c))
    }

    /// Everything it covers, shadow and title included (for damage).
    pub fn extent(&self) -> Rect {
        let p = self.panel.with_shadow(MENU_SHADOW.0, MENU_SHADOW.1);
        if self.title == HERE { return p; }
        let (x0, x1) = (p.x.min(self.spot.x), (p.x + p.w).max(self.spot.x + self.spot.w));
        Rect::new(x0, 0.0, x1 - x0, p.y + p.h)
    }

    /// `by`: how far its display is on the canvas from where it is on the desktop. From the `right`: turned round in its place.
    pub fn draw(&self, cv: &mut Canvas, f: &mut Fonts, accent: Color, by: (i32, i32), right: bool) {
        let w = cv.w;
        cv.turned(if right { w } else { 0 }, |cv| self.draw_from(cv, f, accent, by));
    }
    fn draw_from(&self, cv: &mut Canvas, f: &mut Fonts, accent: Color, by: (i32, i32)) {
        let (w, turned) = (cv.w as f32, cv.is_turned());
        let there = |r: Rect| if turned { Rect::new(w - r.x - r.w, r.y, r.w, r.h) } else { r };
        let by = |r: Rect| there(Rect::new(r.x + by.0 as f32, r.y + by.1 as f32, r.w, r.h));
        let (s, p) = (there(self.spot), by(self.panel));
        if self.title != HERE { cv.fill_rrect(s.x, s.y + 4.0, s.w, s.h - 8.0, 7.0, WHITE, 0.18); }
        cv.shadow(p.x, p.y + MENU_SHADOW.0, p.w, p.h, 12.0, MENU_SHADOW.1, BLACK, 0.42);
        cv.panel(p.x, p.y, p.w, p.h, 12.0, 0.97, 0.16);
        for (i, it) in self.items.iter().enumerate() {
            let r = by(self.row(i));
            if it.part && i > 0 { cv.fill_rect((r.x + 8.0) as i32, (r.y - GAP * 0.5) as i32, (r.w - 16.0) as i32, 1, WHITE, 0.14); }
            if self.sel == Some(i) { cv.fill_rrect(r.x, r.y, r.w, r.h, 7.0, accent, 0.38); }
            let a = if it.on { 1.0 } else { 0.5 };
            if it.tick { crate::icons::tick(cv, r.x + 14.0, r.y + r.h * 0.5, 12.0, ON_GLASS, a); }
            let base = r.y + r.h * 0.5 + 4.5;
            f.draw(cv, Face::Regular, T_BODY, r.x + LEFT - PAD, base, &it.text, ON_GLASS, a, 0.0);
            if !it.keys.is_empty() {
                let kw = f.measure(Face::Regular, T_SMALL, &it.keys, 0.0);
                f.draw(cv, Face::Regular, T_SMALL, r.x + r.w - 10.0 - kw, base, &it.keys, ON_GLASS, if it.on { 0.66 } else { a }, 0.0);
            }
        }
    }
}

/// The shadows of a menu and of the list of keys: how far below them, and how soft.
const MENU_SHADOW: (f32, f32) = (10.0, 24.0);
const KEYS_SHADOW: (f32, f32) = (12.0, 28.0);

/// The list of keys: how far apart its rows are, and what is above and below them.
const KEY_STEP: f32 = 27.0;
const KEYS_HEAD: f32 = 52.0;
const KEYS_FOOT: f32 = 44.0;
/// So many rows show on the lowest screen.
pub const KEY_ROWS_LEAST: usize = 6;

/// How many of `n` rows show at a time on a screen `h` high.
pub fn keys_shown(h: f32, n: usize) -> usize { n.min((((h - BAR_H - 40.0 - KEYS_HEAD - KEYS_FOOT) / KEY_STEP) as usize).clamp(KEY_ROWS_LEAST, 22)) }

/// Where the list of keys is, on a screen of `w` x `h`: always as large as it can be, whatever is in it.
pub fn keys_rect(w: f32, h: f32) -> Rect {
    let (pw, ph) = (620f32.min(w - 16.0), KEYS_HEAD + keys_shown(h, usize::MAX) as f32 * KEY_STEP + KEYS_FOOT);
    Rect::new(((w - pw) * 0.5) as i32 as f32, ((h - ph) * 0.42).max(BAR_H + 4.0) as i32 as f32, pw, ph)
}
/// With its shadow.
pub fn keys_extent(w: f32, h: f32) -> Rect { keys_rect(w, h).with_shadow(KEYS_SHADOW.0, KEYS_SHADOW.1) }
/// The `i`th row that shows.
pub fn keys_row(w: f32, h: f32, i: usize) -> Rect { let p = keys_rect(w, h); Rect::new(p.x + 10.0, p.y + KEYS_HEAD + i as f32 * KEY_STEP, p.w - 28.0, KEY_STEP) }

/// A row of it as it is drawn. `own`: the person chose its keys; `fixed`: nobody can.
pub struct KeyRow { pub what: String, pub keys: String, pub sel: bool, pub own: bool, pub fixed: bool, pub waiting: bool }

/// `at`: the first row, and how many there are in all. `foot`: what can be done, or (`warns`) why something was not.
#[allow(clippy::too_many_arguments)]
pub fn keys_panel(cv: &mut Canvas, f: &mut Fonts, rows: &[KeyRow], at: (usize, usize), foot: &str, warns: bool, accent: Color, w: f32, h: f32) {
    let p = keys_rect(w, h);
    cv.shadow(p.x, p.y + KEYS_SHADOW.0, p.w, p.h, 16.0, KEYS_SHADOW.1, BLACK, 0.45);
    cv.panel(p.x, p.y, p.w, p.h, 16.0, 0.97, 0.16);
    f.draw(cv, Face::Semibold, T_TITLE, p.x + 22.0, p.y + 34.0, tr("Keyboard Shortcuts"), ON_GLASS, 1.0, 0.0);
    for (i, row) in rows.iter().enumerate() {
        let r = keys_row(w, h, i);
        if row.sel { cv.fill_rrect(r.x, r.y, r.w, r.h, 7.0, accent, if row.waiting { 0.55 } else { 0.30 }); }
        let base = r.y + r.h * 0.5 + 4.5;
        let keys = f.fit(Face::Semibold, T_BODY, &row.keys, r.w * 0.5, "\u{2026}");
        let kw = f.measure(Face::Semibold, T_BODY, &keys, 0.0);
        // Those of one's own are marked with a dot.
        if row.own && !row.waiting { cv.fill_rrect(r.x + r.w - 12.0, r.y + r.h * 0.5 - 3.0, 6.0, 6.0, 3.0, accent, 1.0); }
        f.draw(cv, Face::Semibold, T_BODY, r.x + r.w - 20.0 - kw, base, &keys, ON_GLASS, if row.fixed { 0.55 } else { 1.0 }, 0.0);
        let what = f.fit(Face::Regular, T_BODY, &row.what, r.w - kw - 44.0, "\u{2026}");
        f.draw(cv, Face::Regular, T_BODY, r.x + 12.0, base, &what, ON_GLASS, if row.fixed { 0.62 } else { 0.92 }, 0.0);
    }
    // How far down the list this is.
    if at.1 > rows.len() {
        let (y0, room) = (p.y + KEYS_HEAD, rows.len() as f32 * KEY_STEP);
        let (from, len) = (room * at.0 as f32 / at.1 as f32, room * rows.len() as f32 / at.1 as f32);
        cv.fill_rrect(p.x + p.w - 12.0, y0 + from, 4.0, len, 2.0, WHITE, 0.35);
    }
    let foot = f.fit(Face::Regular, T_SMALL, foot, p.w - 44.0, "\u{2026}");
    f.draw(cv, if warns { Face::Semibold } else { Face::Regular }, T_SMALL, p.x + 22.0, p.y + p.h - 17.0, &foot, ON_GLASS, if warns { 1.0 } else { 0.7 }, 0.0);
}

/// The menus' places on a bar `w` wide, with the name `app` of what is in front and the clock in the middle. The name
/// as it fits comes first; menus there is no room for are left out.
pub fn places(f: &mut Fonts, app: &str, clock: &str, which: Vec<(usize, String)>, w: f32) -> (String, Vec<(usize, Rect, String)>) {
    let x0 = crate::chrome::BAR_NAME_X;
    // The dot for new notifications is on the clock's right; on its left some room is enough.
    let end = w * 0.5 - f.measure(Face::Semibold, T_BODY, clock, 0.0) * 0.5 - 12.0;
    let widths: Vec<f32> = which.iter().map(|t| f.measure(Face::Regular, T_BODY, &t.1, 0.0)).collect();
    let total = |gap: f32| widths.iter().map(|w| w + gap).sum::<f32>();
    let name = f.measure(Face::Semibold, T_BODY, app, 0.0).min(180.0);
    // The menus move together before the name is shortened, and the name is shortened before a menu is left out.
    let fits = |name: f32, gaps: &[f32]| gaps.iter().copied().find(|&g| x0 + name + total(g) <= end);
    let gap = fits(name, &[18.0, 14.0, 10.0]).or_else(|| fits(name.min(70.0), &[18.0, 14.0])).unwrap_or(10.0);
    let app = f.fit(Face::Semibold, T_BODY, app, (end - x0 - total(gap)).clamp(40.0, 180.0), "\u{2026}");
    let mut x = x0 + f.measure(Face::Semibold, T_BODY, &app, 0.0) + gap;
    let mut out = Vec::new();
    for ((t, name), &tw) in which.into_iter().zip(&widths) {
        if x + tw > end { break; }
        out.push((t, Rect::new(x - gap * 0.5, 0.0, tw + gap, BAR_H), name));
        x += tw + gap;
    }
    (app, out)
}
