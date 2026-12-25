//! Editing in text fields and areas: the caret, what is selected (1.3), and the keys and pointer that change them. What
//! is selected is between the caret and [`Ui`]'s anchor, in the text control that has the keyboard: there is only one.
use crate::area;
use crate::event::{Key, Way};
use crate::ui::{byte_at, Action, Kind, Ui, WidgetId, AREA_PAD, AREA_TOP, FIELD_PAD};
use alloc::string::String;
use alloc::vec::Vec;

/// A text control's text and caret (in characters).
pub(crate) fn text_of(k: &Kind) -> Option<(&str, usize)> {
    match k { Kind::TextField { text, caret } | Kind::TextArea { text, caret, .. } => Some((text, *caret)), _ => None }
}
fn before(text: &str, at: usize) -> usize { at - text[..at].chars().next_back().map_or(0, char::len_utf8) }
fn after(text: &str, at: usize) -> usize { at + text[at..].chars().next().map_or(0, char::len_utf8) }

impl Ui {
    /// The characters selected in a text field or area (from, to), if any (1.3).
    pub fn selection(&self, id: WidgetId) -> Option<(usize, usize)> { self.selected_in(self.idx(id)?) }
    /// The text selected in a text field or area; empty if there is none (1.3).
    pub fn selected_text(&self, id: WidgetId) -> &str {
        let Some(i) = self.idx(id) else { return "" };
        let (Some((a, b)), Some((text, _))) = (self.selected_bytes(i), text_of(&self.widgets[i].kind)) else { return "" };
        &text[a..b]
    }
    /// Selects characters `from` to `to` of a text field or area, which gets the keyboard; the caret is at `to`. With
    /// the same place twice it only puts the caret there (1.3).
    pub fn select_text(&mut self, id: WidgetId, from: usize, to: usize) -> bool {
        let Some(i) = self.idx(id) else { return false };
        let Some(len) = text_of(&self.widgets[i].kind).map(|t| t.0.chars().count()) else { return false };
        if !self.widgets[i].focusable() { return false; }
        self.focus(Some(id));
        self.anchor = Some(from.min(len));
        self.set_caret(i, to.min(len));
        self.follow(i);
        self.touch(i);
        true
    }

    fn selected_in(&self, i: usize) -> Option<(usize, usize)> {
        if self.focus != Some(i) { return None; }
        let (a, (_, c)) = (self.anchor?, text_of(&self.widgets[i].kind)?);
        (a != c).then_some((a.min(c), a.max(c)))
    }
    pub(crate) fn selected_bytes(&self, i: usize) -> Option<(usize, usize)> {
        let ((a, b), (text, _)) = (self.selected_in(i)?, text_of(&self.widgets[i].kind)?);
        Some((byte_at(text, a), byte_at(text, b)))
    }
    fn set_caret(&mut self, i: usize, to: usize) {
        if let Kind::TextField { caret, .. } | Kind::TextArea { caret, .. } = &mut self.widgets[i].kind { *caret = to; }
    }
    /// The lines of a text control: a field has one.
    fn text_lines(&self, i: usize) -> Vec<(usize, usize)> {
        match &self.widgets[i].kind { Kind::TextField { text, .. } => alloc::vec![(0, text.len())], _ => self.area_lines(i) }
    }

    /// Puts `s` in place of bytes `a` to `b`, and the caret after it.
    pub(crate) fn replace(&mut self, i: usize, (a, b): (usize, usize), s: &str) {
        let (Kind::TextField { text, caret } | Kind::TextArea { text, caret, .. }) = &mut self.widgets[i].kind else { return };
        text.replace_range(a..b, s);
        *caret = text[..a + s.len()].chars().count();
        if self.focus == Some(i) { self.anchor = None; }
        self.reveal(i);
        self.touch(i);
    }

    /// A key in a text field or area; true if something changed.
    pub(crate) fn text_key(&mut self, i: usize, k: Key, out: &mut Vec<Action>) -> bool {
        let goal = self.goal.take();
        let id = self.widgets[i].id;
        let (field, editable) = match &self.widgets[i].kind { Kind::TextField { .. } => (true, true), Kind::TextArea { editable, .. } => (false, *editable), _ => return false };
        if let Key::Select(w) = k { return self.move_caret(i, w, true, goal); }
        let Some(way) = k.way() else { return self.edit_key(i, k, field, editable, out) };
        if editable { return if field && !matches!(way, Way::Left | Way::Right | Way::Home | Way::End) { false } else { self.move_caret(i, way, false, goal) }; }
        let (far, page) = (isize::MAX / 2, self.page(i) as isize);
        self.scroll(id, match way { Way::Up => -1, Way::Down => 1, Way::Home => -far, Way::End => far, Way::PageUp => -page, Way::PageDown => page, _ => return false })
    }

    fn edit_key(&mut self, i: usize, k: Key, field: bool, editable: bool, out: &mut Vec<Action>) -> bool {
        let id = self.widgets[i].id;
        let sel = self.selected_bytes(i);
        let Some((text, caret)) = text_of(&self.widgets[i].kind) else { return false };
        let (at, whole) = (byte_at(text, caret), sel.unwrap_or((0, text.len())));
        let mut one = [0u8; 4];
        let (range, new) = match k {
            Key::Ctrl('c') => { out.push(Action::Copy(String::from(&text[whole.0..whole.1]))); return false; }
            Key::Ctrl('a') => {
                let all = Some((0, text.chars().count())).filter(|a| a.1 > 0);
                if all.is_none() || self.selected_in(i) == all { return false; }
                self.anchor = Some(0);
                self.set_caret(i, all.unwrap_or_default().1);
                return true;
            }
            _ if !editable => return false,
            Key::Enter if field => { out.push(Action::Submitted(id)); return false; }
            Key::Ctrl('v') => { out.push(Action::Paste(id)); return false; }
            Key::Ctrl('x') => { out.push(Action::Copy(String::from(&text[whole.0..whole.1]))); (whole, "") }
            Key::Enter => (sel.unwrap_or((at, at)), "\n"),
            Key::Char(c) if !c.is_control() => (sel.unwrap_or((at, at)), &*c.encode_utf8(&mut one)),
            Key::Backspace => (sel.unwrap_or((before(text, at), at)), ""),
            Key::Delete => (sel.unwrap_or((at, after(text, at))), ""),
            _ => return false,
        };
        if range.0 == range.1 && new.is_empty() { return false; }
        self.replace(i, range, new);
        out.push(Action::Edited(id));
        true
    }

    /// Moves the caret, and with `extend` selects what it passes. `goal` is where Up and Down keep to in a line.
    fn move_caret(&mut self, i: usize, way: Way, extend: bool, goal: Option<f32>) -> bool {
        let sel = self.selected_bytes(i);
        let Some((text, caret)) = text_of(&self.widgets[i].kind) else { return false };
        let at = byte_at(text, caret);
        let mut keep = None;
        let to = match (way, sel) {
            // Without Shift, Left and Right go to that end of what was selected.
            (Way::Left, Some((a, _))) if !extend => a,
            (Way::Right, Some((_, b))) if !extend => b,
            (Way::Left, _) => before(text, at),
            (Way::Right, _) => after(text, at),
            _ => {
                let ls = self.text_lines(i);
                let l = area::line_of(&ls, at);
                let by = if matches!(way, Way::PageUp | Way::PageDown) { self.page(i) } else { 1 };
                match way {
                    Way::Home => ls[l].0,
                    Way::End => area::end_of(text, &ls, l),
                    Way::Up | Way::PageUp if l == 0 => 0,
                    Way::Down | Way::PageDown if l + 1 == ls.len() => text.len(),
                    _ => {
                        let x = goal.unwrap_or_else(|| self.widths.sum(&text[ls[l].0..at]));
                        keep = Some(x);
                        area::at_x(text, &ls, if matches!(way, Way::Up | Way::PageUp) { l.saturating_sub(by) } else { (l + by).min(ls.len() - 1) }, x, &self.widths)
                    }
                }
            }
        };
        let to_char = text[..to].chars().count();
        self.goal = keep;
        self.anchor = if extend { Some(self.anchor.unwrap_or(caret)) } else { None };
        self.set_caret(i, to_char);
        self.follow(i);
        to != at || (sel.is_some() && !extend)
    }

    /// The pointer at (x, y) on a text control: the caret goes there, and unless `extend` a selection starts there.
    pub(crate) fn point_text(&mut self, i: usize, x: i32, y: i32, extend: bool) {
        let r = self.widgets[i].rect;
        let Some((text, caret)) = text_of(&self.widgets[i].kind) else { return };
        let ls = self.text_lines(i);
        let (l, x) = match &self.widgets[i].kind {
            Kind::TextArea { top, .. } => (((*top as i32).saturating_add((y - r.y - AREA_TOP).div_euclid(self.line_h()))).clamp(0, ls.len() as i32 - 1) as usize, (x - r.x - AREA_PAD) as f32),
            _ => (0, (x - r.x) as f32 - FIELD_PAD + crate::ui::field_shift(self.widths.sum(&text[..byte_at(text, caret)]), r.w as f32)),
        };
        let to = text[..area::at_x(text, &ls, l, x, &self.widths)].chars().count();
        if extend && to == caret { return; }
        if !extend { self.anchor = Some(to); }
        self.goal = None;
        self.set_caret(i, to);
        if extend { self.follow(i); }
        self.touch(i);
    }
}
