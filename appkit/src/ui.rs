//! Standard controls: labels, buttons, text fields, check boxes and lists, laid out in a window's content.
//!
//! A [`Ui`] keeps its controls (retained), takes [`Event`]s and answers with [`Action`]s the app acts on,
//! moves the keyboard focus (Tab, Shift-Tab, a click), and draws only what changed: [`Ui::draw`] returns the
//! rectangles it drew, ready for a surface submission. Everything here is plain computation: the
//! clipboard, for example, is reached by the app through the [`Action::Copy`] and [`Action::Paste`] it gets.
use crate::event::{Event, Key, Phase};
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
    fn focusable(&self) -> bool { self.enabled && !matches!(self.kind, Kind::Label) }
}

/// What the person did, for the app to act on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// A button was pressed (click, Enter or Space).
    Pressed(WidgetId),
    Toggled(WidgetId, bool),
    /// A text field's text changed.
    Edited(WidgetId),
    /// Enter in a text field.
    Submitted(WidgetId),
    /// A list row was selected (click or arrows) ...
    Selected(WidgetId, usize),
    /// ... or chosen (Enter, or a click on the row already selected).
    Activated(WidgetId, usize),
    /// Ctrl-C (or Ctrl-X, which also cleared the field) in a text field: put this on the clipboard.
    Copy(String),
    /// Ctrl-V in a text field: the app reads the clipboard and calls [`Ui::insert`].
    Paste(WidgetId),
    /// The keyboard focus moved to this control.
    Focused(WidgetId),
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
const TEXT: f32 = 15.0;

pub struct Ui {
    widgets: Vec<Widget>,
    focus: Option<usize>,
    pressed: Option<usize>,
    damage: Vec<Rect>,
    pub theme: Theme,
    w: i32,
    h: i32,
}

impl Ui {
    pub fn new(w: u32, h: u32, theme: Theme) -> Ui {
        let mut u = Ui { widgets: Vec::new(), focus: None, pressed: None, damage: Vec::new(), theme, w: w as i32, h: h as i32 };
        u.invalidate_all();
        u
    }

    fn add(&mut self, id: WidgetId, kind: Kind, rect: Rect, text: &str) -> WidgetId {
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

    /// Removes every control (for a new screen in the same window).
    pub fn clear(&mut self) { self.widgets.clear(); self.focus = None; self.pressed = None; self.invalidate_all(); }

    fn idx(&self, id: WidgetId) -> Option<usize> { self.widgets.iter().position(|w| w.id == id) }
    pub fn widget(&self, id: WidgetId) -> Option<&Widget> { self.idx(id).map(|i| &self.widgets[i]) }
    pub fn widgets(&self) -> &[Widget] { &self.widgets }
    fn touch(&mut self, i: usize) { let r = self.widgets[i].rect.grow(3); self.damage.push(r); }
    pub fn invalidate_all(&mut self) { self.damage.clear(); self.damage.push(Rect::new(0, 0, self.w, self.h)); }
    pub fn size(&self) -> (u32, u32) { (self.w as u32, self.h as u32) }
    pub fn resize(&mut self, w: u32, h: u32) { self.w = w as i32; self.h = h as i32; self.invalidate_all(); }
    pub fn set_theme(&mut self, t: Theme) { if t != self.theme { self.theme = t; self.invalidate_all(); } }

    /// The text of a label, text field (what was typed) or other control (its caption).
    pub fn text(&self, id: WidgetId) -> &str {
        match self.widget(id) { Some(Widget { kind: Kind::TextField { text, .. }, .. }) => text, Some(w) => &w.text, None => "" }
    }
    pub fn set_text(&mut self, id: WidgetId, s: &str) {
        let Some(i) = self.idx(id) else { return };
        match &mut self.widgets[i].kind {
            Kind::TextField { text, caret } => { *text = String::from(s); *caret = text.chars().count(); }
            _ => self.widgets[i].text = String::from(s),
        }
        self.touch(i);
    }
    /// Inserts text at a text field's caret (a paste); newlines become spaces.
    pub fn insert(&mut self, id: WidgetId, s: &str) -> bool {
        let Some(i) = self.idx(id) else { return false };
        let Kind::TextField { text, caret } = &mut self.widgets[i].kind else { return false };
        let at = byte_at(text, *caret);
        let clean: String = s.chars().map(|c| if c == '\n' || c == '\r' || c == '\t' { ' ' } else { c }).collect();
        text.insert_str(at, &clean);
        *caret += clean.chars().count();
        self.touch(i);
        true
    }
    pub fn checked(&self, id: WidgetId) -> bool { matches!(self.widget(id), Some(Widget { kind: Kind::CheckBox { checked: true }, .. })) }
    pub fn set_checked(&mut self, id: WidgetId, on: bool) {
        let Some(i) = self.idx(id) else { return };
        if let Kind::CheckBox { checked } = &mut self.widgets[i].kind { *checked = on; self.touch(i); }
    }
    pub fn selected(&self, id: WidgetId) -> Option<usize> {
        match self.widget(id) { Some(Widget { kind: Kind::List { selected, .. }, .. }) => *selected, _ => None }
    }
    pub fn set_items(&mut self, id: WidgetId, new: Vec<String>) {
        let Some(i) = self.idx(id) else { return };
        if let Kind::List { items, selected, top } = &mut self.widgets[i].kind { *items = new; *selected = None; *top = 0; self.touch(i); }
    }
    pub fn select(&mut self, id: WidgetId, row: Option<usize>) {
        let Some(i) = self.idx(id) else { return };
        let rows = (self.widgets[i].rect.h / ROW_H).max(1) as usize;
        if let Kind::List { items, selected, top } = &mut self.widgets[i].kind {
            *selected = row.filter(|r| *r < items.len());
            if let Some(r) = *selected { if r < *top { *top = r; } else if r >= *top + rows { *top = r + 1 - rows; } }
            self.touch(i);
        }
    }
    pub fn set_enabled(&mut self, id: WidgetId, on: bool) {
        let Some(i) = self.idx(id) else { return };
        self.widgets[i].enabled = on;
        if !on && self.focus == Some(i) { self.focus = None; }
        self.touch(i);
    }

    pub fn focused(&self) -> Option<WidgetId> { self.focus.map(|i| self.widgets[i].id) }
    /// Gives the keyboard focus to a control (None: to none).
    pub fn focus(&mut self, id: Option<WidgetId>) -> bool {
        let to = match id { Some(id) => match self.idx(id) { Some(i) if self.widgets[i].focusable() => Some(i), _ => return false }, None => None };
        if to == self.focus { return false; }
        if let Some(o) = self.focus { self.touch(o); }
        self.focus = to;
        if let Some(n) = to { self.touch(n); }
        true
    }
    fn move_focus(&mut self, back: bool, out: &mut Vec<Action>) {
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
            Event::Pointer(p) => self.pointer(p.x, p.y, p.phase, &mut out),
            Event::Touch(t) if t.id == 0 => self.pointer(t.x, t.y, t.phase, &mut out),
            _ => {}
        }
        out
    }

    fn key(&mut self, k: Key, out: &mut Vec<Action>) {
        match k {
            Key::Tab => return self.move_focus(false, out),
            Key::BackTab => return self.move_focus(true, out),
            _ => {}
        }
        let Some(i) = self.focus else { return };
        let id = self.widgets[i].id;
        let rows = (self.widgets[i].rect.h / ROW_H).max(1) as usize;
        let mut changed = true;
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
            Kind::Label => changed = false,
        }
        if changed { self.touch(i); }
    }

    fn pointer(&mut self, x: i32, y: i32, phase: Phase, out: &mut Vec<Action>) {
        let hit = self.widgets.iter().position(|w| w.enabled && w.rect.contains(x, y));
        match phase {
            Phase::Down => {
                let Some(i) = hit else { return };
                if !self.widgets[i].focusable() { return; }
                let id = self.widgets[i].id;
                if self.focus(Some(id)) { out.push(Action::Focused(id)); }
                self.pressed = Some(i);
                let r = self.widgets[i].rect;
                match &mut self.widgets[i].kind {
                    Kind::List { items, selected, top } => {
                        let row = *top + ((y - r.y) / ROW_H).max(0) as usize;
                        if row < items.len() {
                            if *selected == Some(row) { out.push(Action::Activated(id, row)); }
                            else { *selected = Some(row); out.push(Action::Selected(id, row)); }
                        }
                    }
                    Kind::TextField { text, caret } => *caret = text.chars().count(),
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
        let pal = self.theme.palette();
        for r in &rects {
            cv.set_clip(Some((r.x as usize, r.y as usize, (r.x + r.w) as usize, (r.y + r.h) as usize)));
            cv.fill_rect(r.x, r.y, r.w, r.h, pal.bg, 1.0);
            for i in 0..self.widgets.len() {
                if self.widgets[i].rect.grow(3).intersects(r) { self.draw_widget(i, cv, fonts); }
            }
        }
        cv.set_clip(None);
        rects.iter().map(|r| (r.x as u16, r.y as u16, (r.x + r.w) as u16, (r.y + r.h) as u16)).collect()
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
        if focused { cv.stroke_rrect(x - 2.0, y - 2.0, ww + 4.0, hh + 4.0, 8.0, 2.0, pal.focus, 1.0); }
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
                let before: String = text.chars().take(*caret).collect();
                let at = fonts.measure(Face::Regular, size, &before, 0.0);
                let shift = (at - (ww - 16.0)).max(0.0);
                if text.is_empty() && !focused { fonts.draw(cv, Face::Regular, size, x + 8.0, mid, &w.text, pal.dim, 1.0, 0.0); }
                else { fonts.draw(cv, Face::Regular, size, x + 8.0 - shift, mid, text, fg, 1.0, 0.0); }
                if focused { cv.fill_rect((x + 8.0 + at - shift) as i32, (y + 5.0) as i32, 2, (hh - 10.0) as i32, pal.accent, 1.0); }
                cv.set_clip(Some((cx0, cy0, cx1, cy1)));
            }
            Kind::List { items, selected, top } => {
                cv.fill_rrect(x, y, ww, hh, 6.0, pal.field, 1.0);
                cv.stroke_rrect(x, y, ww, hh, 6.0, 1.0, pal.border, 1.0);
                let rows = (w.rect.h / ROW_H).max(1) as usize;
                for (k, item) in items.iter().enumerate().skip(*top).take(rows) {
                    let ry = y + ((k - top) as i32 * ROW_H) as f32;
                    let sel = *selected == Some(k);
                    if sel { cv.fill_rect(w.rect.x + 2, ry as i32 + 1, w.rect.w - 4, ROW_H - 2, pal.accent, if focused { 1.0 } else { 0.45 }); }
                    fonts.draw(cv, Face::Regular, size, x + 8.0, ry + ROW_H as f32 * 0.5 + size * 0.36, item, if sel { pal.on_accent } else { fg }, 1.0, 0.0);
                }
            }
        }
    }
}

/// The byte offset of character `n` of `s`.
fn byte_at(s: &str, n: usize) -> usize { s.char_indices().nth(n).map_or(s.len(), |(b, _)| b) }

#[cfg(test)]
mod tests {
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

    #[test]
    fn draws_only_what_changed() {
        let fonts_r = include_bytes!("../../assets/fonts/Inter-Regular-sub.ttf");
        let fonts_s = include_bytes!("../../assets/fonts/Inter-SemiBold-sub.ttf");
        let mut fonts = Fonts::new(fonts_r, fonts_s, fonts_r);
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
