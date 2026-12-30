//! Standard controls: labels, buttons, text fields, check boxes, lists, text areas, pictures, menus and choices, laid
//! out in a window's content.
//!
//! A [`Ui`] keeps its controls (retained), takes [`Event`]s and answers with [`Action`]s the app acts on,
//! moves the keyboard focus (Tab, Shift-Tab, a click), and draws only what changed: [`Ui::draw`] returns the
//! rectangles it drew, ready for a surface submission. Everything here is plain computation: the
//! clipboard, for example, is reached by the app through the [`Action::Copy`] and [`Action::Paste`] it gets.
use crate::area::{self, Row, Widths};
use crate::edit::text_of;
use crate::event::{Event, Key, Phase};
use crate::menu::{Menu, Popup};
use crate::scroll;
use crate::theme::Theme;
use alloc::collections::BTreeMap;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use gfx::canvas::Canvas;
use gfx::scale::Scale;
use gfx::text::{line_start, Face, Fonts};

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
    /// A picture, the `w` x `h` pixels (0x00RRGGBB) that are kept of it (1.2).
    Image { px: crate::picture::Pixels, w: usize, h: usize },
    /// A row of menus (1.2); `at` is the one the keyboard is on.
    /// `outside`: they are on the bar at the top of the screen, and not in the window.
    MenuBar { menus: Vec<Menu>, at: usize, outside: bool, /** Items with a tick: menu, item. */ ticks: Vec<(usize, usize)> },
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
    pub(crate) fn focusable(&self) -> bool { self.enabled && !matches!(self.kind, Kind::Label | Kind::Image { .. } | Kind::MenuBar { outside: true, .. }) }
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
    /// Ctrl-C (or Ctrl-X, which also took it out) in a text: what is selected, or else all of it, for the clipboard.
    Copy(String),
    /// Ctrl-V in a text field: the app reads the clipboard and calls [`Ui::insert`].
    Paste(WidgetId),
    /// The keyboard focus moved to this control.
    Focused(WidgetId),
    /// A menu's item was chosen (1.2): the menu bar, the menu and the item in it.
    Menu(WidgetId, usize, usize),
    /// What is selected in a text is dragged away (1.9, only after [`Ui::drag_texts`]): it is given to the system, which
    /// takes it to where the button is let go.
    Drag(String),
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

/// What a field for a password shows for each letter.
const DOT: char = '\u{2022}';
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
    /// Lines that are not simply one character after another, as they are drawn: of paragraphs from the left, and from the right.
    rows: [BTreeMap<String, Rc<Row>>; 2],
    /// Where Up and Down in a text area keep to, in pixels from the start of a line.
    pub(crate) goal: Option<f32>,
    /// The other end of what is selected in the text control that has the keyboard, in characters; the caret is one end.
    pub(crate) anchor: Option<usize>,
    /// Where a place starts that `find` marked in a control without the keyboard; it ends at that control's caret.
    pub(crate) found: Option<(WidgetId, usize)>,
    pub(crate) history: Vec<crate::edit::History>,
    /// Controls that do not show now.
    hidden: Vec<WidgetId>,
    /// What the screen reader says before the name of a control.
    pub(crate) about: Vec<(WidgetId, String)>,
    /// Text areas where Tab is typed.
    tabs: Vec<WidgetId>,
    /// Another window has the keyboard.
    behind: bool,
    /// What was typed into fields that show dots.
    pub(crate) secrets: Vec<(WidgetId, String)>,
    /// The scroll bar being dragged: its control, and where in the handle it was taken.
    pub(crate) drag: Option<(usize, i32)>,
    pub(crate) popup: Option<Popup>,
    /// The last pointer event, which may come again as a touch.
    pointed: Option<(i32, i32, Phase)>,
    /// When the events being handled came, in milliseconds ([`Ui::time`]).
    now: u64,
    /// The last press: when, where, and how often in a row it was made there; and the characters it selected.
    presses: (u64, i32, i32, u8),
    /// The count for the next press, from who knows it.
    counted: u8,
    /// What was typed to find a row of a list, and when the last of it.
    ahead: (String, u64),
    pub(crate) taken: (usize, usize),
    pub(crate) drags: crate::drag::Drags,
    /// The system shows an app's menus on the bar at the top of the screen.
    pub(crate) bar: bool,
    /// The person's language, and what the app has in it.
    pub(crate) lang: (gfx::intl::Locale, crate::words::Words),
    /// Controls that keep their side in languages written from the right.
    fixed: Vec<WidgetId>,
    /// How many pixels the screen has for a point, and how large pictures are shown on it.
    pub(crate) scale: Scale,
    pub(crate) shown: Vec<(WidgetId, crate::picture::Shown)>,
}

/// Presses this close in time and place are a double or a triple click.
const AGAIN_MS: u64 = 500;
const AGAIN_PX: i32 = 4;
/// Letters this close in time are one name that is looked for in a list.
const AHEAD_MS: u64 = 1000;

impl Ui {
    pub fn new(w: u32, h: u32, theme: Theme) -> Ui {
        let mut u = Ui { lang: (gfx::intl::LOCALES[1], crate::words::Words::NONE), fixed: Vec::new(), scale: Scale::ONE, shown: Vec::new(), widgets: Vec::new(), focus: None, pressed: None, damage: Vec::new(), widths: Widths::new(theme.px(TEXT)), rows: Default::default(), theme, w: w as i32, h: h as i32, goal: None, anchor: None, history: Vec::new(), hidden: Vec::new(), found: None, about: Vec::new(), tabs: Vec::new(), secrets: Vec::new(), drag: None, popup: None, pointed: None, now: 0, presses: (0, 0, 0, 0), counted: 0, ahead: (String::new(), 0), taken: (0, 0), drags: Default::default(), bar: false, behind: false };
        u.invalidate_all();
        u
    }

    pub(crate) fn add(&mut self, id: WidgetId, kind: Kind, rect: Rect, text: &str) -> WidgetId {
        debug_assert!(self.idx(id).is_none(), "widget ids are unique");
        self.widgets.push(Widget { id, kind, rect, text: String::from(text), enabled: true });
        self.touch(self.widgets.len() - 1);
        id
    }
    pub fn label(&mut self, id: WidgetId, r: Rect, text: &str) -> WidgetId { self.add(id, Kind::Label, r, text) }
    pub fn button(&mut self, id: WidgetId, r: Rect, caption: &str) -> WidgetId { self.add(id, Kind::Button, r, caption) }
    pub fn text_field(&mut self, id: WidgetId, r: Rect, placeholder: &str) -> WidgetId { self.add(id, Kind::TextField { text: String::new(), caret: 0 }, r, placeholder) }
    /// A field for a password (1.17): it shows a dot for each letter, and nothing that was typed can be copied, dragged or read
    /// out of it. [`Ui::secret`] has it; [`Ui::set_text`] with an empty text forgets it.
    pub fn secret_field(&mut self, id: WidgetId, r: Rect, placeholder: &str) -> WidgetId { self.secrets.push((id, String::new())); self.text_field(id, r, placeholder) }
    /// What was typed into a [`Ui::secret_field`].
    pub fn secret(&self, id: WidgetId) -> &str { self.secrets.iter().find(|s| s.0 == id).map_or("", |s| &s.1) }
    pub fn check_box(&mut self, id: WidgetId, r: Rect, caption: &str, checked: bool) -> WidgetId { self.add(id, Kind::CheckBox { checked }, r, caption) }
    pub fn list(&mut self, id: WidgetId, r: Rect, items: Vec<String>) -> WidgetId { self.add(id, Kind::List { items, selected: None, top: 0 }, r, "") }
    /// Several lines of text to edit (1.2); `placeholder` shows while it is empty.
    pub fn text_area(&mut self, id: WidgetId, r: Rect, placeholder: &str) -> WidgetId { self.add(id, Kind::TextArea { text: String::new(), caret: 0, top: 0, editable: true }, r, placeholder) }
    /// Several lines of text to read (1.2): it scrolls and can be copied, not changed.
    pub fn text_view(&mut self, id: WidgetId, r: Rect, text: &str) -> WidgetId { self.add(id, Kind::TextArea { text: String::from(text), caret: 0, top: 0, editable: false }, r, "") }

    /// Removes every control (for a new screen in the same window).
    pub fn clear(&mut self) { self.widgets.clear(); self.drags.forget(); self.history.clear(); self.hidden.clear(); self.found = None; self.about.clear(); self.tabs.clear(); self.secrets.clear(); self.fixed.clear(); self.shown.clear(); self.focus = None; self.anchor = None; self.pressed = None; self.drag = None; self.popup = None; self.invalidate_all(); }

    pub(crate) fn idx(&self, id: WidgetId) -> Option<usize> { self.widgets.iter().position(|w| w.id == id) }
    pub fn widget(&self, id: WidgetId) -> Option<&Widget> { self.idx(id).map(|i| &self.widgets[i]) }
    pub fn widgets(&self) -> &[Widget] { &self.widgets }
    /// The window has the keyboard now, or another one does. Behind that no caret shows and nothing is in the person's colour: these say
    /// where the keys go.
    fn in_front(&mut self, on: bool) {
        if self.behind == !on { return; }
        self.behind = !on;
        if !on { self.close_popup(); }
        for i in 0..self.widgets.len() {
            let coloured = match &self.widgets[i].kind {
                Kind::CheckBox { checked } => *checked,
                Kind::List { selected, .. } => selected.is_some(),
                Kind::TextField { .. } | Kind::TextArea { .. } => self.selected_bytes(i).is_some(),
                _ => false,
            };
            if coloured || self.focus == Some(i) { self.touch(i); }
        }
    }
    /// The colours that the controls have now.
    fn colours(&self) -> crate::theme::Palette { if self.behind { self.theme.palette_behind() } else { self.theme.palette() } }

    pub(crate) fn touch(&mut self, i: usize) { let r = self.at(i).grow(3); self.damage.push(r); }

    /// Whether the window is laid out from the right, as for a person whose language is written that way (1.22). An app puts its
    /// controls where they go in a window that is read from the left; each then stands as far from the right edge as it was put
    /// from the left one, with what is in it turned round as well.
    pub fn mirrored(&self) -> bool { self.lang.0.rtl }
    /// Whether a control changes sides in a mirrored window (1.22); at the start every one does. The digits of a keypad and the
    /// buttons of a player keep theirs in every language.
    pub fn set_mirrored(&mut self, id: WidgetId, on: bool) {
        let Some(i) = self.idx(id).filter(|_| self.fixed.contains(&id) == on) else { return };
        self.touch(i);
        if on { self.fixed.retain(|f| *f != id); } else { self.fixed.push(id); }
        self.touch(i);
        self.close_popup();
    }
    /// Where a control stands in the window (1.22), as pointer events count. Not what the app gave ([`Widget::rect`]) in a mirrored
    /// window.
    pub fn place(&self, id: WidgetId) -> Option<Rect> { self.idx(id).map(|i| self.at(i)) }
    /// Whether what is in control `i` runs from the right.
    pub(crate) fn flips(&self, i: usize) -> bool { self.lang.0.rtl && !self.fixed.contains(&self.widgets[i].id) }
    pub(crate) fn at(&self, i: usize) -> Rect {
        let r = self.widgets[i].rect;
        if self.flips(i) { Rect::new(self.w - r.x - r.w, r.y, r.w, r.h) } else { r }
    }
    /// Where the text of an area begins: past its scroll bar where that is on the left.
    pub(crate) fn area_left(&self, i: usize) -> i32 { self.at(i).x + if self.flips(i) { scroll::BAR_W + 2 } else { AREA_PAD } }
    pub fn invalidate_all(&mut self) { self.damage.clear(); self.damage.push(Rect::new(0, 0, self.w, self.h)); }
    pub fn size(&self) -> (u32, u32) { (self.w as u32, self.h as u32) }
    pub fn resize(&mut self, w: u32, h: u32) {
        // The row that `app_menus` made goes across the window.
        let row = |w: i32| Rect::new(4, 2, w - 8, crate::menu::MENU_ROW - 4);
        let was = row(self.w);
        for m in self.widgets.iter_mut().filter(|m| matches!(m.kind, Kind::MenuBar { outside: false, .. }) && m.rect == was) { m.rect = row(w as i32); }
        self.w = w as i32; self.h = h as i32; self.popup = None; self.invalidate_all();
    }
    pub fn set_theme(&mut self, t: Theme) { if t != self.theme { self.theme = t; self.invalidate_all(); } }

    /// Puts a control in another place, as when the window has a new size (1.4). A picture keeps the size it was given.
    pub fn set_rect(&mut self, id: WidgetId, r: Rect) {
        let Some(i) = self.idx(id).filter(|&i| self.widgets[i].rect != r) else { return };
        self.touch(i);
        self.widgets[i].rect = r;
        self.close_popup();
        self.drag = None;
        self.goal = None;
        self.reveal(i);
        self.touch(i);
    }

    /// The height of a list's row: [`ROW_H`], more with larger text.
    pub fn row_h(&self) -> i32 { (self.theme.px(ROW_H as f32) as i32).max(ROW_H) }

    /// The text of a label, text field or area (what was typed) or other control (its caption).
    pub fn text(&self, id: WidgetId) -> &str {
        match self.widget(id) { Some(Widget { kind: Kind::TextField { text, .. } | Kind::TextArea { text, .. }, .. }) => text, Some(w) => &w.text, None => "" }
    }
    /// A text field's caret goes to the end of its new text, a text area's to the start.
    pub fn set_text(&mut self, id: WidgetId, s: &str) {
        let Some(i) = self.idx(id) else { return };
        let dots = self.secrets.iter_mut().find(|x| x.0 == id).map(|x| { x.1 = String::from(s); s.chars().map(|_| DOT).collect::<String>() });
        let s = dots.as_deref().unwrap_or(s);
        match &mut self.widgets[i].kind {
            Kind::TextField { text, caret } => { *text = String::from(s); *caret = text.chars().count(); }
            Kind::TextArea { text, caret, top, .. } => { *text = String::from(s); (*caret, *top) = (0, 0); }
            _ => self.widgets[i].text = String::from(s),
        }
        self.history.retain(|h| !h.is_of(id));
        self.unselect(i);
        self.touch(i);
    }
    /// What a control is called: a label's text, a button's caption, a text's or choice's placeholder. The screen reader
    /// says it too, and for a list or a text to read it is the only name there is (1.3).
    pub fn set_caption(&mut self, id: WidgetId, s: &str) {
        let Some(i) = self.idx(id) else { return };
        if self.widgets[i].text != s { self.widgets[i].text = String::from(s); self.touch(i); }
    }
    /// What the screen reader says before a control's name, such as the question a button answers; empty for nothing
    /// (1.4). It is said and never logged.
    pub fn set_about(&mut self, id: WidgetId, s: &str) {
        self.about.retain(|a| a.0 != id);
        if !s.is_empty() { self.about.push((id, String::from(s))); }
        if let Some(i) = self.idx(id) { self.touch(i); }
    }
    /// Inserts text at a text field's or area's caret, in place of what is selected there (a paste). In a field, newlines
    /// become spaces.
    pub fn insert(&mut self, id: WidgetId, s: &str) -> bool {
        let Some(i) = self.idx(id) else { return false };
        if self.secrets.iter().any(|x| x.0 == id) {
            let s: String = self.secret(id).chars().chain(s.chars().filter(|c| !c.is_control())).collect();
            self.set_text(id, &s);
            return true;
        }
        let (at, s) = match &self.widgets[i].kind {
            Kind::TextField { text, caret } | Kind::TextArea { text, caret, .. } => (byte_at(text, *caret), self.fitting(i, s)),
            _ => return false,
        };
        let Some(s) = s else { return false };
        self.replace(i, self.selected_bytes(i).unwrap_or((at, at)), &s);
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
        if !on && self.focus == Some(i) { (self.focus, self.anchor) = (None, None); }
        if !on { self.close_popup(); }
        self.touch(i);
    }

    /// Shows a control or takes it out of sight; controls that share a place take turns there (1.4).
    pub fn set_visible(&mut self, id: WidgetId, on: bool) {
        let Some(i) = self.idx(id) else { return };
        if on != self.hidden.contains(&id) { return; }
        if on { self.hidden.retain(|h| *h != id); } else { self.hidden.push(id); }
        if !on && self.focus == Some(i) { (self.focus, self.anchor) = (None, None); }
        if !on { self.close_popup(); self.drag = None; }
        self.touch(i);
    }
    /// Tab types a tab in this text area instead of going on to the next control (1.4). Shift-Tab still leaves it, so
    /// that the keyboard reaches everything.
    pub fn set_tabs(&mut self, id: WidgetId, on: bool) { self.tabs.retain(|t| *t != id); if on { self.tabs.push(id); } }
    pub fn visible(&self, id: WidgetId) -> bool { !self.hidden.contains(&id) }
    /// Shown and not switched off: it takes clicks and shortcuts.
    /// Whether the button is held on a control.
    pub(crate) fn is_pressed(&self) -> bool { self.pressed.is_some() }
    pub(crate) fn live(&self, i: usize) -> bool { self.widgets[i].enabled && self.visible(self.widgets[i].id) }
    fn can_focus(&self, i: usize) -> bool { self.widgets[i].focusable() && self.visible(self.widgets[i].id) }

    pub fn focused(&self) -> Option<WidgetId> { self.focus.map(|i| self.widgets[i].id) }
    /// Gives the keyboard focus to a control (None: to none).
    pub fn focus(&mut self, id: Option<WidgetId>) -> bool {
        let to = match id { Some(id) => match self.idx(id) { Some(i) if self.can_focus(i) => Some(i), _ => return false }, None => None };
        if to == self.focus { return false; }
        (self.goal, self.anchor) = (None, None);
        // A place that was found there is the selection now.
        if let Some(f) = self.found.filter(|f| Some(f.0) == id) { (self.anchor, self.found) = (Some(f.1), None); }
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
            if self.can_focus(i) {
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
            Event::BarMenu { menu, item, .. } => self.bar_chosen(menu, item, &mut out),
            Event::Menu { x, y } => self.menu_at(x, y, &mut out),
            Event::Over { x, y } => self.over(Some((x, y))),
            Event::Away | Event::DropText { .. } => self.over(None),
            Event::Focus(on) => self.in_front(on),
            Event::Touch(t) if t.id == 0 => if self.pointed.take() != Some((t.x, t.y, t.phase)) { self.pointer(t.x, t.y, t.phase, &mut out) },
            _ => {}
        }
        out
    }

    fn key(&mut self, k: Key, out: &mut Vec<Action>) {
        if self.popup.is_some() { return self.popup_key(k.plain(), out); }
        let text = self.focus.is_some_and(|i| matches!(self.widgets[i].kind, Kind::TextField { .. } | Kind::TextArea { .. }));
        let k = if text { k } else { k.plain() };
        // A menu's shortcut, unless it is one of the clipboard keys in a text.
        if let Key::Ctrl(c) = k {
            if !(text && matches!(c, 'a' | 'c' | 'x' | 'v' | 'z' | 'y')) { if let Some(a) = self.shortcut(c) { out.push(a); return; } }
        }
        if k == Key::Tab { if let Some(id) = self.focused().filter(|id| self.tabs.contains(id)) { self.insert(id, "\t"); out.push(Action::Edited(id)); return; } }
        match k {
            Key::Tab => return self.move_focus(false, out),
            Key::BackTab => return self.move_focus(true, out),
            _ => {}
        }
        let Some(i) = self.focus else { return };
        if k == Key::Menu { return self.menu_of_text(i, None); }
        let id = self.widgets[i].id;
        let rows = (self.widgets[i].rect.h / self.row_h()).max(1) as usize;
        let mut changed = true;
        if matches!(self.widgets[i].kind, Kind::TextField { .. } | Kind::TextArea { .. }) { if self.text_key(i, k, out) { self.touch(i); } return; }
        // Menus stand side by side, from the right in a mirrored window.
        let k = match (&self.widgets[i].kind, k) { (Kind::MenuBar { .. }, Key::Left) if self.flips(i) => Key::Right, (Kind::MenuBar { .. }, Key::Right) if self.flips(i) => Key::Left, _ => k };
        match &mut self.widgets[i].kind {
            Kind::Button => match k {
                Key::Enter | Key::Char(' ') => out.push(Action::Pressed(id)),
                _ => changed = false,
            },
            Kind::CheckBox { checked } => match k {
                Key::Enter | Key::Char(' ') => { *checked = !*checked; out.push(Action::Toggled(id, *checked)); }
                _ => changed = false,
            },
            Kind::List { items, selected, top } => {
                let n = items.len();
                if n == 0 { return; }
                let (cur, page) = (*selected, (rows - 1).max(1));
                let next = match k {
                    Key::Down => Some(cur.map_or(0, |s| (s + 1).min(n - 1))),
                    Key::Up => Some(cur.map_or(0, |s| s.saturating_sub(1))),
                    Key::PageDown => Some(cur.map_or(0, |s| (s + page).min(n - 1))),
                    Key::PageUp => Some(cur.map_or(0, |s| s.saturating_sub(page))),
                    Key::Home => Some(0),
                    Key::End => Some(n - 1),
                    Key::Enter => { if let Some(s) = cur { out.push(Action::Activated(id, s)); } return; }
                    // The next row that begins with what is typed; the same letter again goes on to the next one with it.
                    Key::Char(c) if !c.is_control() => {
                        let (typed, at) = &mut self.ahead;
                        if self.now.saturating_sub(*at) > AHEAD_MS { typed.clear(); }
                        if typed.is_empty() && c == ' ' { return; }
                        *at = self.now;
                        typed.extend(c.to_lowercase());
                        let same = typed.chars().all(|t| Some(t) == typed.chars().next());
                        let begins = |k: &usize, t: &str| items[*k].chars().flat_map(char::to_lowercase).take(t.chars().count()).eq(t.chars());
                        let from = cur.map_or(0, |s| if typed.chars().count() == 1 { s + 1 } else { s });
                        (from..from + n).map(|k| k % n).find(|k| begins(k, typed))
                            .or_else(|| { let first = typed.chars().next().filter(|_| same)?; let from = cur.map_or(0, |s| s + 1); (from..from + n).map(|k| k % n).find(|k| begins(k, first.encode_utf8(&mut [0; 4]))) })
                    }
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
            Kind::MenuBar { menus, at, .. } => match k {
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
            Kind::Label | Kind::Image { .. } | Kind::TextField { .. } | Kind::TextArea { .. } => changed = false,
        }
        if changed { self.touch(i); }
    }

    /// A text area's width for text and the rows it shows.
    pub(crate) fn area_shape(&self, i: usize) -> (f32, usize) {
        let r = self.widgets[i].rect;
        ((r.w - AREA_PAD - scroll::BAR_W - 2) as f32, ((r.h - 2 * AREA_TOP) / self.line_h()).max(1) as usize)
    }
    pub(crate) fn line_h(&self) -> i32 { (self.theme.px(LINE) as i32).max(1) }
    pub(crate) fn area_lines(&self, i: usize) -> Vec<(usize, usize)> {
        let Kind::TextArea { text, .. } = &self.widgets[i].kind else { return Vec::new() };
        area::lines(text, self.area_shape(i).0, &self.widths)
    }
    /// Whether the paragraph of text control `i` that byte `at` is in is written from right to left. One without letters goes as the
    /// person's language does; in a field, which may hold a number or a sum, from the left.
    pub(crate) fn from_right(&self, i: usize, at: usize) -> bool {
        let (Some((text, _)), field) = (text_of(&self.widgets[i].kind), matches!(self.widgets[i].kind, Kind::TextField { .. })) else { return false };
        let from = text[..at].rfind('\n').map_or(0, |k| k + 1);
        gfx::text::direction(text[from..].split('\n').next().unwrap_or("")).unwrap_or(!field && self.lang.0.rtl)
    }
    /// Where the characters of a line of text control `i` are, and where the line begins, from the left end of the room for text.
    pub(crate) fn row(&self, i: usize, (a, b): (usize, usize)) -> (Rc<Row>, f32) {
        let Some((text, caret)) = text_of(&self.widgets[i].kind) else { return (Rc::new(Row::plain("", false, &self.widths)), 0.0) };
        let right = self.from_right(i, a);
        let row = self.rows[right as usize].get(&text[a..b]).cloned().unwrap_or_else(|| Rc::new(Row::plain(&text[a..b], right, &self.widths)));
        let x = match self.widgets[i].kind {
            Kind::TextField { .. } => line_start(row.width, right, self.widgets[i].rect.w as f32 - 2.0 * FIELD_PAD, Some(row.x(byte_at(text, caret)))),
            _ => line_start(row.width, right, self.area_shape(i).0, None),
        };
        (row, x)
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
    /// How far Page Up and Page Down go: what shows, less a line to go on from.
    pub(crate) fn page(&self, i: usize) -> usize { self.extent(i).map_or(1, |e| (e.1 - 1).max(1)) }
    /// Scrolls a text area that is edited so that its caret shows.
    pub(crate) fn reveal(&mut self, i: usize) { self.show(i, false); }
    /// The same for one that is only read, where the caret is an end of what is selected.
    pub(crate) fn follow(&mut self, i: usize) { self.show(i, true); }
    fn show(&mut self, i: usize, always: bool) {
        let (ls, rows) = match self.widgets[i].kind { Kind::TextArea { .. } => (self.area_lines(i), self.area_shape(i).1), _ => return };
        let Kind::TextArea { text, caret, top, editable } = &mut self.widgets[i].kind else { return };
        if *editable || always {
            let l = area::line_of(&ls, byte_at(text, *caret));
            *top = (*top).clamp((l + 1).saturating_sub(rows), l);
        }
        *top = (*top).min(ls.len().saturating_sub(rows));
    }

    /// When the events that follow came, in milliseconds since any fixed moment. The SDK's runner says so before each;
    /// without it no two presses are a double click (1.4).
    pub fn time(&mut self, ms: u64) { self.now = ms; }

    /// How often in a row the button was pressed where the next press is, as the system counted ([`Decoder::presses`](crate::event::Decoder::presses));
    /// 0: the `Ui` counts itself, by [`time`](Self::time). The SDK's runner says so before each event (1.21).
    pub fn presses(&mut self, n: u8) { self.counted = n.min(3); }
    /// That number, for an app that counts presses on what it draws itself (1.22): valid while it handles the press; 0 if the
    /// system does not say.
    pub fn press_count(&self) -> u8 { self.counted }

    /// How often in a row the button is pressed here: 1, 2, 3, then from 1 again.
    fn count_press(&mut self, x: i32, y: i32) {
        if self.counted > 0 { self.presses = (self.now, x, y, core::mem::take(&mut self.counted)); return; }
        let (at, px, py, n) = self.presses;
        let again = n > 0 && self.now > 0 && self.now.saturating_sub(at) <= AGAIN_MS && (x - px).abs() <= AGAIN_PX && (y - py).abs() <= AGAIN_PX;
        self.presses = (self.now, x, y, if again { n % 3 + 1 } else { 1 });
    }

    fn pointer(&mut self, x: i32, y: i32, phase: Phase, out: &mut Vec<Action>) {
        if phase == Phase::Down { self.count_press(x, y); }
        if self.popup.is_some() && self.popup_pointer(x, y, phase, out) { return; }
        if self.drag.is_some() { return self.drag_to(y, phase); }
        let hit = (0..self.widgets.len()).find(|&i| self.live(i) && self.at(i).contains(x, y));
        match phase {
            Phase::Down => {
                let Some(i) = hit else { return };
                if !self.widgets[i].focusable() { return; }
                // A menu leaves the keyboard where it is: what it does is mostly about the control being worked in.
                if matches!(self.widgets[i].kind, Kind::MenuBar { .. }) { return self.press_popup_owner(i, x); }
                let id = self.widgets[i].id;
                let held = self.presses.3 == 1 && self.hold(i, x, y);
                if self.focus(Some(id)) { out.push(Action::Focused(id)); }
                if held || self.press_bar(i, x, y) { return; }
                if matches!(self.widgets[i].kind, Kind::Choice { .. }) { return self.press_popup_owner(i, x); }
                self.pressed = Some(i);
                let r = self.at(i);
                let row_h = self.row_h();
                match &mut self.widgets[i].kind {
                    Kind::List { items, selected, top } => {
                        let row = *top + ((y - r.y) / row_h).max(0) as usize;
                        if row < items.len() {
                            if *selected == Some(row) { out.push(Action::Activated(id, row)); }
                            else { *selected = Some(row); out.push(Action::Selected(id, row)); }
                        }
                    }
                    Kind::TextField { .. } | Kind::TextArea { .. } => self.point_text(i, x, y, self.presses.3, false),
                    _ => {}
                }
                self.touch(i);
            }
            Phase::Up => {
                self.let_go(x, y);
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
            // Text is selected by dragging over it.
            Phase::Move => if self.pull(x, y, out) {} else if let Some(i) = self.pressed { self.point_text(i, x, y, self.presses.3, true); },
        }
    }

    /// Whether anything waits to be drawn.
    pub fn needs_draw(&self) -> bool { !self.damage.is_empty() }

    /// Draws what changed into `cv` (the window's content, `w` x `h` points). Returns the rectangles drawn as
    /// (x0, y0, x1, y1) in its pixels, at most `max` of them (more are merged into their bounding box).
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
        // A pixel at the edge can belong to two points: then what the next one shows is drawn there again, too.
        let more = i32::from(!cv.scale().is_whole());
        let mut drawn = Vec::with_capacity(rects.len());
        for r in &rects {
            cv.set_clip(Some((r.x as usize, r.y as usize, (r.x + r.w) as usize, (r.y + r.h) as usize)));
            let c = cv.pixel_clip();
            cv.fill_pixels(c.0 as i32, c.1 as i32, c.2 as i32, c.3 as i32, pal.bg, 1.0);
            for i in 0..self.widgets.len() {
                if self.at(i).grow(3 + more).intersects(r) && self.visible(self.widgets[i].id) { self.draw_widget(i, cv, fonts); }
            }
            if self.popup.as_ref().is_some_and(|p| p.area().grow(more).intersects(r)) { self.draw_popup(cv, fonts); }
            drawn.push((c.0 as u16, c.1 as u16, c.2 as u16, c.3 as u16));
        }
        cv.set_clip(None);
        drawn
    }

    /// How many pixels the screen has for a point, in percent (1.23): 100 on ordinary screens, 125 to 300 on those with small
    /// ones. Everything an app says and is told counts in points; the pictures it makes itself ([`Ui::fine_image`]) are sharp there
    /// with as many pixels as [`Ui::pixels`] says. When it changes, `App::resized` is called.
    pub fn scale(&self) -> u32 { self.scale.percent() }
    /// How many whole pixels so many points have on the screen (1.23).
    pub fn pixels(&self, points: u32) -> u32 { self.scale.first(points.min(1 << 20) as i32) as u32 }
    /// The SDK's runner says what the screen has; false if there is no such scale.
    #[doc(hidden)]
    pub fn set_scale(&mut self, percent: u32) -> bool {
        let Some(s) = Scale::from_percent(percent) else { return false };
        if s != self.scale { self.scale = s; self.invalidate_all(); }
        true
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
        // The lines that show, and a page before and after them.
        let mut old = core::mem::take(&mut self.rows);
        if new { old = Default::default(); }
        for i in 0..self.widgets.len() {
            let Some((text, _)) = text_of(&self.widgets[i].kind) else { continue };
            if !self.lang.0.rtl && !text.chars().any(gfx::text::complex) { continue; }
            let (top, rows) = match self.widgets[i].kind { Kind::TextArea { top, .. } => (top, self.area_shape(i).1), _ => (0, 1) };
            for (a, b) in self.text_lines(i).into_iter().skip(top.saturating_sub(rows)).take(3 * rows) {
                let (line, right) = (&text[a..b], self.from_right(i, a));
                if !right && !line.chars().any(gfx::text::complex) || self.rows[right as usize].contains_key(line) { continue; }
                let row = old[right as usize].remove(line).unwrap_or_else(|| Rc::new(Row::drawn(line, right, &self.widths, fonts, size)));
                self.rows[right as usize].insert(String::from(line), row);
            }
        }
    }

    /// Draws a line of text control `i` at `left`, `base`, with what is marked under it: bytes `sel` of the line, and past its end if
    /// the selection goes on. Returns where the line begins.
    #[allow(clippy::too_many_arguments)]
    fn draw_row(&self, i: usize, (a, b): (usize, usize), cv: &mut Canvas, fonts: &mut Fonts, left: f32, base: f32, (y, h): (i32, i32), fg: gfx::Color) {
        let (size, pal) = (self.theme.px(TEXT), self.colours());
        let Some((text, _)) = text_of(&self.widgets[i].kind) else { return };
        let (row, x) = self.row(i, (a, b));
        let left = left + x;
        if let Some((from, to)) = self.selected_bytes(i).filter(|s| s.0 <= b && s.1 > a) {
            let mut marks = row.marks(from.max(a) - a, to.min(b) - a);
            // A line that ends within it is marked a little past its end, so that empty ones show too.
            if to > b {
                let end = if row.right { (-size * 0.4, 0.0) } else { (row.width, row.width + size * 0.4) };
                match marks.iter_mut().find(|m| if row.right { m.0 <= 0.1 } else { m.1 >= row.width - 0.1 }) { Some(m) => *m = (m.0.min(end.0), m.1.max(end.1)), None => marks.push(end) }
            }
            for (x0, x1) in marks { cv.fill_rect((left + x0) as i32, y, (left + x1) as i32 - (left + x0) as i32, h, pal.accent, MARK); }
        }
        // (A line that is one character after another has no parts kept.)
        let line = &text[a..b];
        let fresh; let row = if row.parts.is_empty() { fresh = Row::drawn(line, row.right, &self.widths, fonts, size); &fresh } else { &*row };
        for &(p, q, x) in &row.parts { fonts.draw_line(cv, Face::Regular, size, left + x, base, &line[p..q], row.right, fg); }
    }

    fn draw_widget(&self, i: usize, cv: &mut Canvas, fonts: &mut Fonts) {
        let w = &self.widgets[i];
        let pal = self.colours();
        let size = self.theme.px(TEXT);
        let (at, flips) = (self.at(i), self.flips(i));
        let (x, y, ww, hh) = (at.x as f32, at.y as f32, at.w as f32, at.h as f32);
        // A line of text between `l` and `r`, from the side the window is read from.
        let line = |cv: &mut Canvas, fonts: &mut Fonts, (l, r): (f32, f32), base: f32, s: &str, c: gfx::Color| {
            if flips { fonts.draw_right(cv, Face::Regular, size, r, base, s, c, 1.0); } else { fonts.draw(cv, Face::Regular, size, l, base, s, c, 1.0, 0.0); }
        };
        let focused = self.focus == Some(i) && !self.behind;
        let pressed = self.pressed == Some(i);
        let fg = if w.enabled { pal.fg } else { pal.dim };
        let mid = y + hh * 0.5 + size * 0.36;
        // A menu bar marks the menu the keyboard is on instead.
        if focused && !matches!(w.kind, Kind::MenuBar { .. }) { cv.stroke_rrect(x - 2.0, y - 2.0, ww + 4.0, hh + 4.0, 8.0, 2.0, pal.focus, 1.0); }
        match &w.kind {
            // No text runs out of its control: what is outside would stay when the text changes.
            Kind::Label => {
                let t = fonts.fit(Face::Regular, size, &w.text, ww, "\u{2026}");
                line(cv, fonts, (x, x + ww), mid, &t, fg);
            }
            Kind::Button => {
                let bg = if pressed { pal.accent } else { pal.field };
                cv.fill_rrect(x, y, ww, hh, 6.0, bg, 1.0);
                cv.stroke_rrect(x, y, ww, hh, 6.0, 1.0, pal.border, 1.0);
                let t = fonts.fit(Face::Semibold, size, &w.text, ww - 8.0, "\u{2026}");
                fonts.draw_centered(cv, Face::Semibold, size, x + ww * 0.5, mid, &t, if pressed { pal.on_accent } else { fg }, 1.0);
            }
            Kind::CheckBox { checked } => {
                let b = self.theme.px(18.0);
                let (bx, by) = (if flips { x + ww - b } else { x }, y + (hh - b) * 0.5);
                cv.fill_rrect(bx, by, b, b, 4.0, if *checked { pal.accent } else { pal.field }, 1.0);
                cv.stroke_rrect(bx, by, b, b, 4.0, 1.0, pal.border, 1.0);
                if *checked {
                    cv.line(bx + b * 0.22, by + b * 0.52, bx + b * 0.42, by + b * 0.72, 2.0, pal.on_accent, 1.0);
                    cv.line(bx + b * 0.42, by + b * 0.72, bx + b * 0.78, by + b * 0.3, 2.0, pal.on_accent, 1.0);
                }
                let t = fonts.fit(Face::Regular, size, &w.text, ww - b - 8.0, "\u{2026}");
                line(cv, fonts, (x + b + 8.0, x + ww - b - 8.0), mid, &t, fg);
            }
            Kind::TextField { text, caret } => {
                cv.fill_rrect(x, y, ww, hh, 6.0, pal.field, 1.0);
                cv.stroke_rrect(x, y, ww, hh, 6.0, 1.0, if focused { pal.accent } else { pal.border }, 1.0);
                let (cx0, cy0, cx1, cy1) = cv.clip();
                let inner = (at.x + 4).max(cx0 as i32) as usize;
                let inner_r = ((at.x + at.w - 4).max(0) as usize).min(cx1);
                cv.set_clip(Some((inner, cy0, inner_r.max(inner), cy1)));
                let tall = ((y + 5.0) as i32, (hh - 10.0) as i32);
                // The text scrolls so that the caret stays in view.
                let (row, from) = self.row(i, (0, text.len()));
                let left = x + FIELD_PAD + from;
                if text.is_empty() && !focused { hint(cv, fonts, size, (x + FIELD_PAD, x + ww - FIELD_PAD), mid, &w.text, pal.dim); }
                else { self.draw_row(i, (0, text.len()), cv, fonts, x + FIELD_PAD, mid, tall, fg); }
                if focused { cv.fill_rect((left + row.x(byte_at(text, *caret))) as i32, tall.0, 2, tall.1, pal.accent, 1.0); }
                // Where what is dragged over it would go.
                if let Some(m) = self.mark_in(i) { cv.fill_rect((left + row.x(crate::drag::within(text, m))) as i32, tall.0, 2, tall.1, fg, 1.0); }
                cv.set_clip(Some((cx0, cy0, cx1, cy1)));
            }
            Kind::List { items, selected, top } => {
                cv.fill_rrect(x, y, ww, hh, 6.0, pal.field, 1.0);
                cv.stroke_rrect(x, y, ww, hh, 6.0, 1.0, pal.border, 1.0);
                let row_h = self.row_h();
                let rows = (at.h / row_h).max(1) as usize;
                let bar = if items.len() > rows { scroll::BAR_W } else { 0 };
                let (left, right) = if flips { (bar, 0) } else { (0, bar) };
                let lit = if focused { pal.accent } else { gfx::canvas::mix(pal.field, pal.accent, 0.45) };
                for (k, item) in items.iter().enumerate().skip(*top).take(rows) {
                    let ry = y + ((k - top) as i32 * row_h) as f32;
                    let sel = *selected == Some(k);
                    if sel { cv.fill_rect(at.x + 2 + left, ry as i32 + 1, at.w - 4 - bar, row_h - 2, lit, 1.0); }
                    let t = fonts.fit(Face::Regular, size, item, ww - 14.0 - bar as f32, "\u{2026}");
                    line(cv, fonts, (x + 8.0 + left as f32, x + ww - 8.0 - right as f32), ry + row_h as f32 * 0.5 + size * 0.36, &t, if sel { crate::theme::accent_foreground(lit) } else { fg });
                }
                self.draw_bar(i, cv);
            }
            Kind::TextArea { text, caret, top, editable } => {
                cv.fill_rrect(x, y, ww, hh, 6.0, pal.field, 1.0);
                cv.stroke_rrect(x, y, ww, hh, 6.0, 1.0, if focused { pal.accent } else { pal.border }, 1.0);
                let (max, rows) = self.area_shape(i);
                let line_h = self.line_h();
                let ls = area::lines(text, max, &self.widths);
                let clip = if flips { narrow(cv, at.x + scroll::BAR_W, at.x + at.w - 4) } else { narrow(cv, at.x + 4, at.x + at.w - scroll::BAR_W) };
                let base = |k: usize| y + (AREA_TOP + (k - top) as i32 * line_h) as f32 + line_h as f32 * 0.5 + size * 0.36;
                let left = self.area_left(i) as f32;
                if text.is_empty() && !focused { hint(cv, fonts, size, (left, left + max), base(*top), &w.text, pal.dim); }
                let place = |k: usize| at.y + AREA_TOP + (k - top) as i32 * line_h;
                for (k, l) in ls.iter().enumerate().skip(*top).take(rows) { self.draw_row(i, *l, cv, fonts, left, base(k), (place(k), line_h), fg); }
                let mut bar = |at: usize, c: gfx::Color| {
                    let l = area::line_of(&ls, at);
                    if !(*top..*top + rows).contains(&l) { return; }
                    let (row, from) = self.row(i, ls[l]);
                    cv.fill_rect((left + from + row.x(at - ls[l].0)) as i32, place(l) + 1, 2, line_h - 2, c, 1.0);
                };
                if focused && *editable { bar(byte_at(text, *caret), pal.accent); }
                if let Some(m) = self.mark_in(i) { bar(crate::drag::within(text, m), fg); }
                cv.set_clip(Some(clip));
                self.draw_bar(i, cv);
            }
            Kind::Image { px, w: pw, h: ph } => crate::picture::draw(cv, fonts, at, &w.text, (px, *pw, *ph), self.shown.iter().find(|s| s.0 == w.id).map(|s| s.1), size, &pal),
            Kind::MenuBar { outside: true, .. } => {}
            Kind::MenuBar { menus, at: now, .. } => {
                let open = self.popup.as_ref().filter(|p| p.owner == i).map(|p| p.menu);
                for (k, m) in menus.iter().enumerate() {
                    let r = self.title_rect(i, k);
                    let on = open == Some(k);
                    if !on && focused && *now == k && pal.border == pal.fg { cv.stroke_rrect(r.x as f32, r.y as f32, r.w as f32, r.h as f32, 5.0, 1.5, pal.accent, 1.0); }
                    else if on || (focused && *now == k) { cv.fill_rrect(r.x as f32, r.y as f32, r.w as f32, r.h as f32, 5.0, if on { pal.accent } else { pal.border }, 1.0); }
                    fonts.draw_centered(cv, Face::Regular, size, r.x as f32 + r.w as f32 * 0.5, mid, &m.title, if on { pal.on_accent } else { fg }, 1.0);
                }
            }
            Kind::Choice { items, selected } => {
                cv.fill_rrect(x, y, ww, hh, 6.0, pal.field, 1.0);
                cv.stroke_rrect(x, y, ww, hh, 6.0, 1.0, if focused { pal.accent } else { pal.border }, 1.0);
                let (t, c) = match selected.and_then(|s| items.get(s)) { Some(t) => (t, fg), None => (&w.text, pal.dim) };
                let t = fonts.fit(Face::Regular, size, t, ww - 36.0, "\u{2026}");
                line(cv, fonts, (x + FIELD_PAD, x + ww - FIELD_PAD), mid, &t, c);
                let (ax, ay) = (if flips { x + 16.0 } else { x + ww - 16.0 }, y + hh * 0.5);
                cv.line(ax - 4.0, ay - 2.0, ax, ay + 2.0, 1.6, fg, 1.0);
                cv.line(ax, ay + 2.0, ax + 4.0, ay - 2.0, 1.6, fg, 1.0);
            }
        }
    }
}

/// How strongly what is selected is tinted.
const MARK: f32 = 0.35;
/// Between a text field's edge and its text.
pub(crate) const FIELD_PAD: f32 = 8.0;
/// A text area's lines at the usual text size, and the room around them.
const LINE: f32 = 20.0;
pub(crate) const AREA_PAD: i32 = 8;
pub(crate) const AREA_TOP: i32 = 6;

/// What stands in an empty text control, on the side where its own language begins.
fn hint(cv: &mut Canvas, fonts: &mut Fonts, size: f32, (left, right): (f32, f32), base: f32, s: &str, c: gfx::Color) {
    if gfx::text::from_right(s) { fonts.draw_right(cv, Face::Regular, size, right, base, s, c, 1.0); } else { fonts.draw(cv, Face::Regular, size, left, base, s, c, 1.0, 0.0); }
}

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
pub(crate) mod tests {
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

    /// Hebrew and Arabic besides Latin.
    fn all_fonts() -> Fonts {
        use gfx::text::Script;
        let mut f = fonts();
        f.add_fallback(Script::Arabic, include_bytes!("../../assets/fonts/NotoSansArabic-sub.ttf"));
        f.add_fallback(Script::Hebrew, include_bytes!("../../assets/fonts/NotoSansHebrew-sub.ttf"));
        f
    }
    const LETTERS: &str = "\u{5D0}\u{5D1}\u{5D2}\u{5D3} \u{5D4}\u{5D5}";
    const JOINED: &str = "\u{628}\u{64E}\u{62A}\u{62B} \u{644}\u{627} 12 ok (\u{633})";

    #[test]
    fn text_from_the_right() {
        let mut f = all_fonts();
        let (mut cv, all) = (Canvas::new(400, 160, 0), alloc::format!("{LETTERS}\nLatin \u{5D0}\u{5D1} words\n{JOINED}\n"));
        let mut u = Ui::new(400, 160, Theme::default());
        u.text_area(1, Rect::new(10, 10, 380, 140), "");
        u.set_text(1, &all);
        u.focus(Some(1));
        u.draw(&mut cv, &mut f, 8);
        let at = |u: &Ui| u.caret_rect(0).unwrap();
        let key = |u: &mut Ui, k: Key| { u.event(&Event::Key(k)); };
        let (left, right) = (10 + AREA_PAD, 10 + AREA_PAD + u.area_shape(0).0 as i32);
        // The first line begins at the right edge, and Left goes on in it, letter for letter.
        u.select_text(1, 0, 0);
        assert!((at(&u).x - right).abs() <= 1, "{:?}", at(&u));
        let mut x = at(&u).x;
        for _ in 0..LETTERS.chars().count() { key(&mut u, Key::Left); assert!(at(&u).x < x, "{} after {x}", at(&u).x); x = at(&u).x; }
        assert!(at(&u).y == u.widget(1).unwrap().rect.y + AREA_TOP && x > right - 120);
        key(&mut u, Key::Right); assert!(at(&u).x > x);
        key(&mut u, Key::Home); assert!((at(&u).x - right).abs() <= 1);
        // The next one, which begins with a Latin word, is on the left, and Right goes on; a line down from the right edge is its end.
        key(&mut u, Key::Down); key(&mut u, Key::Home);
        assert_eq!(at(&u).x, left);
        key(&mut u, Key::Right); assert!(at(&u).x > left);
        // Every place of a caret is found again by a press there, in text of either direction and with letters that join.
        let n = all.chars().count();
        for k in 0..n {
            u.select_text(1, k, k);
            let r = at(&u);
            click(&mut u, r.x, r.y + 5);
            assert!((at(&u).x - r.x).abs() <= 1 && at(&u).y == r.y || all.chars().nth(k).is_some_and(gfx::text::rests), "place {k}: {r:?}, then {:?}", at(&u));
        }
        // The vowel sign belongs to its letter: one press of a key goes past both, and Backspace takes the sign alone.
        let start = LETTERS.chars().count() + 1 + "Latin ab words".chars().count() + 1;
        u.select_text(1, start, start);
        key(&mut u, Key::Left); key(&mut u, Key::Backspace);
        assert!(u.text(1).contains("\n\u{628}\u{62A}\u{62B}"), "{:?}", u.text(1));
        // Two presses take a word that is read from the right.
        u.select_text(1, 0, 0);
        u.draw(&mut cv, &mut f, 8);
        u.time(1000); click(&mut u, right - 6, 20); u.time(1100); click(&mut u, right - 6, 20);
        assert_eq!(u.selected_text(1), "\u{5D0}\u{5D1}\u{5D2}\u{5D3}");
        // An empty paragraph goes as the person's language does.
        let end = u.text(1).chars().count();
        u.select_text(1, end, end);
        assert_eq!(at(&u).x, left);
        u.set_language(&gfx::intl::find("ar").unwrap(), crate::words::Words::NONE);
        // The room for text ends as far from the right edge then as it began from the left one.
        assert!((at(&u).x - (400 - left)).abs() <= 1, "{:?}", at(&u));
    }

    /// Every kind of control in one window, each in its own place, with no text in it that is drawn from one side.
    fn one_of_each(lang: &str, texts: bool) -> Ui {
        let t = |s: &'static str| if texts { s } else { "" };
        let mut u = Ui::new(400, 300, Theme::default());
        u.set_language(&gfx::intl::find(lang).unwrap(), crate::words::Words::NONE);
        u.menu_bar(1, Rect::new(4, 2, 300, 26), vec![Menu::new(t("File"), &["Open\tCtrl+O", "Close"]), Menu::new(t("View"), &["Larger", "-", "Smaller"]), Menu::new(t("Help"), &["About"])]);
        u.button(2, Rect::new(10, 34, 90, 28), t("Save"));
        u.check_box(3, Rect::new(110, 34, 150, 28), t("Dark"), false);
        u.list(4, Rect::new(10, 70, 160, 3 * ROW_H), (0..9).map(|k| if texts { alloc::format!("Row {k}") } else { String::new() }).collect());
        u.text_area(5, Rect::new(180, 70, 210, 80), "");
        u.set_text(5, &(0..12).map(|k| if texts { alloc::format!("line {k}\n") } else { String::from("\n") }).collect::<String>());
        u.choice(6, Rect::new(10, 160, 160, 28), vec![String::from(t("One")), String::from(t("Two"))], Some(1), "");
        u.label(7, Rect::new(10, 200, 160, 20), t("Ready"));
        u.text_field(8, Rect::new(180, 160, 120, 28), "");
        u.button(9, Rect::new(10, 230, 60, 28), t("7"));
        u.button(10, Rect::new(74, 230, 60, 28), t("8"));
        for id in [9, 10] { u.set_mirrored(id, false); }
        u.select(4, Some(1));
        u.set_enabled(5, true);
        u
    }

    /// In a language written from the right the window is its own mirror image, but for the controls that keep their side.
    #[test]
    fn a_window_from_the_right() {
        let (mut f, mut one, mut two) = (all_fonts(), Canvas::new(400, 300, 0), Canvas::new(400, 300, 0));
        let (mut l, mut r) = (one_of_each("en-GB", false), one_of_each("he", false));
        assert!(!l.mirrored() && r.mirrored());
        l.draw(&mut one, &mut f, 8);
        r.draw(&mut two, &mut f, 8);
        let near = |a: u32, b: u32| (0..3).all(|k| ((a >> (8 * k)) & 255).abs_diff((b >> (8 * k)) & 255) <= 24);
        for y in 0..300 {
            for x in 0..400 {
                // The two buttons that stay stand where they are put, and what would mirror them is empty.
                let stays = (225..265).contains(&y);
                let (a, b) = (one.px[y * 400 + x], two.px[y * 400 + if stays { x } else { 399 - x }]);
                assert!(near(a, b), "{x},{y}: {a:06x} and {b:06x}");
            }
        }
        for w in 0..10 {
            let (a, b) = (l.place(w + 1).unwrap(), r.place(w + 1).unwrap());
            assert_eq!((b.y, b.w, b.h, b.x), (a.y, a.w, a.h, if w + 1 >= 9 { a.x } else { 400 - a.x - a.w }), "{}", w + 1);
            assert_eq!(r.widget(w + 1).unwrap().rect, a, "what the app gave");
        }
        // Moved, enlarged and hidden, a control is where it belongs and nothing is left of it where it was.
        for u in [&mut l, &mut r] { u.set_rect(2, Rect::new(30, 34, 60, 28)); u.set_visible(6, false); u.scroll(4, 3); u.set_mirrored(8, false); u.set_mirrored(8, true); }
        l.draw(&mut one, &mut f, 8);
        r.draw(&mut two, &mut f, 8);
        assert!((0..225).all(|y| (0..400).all(|x| near(one.px[y * 400 + x], two.px[y * 400 + 399 - x]))));
        let whole = two.px.clone();
        r.invalidate_all();
        r.draw(&mut two, &mut f, 8);
        assert!(whole == two.px, "drawn in parts");
    }

    #[test]
    fn a_window_from_the_right_is_used_from_there() {
        let (mut f, mut cv) = (all_fonts(), Canvas::new(400, 300, 0));
        let mut u = one_of_each("ar", true);
        u.draw(&mut cv, &mut f, 8);
        // A button is pressed where it shows, and not where the app put it.
        assert_eq!(click(&mut u, 400 - 55, 48).last(), Some(&Action::Pressed(2)));
        assert!(!click(&mut u, 55, 48).contains(&Action::Pressed(2)));
        assert_eq!(click(&mut u, 100, 244).last(), Some(&Action::Pressed(10)));
        // The scroll bar of a list is on its left: a press at its end goes on a page, one on the other side takes a row.
        assert!(click(&mut u, 230 + 6, 70 + 60).is_empty() || u.selected(4) == Some(1));
        assert_eq!(u.extent(3).unwrap().2, 3);
        assert_eq!(click(&mut u, 390 - 6, 70 + 5).last(), Some(&Action::Selected(4, 3)));
        // A press in a text puts the caret there, right of its scroll bar.
        click(&mut u, 13 + 60, 70 + 10);
        let c = u.caret_rect(4).unwrap();
        assert!(c.x > 10 + 12, "{c:?}");
        for k in 0..u.text(5).chars().count().min(40) {
            u.select_text(5, k, k);
            let r = u.caret_rect(4).unwrap();
            click(&mut u, r.x, r.y + 5);
            assert_eq!(u.caret_rect(4), Some(r), "place {k}");
        }
        // What the screen reader is told has the same places.
        let tree = u.access();
        let of = |name: &str| tree.iter().find(|n| n.name == name).unwrap_or_else(|| panic!("{name}")).bounds;
        assert_eq!((of("Save").x, of("Save").w), (300.0, 90.0));
        assert_eq!(of("7").x, 10.0);
        // The menus run from the right, open under the right end of their titles, and Left goes on to the next one.
        let (file, view) = (u.title_rect(0, 0), u.title_rect(0, 1));
        assert!(file.x + file.w == 396 && view.x + view.w == file.x);
        click(&mut u, view.x + 5, 10);
        let p = u.popup.as_ref().map(|p| p.area()).unwrap();
        // (Its shadow goes a little further to both sides.)
        assert_eq!(p.x + p.w - 10, view.x + view.w);
        u.event(&Event::Key(Key::Left));
        assert_eq!(u.popup.as_ref().unwrap().menu, 2);
        for _ in 0..2 { u.event(&Event::Key(Key::Right)); }
        assert_eq!(u.popup.as_ref().unwrap().menu, 0);
        u.draw(&mut cv, &mut f, 8);
        u.event(&Event::Key(Key::Down));
        assert_eq!(u.event(&Event::Key(Key::Enter)), [Action::Menu(1, 0, 1)]);
        // Shown larger, the window keeps its controls at the right.
        u.resize(500, 300);
        assert_eq!(u.place(2).unwrap().x, 400);
    }

    #[test]
    fn a_field_from_the_right_keeps_its_caret_in_view() {
        let (mut f, mut cv) = (all_fonts(), Canvas::new(120, 40, 0));
        let mut u = Ui::new(120, 40, Theme::default());
        u.text_field(1, Rect::new(5, 5, 110, 28), "\u{5D0}");
        u.focus(Some(1));
        for k in 0..40 {
            u.event(&Event::Key(Key::Char(if k % 5 == 4 { ' ' } else { '\u{5D3}' })));
            u.draw(&mut cv, &mut f, 8);
            let r = u.caret_rect(0).unwrap();
            assert!((13..=107).contains(&r.x), "{k}: {r:?}");
        }
        assert_eq!(u.caret_rect(0).unwrap().x, 13);
        u.event(&Event::Key(Key::Home));
        assert_eq!(u.caret_rect(0).unwrap().x, 107);
        // A sum has no letters and is read from the left, also where the language is not.
        u.set_language(&gfx::intl::find("he").unwrap(), crate::words::Words::NONE);
        u.set_text(1, "3+4");
        u.event(&Event::Key(Key::Home));
        assert_eq!(u.caret_rect(0).unwrap().x, 13);
    }

    #[test]
    fn what_is_selected_is_marked_where_it_is_read() {
        let mut f = all_fonts();
        let u = ui();
        let line = "ab \u{5D0}\u{5D1}\u{5D2}\tcd";
        let row = Row::drawn(line, false, &u.widths, &mut f, 20.0);
        // From the b to the first of the Hebrew letters, which is the last of them from the left: two stretches.
        let m = row.marks(1, 5);
        assert!(m.len() == 2 && m[0].0 == row.x(1) && m[1].1 > m[0].1 && m[1].0 > m[0].1, "{m:?}");
        assert_eq!(row.marks(0, line.len()), [(0.0, row.width)]);
        assert!(row.marks(4, 4).is_empty());
        // The same line of a paragraph from the right begins at its right end, with the tab in its place.
        let turned = Row::drawn(line, true, &u.widths, &mut f, 20.0);
        assert!((turned.width - row.width).abs() < 0.01 && turned.marks(0, 2)[0].1 == turned.width && turned.marks(10, 12)[0].0 == 0.0, "{:?}", turned.marks(10, 12));
        assert!((turned.marks(9, 10)[0].1 - turned.marks(9, 10)[0].0 - (row.marks(9, 10)[0].1 - row.marks(9, 10)[0].0)).abs() < 0.01);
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

    pub(crate) fn fonts() -> Fonts {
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
        assert_eq!(u.text(1), "one\na\nb\nc\td\n\n\ntwo three four five six seven");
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
    fn text_is_selected_with_shift() {
        use crate::event::Way;
        let mut u = ui();
        u.focus(Some(1));
        u.insert(1, "héllo wörld");
        assert_eq!((u.selection(1), u.selected_text(1)), (None, ""));
        for _ in 0..5 { key(&mut u, Key::Select(Way::Left)); }
        assert_eq!((u.selection(1), u.selected_text(1)), (Some((6, 11)), "wörld"));
        assert_eq!(key(&mut u, Key::Ctrl('c')), vec![Action::Copy("wörld".into())]);
        assert_eq!(u.selected_text(1), "wörld", "copying leaves it selected");
        // Typing replaces it, also with as much as it was; Backspace and Delete take only it.
        assert_eq!(key(&mut u, Key::Char('W')), vec![Action::Edited(1)]);
        assert_eq!((u.text(1), u.selection(1)), ("héllo W", None));
        key(&mut u, Key::Select(Way::Left));
        assert_eq!(key(&mut u, Key::Char('w')), vec![Action::Edited(1)]);
        for (k, left) in [(Key::Backspace, "o w"), (Key::Delete, "")] {
            key(&mut u, if k == Key::Backspace { Key::Home } else { Key::End });
            for _ in 0..4 { key(&mut u, Key::Select(if k == Key::Backspace { Way::Right } else { Way::Left })); }
            assert_eq!(key(&mut u, k), vec![Action::Edited(1)]);
            assert_eq!(u.text(1), left);
        }
        // Without Shift, Left and Right go to that end of it, and nothing is selected.
        u.insert(1, "abcdef");
        key(&mut u, Key::Left);
        for _ in 0..3 { key(&mut u, Key::Select(Way::Left)); }
        assert_eq!(u.selected_text(1), "cde");
        key(&mut u, Key::Left);
        key(&mut u, Key::Char('1'));
        assert_eq!(u.text(1), "ab1cdef");
        key(&mut u, Key::Select(Way::End));
        assert_eq!(key(&mut u, Key::Ctrl('x')), vec![Action::Copy("cdef".into()), Action::Edited(1)]);
        assert_eq!(u.text(1), "ab1");
        // All of it, and a paste in its place. Another control's focus ends it.
        assert!(key(&mut u, Key::Ctrl('a')).is_empty());
        assert_eq!(u.selection(1), Some((0, 3)));
        u.insert(1, "new");
        assert_eq!((u.text(1), u.selection(1)), ("new", None));
        assert!(u.select_text(1, 0, 2) && u.selected_text(1) == "ne");
        key(&mut u, Key::Tab);
        u.focus(Some(1));
        assert_eq!(u.selection(1), None);
        assert!(u.select_text(1, 5, 9) && u.selection(1).is_none(), "past the end");
        assert!(!u.select_text(2, 0, 1), "a button has no text to select");
        // A list takes the key without Shift.
        u.focus(Some(5));
        assert_eq!(key(&mut u, Key::Select(Way::Down)), vec![Action::Selected(5, 0)]);
        assert_eq!(key(&mut u, Key::PageDown), vec![Action::Selected(5, 2)]);
    }

    #[test]
    fn changes_are_undone() {
        use crate::event::Way;
        let mut u = Ui::new(320, 200, Theme::default());
        u.text_area(1, Rect::new(10, 10, 226, 72), "");
        u.focus(Some(1));
        let typed = |u: &mut Ui, s: &str| for c in s.chars() { key(u, if c == '\n' { Key::Enter } else { Key::Char(c) }); };
        assert!(key(&mut u, Key::Ctrl('z')).is_empty() && u.can_undo(1) == (false, false));
        typed(&mut u, "one two\nthree");
        // Word by word, and back again.
        let steps = ["one two\n", "one two", "one ", ""];
        for t in steps { assert_eq!(key(&mut u, Key::Ctrl('z')), vec![Action::Edited(1)]); assert_eq!(u.text(1), t); }
        assert_eq!((u.can_undo(1), u.undo(1)), ((false, true), false));
        for t in ["one ", "one two", "one two\n", "one two\nthree"] { assert!(u.redo(1)); assert_eq!(u.text(1), t); }
        assert_eq!(caret(&u, 1).0, 13);
        // Characters deleted one by one come back together, on either side of the caret.
        for _ in 0..3 { key(&mut u, Key::Backspace); }
        key(&mut u, Key::Home);
        for _ in 0..2 { key(&mut u, Key::Delete); }
        assert_eq!(u.text(1), "one two\n");
        u.undo(1);
        assert_eq!((u.text(1), caret(&u, 1).0), ("one two\nth", 10));
        u.undo(1);
        assert_eq!(u.text(1), "one two\nthree");
        // What was selected and replaced, and a paste. A new change forgets what was undone.
        u.select_text(1, 0, 3);
        typed(&mut u, "é");
        u.insert(1, "\nmany\nlines");
        u.undo(1);
        assert_eq!(u.text(1), "é two\nthree");
        u.undo(1);
        assert_eq!(u.text(1), "one two\nthree");
        u.select_text(1, 0, 0);
        typed(&mut u, "x");
        assert_eq!(u.can_undo(1), (true, false));
        // Typing in another place is another change.
        key(&mut u, Key::Select(Way::Right));
        key(&mut u, Key::Right);
        typed(&mut u, "y");
        assert!(u.undo(1) && u.text(1) == "xone two\nthree");
        // A text put there by the app cannot be undone, and not everything is kept.
        u.set_text(1, "");
        assert_eq!(u.can_undo(1), (false, false));
        for n in 0..600 { u.insert(1, if n % 2 == 0 { "ab" } else { "cd" }); }
        while u.undo(1) {}
        assert_eq!(u.text(1).len(), 200);
        for _ in 0..3 { u.insert(1, &"z".repeat(500_000)); }
        let mut n = 0;
        while u.undo(1) { n += 1; }
        assert_eq!(n, 2);
    }

    #[test]
    fn tabs_are_typed_where_wanted() {
        let (mut u, mut fonts) = (Ui::new(320, 100, Theme::default()), fonts());
        u.button(2, Rect::new(10, 70, 80, 24), "OK");
        u.text_area(1, Rect::new(10, 10, 226, 52), "");
        u.focus(Some(1));
        key(&mut u, Key::Tab);
        assert_eq!((u.focused(), u.text(1)), (Some(2), ""));
        u.focus(Some(1));
        u.set_tabs(1, true);
        key(&mut u, Key::Char('a'));
        assert_eq!(key(&mut u, Key::Tab), vec![Action::Edited(1)]);
        u.insert(1, "b\tc");
        assert_eq!((u.focused(), u.text(1)), (Some(1), "a\tb\tc"));
        // What follows a tab stands at the stop, whatever came before.
        let mut cv = Canvas::new(320, 100, 0);
        u.draw(&mut cv, &mut fonts, 16);
        let at = |s: &str| u.widths.sum(s);
        assert!(at("a\t") == at("ii\t") && at("a\tb\t") == 2.0 * at("\t") && at("a\t") > at("a"));
        key(&mut u, Key::BackTab);
        assert_eq!(u.focused(), Some(2));
    }

    #[test]
    fn text_is_found() {
        let mut u = ui();
        u.set_text(1, "Ä cat, a Cat and a cät");
        u.select_text(1, 0, 0);
        assert!(u.find(1, "cat", false) && u.selection(1) == Some((2, 5)));
        assert!(u.find(1, "CAT", false) && u.selected_text(1) == "Cat");
        assert!(u.find(1, "cat", false) && u.selection(1) == Some((2, 5)), "from the start again");
        assert!(u.find(1, "cat", true) && u.selected_text(1) == "Cat");
        assert!(u.find(1, "ä", true) && u.selection(1) == Some((0, 1)));
        assert!(u.find(1, "ä", true) && u.selected_text(1) == "ä");
        assert!(!u.find(1, "dog", false) && !u.find(1, "", false) && !u.find(1, &"long".repeat(20), true));
        assert_eq!(u.selected_text(1), "ä", "and stays where it is");
        assert_eq!(u.caret(1), Some(21));
    }

    #[test]
    fn texts_stay_inside_their_controls() {
        let (mut u, mut fonts) = (Ui::new(300, 60, Theme::default()), fonts());
        u.label(1, Rect::new(10, 10, 100, 20), "");
        u.button(2, Rect::new(150, 10, 60, 28), "");
        u.check_box(3, Rect::new(10, 36, 100, 20), "", false);
        let mut cv = Canvas::new(300, 60, 0);
        u.draw(&mut cv, &mut fonts, 16);
        let empty = cv.px.clone();
        for id in [1, 2, 3] { u.set_caption(id, "A text that is much longer than there is room for"); }
        // Drawn whole, as after a change of size; a change of text draws only its control again.
        u.invalidate_all();
        u.draw(&mut cv, &mut fonts, 16);
        assert!(cv.px != empty);
        for id in [1, 2, 3] { u.set_caption(id, ""); }
        u.draw(&mut cv, &mut fonts, 16);
        assert!(cv.px == empty);
    }

    #[test]
    fn a_search_field_keeps_the_keyboard() {
        let (mut u, mut fonts) = (Ui::new(320, 100, Theme::default()), fonts());
        u.text_area(1, Rect::new(10, 10, 300, 40), "");
        u.text_field(2, Rect::new(10, 60, 100, 28), "Find");
        u.set_text(1, "one two one");
        u.focus(Some(2));
        let mut cv = Canvas::new(320, 100, 0);
        u.draw(&mut cv, &mut fonts, 16);
        let before = cv.px.clone();
        assert!(u.find(1, "one", false) && u.selection(1) == Some((0, 3)));
        u.draw(&mut cv, &mut fonts, 16);
        assert!(cv.px != before, "it is marked");
        assert!(u.find(1, "one", false) && u.selection(1) == Some((8, 11)));
        assert_eq!(key(&mut u, Key::Char('x')), vec![Action::Edited(2)]);
        assert_eq!((u.focused(), u.text(1), u.text(2)), (Some(2), "one two one", "x"));
        // The text gets the keyboard, and what is typed takes the place of what was found.
        u.focus(Some(1));
        assert_eq!(u.selected_text(1), "one");
        key(&mut u, Key::Char('3'));
        assert_eq!(u.text(1), "one two 3");
        // A mark goes with the text it was in, and when the text is changed under it.
        u.focus(Some(2));
        assert!(u.find(1, "two", true) && u.insert(1, "2") && u.selection(1).is_none());
        assert_eq!(u.text(1), "one 2 3");
        assert!(u.find(1, "one", true));
        u.set_text(1, "");
        assert_eq!((u.selection(1), u.find(1, "one", false)), (None, false));
    }

    #[test]
    fn controls_share_a_place() {
        let (mut u, mut fonts) = (Ui::new(200, 60, Theme::default()), fonts());
        let mut cv = Canvas::new(200, 60, 0);
        let r = Rect::new(10, 10, 100, 28);
        u.button(1, r, "One");
        u.button(2, r, "Two");
        u.set_visible(2, false);
        u.draw(&mut cv, &mut fonts, 16);
        let one = cv.px.clone();
        assert_eq!(click(&mut u, 20, 20), vec![Action::Focused(1), Action::Pressed(1)]);
        u.set_visible(1, false);
        assert_eq!((u.focused(), u.visible(1), u.access().len()), (None, false, 0));
        assert!(click(&mut u, 20, 20).is_empty() && key(&mut u, Key::Tab).is_empty() && !u.focus(Some(1)));
        u.set_visible(2, true);
        u.draw(&mut cv, &mut fonts, 16);
        assert!(cv.px != one);
        assert_eq!(click(&mut u, 20, 20), vec![Action::Focused(2), Action::Pressed(2)]);
        u.set_visible(2, false);
        u.set_visible(1, true);
        u.draw(&mut cv, &mut fonts, 16);
        assert!(cv.px == one);
    }

    #[test]
    fn text_is_selected_by_dragging() {
        let mut u = Ui::new(320, 200, Theme::default());
        // Before it was drawn each character counts 7.5 pixels. Three lines of 20 show, from y 16.
        let t: String = (0..10).map(|n| alloc::format!("line {n}\n")).collect();
        u.text_view(1, Rect::new(10, 10, 226, 72), &t);
        point(&mut u, 18 + 15, 20, Phase::Down);
        assert_eq!(u.selection(1), None);
        assert!(point(&mut u, 18 + 30, 40, Phase::Move).is_empty());
        assert_eq!(u.selected_text(1), "ne 0\nline");
        // Up past its start, and below the area: it scrolls along, a line at a time.
        point(&mut u, 18, 20, Phase::Move);
        assert_eq!(u.selected_text(1), "li");
        for _ in 0..3 { point(&mut u, 18, 300, Phase::Move); point(&mut u, 19, 86, Phase::Move); }
        assert_eq!(caret(&u, 1), (70, 8), "the last line");
        for _ in 0..20 { point(&mut u, 300, 5, Phase::Move); }
        assert_eq!(caret(&u, 1), (6, 0));
        assert_eq!(u.selected_text(1), "ne 0");
        point(&mut u, 300, 5, Phase::Up);
        point(&mut u, 18, 40, Phase::Move);
        assert_eq!(u.selected_text(1), "ne 0", "let go");
        assert_eq!(key(&mut u, Key::Ctrl('c')), vec![Action::Copy("ne 0".into())]);
        assert!(key(&mut u, Key::Ctrl('x')).is_empty() && key(&mut u, Key::Char('x')).is_empty());
        assert_eq!(u.text(1), t);
        key(&mut u, Key::PageDown);
        assert_eq!((caret(&u, 1), u.selected_text(1)), ((6, 2), "ne 0"), "it scrolls and stays selected");
        click(&mut u, 18, 20);
        assert_eq!(u.selection(1), None);
        // In a field that is edited, from right to left.
        u.text_field(2, Rect::new(10, 100, 200, 28), "");
        u.set_text(2, "some words");
        point(&mut u, 10 + 8 + 75, 110, Phase::Down);
        point(&mut u, 10 + 8 + 37, 110, Phase::Move);
        assert_eq!((u.selected_text(2), u.selection(1)), ("words", None));
        // An area, with Shift: down a line, then a page.
        u.text_area(3, Rect::new(10, 130, 226, 66), "");
        u.set_text(3, &t);
        u.focus(Some(3));
        use crate::event::Way;
        key(&mut u, Key::Select(Way::Down));
        assert_eq!(u.selection(3), Some((0, 7)));
        key(&mut u, Key::Select(Way::PageDown));
        assert_eq!(u.selection(3), Some((0, 14)));
        key(&mut u, Key::Select(Way::Up));
        assert_eq!(u.selection(3), Some((0, 7)));
        key(&mut u, Key::PageUp);
        assert_eq!((caret(&u, 3), u.selection(3)), ((0, 0), None));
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
        assert!(key(&mut u, Key::Ctrl('c')).is_empty() && key(&mut u, Key::Ctrl('x')).is_empty(), "an empty text leaves the clipboard as it is");
        u.set_text(2, "ab");
        assert_eq!(key(&mut u, Key::Ctrl('c')), vec![Action::Copy("ab".into())]);
        assert_eq!(key(&mut u, Key::Ctrl('n')), vec![Action::Menu(1, 0, 0)]);
        u.set_item_enabled(1, 0, 0, false);
        assert!(key(&mut u, Key::Ctrl('n')).is_empty());
        click(&mut u, 5, 5);
        assert!(click(&mut u, 20, 28 + 5 + 5).is_empty());
        assert_eq!(key(&mut u, Key::Tab), vec![Action::Focused(3)], "Tab closes it and goes on");
        assert!(u.popup.is_none());
    }

    /// The other button and the Menu key open the menu of a text, which does what the keys do.
    #[test]
    fn the_apps_menus_on_the_bar() {
        use crate::menu::Menu;
        let menus = || vec![Menu::new("File", &["New\tCtrl+N", "-", "Quit\tCtrl+Q"]), Menu::new("View", &["Grid"])];
        // Where the system has no bar for them: a row in the window, which grows with it.
        let mut u = Ui::new(320, 200, Theme::default());
        assert_eq!((u.app_menus(1, menus()), u.bar_text(false).as_str()), (crate::menu::MENU_ROW, ""));
        u.resize(400, 200);
        assert_eq!(u.widget(1).unwrap().rect, Rect::new(4, 2, 392, 28));
        assert_eq!(u.access().len(), 1);
        assert!(u.event(&Event::BarMenu { menu: 0, item: 0, of: 1 }).is_empty());
        // On the bar: nothing of the window goes to them, and the keys that do the same still do.
        u.clear();
        u.menus_on_bar(true);
        assert_eq!(u.app_menus(1, menus()), 0);
        u.button(2, Rect::new(0, 0, 80, 28), "Go");
        assert_eq!(u.bar_text(false), "=File\n1\tNew\tCtrl+N\n5\tQuit\tCtrl+Q\n=View\n1\tGrid\t\n");
        assert!(u.access().iter().all(|n| n.role != gfx::a11y::Role::MenuBar));
        assert_eq!(u.event(&Event::BarMenu { menu: 0, item: 1, of: 1 }), vec![Action::Menu(1, 0, 2)], "the line is no item on the bar");
        assert_eq!(u.event(&Event::Key(Key::Ctrl('q'))), vec![Action::Menu(1, 0, 2)]);
        assert_eq!(u.event(&Event::Pointer(Pointer { x: 6, y: 6, phase: Phase::Down, buttons: 1 })), vec![Action::Focused(2)], "what lies there gets the press");
        u.event(&Event::Pointer(Pointer { x: 6, y: 6, phase: Phase::Up, buttons: 0 }));
        u.event(&Event::Key(Key::Tab));
        assert_eq!(u.focused(), Some(2), "Tab does not go there");
        u.set_item_enabled(1, 0, 0, false);
        u.set_item_ticked(1, 1, 0, true);
        assert_eq!(u.bar_text(false), "=File\n0\tNew\tCtrl+N\n5\tQuit\tCtrl+Q\n=View\n3\tGrid\t\n");
        assert_eq!(u.bar_text(true), "=File\n0\tNew\tCtrl+N\n4\tQuit\tCtrl+Q\n=View\n2\tGrid\t\n");
        assert!(u.event(&Event::BarMenu { menu: 0, item: 0, of: 1 }).is_empty(), "it cannot be chosen");
        assert!(u.event(&Event::BarMenu { menu: 4, item: 9, of: 1 }).is_empty());
        // More than the system takes: a row in the window after all.
        u.clear();
        assert_eq!(u.app_menus(1, vec![Menu::new("Many", &["x"; 40])]), crate::menu::MENU_ROW);
        assert_eq!(u.bar_text(false), "");
    }

    #[test]
    fn a_text_has_a_menu() {
        let mut u = menus();
        u.resize(320, 300);
        u.text_area(4, Rect::new(10, 115, 200, 72), "Notes");
        let other = |u: &mut Ui, x: i32, y: i32| u.event(&Event::Menu { x, y });
        let on = |u: &Ui| u.open_items().iter().filter(|n| n.states & gfx::a11y::DISABLED == 0).map(|n| n.name.clone()).collect::<Vec<_>>();
        // Nothing to take back or copy yet. The field gets the keyboard.
        assert_eq!(other(&mut u, 20, 50), vec![Action::Focused(2)]);
        assert_eq!(on(&u), ["Paste"]);
        assert_eq!(u.open_items().len(), 6);
        assert_eq!((key(&mut u, Key::Down), key(&mut u, Key::Enter)), (vec![], vec![Action::Paste(2)]));
        assert!(u.popup.is_none());
        for c in "one two".chars() { key(&mut u, Key::Char(c)); }
        // By the keyboard its first item is marked, and it is told where that is.
        key(&mut u, Key::Menu);
        assert_eq!(on(&u), ["Undo", "Paste", "Select All"]);
        let t = u.access();
        let (field, list) = (&t[1], &t[1].children[0]);
        assert_eq!((field.states & gfx::a11y::FOCUSED, list.name.as_str(), list.children[0].states, field.count_focused()), (0, "Edit", gfx::a11y::FOCUSED, 1));
        assert!(!u.access_text().contains("one two"), "what was typed is not told");
        key(&mut u, Key::End);
        assert!(key(&mut u, Key::Enter).is_empty());
        assert_eq!(u.selected_text(2), "one two");
        // A press in what is selected keeps it; one beside it does not.
        assert!(other(&mut u, 24, 50).is_empty());
        assert_eq!((on(&u), u.selected_text(2).len()), (vec!["Undo".into(), "Cut".into(), "Copy".into(), "Paste".into()], 7));
        assert!(key(&mut u, Key::Escape).is_empty() && u.selected_text(2) == "one two");
        other(&mut u, 24, 50);
        key(&mut u, Key::Up);
        key(&mut u, Key::Up);
        assert_eq!(key(&mut u, Key::Enter), vec![Action::Copy("one two".into())]);
        other(&mut u, 24, 50);
        for _ in 0..2 { key(&mut u, Key::Down); }
        assert_eq!(key(&mut u, Key::Enter), vec![Action::Copy("one two".into()), Action::Edited(2)]);
        assert_eq!(u.text(2), "");
        key(&mut u, Key::Menu);
        assert_eq!(key(&mut u, Key::Enter), vec![Action::Edited(2)], "taken back");
        assert_eq!(u.text(2), "one two");
        key(&mut u, Key::Menu);
        assert_eq!(on(&u), ["Undo", "Redo", "Paste", "Select All"]);
        // Low in the window it opens over what is there, whole.
        assert_eq!(other(&mut u, 200, 180), vec![Action::Focused(4)]);
        let at = u.popup.as_ref().unwrap().area().grow(-10);
        assert!(at.y >= 0 && at.y + at.h <= 300 && at.x + at.w <= 320, "{at:?}");
        // What is only read can be copied. Other controls have no menu, and none opens while the button is held.
        let mut u = menus();
        u.resize(320, 300);
        u.text_view(4, Rect::new(10, 115, 200, 72), "to read\nand more");
        other(&mut u, 20, 125);
        assert_eq!(on(&u), ["Select All"]);
        assert_eq!(key(&mut u, Key::Down), vec![]);
        key(&mut u, Key::Enter);
        key(&mut u, Key::Menu);
        assert_eq!(on(&u), ["Copy"]);
        for (x, y) in [(5, 5), (20, 90), (315, 195)] { assert!(other(&mut u, x, y).is_empty() && u.popup.is_none(), "{x},{y}"); }
        point(&mut u, 20, 125, Phase::Down);
        other(&mut u, 20, 125);
        assert!(u.popup.is_none());
        point(&mut u, 20, 125, Phase::Up);
        u.focus(Some(3));
        assert!(key(&mut u, Key::Menu).is_empty() && u.popup.is_none());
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

    /// Whatever changes, drawing only that gives the picture that drawing everything gives, however many pixels a point has.
    #[test]
    fn piece_by_piece_or_at_once_at_every_scale() {
        let mut fonts = fonts();
        for (n, percent) in Scale::PERCENT.into_iter().enumerate() {
            for rtl in [false, true] {
                let mut u = menus();
                if rtl { let l = gfx::intl::LOCALES.iter().find(|l| l.rtl).unwrap(); u.set_language(l, crate::words::Words::NONE); }
                u.text_area(4, Rect::new(10, 115, 199, 71), "Notes");
                u.set_text(4, "Some words\u{e9} that go on for more than one line of this area, so that it is broken.\n\n\nEnd");
                u.image(5, Rect::new(221, 41, 89, 57), 180, 30, (0..5400).collect(), "A picture");
                u.button(6, Rect::new(221, 101, 43, 21), "Go");
                u.check_box(7, Rect::new(221, 125, 91, 23), "Often", true);
                u.list(8, Rect::new(213, 151, 101, 47), (0..9).map(|n| alloc::format!("Row {n}")).collect());
                assert!(u.set_scale(percent));
                let on = Scale::from_percent(percent).unwrap();
                let (mut cv, mut whole) = (Canvas::of_points(320, 200, on, 0), Canvas::of_points(320, 200, on, 0));
                u.draw(&mut cv, &mut fonts, 16);
                let mut dice = 77 + n as u32 * 2 + u32::from(rtl);
                let mut roll = |n: u32| { dice = dice.wrapping_mul(1_103_515_245).wrapping_add(12_345); (dice >> 16) % n };
                for step in 0..120 {
                    let (x, y) = (roll(320) as i32, roll(200) as i32);
                    let what = roll(9);
                    match what {
                        0..=2 => { click(&mut u, x, y); }
                        3 => { point(&mut u, x, y, Phase::Down); }
                        4 => { point(&mut u, x, y, Phase::Move); }
                        5 => { point(&mut u, x, y, Phase::Up); }
                        6 => { u.event(&Event::Scroll { x, y, by: roll(5) as i32 - 2 }); }
                        7 => { key(&mut u, [Key::Tab, Key::Enter, Key::Down, Key::Up, Key::Left, Key::Escape, Key::Char('w'), Key::Backspace][roll(8) as usize]); }
                        _ => { let side = 1 + roll(200) as usize; if roll(2) == 0 { u.set_image(5, side, 40, vec![roll(1 << 15); side * 40]); } else { u.fine_image(5, side, 40, vec![roll(1 << 15); side * 40]); } }
                    }
                    let drawn = u.draw(&mut cv, &mut fonts, 1 + roll(16) as usize);
                    assert!(drawn.iter().all(|r| r.0 <= r.2 && r.1 <= r.3 && r.2 as usize <= cv.pw && r.3 as usize <= cv.ph), "{drawn:?}");
                    u.invalidate_all();
                    assert_eq!(u.draw(&mut whole, &mut fonts, 16), [(0, 0, on.px(320) as u16, on.px(200) as u16)]);
                    if let Some(i) = (0..cv.px.len()).find(|&i| cv.px[i] != whole.px[i]) { panic!("{percent}% rtl {rtl} step {step} ({what} at {x},{y}): pixel {},{} of {drawn:?}", i % cv.pw, i / cv.pw); }
                }
            }
        }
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

    /// Behind another window nothing says that the keys go here; back in front all is as it was. Only what changes is drawn.
    #[test]
    fn behind_another_window_nothing_is_in_colour() {
        for dark in [false, true] {
            let (mut u, mut fonts) = (Ui::new(320, 240, Theme { dark, ..Theme::default() }), fonts());
            let mut cv = Canvas::new(320, 240, 0);
            u.text_field(1, Rect::new(10, 10, 300, 28), "");
            u.set_text(1, "Some words");
            u.check_box(2, Rect::new(10, 50, 140, 24), "On", true);
            u.list(3, Rect::new(10, 80, 300, 90), vec!["one".into(), "two".into()]);
            u.select(3, Some(1));
            u.label(4, Rect::new(10, 180, 300, 20), "Nothing of this changes");
            u.focus(Some(1));
            u.select_text(1, 5, 10);
            u.draw(&mut cv, &mut fonts, 16);
            let front = cv.px.clone();
            let colour = |cv: &Canvas| cv.px.iter().filter(|p| { let c = [**p >> 16 & 255, **p >> 8 & 255, **p & 255]; c.iter().max().unwrap() - c.iter().min().unwrap() > 60 }).count();
            assert!(colour(&cv) > 1000);
            u.event(&Event::Focus(true));
            assert!(!u.needs_draw(), "it had the keyboard already");
            u.event(&Event::Focus(false));
            let drawn = u.draw(&mut cv, &mut fonts, 16);
            assert!(drawn.iter().all(|r| r.3 <= 176) && drawn.len() == 3, "{drawn:?}");
            assert_eq!(colour(&cv), 0, "dark: {dark}");
            u.event(&Event::Focus(true));
            u.draw(&mut cv, &mut fonts, 16);
            assert!(cv.px == front);
        }
        // With high contrast what is chosen stays as clear as it was.
        let t = Theme { dark: true, accent: gfx::theme::CONTRAST_ACCENT, ..Theme::default() };
        assert!(t.contrast() && t.palette_behind() == t.palette());
    }

    #[test]
    fn what_is_selected_is_marked() {
        let (mut u, mut fonts) = (Ui::new(320, 200, Theme::default()), fonts());
        let mut cv = Canvas::new(320, 200, 0);
        u.text_field(1, Rect::new(10, 10, 300, 28), "");
        u.text_area(2, Rect::new(10, 50, 300, 92), "");
        for id in [1, 2] { u.set_text(id, "Some words"); }
        u.insert(2, "The first line, which is longer than the area is wide\n\nand another\n");
        for (id, from, to) in [(1, 5, 10), (2, 4, 66)] {
            // From the top, which shows the caret in its fourth line.
            for at in [0, to] { u.select_text(id, at, at); }
            u.draw(&mut cv, &mut fonts, 16);
            let before = cv.px.clone();
            u.select_text(id, from, to);
            assert_eq!(u.draw(&mut cv, &mut fonts, 16).len(), 1);
            let r = u.widget(id).unwrap().rect;
            let marked: Vec<(i32, i32)> = (0..before.len()).filter(|&i| cv.px[i] != before[i]).map(|i| ((i % 320) as i32, (i / 320) as i32)).collect();
            assert!(marked.iter().all(|&(x, y)| r.contains(x, y)) && marked.len() > 500, "{} pixels", marked.len());
            if id == 2 {
                // Four lines of 20: the first from its fifth letter, the empty third at its start, the last to its end.
                let at = |x: i32, line: i32| cv.px[((r.y + AREA_TOP + 20 * line + 1) * 320 + x) as usize] != before[((r.y + AREA_TOP + 20 * line + 1) * 320 + x) as usize];
                assert!(!at(r.x + AREA_PAD + 1, 0) && at(r.x + 60, 0) && at(r.x + AREA_PAD + 1, 1) && at(r.x + AREA_PAD + 1, 2) && !at(r.x + 60, 2) && at(r.x + AREA_PAD + 1, 3) && !at(r.x + 200, 3));
                if let Ok(f) = std::env::var("APPKIT_MARK_SHOT") {
                    let mut o = alloc::format!("P6 320 200 255\n").into_bytes();
                    for c in &cv.px { o.extend([(c >> 16) as u8, (c >> 8) as u8, *c as u8]); }
                    std::fs::write(f, o).unwrap();
                }
            }
            u.select_text(id, to, to);
            u.draw(&mut cv, &mut fonts, 16);
            assert!(cv.px == before, "nothing is left of it");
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

    #[test]
    fn a_second_press_takes_the_word_and_a_third_the_line() {
        let mut u = Ui::new(400, 300, Theme::default());
        u.text_area(1, Rect::new(10, 10, 300, 120), "");
        u.set_text(1, "let total_sum = 12;\n\nsecond  line");
        u.text_field(2, Rect::new(10, 150, 300, 30), "Name");
        u.set_text(2, "one two");
        let mut f = fonts();
        u.draw(&mut Canvas::new(400, 300, 0), &mut f, 8);
        let mut now = 1_000;
        let mut click = |u: &mut Ui, x: i32, y: i32, after: u64| { now += after; u.time(now); point(u, x, y, Phase::Down); point(u, x, y, Phase::Up); };
        let row = |n: i32| 10 + 8 + n * 20;
        click(&mut u, 60, row(0), 1_000);
        assert_eq!(u.selected_text(1), "");
        click(&mut u, 61, row(0), 200);
        assert_eq!(u.selected_text(1), "total_sum");
        click(&mut u, 60, row(0), 200);
        assert_eq!(u.selected_text(1), "let total_sum = 12;");
        click(&mut u, 60, row(0), 200);
        assert_eq!(u.selected_text(1), "", "the fourth is a first one");
        // Too late, or elsewhere: a first press.
        click(&mut u, 60, row(0), 501);
        assert_eq!(u.selected_text(1), "");
        click(&mut u, 90, row(0), 100);
        assert_eq!(u.selected_text(1), "");
        // An empty line has no word; right of a line is its last one.
        for _ in 0..2 { click(&mut u, 60, row(1), 100); }
        assert_eq!(u.selected_text(1), "");
        for _ in 0..2 { click(&mut u, 280, row(2), 100); }
        assert_eq!(u.selected_text(1), "line");
        // Going on with the button held takes whole words, both ways, and typing replaces them.
        click(&mut u, 60, row(0), 5_000);
        now += 100;
        u.time(now);
        point(&mut u, 60, row(0), Phase::Down);
        point(&mut u, 15, row(0), Phase::Move);
        assert_eq!((u.selected_text(1), u.selection(1)), ("let total_sum", Some((0, 13))));
        point(&mut u, 280, row(0), Phase::Move);
        assert_eq!(u.selected_text(1), "total_sum = 12;");
        point(&mut u, 280, row(0), Phase::Up);
        key(&mut u, Key::Char('x'));
        assert_eq!(u.text(1), "let x\n\nsecond  line");
        // In a field, and without the time each press is a first one.
        for _ in 0..2 { now += 100; u.time(now); point(&mut u, 60, 165, Phase::Down); point(&mut u, 60, 165, Phase::Up); }
        assert_eq!(u.selected_text(2), "two");
        u.time(0);
        for _ in 0..2 { point(&mut u, 60, 165, Phase::Down); point(&mut u, 60, 165, Phase::Up); }
        assert_eq!(u.selected_text(2), "");
        // The system counted, and the program got to the second press late; the next one it did not count is a first one.
        for n in 1..=2 { now += 3_000; u.time(now); u.presses(n); point(&mut u, 60, 165, Phase::Down); point(&mut u, 60, 165, Phase::Up); }
        assert_eq!(u.selected_text(2), "two");
        now += 3_000; u.time(now); point(&mut u, 60, 165, Phase::Down); point(&mut u, 60, 165, Phase::Up);
        assert_eq!(u.selected_text(2), "");
    }

    #[test]
    fn replacing() {
        let mut u = Ui::new(320, 100, Theme::default());
        u.text_area(1, Rect::new(10, 10, 300, 40), "");
        u.text_field(2, Rect::new(10, 60, 100, 28), "Find");
        u.set_text(1, "One two one\none \u{130}ne");
        u.focus(Some(2));
        // Place by place: what is marked goes only if it is what was looked for.
        assert!(!u.replace_found(1, "one", "1"), "nothing was found yet");
        assert!(u.find(1, "one", false) && !u.replace_found(1, "two", "2") && u.replace_found(1, "one", "1"));
        assert!(u.find(1, "one", false) && u.replace_found(1, "ONE", "one one"));
        assert_eq!((u.text(1), u.focused(), u.can_undo(1).0), ("1 two one one\none \u{130}ne", Some(2), true));
        assert!(u.undo(1) && u.undo(1) && !u.undo(1), "each is one step");
        assert_eq!(u.text(1), "One two one\none \u{130}ne");
        // All at once: one step, what was put in is not looked through again, and what lies between stays.
        assert_eq!(u.replace_all(1, "one", "one one"), 3);
        assert_eq!(u.text(1), "one one two one one\none one \u{130}ne");
        assert!(u.undo(1) && u.text(1) == "One two one\none \u{130}ne" && u.redo(1));
        assert_eq!(u.replace_all(1, "one", ""), 6);
        assert_eq!(u.text(1), "  two  \n  \u{130}ne");
        assert_eq!((u.replace_all(1, "one", "x"), u.replace_all(1, "", "x")), (0, 0));
        // One longer in small letters counts as one, and a match may be all there is.
        assert_eq!((u.replace_all(1, " \u{130}NE", "!"), u.text(1)), (1, "  two  \n !"));
        u.set_text(1, "aaaa");
        assert_eq!((u.replace_all(1, "AA", "a"), u.text(1), u.caret(1)), (2, "aa", Some(2)));
        // A field gets no lines, and a text to read is not changed.
        assert_eq!((u.replace_all(2, "x", "y"), { u.set_text(2, "x"); u.replace_all(2, "x", "a\nb") }, u.text(2)), (0, 1, "a b"));
        u.text_view(3, Rect::new(10, 60, 100, 28), "one");
        assert_eq!((u.replace_all(3, "one", "x"), u.find(3, "one", false), u.replace_found(3, "one", "x"), u.text(3)), (0, true, false, "one"));
    }

    #[test]
    fn a_row_is_found_by_typing() {
        let mut u = Ui::new(200, 100, Theme::default());
        u.list(1, Rect::new(0, 0, 200, 60), ["Applications/", "Letters/", "Pictures/", "page.txt", "Page two", "\u{C9}t\u{E9}"].map(String::from).to_vec());
        u.focus(Some(1));
        let mut typed = |s: &str, ms: u64| { for (k, c) in s.chars().enumerate() { u.time(ms + 100 * k as u64); u.event(&Event::Key(Key::Char(c))); } u.selected(1) };
        assert_eq!(typed("letters", 10_000), Some(1));
        assert_eq!(typed("p", 20_000), Some(2));
        // The same letter again: the next with it, and round.
        assert_eq!((typed("p", 20_300), typed("p", 20_600), typed("p", 20_900)), (Some(3), Some(4), Some(2)));
        assert_eq!((typed("page", 30_000), typed(" t", 30_600)), (Some(3), Some(4)));
        // Nothing begins so: the choice stays. A space alone looks for nothing.
        assert_eq!((typed("zz", 40_000), typed(" ", 50_000), typed("\u{E9}T", 60_000)), (Some(4), Some(4), Some(5)));
    }

    #[test]
    fn a_large_change_can_be_undone() {
        let mut u = Ui::new(320, 100, Theme::default());
        u.text_area(1, Rect::new(10, 10, 300, 40), "");
        let text = "ab ".repeat(300_000);
        u.set_text(1, &text);
        assert_eq!(u.replace_all(1, "ab", "abc"), 300_000);
        assert!(u.undo(1) && u.text(1) == text);
    }

    #[test]
    fn a_password_shows_dots_and_stays_in_its_field() {
        let mut u = Ui::new(300, 100, Theme::default());
        u.secret_field(1, Rect::new(0, 0, 200, 28), "Password");
        assert!(u.focus(Some(1)));
        for c in "pä1x".chars() { assert_eq!(u.event(&Event::Key(Key::Char(c))), vec![Action::Edited(1)]); }
        assert_eq!(u.event(&Event::Key(Key::Backspace)), vec![Action::Edited(1)]);
        assert_eq!((u.secret(1), u.text(1)), ("pä1", "\u{2022}\u{2022}\u{2022}"));
        // Whatever is tried, only dots could be had, and not even those.
        for k in [Key::Ctrl('a'), Key::Ctrl('c'), Key::Ctrl('x'), Key::Ctrl('z'), Key::Delete] { assert_eq!(u.event(&Event::Key(k)), vec![]); }
        assert!(u.insert(1, "2\n3"));
        assert_eq!(u.event(&Event::Key(Key::Enter)), vec![Action::Submitted(1)]);
        assert_eq!(u.secret(1), "pä123");
        u.set_text(1, "");
        assert_eq!((u.secret(1), u.text(1)), ("", ""));
        assert_eq!(u.event(&Event::Key(Key::Backspace)), vec![]);
    }
}
