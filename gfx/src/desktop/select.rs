//! Selecting text in the Terminal: by dragging, a word with a second press and a line with a third, line by line with
//! Shift and the arrow keys, and copying it.
use super::*;
use crate::apps::TermPos;

/// Presses this close in time and place are a double or a triple click.
const AGAIN_MS: u64 = 500;
const AGAIN_PX: i32 = 4;

impl Desktop {
    /// Counts the button's presses in one place: 1, 2, 3, then from 1 again.
    pub(super) fn count_press(&mut self) {
        let ((x, y), (at, px, py, n)) = (self.cursor, self.pressed);
        let again = n > 0 && self.input_ms.saturating_sub(at) <= AGAIN_MS && (x - px).abs() <= AGAIN_PX && (y - py).abs() <= AGAIN_PX;
        self.pressed = (self.input_ms, x, y, if again { n % 3 + 1 } else { 1 });
    }

    /// What `grain` presses take at a point of the Terminal's window: nothing yet, the word, or the line.
    fn term_grain(&mut self, grain: u8, lx: f32, ly: f32, r: Rect) -> (TermPos, TermPos) {
        let at = apps::term_at(&mut self.fonts, &self.term, r.w, r.h, lx, ly, grain == 2);
        if at >= self.term.end() { return (at, at); }
        match grain { 2 => self.term.word(at), 3 => ((at.0, 0), (at.0 + 1, 0)), _ => (at, at) }
    }

    /// A press in the Terminal's text.
    pub(super) fn term_press(&mut self, lx: f32, ly: f32, r: Rect) {
        let grain = self.pressed.3;
        let (a, b) = self.term_grain(grain, lx, ly, r);
        // What is selected can be dragged away, by a character of it: beside a line there is none.
        let on = apps::term_at(&mut self.fonts, &self.term, r.w, r.h, lx, ly, true);
        let there = on < self.term.end() && on.1 < self.term.line(on.0).chars().count();
        if grain == 1 && there && self.term.span().is_some_and(|(from, to)| from <= on && on < to) {
            if let Some(text) = self.term.selected() { self.hold_text(text); }
            if self.text_drag.is_some() { return; }
        }
        self.term_drag = Some((grain, a, b));
        self.term.sel = Some((a, b));
        self.mark_content(App::Terminal);
    }

    /// The pointer moved with the button held: the selection goes from what the press took to where the pointer is.
    pub(super) fn term_select(&mut self) -> Redraw {
        let (Some((grain, a, b)), Some(i)) = (self.term_drag, self.idx(App::Terminal)) else { return Redraw::Cursor };
        let r = self.wins[i].r;
        let (lx, ly) = (self.cursor.0 as f32 - r.x, self.cursor.1 as f32 - r.y);
        // Beyond the window's text it scrolls, a row for each move.
        if ly < TITLE_H || ly > r.h {
            let at = self.scrolls(i).map_or(0.0, |s| s.3);
            self.scroll_to(i, if ly < TITLE_H { at - 1.0 } else { at + 1.0 });
        }
        let (c, d) = self.term_grain(grain, lx, ly, r);
        let to = Some(if c < a { (b, c) } else { (a, d.max(b)) });
        if self.term.sel == to { return Redraw::Cursor; }
        self.term.sel = to;
        self.mark_content(App::Terminal);
        Redraw::Full
    }

    /// The button is let go. The log has how much is selected, never what.
    pub(super) fn term_selected(&mut self) {
        match self.term.selected() {
            Some(s) => self.trace.push(format!("term: {} character(s) selected", s.chars().count())),
            None => self.term.sel = None,
        }
    }

    /// The Terminal's keys for selecting: Shift with Up and Down takes whole lines, Escape lets go, Ctrl+Shift+C copies.
    pub(super) fn term_select_key(&mut self, k: Key) -> Option<Redraw> {
        match k {
            Key::Copy => {
                if let Some(s) = self.term.selected() { self.copy_own(App::Terminal, s); }
                return Some(Redraw::None);
            }
            Key::Escape if self.term.span().is_some() => self.term.sel = None,
            Key::Up | Key::Down if self.shift => {
                let (first, end) = (self.term.gone, self.term.end());
                let (from, to) = self.term.sel.filter(|_| self.term.span().is_some()).unwrap_or((end, end));
                let n = if k == Key::Up { to.0.saturating_sub(1).max(first) } else { (to.0 + 1).min(end.0) };
                self.term.sel = Some((from, (n, 0)));
                if let Some(i) = self.idx(App::Terminal) {
                    let r = self.wins[i].r;
                    let to = if n < from.0 { n } else { n.saturating_sub(1) };
                    self.term.scroll = apps::term_reveal(&mut self.fonts, &self.term, r.w, r.h, to);
                }
            }
            _ => return None,
        }
        self.mark_content(App::Terminal);
        Some(Redraw::Full)
    }

    pub(super) fn term_select_all(&mut self) {
        self.term.sel = Some(((self.term.gone, 0), self.term.end()));
        self.mark_content(App::Terminal);
        self.term_selected();
    }
}
