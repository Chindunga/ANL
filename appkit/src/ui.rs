//! Standard controls: labels, buttons, text fields, check boxes, lists, text areas, pictures, menus and choices, laid
//! out in a window's content.
//!
//! A [`Ui`] keeps its controls (retained), takes [`Event`]s and answers with [`Action`]s the app acts on,
//! moves the keyboard focus (Tab, Shift-Tab, a click), and draws only what changed: [`Ui::draw`] returns the
//! rectangles it drew, ready for a surface submission. Everything here is plain computation: the
//! clipboard, for example, is reached by the app through the [`Action::Copy`] and [`Action::Paste`] it gets.
use crate::area::{self, Widths};
use crate::event::{Event, Key, Phase};
use crate::menu::{Menu, Popup};
use crate::scroll;
use crate::theme::Theme;
use alloc::string::String;
use alloc::vec::Vec;
use gfx::canvas::Canvas;
use gfx::text::{Face, Fonts};

pub type WidgetId = u16;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Rect { pub x: i32, pub y: i32, pub w: i32, pub h: i32 }

impl Rect {
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Rect { Rect { x, y, w, h } }
    pub fn contains(&self, x: i32, y: i32) -> bool { x >= self.x && y >= self.y && x < self.x + self.w && y < self.y + self.h }
    pub fn grow(&self, d: i32) -> Rect { Rect::new(self.x - d, self.y - d, self.w + 2 * d, self.h + 2 * d) }
    pub fn intersects(&self, o: &Rect) -> bool { self.x < o.x + o.w && o.x < self.x + self.w && self.y < o.y + o.h && o.y < self.y + self.h }
    pub fn union(&self, o: &Rect) -> Rect {
        let (x0, y0) = (self.x.min(o.x), self.y.min(o.y));
        Rect::new(x0, y0, (self.x + self.w).max(o.x + o.w) - x0, (self.y + self.h).max(o.y + o.h) - y0)
    }
    /// Clamped to a `w` x `h` window; None if nothing is left.
    pub fn clamp(&self, w: i32, h: i32) -> Option<Rect> {
        let (x0, y0, x1, y1) = (self.x.max(0), self.y.max(0), (self.x + self.w).min(w), (self.y + self.h).min(h));
        (x1 > x0 && y1 > y0).then(|| Rect::new(x0, y0, x1 - x0, y1 - y0))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    Label,
    Button,
    /// One line of text; `caret` counts characters.
    TextField { text: String, caret: usize },
    CheckBox { checked: bool },
    /// Rows of text; `top` is the first row shown.
    List { items: Vec<String>, selected: Option<usize>, top: usize },
    /// Several lines of text, broken between words (1.2). `caret` counts characters, `top` is the first line shown.
    /// Without `editable` it only shows and scrolls the text.
    TextArea { text: String, caret: usize, top: usize, editable: bool },
    /// A picture, `w` x `h` pixels (0x00RRGGBB) as it is shown (1.2).
    Image { px: Vec<u32>, w: usize, h: usize },
    /// A row of menus (1.2); `at` is the one the keyboard is on.
    MenuBar { menus: Vec<Menu>, at: usize },
    /// One of several choices, picked from a list that opens (1.2).
    Choice { items: Vec<String>, selected: Option<usize> },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Widget {
    pub id: WidgetId,
    pub kind: Kind,
    pub rect: Rect,
    /// A label's text, a button's or check box's caption, a text field's placeholder.
    pub text: String,
    pub enabled: bool,
}

impl Widget {
    pub(crate) fn focusable(&self) -> bool { self.enabled && !matches!(self.kind, Kind::Label | Kind::Image { .. }) }
}

/// What the person did, for the app to act on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// A button was pressed (click, Enter or Space).
    Pressed(WidgetId),
    Toggled(WidgetId, bool),
    /// A text field's text changed.
    Edited(WidgetId),
    /// Enter in a text field (in a text area it starts a new line).
    Submitted(WidgetId),
    /// A list row was selected (click or arrows), or a choice made ...
    Selected(WidgetId, usize),
    /// ... or chosen (Enter, or a click on the row already selected).
    Activated(WidgetId, usize),
    /// Ctrl-C (or Ctrl-X, which also cleared the field) in a text field: put this on the clipboard.
    Copy(String),
    /// Ctrl-V in a text field: the app reads the clipboard and calls [`Ui::insert`].
    Paste(WidgetId),
    /// The keyboard focus moved to this control.
    Focused(WidgetId),
    /// A menu's item was chosen (1.2): the menu bar, the menu and the item in it.
    Menu(WidgetId, usize, usize),
}

/// Lays controls out top to bottom.
pub struct Column { pub x: i32, pub y: i32, pub w: i32, pub gap: i32 }

impl Column {
    pub fn new(x: i32, y: i32, w: i32, gap: i32) -> Column { Column { x, y, w, gap } }
    /// The next `h` pixels.
    pub fn next(&mut self, h: i32) -> Rect { let r = Rect::new(self.x, self.y, self.w, h); self.y += h + self.gap; r }
    /// The next `h` pixels split into `n` equal cells.
    pub fn row(&mut self, h: i32, n: i32) -> Vec<Rect> {
        let n = n.max(1);
        let cell = (self.w - self.gap * (n - 1)) / n;
        let v = (0..n).map(|i| Rect::new(self.x + i * (cell + self.gap), self.y, cell, h)).collect();
        self.y += h + self.gap;
        v
    }
}

pub const ROW_H: i32 = 24;
pub(crate) const TEXT: f32 = 15.0;

pub struct Ui {
    pub(crate) widgets: Vec<Widget>,
    pub(crate) focus: Option<usize>,
    pressed: Option<usize>,
    pub(crate) damage: Vec<Rect>,
    pub theme: Theme,
    pub(crate) w: i32,
    pub(crate) h: i32,
    pub(crate) widths: Widths,
    /// Where Up and Down in a text area keep to, in pixels from the start of a line.
    goal: Option<f32>,
    /// The scroll bar being dragged: its control, and where in the handle it was taken.
    pub(crate) drag: Option<(usize, i32)>,
    pub(crate) popup: Option<Popup>,
    /// The last pointer event, which may come again as a touch.
    pointed: Option<(i32, i32, Phase)>,
}

impl Ui {
    pub fn new(w: u32, h: u32, theme: Theme) -> Ui {
        let mut u = Ui { widgets: Vec::new(), focus: None, pressed: None, damage: Vec::new(), widths: Widths::new(theme.px(TEXT)), theme, w: w as i32, h: h as i32, goal: None, drag: None, popup: None, pointed: None };
        u.invalidate_all();
        u
    }

    pub(crate) fn add(&mut self, id: WidgetId, kind: Kind, rect: Rect, text: &str) -> WidgetId {
        debug_assert!(self.idx(id).is_none(), "widget ids are unique");
        self.widgets.push(Widget { id, kind, rect, text: String::from(text), enabled: true });
        self.damage.push(rect.grow(3));
        id
    }
    pub fn label(&mut self, id: WidgetId, r: Rect, text: &str) -> WidgetId { self.add(id, Kind::Label, r, text) }
    pub fn button(&mut self, id: WidgetId, r: Rect, caption: &str) -> WidgetId { self.add(id, Kind::Button, r, caption) }
    pub fn text_field(&mut self, id: WidgetId, r: Rect, placeholder: &str) -> WidgetId { self.add(id, Kind::TextField { text: String::new(), caret: 0 }, r, placeholder) }
    pub fn check_box(&mut self, id: WidgetId, r: Rect, caption: &str, checked: bool) -> WidgetId { self.add(id, Kind::CheckBox { checked }, r, caption) }
    pub fn list(&mut self, id: WidgetId, r: Rect, items: Vec<String>) -> WidgetId { self.add(id, Kind::List { items, selected: None, top: 0 }, r, "") }
    /// Several lines of text to edit (1.2); `placeholder` shows while it is empty.
    pub fn text_area(&mut self, id: WidgetId, r: Rect, placeholder: &str) -> WidgetId { self.add(id, Kind::TextArea { text: String::new(), caret: 0, top: 0, editable: true }, r, placeholder) }
    /// Several lines of text to read (1.2): it scrolls and can be copied, not changed.
    pub fn text_view(&mut self, id: WidgetId, r: Rect, text: &str) -> WidgetId { self.add(id, Kind::TextArea { text: String::from(text), caret: 0, top: 0, editable: false }, r, "") }

    /// Removes every control (for a new screen in the same window).
    pub fn clear(&mut self) { self.widgets.clear(); self.focus = None; self.pressed = None; self.drag = None; self.popup = None; self.invalidate_all(); }

    pub(crate) fn idx(&self, id: WidgetId) -> Option<usize> { self.widgets.iter().position(|w| w.id == id) }
    pub fn widget(&self, id: WidgetId) -> Option<&Widget> { self.idx(id).map(|i| &self.widgets[i]) }
    pub fn widgets(&self) -> &[Widget] { &self.widgets }
    pub(crate) fn touch(&mut self, i: usize) { let r = self.widgets[i].rect.grow(3); self.damage.push(r); }
    pub fn invalidate_all(&mut self) { self.damage.clear(); self.damage.push(Rect::new(0, 0, self.w, self.h)); }
    pub fn size(&self) -> (u32, u32) { (self.w as u32, self.h as u32) }
    pub fn resize(&mut self, w: u32, h: u32) { self.w = w as i32; self.h = h as i32; self.popup = None; self.invalidate_all(); }
    pub fn set_theme(&mut self, t: Theme) { if t != self.theme { self.theme = t; self.invalidate_all(); } }

    /// The height of a list's row: [`ROW_H`], more with larger text.
    pub fn row_h(&self) -> i32 { (self.theme.px(ROW_H as f32) as i32).max(ROW_H) }

    /// The text of a label, text field or area (what was typed) or other control (its caption).
    pub fn text(&self, id: WidgetId) -> &str {
        match self.widget(id) { Some(Widget { kind: Kind::TextField { text, .. } | Kind::TextArea { text, .. }, .. }) => text, Some(w) => &w.text, None => "" }
    }
    /// A text field's caret goes to the end of its new text, a text area's to the start.
    pub fn set_text(&mut self, id: WidgetId, s: &str) {
        let Some(i) = self.idx(id) else { return };
        match &mut self.widgets[i].kind {
            Kind::TextField { text, caret } => { *text = String::from(s); *caret = text.chars().count(); }
            Kind::TextArea { text, caret, top, .. } => { *text = String::from(s); (*caret, *top) = (0, 0); }
            _ => self.widgets[i].text = String::from(s),
        }
        self.touch(i);
    }
    /// Inserts text at a text field's or area's caret (a paste). In a field, newlines become spaces.
    pub fn insert(&mut self, id: WidgetId, s: &str) -> bool {
        let Some(i) = self.idx(id) else { return false };
        let (text, caret, many) = match &mut self.widgets[i].kind {
            Kind::TextField { text, caret } => (text, caret, false),
            Kind::TextArea { text, caret, editable: true, .. } => (text, caret, true),
            _ => return false,
        };
        let at = byte_at(text, *caret);
        let clean: String = if many { s.replace("\r\n", "\n").chars().map(|c| if c == '\r' { '\n' } else if c == '\t' { ' ' } else { c }).collect() }
            else { s.chars().map(|c| if c == '\n' || c == '\r' || c == '\t' { ' ' } else { c }).collect() };
        text.insert_str(at, &clean);
        *caret += clean.chars().count();
        self.reveal(i);
        self.touch(i);
        true
    }
    pub fn checked(&self, id: WidgetId) -> bool { matches!(self.widget(id), Some(Widget { kind: Kind::CheckBox { checked: true }, .. })) }
    pub fn set_checked(&mut self, id: WidgetId, on: bool) {
        let Some(i) = self.idx(id) else { return };
        if let Kind::CheckBox { checked } = &mut self.widgets[i].kind { *checked = on; self.touch(i); }
    }
    pub fn selected(&self, id: WidgetId) -> Option<usize> {
        match self.widget(id) { Some(Widget { kind: Kind::List { selected, .. } | Kind::Choice { selected, .. }, .. }) => *selected, _ => None }
    }
    pub fn set_items(&mut self, id: WidgetId, new: Vec<String>) {
        let Some(i) = self.idx(id) else { return };
        match &mut self.widgets[i].kind {
            Kind::List { items, selected, top } => { *items = new; *selected = None; *top = 0; }
            Kind::Choice { items, selected } => { *items = new; *selected = None; }
            _ => return,
        }
        self.drag = None;
        self.close_popup();
        self.touch(i);
    }
    pub fn select(&mut self, id: WidgetId, row: Option<usize>) {
        let Some(i) = self.idx(id) else { return };
        let rows = (self.widgets[i].rect.h / self.row_h()).max(1) as usize;
        match &mut self.widgets[i].kind {
            Kind::List { items, selected, top } => {
                *selected = row.filter(|r| *r < items.len());
                if let Some(r) = *selected { if r < *top { *top = r; } else if r >= *top + rows { *top = r + 1 - rows; } }
            }
            Kind::Choice { items, selected } => *selected = row.filter(|r| *r < items.len()),
            _ => return,
        }
        self.touch(i);
    }
    pub fn set_enabled(&mut self, id: WidgetId, on: bool) {
        let Some(i) = self.idx(id) else { return };
        self.widgets[i].enabled = on;
        if !on && self.focus == Some(i) { self.focus = None; }
        if !on { self.close_popup(); }
        self.touch(i);
    }

    pub fn focused(&self) -> Option<WidgetId> { self.focus.map(|i| self.widgets[i].id) }
    /// Gives the keyboard focus to a control (None: to none).
    pub fn focus(&mut self, id: Option<WidgetId>) -> bool {
        let to = match id { Some(id) => match self.idx(id) { Some(i) if self.widgets[i].focusable() => Some(i), _ => return false }, None => None };
        if to == self.focus { return false; }
        self.goal = None;
        self.close_popup();
        if let Some(o) = self.focus { self.touch(o); }
        self.focus = to;
        if let Some(n) = to { self.touch(n); }
        true
    }
    pub(crate) fn move_focus(&mut self, back: bool, out: &mut Vec<Action>) {
        let n = self.widgets.len();
        if n == 0 { return; }
        let start = self.focus.unwrap_or(if back { 0 } else { n - 1 });
        for k in 1..=n {
            let i = if back { (start + n * 2 - k) % n } else { (start + k) % n };
            if self.widgets[i].focusable() {
                let id = self.widgets[i].id;
                if self.focus(Some(id)) { out.push(Action::Focused(id)); }
                return;
            }
        }
    }

    /// One input event; what it means for the app.
    pub fn event(&mut self, e: &Event) -> Vec<Action> {
        let mut out = Vec::new();
        match *e {
            Event::Key(k) => self.key(k, &mut out),
            Event::Pointer(p) => { self.pointed = Some((p.x, p.y, p.phase)); self.pointer(p.x, p.y, p.phase, &mut out) }
            // With `Decoder::touch_from_pointer` a press comes both ways: once is enough.
            Event::Scroll { x, y, by } => self.wheel(x, y, by),
            Event::Touch(t) if t.id == 0 => if self.pointed.take() != Some((t.x, t.y, t.phase)) { self.pointer(t.x, t.y, t.phase, &mut out) },
            _ => {}
        }
        out
    }

    fn key(&mut self, k: Key, out: &mut Vec<Action>) {
        if self.popup.is_some() { return self.popup_key(k, out); }
        // A menu's shortcut, unless it is one of the clipboard keys in a text.
        if let Key::Ctrl(c) = k {
            let text = self.focus.is_some_and(|i| matches!(self.widgets[i].kind, Kind::TextField { .. } | Kind::TextArea { .. }));
            if !(text && matches!(c, 'c' | 'x' | 'v')) { if let Some(a) = self.shortcut(c) { out.push(a); return; } }
        }
        match k {
            Key::Tab => return self.move_focus(false, out),
            Key::BackTab => return self.move_focus(true, out),
            _ => {}
        }
        let Some(i) = self.focus else { return };
        let id = self.widgets[i].id;
        let rows = (self.widgets[i].rect.h / self.row_h()).max(1) as usize;
        let mut changed = true;
        if matches!(self.widgets[i].kind, Kind::TextArea { .. }) { if self.area_key(i, k, out) { self.touch(i); } return; }
        match &mut self.widgets[i].kind {
            Kind::Button => match k {
                Key::Enter | Key::Char(' ') => out.push(Action::Pressed(id)),
                _ => changed = false,
            },
            Kind::CheckBox { checked } => match k {
                Key::Enter | Key::Char(' ') => { *checked = !*checked; out.push(Action::Toggled(id, *checked)); }
                _ => changed = false,
            },
            Kind::TextField { text, caret } => {
                let len = text.chars().count();
                match k {
                    Key::Char(c) if !c.is_control() => { text.insert(byte_at(text, *caret), c); *caret += 1; out.push(Action::Edited(id)); }
                    Key::Backspace if *caret > 0 => { *caret -= 1; text.remove(byte_at(text, *caret)); out.push(Action::Edited(id)); }
                    Key::Delete if *caret < len => { text.remove(byte_at(text, *caret)); out.push(Action::Edited(id)); }
                    Key::Left => *caret = caret.saturating_sub(1),
                    Key::Right => *caret = (*caret + 1).min(len),
                    Key::Home => *caret = 0,
                    Key::End => *caret = len,
                    Key::Enter => { out.push(Action::Submitted(id)); changed = false; }
                    Key::Ctrl('c') => { out.push(Action::Copy(text.clone())); changed = false; }
                    Key::Ctrl('x') => { out.push(Action::Copy(core::mem::take(text))); *caret = 0; out.push(Action::Edited(id)); }
                    Key::Ctrl('v') => { out.push(Action::Paste(id)); changed = false; }
                    _ => changed = false,
                }
            }
            Kind::List { items, selected, top } => {
                let n = items.len();
                if n == 0 { return; }
                let cur = *selected;
                let next = match k {
                    Key::Down => Some(cur.map_or(0, |s| (s + 1).min(n - 1))),
                    Key::Up => Some(cur.map_or(0, |s| s.saturating_sub(1))),
                    Key::Home => Some(0),
                    Key::End => Some(n - 1),
                    Key::Enter => { if let Some(s) = cur { out.push(Action::Activated(id, s)); } return; }
                    _ => None,
                };
                match next {
                    Some(s) if Some(s) != cur => {
                        *selected = Some(s);
                        if s < *top { *top = s; } else if s >= *top + rows { *top = s + 1 - rows; }
                        out.push(Action::Selected(id, s));
                    }
                    _ => changed = false,
                }
            }
            Kind::MenuBar { menus, at } => match k {
                Key::Left => *at = at.checked_sub(1).unwrap_or(menus.len().saturating_sub(1)),
                Key::Right => *at = if *at + 1 < menus.len() { *at + 1 } else { 0 },
                Key::Enter | Key::Down | Key::Char(' ') => { let m = *at; self.open_popup(i, m, true); return; }
                _ => changed = false,
            },
            Kind::Choice { items, selected } => match k {
                Key::Enter | Key::Char(' ') => { self.open_popup(i, 0, true); return; }
                // Without opening the list, the neighbouring choice.
                Key::Up | Key::Down if !items.is_empty() => {
                    let last = items.len() - 1;
                    let to = match *selected { None => 0, Some(s) if k == Key::Up => s.saturating_sub(1), Some(s) => (s + 1).min(last) };
                    if *selected == Some(to) { return; }
                    *selected = Some(to);
                    out.push(Action::Selected(id, to));
                }
                _ => changed = false,
            },
            Kind::Label | Kind::Image { .. } | Kind::TextArea { .. } => changed = false,
        }
        if changed { self.touch(i); }
    }

    /// A text area's width for text and the rows it shows.
    fn area_shape(&self, i: usize) -> (f32, usize) {
        let r = self.widgets[i].rect;
        ((r.w - AREA_PAD - scroll::BAR_W - 2) as f32, ((r.h - 2 * AREA_TOP) / self.line_h()).max(1) as usize)
    }
    pub(crate) fn line_h(&self) -> i32 { (self.theme.px(LINE) as i32).max(1) }
    pub(crate) fn area_lines(&self, i: usize) -> Vec<(usize, usize)> {
        let Kind::TextArea { text, .. } = &self.widgets[i].kind else { return Vec::new() };
        area::lines(text, self.area_shape(i).0, &self.widths)
    }
    /// How many lines or rows a control that scrolls has, how many it shows, and the first of those.
    pub(crate) fn extent(&self, i: usize) -> Option<(usize, usize, usize)> {
        let w = &self.widgets[i];
        match &w.kind {
            Kind::List { items, top, .. } => Some((items.len(), (w.rect.h / self.row_h()).max(1) as usize, *top)),
            Kind::TextArea { top, .. } => Some((self.area_lines(i).len(), self.area_shape(i).1, *top)),
            _ => None,
        }
    }
    /// Scrolls a text area so that its caret shows.
    pub(crate) fn reveal(&mut self, i: usize) {
        let (ls, rows) = match self.widgets[i].kind { Kind::TextArea { .. } => (self.area_lines(i), self.area_shape(i).1), _ => return };
        let Kind::TextArea { text, caret, top, editable } = &mut self.widgets[i].kind else { return };
        if *editable {
            let l = area::line_of(&ls, byte_at(text, *caret));
            *top = (*top).clamp((l + 1).saturating_sub(rows), l);
        }
        *top = (*top).min(ls.len().saturating_sub(rows));
    }

    /// A key in a text area; true if something changed.
    fn area_key(&mut self, i: usize, k: Key, out: &mut Vec<Action>) -> bool {
        let max = self.area_shape(i).0;
        let goal = self.goal.take();
        let widths = &self.widths;
        let id = self.widgets[i].id;
        let Kind::TextArea { text, caret, editable, .. } = &mut self.widgets[i].kind else { return false };
        if !*editable {
            let far = isize::MAX / 2;
            match k {
                Key::Up => return self.scroll(id, -1),
                Key::Down => return self.scroll(id, 1),
                Key::Home => return self.scroll(id, -far),
                Key::End => return self.scroll(id, far),
                Key::Ctrl('c') => out.push(Action::Copy(text.clone())),
                _ => {}
            }
            return false;
        }
        let mut at = byte_at(text, *caret);
        let before = (at, text.len());
        match k {
            Key::Char(c) if !c.is_control() => { text.insert(at, c); at += c.len_utf8(); }
            Key::Enter => { text.insert(at, '\n'); at += 1; }
            Key::Backspace => if let Some(c) = text[..at].chars().next_back() { at -= c.len_utf8(); text.remove(at); },
            Key::Delete => if at < text.len() { text.remove(at); },
            Key::Left => at -= text[..at].chars().next_back().map_or(0, char::len_utf8),
            Key::Right => at += text[at..].chars().next().map_or(0, char::len_utf8),
            Key::Up | Key::Down | Key::Home | Key::End => {
                let ls = area::lines(text, max, widths);
                let l = area::line_of(&ls, at);
                let x = goal.unwrap_or_else(|| widths.sum(&text[ls[l].0..at]));
                at = match k {
                    Key::Home => ls[l].0,
                    Key::End => area::end_of(text, &ls, l),
                    Key::Up if l == 0 => 0,
                    Key::Down if l + 1 == ls.len() => text.len(),
                    _ => { self.goal = Some(x); area::at_x(text, &ls, if k == Key::Up { l - 1 } else { l + 1 }, x, widths) }
                };
            }
            Key::Ctrl('c') => out.push(Action::Copy(text.clone())),
            Key::Ctrl('x') => { out.push(Action::Copy(core::mem::take(text))); at = 0; }
            Key::Ctrl('v') => out.push(Action::Paste(id)),
            _ => {}
        }
        if (at, text.len()) == before { return false; }
        if text.len() != before.1 { out.push(Action::Edited(id)); }
        *caret = text[..at].chars().count();
        self.reveal(i);
        true
    }

    fn pointer(&mut self, x: i32, y: i32, phase: Phase, out: &mut Vec<Action>) {
        if self.popup.is_some() && self.popup_pointer(x, y, phase, out) { return; }
        if self.drag.is_some() { return self.drag_to(y, phase); }
        let hit = self.widgets.iter().position(|w| w.enabled && w.rect.contains(x, y));
        match phase {
            Phase::Down => {
                let Some(i) = hit else { return };
                if !self.widgets[i].focusable() { return; }
                // A menu leaves the keyboard where it is: what it does is mostly about the control being worked in.
                if matches!(self.widgets[i].kind, Kind::MenuBar { .. }) { return self.press_popup_owner(i, x); }
                let id = self.widgets[i].id;
                if self.focus(Some(id)) { out.push(Action::Focused(id)); }
                if self.press_bar(i, x, y) { return; }
                if matches!(self.widgets[i].kind, Kind::Choice { .. }) { return self.press_popup_owner(i, x); }
                self.pressed = Some(i);
                let r = self.widgets[i].rect;
                let (row_h, line_h) = (self.row_h(), self.line_h());
                let ls = self.area_lines(i);
                let widths = &self.widths;
                match &mut self.widgets[i].kind {
                    Kind::TextArea { text, caret, top, editable: true } => {
                        let l = (*top + ((y - r.y - AREA_TOP) / line_h).max(0) as usize).min(ls.len() - 1);
                        *caret = text[..area::at_x(text, &ls, l, (x - r.x - AREA_PAD) as f32, widths)].chars().count();
                    }
                    Kind::List { items, selected, top } => {
                        let row = *top + ((y - r.y) / row_h).max(0) as usize;
                        if row < items.len() {
                            if *selected == Some(row) { out.push(Action::Activated(id, row)); }
                            else { *selected = Some(row); out.push(Action::Selected(id, row)); }
                        }
                    }
                    Kind::TextField { text, caret } => {
                        let shift = field_shift(widths.sum(&text[..byte_at(text, *caret)]), r.w as f32);
                        let line = [(0, text.len())];
                        *caret = text[..area::at_x(text, &line, 0, (x - r.x) as f32 - FIELD_PAD + shift, widths)].chars().count();
                    }
                    _ => {}
                }
                self.touch(i);
            }
            Phase::Up => {
                let Some(i) = self.pressed.take() else { return };
                self.touch(i);
                if hit != Some(i) { return; }
                let id = self.widgets[i].id;
                match &mut self.widgets[i].kind {
                    Kind::Button => out.push(Action::Pressed(id)),
                    Kind::CheckBox { checked } => { *checked = !*checked; out.push(Action::Toggled(id, *checked)); }
                    _ => {}
                }
            }
            Phase::Move => {}
        }
    }

    /// Whether anything waits to be drawn.
    pub fn needs_draw(&self) -> bool { !self.damage.is_empty() }

    /// Draws what changed into `cv` (the window's content, `w` x `h`). Returns the rectangles drawn as
    /// (x0, y0, x1, y1), at most `max` of them (more are merged into their bounding box).
    pub fn draw(&mut self, cv: &mut Canvas, fonts: &mut Fonts, max: usize) -> Vec<(u16, u16, u16, u16)> {
        let mut rects: Vec<Rect> = Vec::new();
        for r in core::mem::take(&mut self.damage).into_iter().filter_map(|r| r.clamp(self.w, self.h)) {
            if let Some(k) = rects.iter().position(|o| o.intersects(&r)) { rects[k] = rects[k].union(&r); } else { rects.push(r); }
        }
        if rects.len() > max.max(1) {
            let all = rects.iter().skip(1).fold(rects[0], |a, r| a.union(r));
            rects = alloc::vec![all];
        }
        self.learn(fonts);
        let pal = self.theme.palette();
        for r in &rects {
            cv.set_clip(Some((r.x as usize, r.y as usize, (r.x + r.w) as usize, (r.y + r.h) as usize)));
            cv.fill_rect(r.x, r.y, r.w, r.h, pal.bg, 1.0);
            for i in 0..self.widgets.len() {
                if self.widgets[i].rect.grow(3).intersects(r) { self.draw_widget(i, cv, fonts); }
            }
            if self.popup.as_ref().is_some_and(|p| p.area().intersects(r)) { self.draw_popup(cv, fonts); }
        }
        cv.set_clip(None);
        rects.iter().map(|r| (r.x as u16, r.y as u16, (r.x + r.w) as u16, (r.y + r.h) as u16)).collect()
    }

    /// Measures the characters that keys and clicks will need the widths of.
    fn learn(&mut self, fonts: &mut Fonts) {
        let size = self.theme.px(TEXT);
        let widths = &mut self.widths;
        let mut new = false;
        for w in &self.widgets {
            match &w.kind {
                Kind::TextField { text, .. } | Kind::TextArea { text, .. } => new |= widths.learn(fonts, size, text),
                Kind::MenuBar { menus, .. } => for m in menus { new |= widths.learn(fonts, size, &m.title); for t in &m.items { new |= widths.learn(fonts, size, &t.text); } },
                Kind::Choice { items, .. } => for t in items { new |= widths.learn(fonts, size, t); },
                _ => {}
            }
        }
        if new { for i in 0..self.widgets.len() { self.reveal(i); } }
    }

    fn draw_widget(&self, i: usize, cv: &mut Canvas, fonts: &mut Fonts) {
        let w = &self.widgets[i];
        let pal = self.theme.palette();
        let size = self.theme.px(TEXT);
        let (x, y, ww, hh) = (w.rect.x as f32, w.rect.y as f32, w.rect.w as f32, w.rect.h as f32);
        let focused = self.focus == Some(i);
        let pressed = self.pressed == Some(i);
        let fg = if w.enabled { pal.fg } else { pal.dim };
        let mid = y + hh * 0.5 + size * 0.36;
        // A menu bar marks the menu the keyboard is on instead.
        if focused && !matches!(w.kind, Kind::MenuBar { .. }) { cv.stroke_rrect(x - 2.0, y - 2.0, ww + 4.0, hh + 4.0, 8.0, 2.0, pal.focus, 1.0); }
        match &w.kind {
            Kind::Label => { fonts.draw(cv, Face::Regular, size, x, mid, &w.text, fg, 1.0, 0.0); }
            Kind::Button => {
                let bg = if pressed { pal.accent } else { pal.field };
                cv.fill_rrect(x, y, ww, hh, 6.0, bg, 1.0);
                cv.stroke_rrect(x, y, ww, hh, 6.0, 1.0, pal.border, 1.0);
                fonts.draw_centered(cv, Face::Semibold, size, x + ww * 0.5, mid, &w.text, if pressed { pal.on_accent } else { fg }, 1.0);
            }
            Kind::CheckBox { checked } => {
                let b = self.theme.px(18.0);
                let by = y + (hh - b) * 0.5;
                cv.fill_rrect(x, by, b, b, 4.0, if *checked { pal.accent } else { pal.field }, 1.0);
                cv.stroke_rrect(x, by, b, b, 4.0, 1.0, pal.border, 1.0);
                if *checked {
                    cv.line(x + b * 0.22, by + b * 0.52, x + b * 0.42, by + b * 0.72, 2.0, pal.on_accent, 1.0);
                    cv.line(x + b * 0.42, by + b * 0.72, x + b * 0.78, by + b * 0.3, 2.0, pal.on_accent, 1.0);
                }
                fonts.draw(cv, Face::Regular, size, x + b + 8.0, mid, &w.text, fg, 1.0, 0.0);
            }
            Kind::TextField { text, caret } => {
                cv.fill_rrect(x, y, ww, hh, 6.0, pal.field, 1.0);
                cv.stroke_rrect(x, y, ww, hh, 6.0, 1.0, if focused { pal.accent } else { pal.border }, 1.0);
                let (cx0, cy0, cx1, cy1) = cv.clip();
                let inner = (w.rect.x + 4).max(cx0 as i32) as usize;
                let inner_r = ((w.rect.x + w.rect.w - 4) as usize).min(cx1);
                cv.set_clip(Some((inner, cy0, inner_r.max(inner), cy1)));
                // The text scrolls so that the caret stays in view.
                let at = fonts.measure(Face::Regular, size, &text[..byte_at(text, *caret)], 0.0);
                let shift = field_shift(at, ww);
                if text.is_empty() && !focused { fonts.draw(cv, Face::Regular, size, x + FIELD_PAD, mid, &w.text, pal.dim, 1.0, 0.0); }
                else { fonts.draw(cv, Face::Regular, size, x + FIELD_PAD - shift, mid, text, fg, 1.0, 0.0); }
                if focused { cv.fill_rect((x + FIELD_PAD + at - shift) as i32, (y + 5.0) as i32, 2, (hh - 10.0) as i32, pal.accent, 1.0); }
                cv.set_clip(Some((cx0, cy0, cx1, cy1)));
            }
            Kind::List { items, selected, top } => {
                cv.fill_rrect(x, y, ww, hh, 6.0, pal.field, 1.0);
                cv.stroke_rrect(x, y, ww, hh, 6.0, 1.0, pal.border, 1.0);
                let row_h = self.row_h();
                let rows = (w.rect.h / row_h).max(1) as usize;
                let right = if items.len() > rows { scroll::BAR_W } else { 0 };
                for (k, item) in items.iter().enumerate().skip(*top).take(rows) {
                    let ry = y + ((k - top) as i32 * row_h) as f32;
                    let sel = *selected == Some(k);
                    if sel { cv.fill_rect(w.rect.x + 2, ry as i32 + 1, w.rect.w - 4 - right, row_h - 2, pal.accent, if focused { 1.0 } else { 0.45 }); }
                    let t = fonts.fit(Face::Regular, size, item, ww - 14.0 - right as f32, "\u{2026}");
                    fonts.draw(cv, Face::Regular, size, x + 8.0, ry + row_h as f32 * 0.5 + size * 0.36, &t, if sel { pal.on_accent } else { fg }, 1.0, 0.0);
                }
                self.draw_bar(i, cv);
            }
            Kind::TextArea { text, caret, top, editable } => {
                cv.fill_rrect(x, y, ww, hh, 6.0, pal.field, 1.0);
                cv.stroke_rrect(x, y, ww, hh, 6.0, 1.0, if focused { pal.accent } else { pal.border }, 1.0);
                let (max, rows) = self.area_shape(i);
                let line_h = self.line_h();
                let ls = area::lines(text, max, &self.widths);
                let clip = narrow(cv, w.rect.x + 4, w.rect.x + w.rect.w - scroll::BAR_W);
                let base = |k: usize| y + (AREA_TOP + (k - top) as i32 * line_h) as f32 + line_h as f32 * 0.5 + size * 0.36;
                let left = x + AREA_PAD as f32;
                if text.is_empty() && !focused { fonts.draw(cv, Face::Regular, size, left, base(*top), &w.text, pal.dim, 1.0, 0.0); }
                for (k, l) in ls.iter().enumerate().skip(*top).take(rows) { fonts.draw(cv, Face::Regular, size, left, base(k), &text[l.0..l.1], fg, 1.0, 0.0); }
                let at = byte_at(text, *caret);
                let l = area::line_of(&ls, at);
                if focused && *editable && (*top..*top + rows).contains(&l) {
                    let cx = left + fonts.measure(Face::Regular, size, &text[ls[l].0..at], 0.0);
                    cv.fill_rect(cx as i32, w.rect.y + AREA_TOP + (l - top) as i32 * line_h + 1, 2, line_h - 2, pal.accent, 1.0);
                }
                cv.set_clip(Some(clip));
                self.draw_bar(i, cv);
            }
            Kind::Image { px, w: pw, h: ph } => crate::picture::draw(cv, fonts, w, px, *pw, *ph, size, &pal),
            Kind::MenuBar { menus, at } => {
                let open = self.popup.as_ref().filter(|p| p.owner == i).map(|p| p.menu);
                for (k, m) in menus.iter().enumerate() {
                    let r = self.title_rect(i, k);
                    let on = open == Some(k);
                    if on || (focused && *at == k) { cv.fill_rrect(r.x as f32, r.y as f32, r.w as f32, r.h as f32, 5.0, if on { pal.accent } else { pal.border }, 1.0); }
                    fonts.draw_centered(cv, Face::Regular, size, r.x as f32 + r.w as f32 * 0.5, mid, &m.title, if on { pal.on_accent } else { fg }, 1.0);
                }
            }
            Kind::Choice { items, selected } => {
                cv.fill_rrect(x, y, ww, hh, 6.0, pal.field, 1.0);
                cv.stroke_rrect(x, y, ww, hh, 6.0, 1.0, if focused { pal.accent } else { pal.border }, 1.0);
                let (t, c) = match selected.and_then(|s| items.get(s)) { Some(t) => (t, fg), None => (&w.text, pal.dim) };
                let t = fonts.fit(Face::Regular, size, t, ww - 36.0, "\u{2026}");
                fonts.draw(cv, Face::Regular, size, x + FIELD_PAD, mid, &t, c, 1.0, 0.0);
                let (ax, ay) = (x + ww - 16.0, y + hh * 0.5);
                cv.line(ax - 4.0, ay - 2.0, ax, ay + 2.0, 1.6, fg, 1.0);
                cv.line(ax, ay + 2.0, ax + 4.0, ay - 2.0, 1.6, fg, 1.0);
            }
        }
    }
}

/// Between a text field's edge and its text.
pub(crate) const FIELD_PAD: f32 = 8.0;
/// A text area's lines at the usual text size, and the room around them.
const LINE: f32 = 20.0;
const AREA_PAD: i32 = 8;
const AREA_TOP: i32 = 6;

/// How far a text field's text moves left so that a caret `at` pixels into it shows.
fn field_shift(at: f32, w: f32) -> f32 { (at - (w - 2.0 * FIELD_PAD)).max(0.0) }

/// Draws only between `x0` and `x1` from here on; returns what was drawn to before.
fn narrow(cv: &mut Canvas, x0: i32, x1: i32) -> (usize, usize, usize, usize) {
    let was = cv.clip();
    let l = (x0.max(0) as usize).max(was.0);
    cv.set_clip(Some((l, was.1, (x1.max(0) as usize).min(was.2).max(l), was.3)));
    was
}

/// The byte offset of character `n` of `s`.
pub(crate) fn byte_at(s: &str, n: usize) -> usize { s.char_indices().nth(n).map_or(s.len(), |(b, _)| b) }

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use crate::event::Pointer;
    use alloc::vec;

    fn ui() -> Ui {
        let mut u = Ui::new(320, 200, Theme::default());
        let mut c = Column::new(10, 10, 300, 8);
        u.text_field(1, c.next(28), "Name");
        let r = c.row(28, 2);
        u.button(2, r[0], "Save");
        u.check_box(3, r[1], "Dark", false);
        u.label(4, c.next(20), "hello");
        u.list(5, c.next(3 * ROW_H), vec!["a".into(), "b".into(), "c".into(), "d".into()]);
        u
    }
    fn click(u: &mut Ui, x: i32, y: i32) -> Vec<Action> {
        let mut a = u.event(&Event::Pointer(Pointer { x, y, phase: Phase::Down, buttons: 1 }));
        a.extend(u.event(&Event::Pointer(Pointer { x, y, phase: Phase::Up, buttons: 0 })));
        a
    }

    #[test]
    fn tab_moves_the_focus_past_labels() {
        let mut u = ui();
        let mut seen = vec![];
        for _ in 0..5 { u.event(&Event::Key(Key::Tab)); seen.push(u.focused().unwrap()); }
        assert_eq!(seen, vec![1, 2, 3, 5, 1]);
        u.event(&Event::Key(Key::BackTab));
        assert_eq!(u.focused(), Some(5));
        u.set_enabled(3, false);
        u.focus(Some(2));
        u.event(&Event::Key(Key::Tab));
        assert_eq!(u.focused(), Some(5), "a disabled control is skipped");
    }

    #[test]
    fn typing_editing_and_the_clipboard_actions() {
        let mut u = ui();
        u.focus(Some(1));
        for c in "héllo".chars() { u.event(&Event::Key(Key::Char(c))); }
        assert_eq!(u.text(1), "héllo");
        u.event(&Event::Key(Key::Left));
        u.event(&Event::Key(Key::Backspace));
        assert_eq!(u.text(1), "hélo");
        u.event(&Event::Key(Key::Home));
        u.event(&Event::Key(Key::Delete));
        assert_eq!(u.text(1), "élo");
        assert_eq!(u.event(&Event::Key(Key::Ctrl('c'))), vec![Action::Copy("élo".into())]);
        assert_eq!(u.event(&Event::Key(Key::Ctrl('v'))), vec![Action::Paste(1)]);
        u.insert(1, "a\nb");
        assert_eq!(u.text(1), "a bélo", "pasted at the caret, one line");
        assert_eq!(u.event(&Event::Key(Key::Ctrl('x'))), vec![Action::Copy("a bélo".into()), Action::Edited(1)]);
        assert_eq!(u.text(1), "");
        assert_eq!(u.event(&Event::Key(Key::Enter)), vec![Action::Submitted(1)]);
    }

    #[test]
    fn clicks_press_toggle_and_select() {
        let mut u = ui();
        let b = u.widget(2).unwrap().rect;
        assert_eq!(click(&mut u, b.x + 5, b.y + 5), vec![Action::Focused(2), Action::Pressed(2)]);
        let c = u.widget(3).unwrap().rect;
        assert_eq!(click(&mut u, c.x + 5, c.y + 5), vec![Action::Focused(3), Action::Toggled(3, true)]);
        assert!(u.checked(3));
        // A press that leaves the button before the release does nothing.
        u.event(&Event::Pointer(Pointer { x: b.x + 5, y: b.y + 5, phase: Phase::Down, buttons: 1 }));
        assert!(u.event(&Event::Pointer(Pointer { x: 0, y: 199, phase: Phase::Up, buttons: 0 })).is_empty());
        let l = u.widget(5).unwrap().rect;
        assert_eq!(click(&mut u, l.x + 5, l.y + ROW_H + 3), vec![Action::Focused(5), Action::Selected(5, 1)]);
        assert_eq!(click(&mut u, l.x + 5, l.y + ROW_H + 3), vec![Action::Activated(5, 1)]);
        assert!(click(&mut u, 5, 199).is_empty(), "nothing there");
    }

    #[test]
    fn lists_scroll_with_the_keyboard() {
        let mut u = ui();
        u.focus(Some(5));
        for _ in 0..4 { u.event(&Event::Key(Key::Down)); }
        assert_eq!(u.selected(5), Some(3));
        assert!(matches!(u.widget(5).unwrap().kind, Kind::List { top: 1, .. }), "three rows shown: the fourth scrolls in");
        assert_eq!(u.event(&Event::Key(Key::Enter)), vec![Action::Activated(5, 3)]);
        assert_eq!(u.event(&Event::Key(Key::Home)), vec![Action::Selected(5, 0)]);
    }

    fn fonts() -> Fonts {
        let r = include_bytes!("../../assets/fonts/Inter-Regular-sub.ttf");
        Fonts::new(r, include_bytes!("../../assets/fonts/Inter-SemiBold-sub.ttf"), r)
    }
    fn key(u: &mut Ui, k: Key) -> Vec<Action> { u.event(&Event::Key(k)) }
    fn point(u: &mut Ui, x: i32, y: i32, phase: Phase) -> Vec<Action> { u.event(&Event::Pointer(Pointer { x, y, phase, buttons: 1 })) }
    fn caret(u: &Ui, id: WidgetId) -> (usize, usize) { match u.widget(id).unwrap().kind { Kind::TextArea { caret, top, .. } => (caret, top), _ => panic!() } }

    #[test]
    fn a_press_that_also_comes_as_a_touch_counts_once() {
        use crate::event::Touch;
        let mut u = ui();
        let l = u.widget(5).unwrap().rect;
        let mut a = Vec::new();
        for phase in [Phase::Down, Phase::Up] {
            a.extend(point(&mut u, l.x + 5, l.y + 3, phase));
            a.extend(u.event(&Event::Touch(Touch { id: 0, x: l.x + 5, y: l.y + 3, phase })));
        }
        assert_eq!(a, vec![Action::Focused(5), Action::Selected(5, 0)]);
        // A real touch, and a second one in the same place.
        for _ in 0..2 { for phase in [Phase::Down, Phase::Up] { a.extend(u.event(&Event::Touch(Touch { id: 0, x: l.x + 5, y: l.y + 3, phase }))); } }
        assert_eq!(a[2..], [Action::Activated(5, 0), Action::Activated(5, 0)]);
    }

    #[test]
    fn a_text_area_is_edited_line_by_line() {
        let mut u = Ui::new(320, 200, Theme::default());
        // Three lines show; before it was drawn each character counts 7.5 pixels: 27 fit.
        u.text_area(1, Rect::new(10, 10, 226, 72), "Notes");
        u.focus(Some(1));
        for c in "one\ntwo three four five six seven".chars() { key(&mut u, if c == '\n' { Key::Enter } else { Key::Char(c) }); }
        assert_eq!(u.text(1), "one\ntwo three four five six seven");
        assert_eq!(u.area_lines(0), vec![(0, 4 - 1), (4, 28), (28, 33)], "broken before `seven`");
        assert_eq!(caret(&u, 1), (33, 0));
        // Up keeps to the column across a short line, and stops at the start.
        key(&mut u, Key::Up);
        assert_eq!(caret(&u, 1).0, 9);
        key(&mut u, Key::Up);
        assert_eq!(caret(&u, 1).0, 3);
        key(&mut u, Key::Down);
        assert_eq!(caret(&u, 1).0, 9);
        key(&mut u, Key::End);
        assert_eq!(caret(&u, 1).0, 27, "before the space the line was broken at");
        key(&mut u, Key::Home);
        assert_eq!(caret(&u, 1).0, 4);
        assert_eq!(key(&mut u, Key::Backspace), vec![Action::Edited(1)]);
        assert!(u.text(1).starts_with("onetwo "));
        assert_eq!(key(&mut u, Key::Enter), vec![Action::Edited(1)]);
        // A paste keeps its lines, and the caret stays in view.
        u.insert(1, "a\r\nb\rc\td\n\n\n");
        assert_eq!(u.text(1), "one\na\nb\nc d\n\n\ntwo three four five six seven");
        assert_eq!(caret(&u, 1), (14, 4));
        assert_eq!(key(&mut u, Key::Ctrl('v')), vec![Action::Paste(1)]);
        assert!(key(&mut u, Key::Escape).is_empty());
        // A click goes to the character nearest; past the last line, to that line.
        click(&mut u, 10 + 8 + 16, 10 + 6 + 5);
        assert_eq!(caret(&u, 1).0, 12, "the fifth line is empty");
        click(&mut u, 10 + 8 + 16, 10 + 6 + 45);
        assert_eq!(caret(&u, 1).0, 16);
        assert_eq!(key(&mut u, Key::Ctrl('x')).len(), 2);
        assert_eq!((u.text(1), caret(&u, 1)), ("", (0, 0)));
        for k in [Key::Up, Key::Down, Key::Home, Key::End, Key::Left, Key::Right, Key::Backspace, Key::Delete] { assert!(key(&mut u, k).is_empty()); }
    }

    #[test]
    fn a_text_view_scrolls_and_is_not_changed() {
        let mut u = Ui::new(320, 200, Theme::default());
        let t: String = (0..10).map(|n| alloc::format!("line {n}\n")).collect();
        u.text_view(1, Rect::new(0, 0, 200, 72), &t);
        u.focus(Some(1));
        assert!(key(&mut u, Key::Char('x')).is_empty() && key(&mut u, Key::Backspace).is_empty() && !u.insert(1, "x"));
        assert_eq!(u.text(1), t);
        key(&mut u, Key::Down);
        assert_eq!(caret(&u, 1), (0, 1));
        key(&mut u, Key::End);
        assert_eq!(caret(&u, 1), (0, 8), "eleven lines, the last one empty");
        assert!(!u.scroll(1, 1) && u.scroll(1, -3));
        assert_eq!(caret(&u, 1), (0, 5));
        assert_eq!(key(&mut u, Key::Ctrl('c')), vec![Action::Copy(t)]);
    }

    #[test]
    fn scroll_bars() {
        let mut u = Ui::new(200, 200, Theme::default());
        u.list(1, Rect::new(0, 0, 100, 4 * ROW_H), (0..40).map(|n| alloc::format!("{n}")).collect());
        let top = |u: &Ui| match u.widget(1).unwrap().kind { Kind::List { top, .. } => top, _ => panic!() };
        let (track, h) = u.bar(0).unwrap();
        assert_eq!((h.y, h.h), (track.y, 20));
        // Below the handle: a page on, and the selection stays.
        assert_eq!(click(&mut u, h.x + 2, 80), vec![Action::Focused(1)]);
        assert_eq!((top(&u), u.selected(1)), (4, None));
        // The handle goes with the pointer, also beside the bar, and no further than the ends.
        let h = u.bar(0).unwrap().1;
        point(&mut u, h.x + 2, h.y + 5, Phase::Down);
        point(&mut u, 5, 500, Phase::Move);
        assert_eq!(top(&u), 36);
        assert_eq!(u.bar(0).unwrap().1.y + 20, track.y + track.h);
        point(&mut u, 5, track.y + 5 + (track.h - 20) / 2, Phase::Move);
        assert_eq!(top(&u), 18);
        point(&mut u, 5, 0, Phase::Up);
        assert_eq!(top(&u), 18);
        assert!(point(&mut u, 5, 199, Phase::Move).is_empty() && top(&u) == 18, "let go");
        // The wheel, three rows a step, over the list only.
        assert!(u.event(&Event::Scroll { x: 5, y: 5, by: 2 }).is_empty());
        assert_eq!(top(&u), 24);
        u.event(&Event::Scroll { x: 150, y: 5, by: 2 });
        assert_eq!(top(&u), 24);
        u.event(&Event::Scroll { x: 5, y: 5, by: i32::MIN });
        assert_eq!(top(&u), 0);
        // Fewer rows than there is room for: no bar, and a click there is a row.
        u.set_items(1, vec!["a".into(), "b".into()]);
        assert!(u.bar(0).is_none());
        assert_eq!(click(&mut u, h.x + 2, ROW_H + 2), vec![Action::Selected(1, 1)]);
    }

    fn menus() -> Ui {
        let mut u = Ui::new(320, 200, Theme::default());
        u.menu_bar(1, Rect::new(0, 0, 320, 28), vec![Menu::new("File", &["New\tCtrl+N", "Open", "-", "Quit\tCtrl+Q"]), Menu::new("Edit", &["Copy all\tCtrl+C"])]);
        u.text_field(2, Rect::new(10, 40, 200, 28), "");
        u.choice(3, Rect::new(10, 80, 120, 28), vec!["Small".into(), "Large".into()], None, "Size");
        u
    }

    #[test]
    fn menus_open_and_are_chosen_from() {
        let mut u = menus();
        // With the pointer: press, press again on an item; or press, drag, let go.
        point(&mut u, 5, 5, Phase::Down);
        point(&mut u, 5, 5, Phase::Up);
        assert!(u.popup.is_some(), "it stays open");
        assert_eq!(click(&mut u, 20, 28 + 5 + 26 + 5), vec![Action::Menu(1, 0, 1)]);
        assert!(u.popup.is_none());
        let edit = u.title_rect(0, 1);
        point(&mut u, 5, 5, Phase::Down);
        point(&mut u, edit.x + 5, 5, Phase::Move);
        point(&mut u, edit.x + 5, 40, Phase::Move);
        assert_eq!(point(&mut u, edit.x + 5, 40, Phase::Up), vec![Action::Menu(1, 1, 0)]);
        // The line between groups is no item; a press beside the menu only closes it.
        click(&mut u, 5, 5);
        assert!(click(&mut u, 20, 28 + 5 + 2 * 26 + 5).is_empty() && u.popup.is_some());
        assert!(click(&mut u, 300, 50).is_empty() && u.popup.is_none());
        assert_eq!(u.focused(), None, "neither the menu nor the field under the press took it");
        // With the keys.
        u.focus(Some(1));
        key(&mut u, Key::Home);
        for k in [Key::Left, Key::Enter] { assert!(key(&mut u, k).is_empty()); }
        key(&mut u, Key::Right);
        key(&mut u, Key::Down);
        assert_eq!(key(&mut u, Key::Up), vec![]);
        key(&mut u, Key::Up);
        assert_eq!(key(&mut u, Key::Enter), vec![Action::Menu(1, 0, 3)], "up from the first is the last");
        key(&mut u, Key::Enter);
        assert!(key(&mut u, Key::Escape).is_empty() && u.popup.is_none());
        // Shortcuts, except the clipboard's in a text, and items that are off.
        assert_eq!(key(&mut u, Key::Ctrl('q')), vec![Action::Menu(1, 0, 3)]);
        assert_eq!(key(&mut u, Key::Ctrl('c')), vec![Action::Menu(1, 1, 0)]);
        u.focus(Some(2));
        assert_eq!(key(&mut u, Key::Ctrl('c')), vec![Action::Copy("".into())]);
        assert_eq!(key(&mut u, Key::Ctrl('n')), vec![Action::Menu(1, 0, 0)]);
        u.set_item_enabled(1, 0, 0, false);
        assert!(key(&mut u, Key::Ctrl('n')).is_empty());
        click(&mut u, 5, 5);
        assert!(click(&mut u, 20, 28 + 5 + 5).is_empty());
        assert_eq!(key(&mut u, Key::Tab), vec![Action::Focused(3)], "Tab closes it and goes on");
        assert!(u.popup.is_none());
    }

    #[test]
    fn choices() {
        let mut u = menus();
        u.focus(Some(3));
        assert_eq!(key(&mut u, Key::Down), vec![Action::Selected(3, 0)]);
        assert_eq!(key(&mut u, Key::Down), vec![Action::Selected(3, 1)]);
        assert!(key(&mut u, Key::Down).is_empty());
        key(&mut u, Key::Enter);
        assert_eq!(u.popup.as_ref().map(|p| p.owner), Some(2));
        key(&mut u, Key::Up);
        assert_eq!(key(&mut u, Key::Enter), vec![Action::Selected(3, 0)]);
        assert_eq!(u.selected(3), Some(0));
        click(&mut u, 20, 90);
        assert!(click(&mut u, 20, 108 + 5 + 5).is_empty(), "the one already chosen");
        assert!(u.popup.is_none());
        // More choices than fit: opened where there is room, and scrolled to the one marked.
        u.set_items(3, (0..30).map(|n| alloc::format!("{n}")).collect());
        assert_eq!(u.selected(3), None);
        u.select(3, Some(25));
        // The wheel turns the open list, whatever is under the pointer.
        key(&mut u, Key::Enter);
        u.event(&Event::Scroll { x: 5, y: 5, by: -100 });
        let at = u.popup.as_ref().unwrap().area().grow(-10);
        assert_eq!(click(&mut u, 20, at.y + 5 + 5), vec![Action::Selected(3, 0)]);
        u.select(3, Some(25));
        key(&mut u, Key::Enter);
        let shown = u.popup.as_ref().unwrap().area().grow(-10);
        assert!(shown.y >= 0 && shown.y + shown.h <= 200, "{shown:?}");
        key(&mut u, Key::End);
        assert_eq!(key(&mut u, Key::Enter), vec![Action::Selected(3, 29)]);
        click(&mut u, 20, 90);
        u.set_items(3, vec![]);
        assert!(u.popup.is_none());
        assert!(click(&mut u, 20, 90).is_empty() && u.popup.is_none(), "nothing to choose from");
    }

    #[test]
    fn what_opens_is_drawn_over_the_rest_and_leaves_nothing() {
        let (mut u, mut fonts) = (menus(), fonts());
        u.text_area(4, Rect::new(10, 115, 300, 72), "Notes");
        u.set_text(4, "Some words\u{e9} that go on for more than one line of this area, so that it is broken.\n\n\nEnd");
        u.image(5, Rect::new(220, 40, 90, 60), 180, 30, (0..5400).collect(), "A picture");
        let mut cv = Canvas::new(320, 200, 0);
        u.draw(&mut cv, &mut fonts, 16);
        let before = cv.px.clone();
        click(&mut u, 5, 5);
        u.draw(&mut cv, &mut fonts, 16);
        let open = cv.px.clone();
        assert_ne!(open, before);
        // Something under the open menu changes: the menu is still whole.
        u.set_text(2, "changed");
        u.draw(&mut cv, &mut fonts, 16);
        let p = u.popup.as_ref().unwrap().area().grow(-10);
        for y in p.y..p.y + p.h { for x in p.x + 1..p.x + p.w - 1 { let i = (y * 320 + x) as usize; assert_eq!(cv.px[i], open[i], "at {x},{y}"); } }
        u.set_text(2, "");
        key(&mut u, Key::Escape);
        u.focus(None);
        u.draw(&mut cv, &mut fonts, 16);
        assert!(cv.px == before, "closed: as it was");
        // Drawn piece by piece or at once, it looks the same.
        for id in [2, 4, 5, 3, 1] { u.set_enabled(id, true); u.draw(&mut cv, &mut fonts, 16); }
        assert!(cv.px == before);
        if let Ok(f) = std::env::var("APPKIT_SHOT") {
            u.focus(Some(4)); click(&mut u, 5, 5); u.draw(&mut cv, &mut fonts, 16);
            let mut o = alloc::format!("P6 320 200 255\n").into_bytes();
            for c in &cv.px { o.extend([(c >> 16) as u8, (c >> 8) as u8, *c as u8]); }
            std::fs::write(f, o).unwrap();
        }
    }

    #[test]
    fn draws_only_what_changed() {
        let mut fonts = fonts();
        let mut u = ui();
        let mut cv = Canvas::new(320, 200, 0);
        assert_eq!(u.draw(&mut cv, &mut fonts, 16), vec![(0, 0, 320, 200)], "the first draw is everything");
        assert!(!u.needs_draw());
        let before = cv.px.clone();
        u.set_checked(3, true);
        let d = u.draw(&mut cv, &mut fonts, 16);
        assert_eq!(d.len(), 1);
        let r = u.widget(3).unwrap().rect.grow(3);
        assert_eq!(d[0], (r.x as u16, r.y as u16, (r.x + r.w) as u16, (r.y + r.h) as u16));
        let changed: Vec<usize> = (0..before.len()).filter(|&i| before[i] != cv.px[i]).collect();
        assert!(!changed.is_empty());
        assert!(changed.iter().all(|&i| r.contains((i % 320) as i32, (i / 320) as i32)), "only the check box's pixels changed");
        // The dark look draws everything again, in other colours.
        u.set_theme(Theme { dark: true, ..Theme::default() });
        assert_eq!(u.draw(&mut cv, &mut fonts, 16), vec![(0, 0, 320, 200)]);
        assert_eq!(cv.px[199 * 320 + 319], Theme { dark: true, ..Theme::default() }.palette().bg);
        // Many changes at once are merged to fit the submission's limit.
        for id in [1, 2, 3, 4, 5] { u.set_text(id, "x"); }
        assert_eq!(u.draw(&mut cv, &mut fonts, 2).len(), 1);
    }
}
