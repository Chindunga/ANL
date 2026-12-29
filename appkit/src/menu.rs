//! Menus: a bar of them at the top of a window, and choices that open a list (1.2). What opens lies over the other
//! controls and takes every key and click until it closes. A text has a menu of its own, for the other mouse button and
//! the Menu key (1.8). The app's menus can stand on the bar at the top of the screen instead (1.11).
use crate::event::{Key, Phase};
use crate::ui::{Action, Kind, Rect, Ui, WidgetId, FIELD_PAD, TEXT};
use alloc::string::String;
use alloc::vec::Vec;
use gfx::a11y::{Node, Role, CHECKED, DISABLED, FOCUSED};
use gfx::canvas::Canvas;
use gfx::progmenu::{self, ProgItem, ProgMenu};
use gfx::text::{Face, Fonts};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MenuItem { pub text: String, pub enabled: bool }

impl MenuItem {
    /// What the item says, and the shortcut after the tab in its text (`Save\tCtrl+S`).
    fn parts(&self) -> (&str, &str) { self.text.split_once('\t').unwrap_or((&self.text, "")) }
    fn line(&self) -> bool { self.text == "-" }
    fn can(&self) -> bool { self.enabled && !self.line() }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Menu { pub title: String, pub items: Vec<MenuItem> }

impl Menu {
    /// A menu and its items. `-` draws a line between groups. A tab and `Ctrl+` with a letter at the end is the item's
    /// shortcut: it works while the menu is closed.
    pub fn new(title: &str, items: &[&str]) -> Menu { Menu { title: String::from(title), items: items.iter().map(|t| MenuItem { text: String::from(*t), enabled: true }).collect() } }
}

/// An open menu or list of choices.
pub(crate) struct Popup { pub owner: usize, pub menu: usize, rect: Rect, /** The first item shown. */ top: usize, hot: Option<usize> }

impl Popup {
    /// What it covers, its shadow included.
    pub fn area(&self) -> Rect { self.rect.grow(SHADOW) }
}

const SHADOW: i32 = 10;
/// How high the row of menus at the top of a window is, with the room around it.
pub const MENU_ROW: i32 = 32;

/// The menus as the system takes them. None: more than it takes, or a menu without items.
fn encoded(menus: &[Menu], ticks: &[(usize, usize)], on: bool) -> Option<String> {
    let menus: Vec<ProgMenu> = menus.iter().enumerate().map(|(n, m)| {
        let mut part = false;
        let mut items = Vec::new();
        for (k, t) in m.items.iter().enumerate() {
            if t.line() { part = true; continue; }
            let (name, keys) = t.parts();
            items.push(ProgItem { name: String::from(name), keys: String::from(keys), on: on && t.enabled, tick: ticks.contains(&(n, k)), part: core::mem::take(&mut part) });
        }
        ProgMenu { title: m.title.clone(), items }
    }).collect();
    progmenu::encode(&menus)
}
/// Above and below the items, and beside them.
const EDGE: i32 = 5;
const SIDE: i32 = 26;

/// `Ctrl+S`: the letter.
fn shortcut_key(t: &str) -> Option<char> {
    let mut c = t.strip_prefix("Ctrl+")?.chars();
    c.next().filter(|_| c.next().is_none()).map(|c| c.to_ascii_lowercase())
}

/// What the menu of a text has: all of it does what the key beside it does.
const EDITS: [&str; 8] = ["Undo\tCtrl+Z", "Redo\tCtrl+Y", "-", "Cut\tCtrl+X", "Copy\tCtrl+C", "Paste\tCtrl+V", "-", "Select All\tCtrl+A"];
/// The same for a text that is only read.
const READS: [&str; 2] = ["Copy\tCtrl+C", "Select All\tCtrl+A"];

impl Ui {
    /// The other mouse button at (x, y): the menu of the text there. The caret goes there too, unless it is in what is
    /// selected.
    pub(crate) fn menu_at(&mut self, x: i32, y: i32, out: &mut Vec<Action>) {
        self.close_popup();
        if self.drag.is_some() || self.is_pressed() { return; }
        let Some(i) = (0..self.widgets.len()).find(|&i| self.live(i) && self.at(i).contains(x, y)) else { return };
        let Some((_, _, at)) = self.text_under(i, x, y) else { return };
        let id = self.widgets[i].id;
        if self.focus(Some(id)) { out.push(Action::Focused(id)); }
        if !self.selected_bytes(i).is_some_and(|(from, to)| (from..=to).contains(&at)) { self.point_text(i, x, y, 1, false); }
        self.menu_of_text(i, Some((x, y)));
    }
    /// The menu of text control `i` at a point, or at its caret with the first item marked.
    pub(crate) fn menu_of_text(&mut self, i: usize, at: Option<(i32, i32)>) {
        if !matches!(self.widgets[i].kind, Kind::TextField { .. } | Kind::TextArea { .. }) { return; }
        let r = self.at(i);
        let from = match at { Some((x, y)) => Rect::new(x, y, 0, 0), None => self.caret_rect(i).unwrap_or(Rect::new(r.x + FIELD_PAD as i32, r.y, 2, self.line_h().min(r.h))) };
        self.open_at(i, 0, from, at.is_none());
    }
    fn text_items(&self, i: usize) -> Vec<MenuItem> {
        let (w, chosen) = (&self.widgets[i], self.selected_bytes(i));
        let (list, len): (&[&str], _) = match &w.kind { Kind::TextField { text, .. } | Kind::TextArea { text, editable: true, .. } => (&EDITS, text.len()), Kind::TextArea { text, .. } => (&READS, text.len()), _ => return Vec::new() };
        let (undo, redo) = self.can_undo(w.id);
        list.iter().map(|t| MenuItem { text: self.item(t), enabled: match shortcut_key(t.split_once('\t').map_or("", |p| p.1)) {
            Some('z') => undo, Some('y') => redo, Some('x' | 'c') => chosen.is_some(), Some('a') => len > 0 && chosen != Some((0, len)), _ => true,
        } }).collect()
    }

    /// A row of menus, for the top of the window. An item chosen comes as [`Action::Menu`].
    pub fn menu_bar(&mut self, id: WidgetId, r: Rect, menus: Vec<Menu>) -> WidgetId { self.add(id, Kind::MenuBar { menus, at: 0, outside: false, ticks: Vec::new() }, r, "") }
    /// The app's menus (1.11): on the bar at the top of the screen while the window is in front, or in a row at the top of
    /// the window where the system has no such bar (before ABI 1.35) or they are more than it takes. How much of the window
    /// that row needs: 0, or [`MENU_ROW`]. What is chosen comes as [`Action::Menu`] either way, and shortcuts work the same.
    pub fn app_menus(&mut self, id: WidgetId, menus: Vec<Menu>) -> i32 {
        let outside = self.bar && encoded(&menus, &[], true).is_some();
        let r = if outside { Rect::default() } else { Rect::new(4, 2, self.w - 8, MENU_ROW - 4) };
        self.add(id, Kind::MenuBar { menus, at: 0, outside, ticks: Vec::new() }, r, "");
        if outside { 0 } else { MENU_ROW }
    }
    /// Whether the system shows an app's menus on the bar. The SDK's runner says so before `App::build` (1.11).
    pub fn menus_on_bar(&mut self, on: bool) { self.bar = on; }
    /// The menus for the bar as the system takes them (`SURF_MENUS`); empty when there are none. With `off` nothing in them
    /// can be chosen, as while a file dialog has the window (1.11).
    pub fn bar_text(&self, off: bool) -> String {
        self.outside().and_then(|i| match &self.widgets[i].kind { Kind::MenuBar { menus, ticks, .. } => encoded(menus, ticks, !off), _ => None }).unwrap_or_default()
    }
    fn outside(&self) -> Option<usize> { (0..self.widgets.len()).find(|&i| self.live(i) && matches!(self.widgets[i].kind, Kind::MenuBar { outside: true, .. })) }
    /// An item was chosen on the bar.
    pub(crate) fn bar_chosen(&mut self, menu: usize, item: usize, out: &mut Vec<Action>) {
        self.close_popup();
        let Some(i) = self.outside() else { return };
        let Kind::MenuBar { menus, .. } = &self.widgets[i].kind else { return };
        // The lines between groups are no items there.
        let k = menus.get(menu).and_then(|m| m.items.iter().enumerate().filter(|(_, t)| !t.line()).nth(item)).filter(|(_, t)| t.can()).map(|(k, _)| k);
        if let Some(k) = k { out.push(Action::Menu(self.widgets[i].id, menu, k)); }
    }
    /// One of several choices; `prompt` shows while none is made. A choice comes as [`Action::Selected`]; the calls for
    /// lists (`selected`, `select`, `set_items`) work on it.
    pub fn choice(&mut self, id: WidgetId, r: Rect, items: Vec<String>, selected: Option<usize>, prompt: &str) -> WidgetId {
        let selected = selected.filter(|s| *s < items.len());
        self.add(id, Kind::Choice { items, selected }, r, prompt)
    }
    /// Whether a menu's item can be chosen (at the start, every one can).
    pub fn set_item_enabled(&mut self, id: WidgetId, menu: usize, item: usize, on: bool) {
        let Some(i) = self.idx(id) else { return };
        if let Kind::MenuBar { menus, .. } = &mut self.widgets[i].kind { if let Some(t) = menus.get_mut(menu).and_then(|m| m.items.get_mut(item)) { t.enabled = on; } }
        if let Some(p) = &self.popup { self.damage.push(p.area()); }
    }

    /// A tick beside a menu's item, or none (1.11).
    pub fn set_item_ticked(&mut self, id: WidgetId, menu: usize, item: usize, on: bool) {
        let Some(i) = self.idx(id) else { return };
        if let Kind::MenuBar { ticks, .. } = &mut self.widgets[i].kind { ticks.retain(|t| *t != (menu, item)); if on { ticks.push((menu, item)); } }
        if let Some(p) = &self.popup { self.damage.push(p.area()); }
    }

    fn ticked(&self, owner: usize, menu: usize, item: usize) -> bool { matches!(&self.widgets[owner].kind, Kind::MenuBar { ticks, .. } if ticks.contains(&(menu, item))) }

    /// The enabled item with this shortcut.
    pub(crate) fn shortcut(&self, c: char) -> Option<Action> {
        (0..self.widgets.len()).filter(|&i| self.live(i)).find_map(|i| {
            let w = &self.widgets[i];
            let Kind::MenuBar { menus, .. } = &w.kind else { return None };
            menus.iter().enumerate().find_map(|(m, menu)| menu.items.iter().position(|t| t.can() && shortcut_key(t.parts().1) == Some(c)).map(|k| Action::Menu(w.id, m, k)))
        })
    }

    /// Where menu `k`'s title stands in its bar.
    pub(crate) fn title_rect(&self, i: usize, k: usize) -> Rect {
        let (Kind::MenuBar { menus, .. }, r) = (&self.widgets[i].kind, self.at(i)) else { return Rect::default() };
        let wide = |t: &str| self.widths.sum(t) as i32 + 20;
        let (before, own) = (menus[..k].iter().map(|m| wide(&m.title)).sum::<i32>(), wide(&menus[k].title));
        Rect::new(if self.flips(i) { r.x + r.w - before - own } else { r.x + before }, r.y, own, r.h)
    }

    /// The items that show of what is open, for the screen reader; the one marked has the keyboard.
    pub(crate) fn open_items(&self) -> Vec<Node> {
        let (Some(p), items) = (&self.popup, self.popup_items()) else { return Vec::new() };
        let choice = matches!(self.widgets[p.owner].kind, Kind::Choice { .. });
        // Lines between groups are none of the items counted.
        let n = items.iter().filter(|t| !t.line()).count();
        items.iter().enumerate().filter(|(_, t)| !t.line()).enumerate().filter(|(_, (k, _))| (p.top..p.top + self.popup_rows()).contains(k)).map(|(place, (k, t))| {
            let (name, keys) = t.parts();
            let b = gfx::desktop::Rect::new(p.rect.x as f32, (p.rect.y + EDGE + (k - p.top) as i32 * self.item_h()) as f32, p.rect.w as f32, self.item_h() as f32);
            Node::new(if choice { Role::ListItem } else { Role::MenuItem }, name, b).value(keys).pos(place, n).states(if p.hot == Some(k) { FOCUSED } else { 0 } | if t.enabled { 0 } else { DISABLED } | if self.ticked(p.owner, p.menu, k) { CHECKED } else { 0 })
        }).collect()
    }
    fn popup_items(&self) -> Vec<MenuItem> {
        let Some(p) = &self.popup else { return Vec::new() };
        self.items_of(p.owner, p.menu)
    }
    fn items_of(&self, owner: usize, menu: usize) -> Vec<MenuItem> {
        match &self.widgets[owner].kind {
            Kind::MenuBar { menus, .. } => menus.get(menu).map_or(Vec::new(), |m| m.items.clone()),
            Kind::Choice { items, .. } => items.iter().map(|t| MenuItem { text: t.replace('\t', " "), enabled: true }).collect(),
            _ => self.text_items(owner),
        }
    }

    /// Opens menu `menu` of control `i`, or its choices. With `keys` its first item, or the present choice, is marked.
    pub(crate) fn open_popup(&mut self, i: usize, menu: usize, keys: bool) {
        let from = if matches!(self.widgets[i].kind, Kind::MenuBar { .. }) { self.title_rect(i, menu) } else { self.at(i) };
        self.open_at(i, menu, from, keys);
    }
    fn open_at(&mut self, i: usize, menu: usize, from: Rect, keys: bool) {
        self.close_popup();
        let items = self.items_of(i, menu);
        if items.is_empty() { return; }
        let chosen = match &mut self.widgets[i].kind { Kind::Choice { selected, .. } => *selected, Kind::MenuBar { at, .. } => { *at = menu; None } _ => None };
        let (list, free) = (matches!(self.widgets[i].kind, Kind::Choice { .. }), !matches!(self.widgets[i].kind, Kind::Choice { .. } | Kind::MenuBar { .. }));
        let widest = items.iter().map(|t| { let (a, b) = t.parts(); self.widths.sum(a) + if b.is_empty() { 0.0 } else { self.widths.sum(b) + 24.0 } }).fold(0.0, f32::max);
        let w = (widest as i32 + 2 * SIDE).max(if list { from.w } else { 120 }).min(self.w);
        let row = self.item_h();
        // Below its control; above it where there is more room; no more rows than fit. The menu of a text may lie over it.
        let (below, above) = (self.h - (from.y + from.h), from.y);
        let want = items.len() as i32 * row + 2 * EDGE;
        let up = want > below && above > below;
        let rows = ((if free { self.h } else if up { above } else { below } - 2 * EDGE) / row).clamp(1, items.len() as i32);
        let h = rows * row + 2 * EDGE;
        let y = if up { from.y - h } else { from.y + from.h };
        let y = if free { y.min(self.h - h).max(0) } else { y };
        let x = if self.flips(i) { from.x + from.w - w } else { from.x };
        let rect = Rect::new(x.min(self.w - w).max(0), y, w, h);
        let hot = chosen.or_else(|| if keys { items.iter().position(MenuItem::can) } else { None });
        self.popup = Some(Popup { owner: i, menu, rect, top: 0, hot });
        self.show_hot();
        self.damage.push(rect.grow(SHADOW));
        self.touch(i);
    }

    pub(crate) fn close_popup(&mut self) {
        let Some(p) = self.popup.take() else { return };
        self.damage.push(p.area());
        if p.owner < self.widgets.len() { self.touch(p.owner); }
    }

    fn item_h(&self) -> i32 { (self.theme.px(26.0) as i32).max(1) }
    fn popup_rows(&self) -> usize { self.popup.as_ref().map_or(0, |p| ((p.rect.h - 2 * EDGE) / self.item_h()).max(1) as usize) }
    fn show_hot(&mut self) {
        let rows = self.popup_rows();
        if let Some(Popup { top, hot: Some(k), .. }) = &mut self.popup { *top = (*top).clamp((*k + 1).saturating_sub(rows), *k); }
    }
    fn mark(&mut self, hot: Option<usize>) {
        let Some(p) = &mut self.popup else { return };
        if p.hot == hot { return; }
        p.hot = hot;
        let a = p.area();
        self.damage.push(a);
        self.show_hot();
    }

    /// Item `k` of what is open: it closes, and the app is told.
    fn choose(&mut self, k: usize, out: &mut Vec<Action>) {
        if !self.popup_items().get(k).is_some_and(MenuItem::can) { return; }
        let (owner, menu) = self.popup.as_ref().map_or((0, 0), |p| (p.owner, p.menu));
        let key = self.popup_items().get(k).and_then(|t| shortcut_key(t.parts().1));
        self.close_popup();
        let id = self.widgets[owner].id;
        match &mut self.widgets[owner].kind {
            Kind::Choice { selected, .. } => if *selected != Some(k) { *selected = Some(k); out.push(Action::Selected(id, k)); },
            Kind::MenuBar { .. } => out.push(Action::Menu(id, menu, k)),
            _ => if let Some(c) = key { if self.text_key(owner, Key::Ctrl(c), out) { self.touch(owner); } },
        }
    }

    pub(crate) fn popup_key(&mut self, k: Key, out: &mut Vec<Action>) {
        let Some((owner, menu, hot)) = self.popup.as_ref().map(|p| (p.owner, p.menu, p.hot)) else { return };
        let items = self.popup_items();
        match k {
            Key::Escape => self.close_popup(),
            Key::Enter | Key::Char(' ') => if let Some(h) = hot { self.choose(h, out); },
            Key::Tab | Key::BackTab => { self.close_popup(); self.move_focus(k == Key::BackTab, out); }
            // The next one that can be chosen, round the end.
            Key::Up | Key::Down => {
                let n = items.len();
                let from = hot.unwrap_or(if k == Key::Up { 0 } else { n - 1 });
                let next = (1..=n).map(|d| if k == Key::Up { (from + n - d) % n } else { (from + d) % n }).find(|&j| items[j].can());
                if next.is_some() { self.mark(next); }
            }
            Key::Home => self.mark(items.iter().position(MenuItem::can)),
            Key::End => self.mark(items.iter().rposition(MenuItem::can)),
            Key::Left | Key::Right => if let Kind::MenuBar { menus, .. } = &self.widgets[owner].kind {
                let n = menus.len();
                self.open_popup(owner, if (k == Key::Left) != self.flips(owner) { (menu + n - 1) % n } else { (menu + 1) % n }, true);
            },
            _ => {}
        }
    }

    /// Moves what shows of an open list; what is marked is let go.
    pub(crate) fn scroll_popup(&mut self, by: isize) {
        let last = self.popup_items().len().saturating_sub(self.popup_rows());
        let Some(p) = &mut self.popup else { return };
        let to = p.top.saturating_add_signed(by).min(last);
        if to == p.top { return; }
        (p.top, p.hot) = (to, None);
        let a = p.area();
        self.damage.push(a);
    }

    fn item_under(&self, x: i32, y: i32) -> Option<usize> {
        let p = self.popup.as_ref()?;
        if !p.rect.contains(x, y) || y < p.rect.y + EDGE || y >= p.rect.y + p.rect.h - EDGE { return None; }
        Some(p.top + ((y - p.rect.y - EDGE) / self.item_h()) as usize)
    }

    /// The pointer while something is open. False if the event is the other controls' after all.
    pub(crate) fn popup_pointer(&mut self, x: i32, y: i32, phase: Phase, out: &mut Vec<Action>) -> bool {
        let Some((owner, menu, inside)) = self.popup.as_ref().map(|p| (p.owner, p.menu, p.rect.contains(x, y))) else { return false };
        let under = self.item_under(x, y);
        // The title under the pointer: menus open one after the other while the button is held.
        let title = match &self.widgets[owner].kind { Kind::MenuBar { menus, .. } => (0..menus.len()).find(|&k| self.title_rect(owner, k).contains(x, y)), _ => None };
        match phase {
            Phase::Move | Phase::Down if inside => self.mark(under.filter(|&k| self.popup_items().get(k).is_some_and(MenuItem::can))),
            Phase::Move => match title { Some(k) if k != menu => self.open_popup(owner, k, false), _ => self.mark(None) },
            Phase::Down => match title { Some(k) if k != menu => self.open_popup(owner, k, false), _ => self.close_popup() },
            Phase::Up => if let Some(k) = under { self.choose(k, out); },
        }
        true
    }

    /// A press on a menu bar or a choice.
    pub(crate) fn press_popup_owner(&mut self, i: usize, x: i32) {
        let menu = match &self.widgets[i].kind {
            Kind::MenuBar { menus, .. } => match (0..menus.len()).find(|&k| { let r = self.title_rect(i, k); x >= r.x && x < r.x + r.w }) { Some(k) => k, None => return },
            _ => 0,
        };
        self.open_popup(i, menu, false);
    }

    pub(crate) fn draw_popup(&self, cv: &mut Canvas, fonts: &mut Fonts) {
        let Some(p) = &self.popup else { return };
        let pal = self.theme.palette();
        let size = self.theme.px(TEXT);
        let (x, y, w, h) = (p.rect.x as f32, p.rect.y as f32, p.rect.w as f32, p.rect.h as f32);
        for (d, a) in [(6.0, 0.04), (4.0, 0.06), (2.0, 0.08)] { cv.fill_rrect(x - d, y - d + 2.0, w + 2.0 * d, h + 2.0 * d, 6.0 + d, 0, a); }
        cv.fill_rrect(x, y, w, h, 6.0, pal.field, 1.0);
        cv.stroke_rrect(x, y, w, h, 6.0, 1.0, pal.border, 1.0);
        let chosen = match &self.widgets[p.owner].kind { Kind::Choice { selected, .. } => *selected, _ => None };
        let (row, items) = (self.item_h(), self.popup_items());
        let rows = self.popup_rows();
        for (k, t) in items.iter().enumerate().skip(p.top).take(rows) {
            let ry = p.rect.y + EDGE + (k - p.top) as i32 * row;
            let mid = ry as f32 + row as f32 * 0.5;
            if t.line() { cv.fill_rect(p.rect.x + 10, mid as i32, p.rect.w - 20, 1, pal.border, 1.0); continue; }
            let hot = p.hot == Some(k);
            if hot { cv.fill_rrect(x + 4.0, ry as f32, w - 8.0, row as f32, 4.0, pal.accent, 1.0); }
            let c = if hot { pal.on_accent } else if t.enabled { pal.fg } else { pal.dim };
            let (label, key) = t.parts();
            let base = mid + size * 0.36;
            let from_right = self.flips(p.owner);
            let tick = if from_right { x + w - FIELD_PAD - 12.0 } else { x + FIELD_PAD + 1.0 };
            if chosen == Some(k) || self.ticked(p.owner, p.menu, k) { cv.line(tick, mid, tick + 3.0, mid + 4.0, 1.8, c, 1.0); cv.line(tick + 3.0, mid + 4.0, tick + 10.0, mid - 4.0, 1.8, c, 1.0); }
            let label = fonts.fit(Face::Regular, size, label, w - 2.0 * SIDE as f32 + 14.0, "\u{2026}");
            let mut put = |right: bool, at: f32, t: &str, c: gfx::Color| if right { fonts.draw_right(cv, Face::Regular, size, x + w - at, base, t, c, 1.0); } else { fonts.draw(cv, Face::Regular, size, x + at, base, t, c, 1.0, 0.0); };
            put(from_right, SIDE as f32, &label, c);
            if !key.is_empty() { put(!from_right, 14.0, key, if hot { pal.on_accent } else { pal.dim }); }
        }
        // More above or below than shows.
        let mark = |cv: &mut Canvas, my: f32, d: f32| { let mx = if self.flips(p.owner) { x + 10.0 } else { x + w - 10.0 }; cv.line(mx - 3.0, my, mx, my + d, 1.4, pal.dim, 1.0); cv.line(mx, my + d, mx + 3.0, my, 1.4, pal.dim, 1.0); };
        if p.top > 0 { mark(cv, y + 7.0, -3.0); }
        if p.top + rows < items.len() { mark(cv, y + h - 7.0, 3.0); }
    }
}
