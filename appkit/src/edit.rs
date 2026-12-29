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
/// One change of a text: at byte `at`, `old` gave way to `new`.
struct Change { at: usize, old: String, new: String }

/// What was done to one control's text, to take it back (1.4).
pub(crate) struct History {
    id: WidgetId,
    done: Vec<Change>,
    undone: Vec<Change>,
    /// The next change is one of its own: the caret was moved since the last.
    apart: bool,
}
/// The most changes kept for a control, and the most bytes in them.
const CHANGES_MAX: usize = 500;
const HISTORY_MAX: usize = 1 << 20;

impl History {
    pub(crate) fn is_of(&self, id: WidgetId) -> bool { self.id == id }
    /// Notes a change. Typing goes together a word at a time, and so do characters deleted one by one.
    fn add(&mut self, c: Change) {
        self.undone.clear();
        let one = |s: &str| s.chars().count() == 1 && s != "\n";
        // A new line, a paste and a cut stand by themselves.
        let apart = core::mem::replace(&mut self.apart, !one(&c.new) && !one(&c.old));
        if let Some(last) = self.done.last_mut().filter(|_| !apart) {
            let word = !last.new.ends_with(' ') || c.new == " ";
            if last.old.is_empty() && c.old.is_empty() && one(&c.new) && word && c.at == last.at + last.new.len() { last.new.push_str(&c.new); return; }
            if last.new.is_empty() && c.new.is_empty() && one(&c.old) {
                if c.at == last.at { last.old.push_str(&c.old); return; }
                if c.at + c.old.len() == last.at { last.old.insert_str(0, &c.old); last.at = c.at; return; }
            }
        }
        self.done.push(c);
        let mut size: usize = self.done.iter().map(|c| c.old.len() + c.new.len()).sum();
        // The last change can always be taken back, however large.
        while self.done.len() > CHANGES_MAX || (size > HISTORY_MAX && self.done.len() > 1) { let c = self.done.remove(0); size -= c.old.len() + c.new.len(); }
    }
}

fn before(text: &str, at: usize) -> usize { at - text[..at].chars().next_back().map_or(0, char::len_utf8) }
/// Past a letter with the signs that stand on it, for the arrow keys and Delete. (Backspace takes the last sign alone.)
fn letter_before(text: &str, at: usize) -> usize { text[..at].char_indices().rev().find(|c| !gfx::text::rests(c.1)).map_or(0, |c| c.0) }
fn letter_after(text: &str, at: usize) -> usize { text[at..].char_indices().skip(1).find(|c| !gfx::text::rests(c.1)).map_or(text.len(), |c| at + c.0) }

/// Small letters, a character for each, so that places in a text stay the same.
fn low_char(c: char) -> char { c.to_lowercase().next().unwrap_or(c) }
fn low(s: &str) -> Vec<char> { s.chars().map(low_char).collect() }

/// The word at byte `at` of a text: letters and digits, or signs, or blanks, that stand together on one line.
fn word(text: &str, at: usize) -> (usize, usize) {
    let kind = |c: char| if c == '\n' { 0 } else if c.is_whitespace() { 1 } else if c.is_alphanumeric() || c == '_' { 2 } else { 3 };
    // At the end of a line it is the last word there.
    let here = text[at..].chars().next().map(kind).filter(|&k| k != 0).or_else(|| text[..at].chars().next_back().map(kind)).unwrap_or(0);
    if here == 0 { return (at, at); }
    let from = text[..at].char_indices().rev().take_while(|&(_, c)| kind(c) == here).last().map_or(at, |(k, _)| k);
    let to = text[at..].char_indices().find(|&(_, c)| kind(c) != here).map_or(text.len(), |(k, _)| at + k);
    (from, to)
}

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
        if !self.widgets[i].focusable() || !self.visible(id) { return false; }
        self.focus(Some(id));
        self.part(i);
        self.anchor = Some(from.min(len));
        self.set_caret(i, to.min(len));
        self.follow(i);
        self.touch(i);
        true
    }

    fn selected_in(&self, i: usize) -> Option<(usize, usize)> {
        // Without the keyboard only a place that was found is marked.
        let from = if self.focus == Some(i) { self.anchor } else { self.found.filter(|f| f.0 == self.widgets[i].id).map(|f| f.1) };
        let (a, (_, c)) = (from?, text_of(&self.widgets[i].kind)?);
        (a != c).then_some((a.min(c), a.max(c)))
    }
    pub(crate) fn selected_bytes(&self, i: usize) -> Option<(usize, usize)> {
        let ((a, b), (text, _)) = (self.selected_in(i)?, text_of(&self.widgets[i].kind)?);
        Some((byte_at(text, a), byte_at(text, b)))
    }
    pub(crate) fn set_caret(&mut self, i: usize, to: usize) {
        if let Kind::TextField { caret, .. } | Kind::TextArea { caret, .. } = &mut self.widgets[i].kind { *caret = to; }
    }
    /// The lines of a text control: a field has one.
    pub(crate) fn text_lines(&self, i: usize) -> Vec<(usize, usize)> {
        match &self.widgets[i].kind { Kind::TextField { text, .. } => alloc::vec![(0, text.len())], _ => self.area_lines(i) }
    }

    /// `s` as it can go into a text control that can be typed in: a field has no lines and no tabs.
    pub(crate) fn fitting(&self, i: usize, s: &str) -> Option<String> {
        match &self.widgets[i].kind {
            Kind::TextField { .. } => Some(s.chars().map(|c| if c == '\n' || c == '\r' || c == '\t' { ' ' } else { c }).collect()),
            Kind::TextArea { editable: true, .. } => Some(s.replace("\r\n", "\n").chars().map(|c| if c == '\r' { '\n' } else { c }).collect()),
            _ => None,
        }
    }

    /// Puts `s` in place of bytes `a` to `b`, and the caret after it.
    pub(crate) fn replace(&mut self, i: usize, (a, b): (usize, usize), s: &str) {
        let (Kind::TextField { text, caret } | Kind::TextArea { text, caret, .. }) = &mut self.widgets[i].kind else { return };
        let change = Change { at: a, old: String::from(&text[a..b]), new: String::from(s) };
        text.replace_range(a..b, s);
        *caret = text[..a + s.len()].chars().count();
        let id = self.widgets[i].id;
        match self.history.iter_mut().find(|h| h.id == id) {
            Some(h) => h.add(change),
            None => self.history.push(History { id, done: alloc::vec![change], undone: Vec::new(), apart: false }),
        }
        self.unselect(i);
        self.reveal(i);
        self.touch(i);
    }

    /// Takes back the last change of a text field or area (Ctrl-Z does the same). False when there is none (1.4).
    pub fn undo(&mut self, id: WidgetId) -> bool { self.step(id, false) }
    /// Makes the change again that was taken back last (Ctrl-Y).
    pub fn redo(&mut self, id: WidgetId) -> bool { self.step(id, true) }
    /// Whether there is something to undo, and to redo.
    pub fn can_undo(&self, id: WidgetId) -> (bool, bool) { self.history.iter().find(|h| h.id == id).map_or((false, false), |h| (!h.done.is_empty(), !h.undone.is_empty())) }

    fn step(&mut self, id: WidgetId, again: bool) -> bool {
        let (Some(i), Some(h)) = (self.idx(id), self.history.iter_mut().find(|h| h.id == id)) else { return false };
        let Some(c) = (if again { h.undone.pop() } else { h.done.pop() }) else { return false };
        let (Kind::TextField { text, caret } | Kind::TextArea { text, caret, .. }) = &mut self.widgets[i].kind else { return false };
        let (was, now) = if again { (&c.old, &c.new) } else { (&c.new, &c.old) };
        text.replace_range(c.at..c.at + was.len(), now);
        *caret = text[..c.at + now.len()].chars().count();
        h.apart = true;
        if again { h.done.push(c); } else { h.undone.push(c); }
        self.unselect(i);
        self.reveal(i);
        self.touch(i);
        true
    }

    /// Selects the next place (with `back` the one before) where a text field or area has `what`, large or small letters
    /// alike, and goes on from the other end when there is none. False when it is nowhere (1.4). The keyboard stays where
    /// it is, in a search field for example: the place is marked then, and is the selection once the text gets the keys.
    pub fn find(&mut self, id: WidgetId, what: &str, back: bool) -> bool {
        let Some(i) = self.idx(id) else { return false };
        let Some((text, caret)) = text_of(&self.widgets[i].kind) else { return false };
        if what.is_empty() { return false; }
        let (hay, pin) = (low(text), low(what));
        let (from, to) = self.selected_in(i).unwrap_or((caret, caret));
        let last = match hay.len().checked_sub(pin.len()) { Some(l) => l, None => return false };
        let fits = |&at: &usize| hay[at..at + pin.len()] == pin[..];
        let found = if back { (0..from.min(last + 1)).rev().find(fits).or_else(|| (0..=last).rev().find(fits)) } else { (to..=last).find(fits).or_else(|| (0..=last).find(fits)) };
        let Some(at) = found else { return false };
        if self.focus == Some(i) { return self.select_text(id, at, at + pin.len()); }
        self.part(i);
        self.found = Some((id, at));
        self.set_caret(i, at + pin.len());
        self.follow(i);
        self.touch(i);
        true
    }

    /// Puts `with` in place of what is selected or marked in a text, if that is `what` as [`Ui::find`] compares. Finding
    /// first and then this, again and again, goes through a text place by place (1.4).
    pub fn replace_found(&mut self, id: WidgetId, what: &str, with: &str) -> bool {
        let Some(i) = self.idx(id) else { return false };
        let (Some((a, b)), Some((text, _)), Some(with)) = (self.selected_bytes(i), text_of(&self.widgets[i].kind), self.fitting(i, with)) else { return false };
        if what.is_empty() || low(&text[a..b]) != low(what) { return false; }
        self.part(i);
        self.replace(i, (a, b), &with);
        self.part(i);
        true
    }

    /// Puts `with` in place of every `what` in a text, as one change to undo. How many there were (1.4).
    pub fn replace_all(&mut self, id: WidgetId, what: &str, with: &str) -> usize {
        let Some(i) = self.idx(id) else { return 0 };
        let (Some((text, _)), Some(with)) = (text_of(&self.widgets[i].kind), self.fitting(i, with)) else { return 0 };
        let pin = low(what);
        if pin.is_empty() { return 0; }
        let mut at: Vec<(usize, char)> = text.char_indices().map(|(k, c)| (k, low_char(c))).collect();
        at.push((text.len(), '\0'));
        let (mut new, mut k, mut n, mut from, mut done) = (String::new(), 0, 0, 0, 0);
        while k + pin.len() < at.len() {
            if !at[k..k + pin.len()].iter().map(|c| c.1).eq(pin.iter().copied()) { k += 1; continue; }
            if n == 0 { from = at[k].0; } else { new.push_str(&text[done..at[k].0]); }
            new.push_str(&with);
            k += pin.len();
            (n, done) = (n + 1, at[k].0);
        }
        if n > 0 { self.part(i); self.replace(i, (from, done), &new); self.part(i); }
        n
    }

    /// Where the caret of a text field or area is, in characters (1.4).
    pub fn caret(&self, id: WidgetId) -> Option<usize> { text_of(&self.widget(id)?.kind).map(|t| t.1) }

    /// Nothing in this control is selected or marked any more.
    pub(crate) fn unselect(&mut self, i: usize) {
        if self.focus == Some(i) { self.anchor = None; }
        self.found = self.found.filter(|f| f.0 != self.widgets[i].id);
    }

    /// The caret was put somewhere: what is typed there is undone by itself.
    pub(crate) fn part(&mut self, i: usize) {
        let id = self.widgets[i].id;
        if let Some(h) = self.history.iter_mut().find(|h| h.id == id) { h.apart = true; }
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
        if self.secrets.iter().any(|s| s.0 == id) {
            let mut s = String::from(self.secret(id));
            match k {
                Key::Enter => { out.push(Action::Submitted(id)); return false; }
                Key::Ctrl('v') => { out.push(Action::Paste(id)); return false; }
                Key::Char(c) if !c.is_control() => s.push(c),
                Key::Backspace if s.pop().is_some() => {}
                _ => return false,
            }
            self.set_text(id, &s);
            out.push(Action::Edited(id));
            return true;
        }
        let sel = self.selected_bytes(i);
        let Some((text, caret)) = text_of(&self.widgets[i].kind) else { return false };
        let (at, whole) = (byte_at(text, caret), sel.unwrap_or((0, text.len())));
        let mut one = [0u8; 4];
        let (range, new) = match k {
            // With nothing in it to copy, what is on the clipboard stays there.
            Key::Ctrl('c' | 'x') if text.is_empty() => return false,
            Key::Ctrl('c') => { out.push(Action::Copy(String::from(&text[whole.0..whole.1]))); return false; }
            Key::Ctrl('a') => {
                let all = Some((0, text.chars().count())).filter(|a| a.1 > 0);
                if all.is_none() || self.selected_in(i) == all { return false; }
                self.anchor = Some(0);
                self.set_caret(i, all.unwrap_or_default().1);
                return true;
            }
            _ if !editable => return false,
            Key::Ctrl('z') | Key::Ctrl('y') => {
                if self.step(id, k == Key::Ctrl('y')) { out.push(Action::Edited(id)); }
                return false;
            }
            Key::Enter if field => { out.push(Action::Submitted(id)); return false; }
            Key::Ctrl('v') => { out.push(Action::Paste(id)); return false; }
            Key::Ctrl('x') => { out.push(Action::Copy(String::from(&text[whole.0..whole.1]))); (whole, "") }
            Key::Enter => (sel.unwrap_or((at, at)), "\n"),
            Key::Char(c) if !c.is_control() => (sel.unwrap_or((at, at)), &*c.encode_utf8(&mut one)),
            Key::Backspace => (sel.unwrap_or((before(text, at), at)), ""),
            Key::Delete => (sel.unwrap_or((at, letter_after(text, at))), ""),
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
        // In a paragraph from the right, Left goes on and Right goes back.
        let way = match way { Way::Left if self.from_right(i, at) => Way::Right, Way::Right if self.from_right(i, at) => Way::Left, w => w };
        let to = match (way, sel) {
            // Without Shift, Left and Right go to that end of what was selected.
            (Way::Left, Some((a, _))) if !extend => a,
            (Way::Right, Some((_, b))) if !extend => b,
            (Way::Left, _) => letter_before(text, at),
            (Way::Right, _) => letter_after(text, at),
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
                        let x = goal.unwrap_or_else(|| { let (row, from) = self.row(i, ls[l]); from + row.x(at - ls[l].0) });
                        keep = Some(x);
                        let to = if matches!(way, Way::Up | Way::PageUp) { l.saturating_sub(by) } else { (l + by).min(ls.len() - 1) };
                        self.nearest(i, text, &ls, to, x)
                    }
                }
            }
        };
        let to_char = text[..to].chars().count();
        self.goal = keep;
        self.part(i);
        self.anchor = if extend { Some(self.anchor.unwrap_or(caret)) } else { None };
        self.set_caret(i, to_char);
        self.follow(i);
        to != at || (sel.is_some() && !extend)
    }

    /// The place of a caret in line `l` nearest to `x`, from the left end of the room for text.
    fn nearest(&self, i: usize, text: &str, ls: &[(usize, usize)], l: usize, x: f32) -> usize {
        let (row, from) = self.row(i, ls[l]);
        ls[l].0 + row.nearest(x - from, area::end_of(text, ls, l) - ls[l].0)
    }

    /// The line of a text control under (x, y), how far into it that is, and the byte nearest to it.
    pub(crate) fn text_under(&self, i: usize, x: i32, y: i32) -> Option<(usize, f32, usize)> {
        let r = self.widgets[i].rect;
        let (text, _) = text_of(&self.widgets[i].kind)?;
        let ls = self.text_lines(i);
        let (l, x) = match &self.widgets[i].kind {
            Kind::TextArea { top, .. } => (((*top as i32).saturating_add((y - r.y - AREA_TOP).div_euclid(self.line_h()))).clamp(0, ls.len() as i32 - 1) as usize, (x - r.x - AREA_PAD) as f32),
            _ => (0, (x - r.x) as f32 - FIELD_PAD),
        };
        Some((l, x - self.row(i, ls[l]).1, self.nearest(i, text, &ls, l, x)))
    }

    /// The pointer at (x, y) on a text control after `presses` presses: the caret goes there, or the word (2) or the
    /// line (3) there is selected. With `extend` the selection goes on from what the press took to there.
    pub(crate) fn point_text(&mut self, i: usize, x: i32, y: i32, presses: u8, extend: bool) {
        let (Some((l, x, at)), Some((text, caret))) = (self.text_under(i, x, y), text_of(&self.widgets[i].kind)) else { return };
        let ls = self.text_lines(i);
        let (from, to) = match presses {
            // The character under the pointer counts, not the gap nearest to it.
            2 => word(text, self.row(i, ls[l]).0.under(x).map_or(at, |c| ls[l].0 + c.0)),
            3 => (text[..at].rfind('\n').map_or(0, |k| k + 1), text[at..].find('\n').map_or(text.len(), |k| at + k)),
            _ => (at, at),
        };
        let chars = |b: usize| text[..b].chars().count();
        let (from, to) = (chars(from), chars(to));
        if !extend { self.taken = (from, to); }
        // Backwards the caret is at the start, and what the press took stays selected whole.
        let (anchor, to) = if from < self.taken.0 { (self.taken.1, from) } else { (self.taken.0, to.max(self.taken.1)) };
        if extend && to == caret && self.anchor == Some(anchor) { return; }
        self.anchor = Some(anchor);
        self.goal = None;
        self.part(i);
        self.set_caret(i, to);
        if extend { self.follow(i); }
        self.touch(i);
    }
}
