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
    NewText, File(crate::filesheet::Ask), Open, EditFile, EditNotes, Wallpaper, Print, Trash, PutBack, Undo, Redo, Cut, Copy, Paste, SelectAll, CopyPath, CopyAll, Clear, Tasks(crate::task_manager::View), Dark, Zoom(i8),
    Up, Folder(&'static str), App(App), Page(usize), Minimise, Maximise, Half(bool), Move, Size, Close, Next, Window(App), Find, Keys, Notifications, Wifi, Lock, Shot(crate::desktop::Shot), Desk(crate::desktop::desks::To),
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
    pub fn keys(mut self, k: &'static str) -> Item { self.keys = Cow::Borrowed(k); self }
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
    /// `items` under the title `name` at `spot`, on a screen of `w` x `h`. Items there is no room for are left out.
    pub fn new(f: &mut Fonts, title: usize, name: String, spot: Rect, mut items: Vec<Item>, front: Option<App>, w: f32, h: f32) -> Menu {
        let top = BAR_H + 4.0;
        let (pw, high) = Menu::fit(f, &mut items, h - 8.0 - top);
        Menu { title, name, spot, on: 0, items, sel: None, front, panel: Rect::new(spot.x.min(w - pw - 8.0).max(0.0), top, pw, high), held: false }
    }

    /// `items` for what is called `name` and is at (`x`, `y`): beside that point, inside `room`, which is on display `on`.
    pub fn here(f: &mut Fonts, name: String, (x, y): (f32, f32), mut items: Vec<Item>, front: Option<App>, on: usize, room: Rect) -> Menu {
        let (pw, high) = Menu::fit(f, &mut items, room.h);
        let (right, low) = (room.x + room.w, room.y + room.h);
        let px = if x + pw <= right { x } else { x - pw };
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

    /// `by`: how far its display is on the canvas from where it is on the desktop.
    pub fn draw(&self, cv: &mut Canvas, f: &mut Fonts, accent: Color, by: (i32, i32)) {
        let by = |r: Rect| Rect::new(r.x + by.0 as f32, r.y + by.1 as f32, r.w, r.h);
        let (s, p) = (self.spot, by(self.panel));
        if self.title != HERE { cv.fill_rrect(s.x, s.y + 4.0, s.w, s.h - 8.0, 7.0, WHITE, 0.18); }
        cv.shadow(p.x, p.y + MENU_SHADOW.0, p.w, p.h, 12.0, MENU_SHADOW.1, BLACK, 0.42);
        cv.fill_rrect(p.x, p.y, p.w, p.h, 12.0, GLASS_TINT, 0.97);
        cv.stroke_rrect(p.x, p.y, p.w, p.h, 12.0, 1.0, WHITE, 0.16);
        for (i, it) in self.items.iter().enumerate() {
            let r = by(self.row(i));
            if it.part && i > 0 { cv.fill_rect((r.x + 8.0) as i32, (r.y - GAP * 0.5) as i32, (r.w - 16.0) as i32, 1, WHITE, 0.14); }
            if self.sel == Some(i) { cv.fill_rrect(r.x, r.y, r.w, r.h, 7.0, accent, 0.38); }
            let a = if it.on { 1.0 } else { 0.38 };
            if it.tick { crate::icons::tick(cv, r.x + 14.0, r.y + r.h * 0.5, 12.0, ON_GLASS, a); }
            let base = r.y + r.h * 0.5 + 4.5;
            f.draw(cv, Face::Regular, T_BODY, r.x + LEFT - PAD, base, &it.text, ON_GLASS, a, 0.0);
            if !it.keys.is_empty() {
                let kw = f.measure(Face::Regular, T_SMALL, &it.keys, 0.0);
                f.draw(cv, Face::Regular, T_SMALL, r.x + r.w - 10.0 - kw, base, &it.keys, ON_GLASS, a * 0.62, 0.0);
            }
        }
    }
}

/// The keys Help lists, and what they do.
pub const KEYS: [(&str, &str); 33] = [
    ("Super+Space", "Find apps, files and folders"),
    ("Super+F10", "The menus on the bar"),
    ("Shift+F10  Menu", "The menu for what is chosen, as with the right button"),
    ("Super+F6", "The shelf"),
    ("Alt+Tab", "Switch between windows"),
    ("Tab  Shift+Tab", "The next control of a window, the one before"),
    ("Ctrl+Tab", "The next tab of a window"),
    ("Super+Up", "Maximise or restore the window"),
    ("Super+Left  Super+Right", "Fill a half of the screen, then a quarter"),
    ("Super+Down", "Restore or minimise the window"),
    ("Super+Shift+Arrow", "Move the window to another display"),
    ("Super+Ctrl+Left  +Right", "The desktop before, the next one"),
    ("Super+Ctrl+Shift+Arrow", "Take the window there"),
    ("Super+1  to  Super+4", "Go to a desktop"),
    ("Alt+F7  Alt+F8", "Move or size the window with the arrow keys"),
    ("Alt+F4", "Close the window"),
    ("Ctrl+Shift+Esc", "Task Manager"),
    ("Super+N", "Notifications"),
    ("Print  Super+Shift+3", "Take a screenshot"),
    ("Alt+Print  Shift+Print", "Screenshot of the window, of an area you choose"),
    ("Super+L", "Lock the screen"),
    ("Super+=  Super+-  Super+0", "Magnify the screen: more, less, off"),
    ("Ctrl+X  Ctrl+C  Ctrl+V", "Cut, copy and paste in Files"),
    ("F2  Delete", "Rename or delete in Files"),
    ("Ctrl+Z  Ctrl+Y", "Undo the last change in Files, or do it again"),
    ("Shift+Delete", "Delete for good in Files"),
    ("Shift+Arrow  Ctrl+A", "Choose several in Files, or all"),
    ("Ctrl+N", "New folder in Files"),
    ("Ctrl+P", "Print in Files and Notes"),
    ("Ctrl+E", "Edit in Text Editor"),
    ("Ctrl+U", "Type a character by its code"),
    ("Ctrl+C", "Stop a program in the Terminal"),
    ("Ctrl+Shift+C", "Copy what is selected in the Terminal"),
];

/// The shadows of a menu and of the list of keys: how far below them, and how soft.
const MENU_SHADOW: (f32, f32) = (10.0, 24.0);
const KEYS_SHADOW: (f32, f32) = (12.0, 28.0);

/// How far apart its rows are: closer on a low screen.
fn keys_step(h: f32) -> f32 { ((h - BAR_H - 12.0 - 74.0) / KEYS.len() as f32).clamp(16.0, 28.0) as i32 as f32 }

/// Where the list of keys is, on a screen of `w` x `h`.
pub fn keys_rect(w: f32, h: f32) -> Rect {
    let (pw, ph) = (560f32.min(w - 16.0), 60.0 + KEYS.len() as f32 * keys_step(h) + 14.0);
    Rect::new(((w - pw) * 0.5) as i32 as f32, ((h - ph) * 0.42).max(BAR_H + 4.0) as i32 as f32, pw, ph)
}
/// With its shadow.
pub fn keys_extent(w: f32, h: f32) -> Rect { keys_rect(w, h).with_shadow(KEYS_SHADOW.0, KEYS_SHADOW.1) }
pub fn keys_row(w: f32, h: f32, i: usize) -> Rect { let p = keys_rect(w, h); Rect::new(p.x + 10.0, p.y + 54.0 + i as f32 * keys_step(h), p.w - 20.0, keys_step(h)) }

pub fn keys_panel(cv: &mut Canvas, f: &mut Fonts, sel: usize, accent: Color, w: f32, h: f32) {
    let p = keys_rect(w, h);
    cv.shadow(p.x, p.y + KEYS_SHADOW.0, p.w, p.h, 16.0, KEYS_SHADOW.1, BLACK, 0.45);
    cv.fill_rrect(p.x, p.y, p.w, p.h, 16.0, GLASS_TINT, 0.97);
    cv.stroke_rrect(p.x, p.y, p.w, p.h, 16.0, 1.0, WHITE, 0.16);
    f.draw(cv, Face::Semibold, T_TITLE, p.x + 22.0, p.y + 34.0, tr("Keyboard Shortcuts"), ON_GLASS, 1.0, 0.0);
    for (i, (keys, what)) in KEYS.iter().enumerate() {
        let r = keys_row(w, h, i);
        if i == sel { cv.fill_rrect(r.x, r.y, r.w, r.h, 7.0, accent, 0.30); }
        let (base, split) = (r.y + r.h * 0.5 + 4.5, 190f32.min(r.w * 0.4));
        f.draw(cv, Face::Semibold, T_BODY, r.x + 12.0, base, keys, ON_GLASS, 1.0, 0.0);
        let what = f.fit(Face::Regular, T_BODY, tr(what), r.w - split - 20.0, "\u{2026}");
        f.draw(cv, Face::Regular, T_BODY, r.x + split + 8.0, base, &what, ON_GLASS, 0.86, 0.0);
    }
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
    let gap = [18.0, 14.0].into_iter().find(|&g| x0 + name.min(70.0) + total(g) <= end).unwrap_or(10.0);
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
