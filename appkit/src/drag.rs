//! Dragging text (1.9): what is selected goes with the pointer, out of the window or to another place in it, and a text
//! that something is dragged over shows where it would go.
use crate::edit::text_of;
use crate::ui::{Action, Ui, WidgetId};
use alloc::string::String;
use alloc::vec::Vec;

/// A press that moves this far (pixels) becomes a drag.
const START: i32 = 4;

/// Dragging in one window.
#[derive(Default)]
pub(crate) struct Drags {
    /// The system takes dragged text.
    can: bool,
    /// The control whose selected text is pressed, and where.
    held: Option<(usize, i32, i32)>,
    /// What went with the pointer last: the control, and its bytes.
    from: Option<(WidgetId, usize, usize)>,
    /// Where what is dragged over a text would go: the control, and the byte.
    pub(crate) mark: Option<(usize, usize)>,
}
impl Drags { pub(crate) fn forget(&mut self) { *self = Drags { can: self.can, ..Drags::default() }; } }

impl Ui {
    /// Whether what is selected in a text can be dragged away ([`Action::Drag`]). The SDK's runner says so where the
    /// system takes it (ABI 1.34); otherwise a press there starts another selection.
    pub fn drag_texts(&mut self, on: bool) { self.drags.can = on; }

    /// A press on what is selected holds it. False: it is a press like any other.
    pub(crate) fn hold(&mut self, i: usize, x: i32, y: i32) -> bool {
        self.drags.held = None;
        if !self.drags.can || self.focus != Some(i) { return false; }
        let (Some((a, b)), Some((l, dx, at)), Some((text, _))) = (self.selected_bytes(i), self.text_under(i, x, y), text_of(&self.widgets[i].kind)) else { return false };
        if b - a > gfx::sysabi::SURF_CLIP_MAX { return false; }
        // The character under the pointer counts, and beside a line there is none.
        let (from, to) = self.text_lines(i)[l];
        let on = if at > from && self.widths.sum(&text[from..at]) > dx { at - text[..at].chars().next_back().map_or(0, char::len_utf8) } else { at };
        if on < a || on >= b || dx < 0.0 || dx > self.widths.sum(&text[from..to]) { return false; }
        self.drags.held = Some((i, x, y));
        true
    }
    /// The pointer moved with something held: true while it is, and it goes once it is far enough.
    pub(crate) fn pull(&mut self, x: i32, y: i32, out: &mut Vec<Action>) -> bool {
        let Some((i, px, py)) = self.drags.held else { return false };
        if (x - px).abs() <= START && (y - py).abs() <= START { return true; }
        self.drags.held = None;
        let (Some((a, b)), Some((text, _))) = (self.selected_bytes(i), text_of(&self.widgets[i].kind)) else { return false };
        out.push(Action::Drag(String::from(&text[a..b])));
        self.drags.from = Some((self.widgets[i].id, a, b));
        true
    }
    /// The button was let go with something still held: the caret goes there.
    pub(crate) fn let_go(&mut self, x: i32, y: i32) {
        if let Some((i, ..)) = self.drags.held.take() { self.point_text(i, x, y, 1, false); }
    }

    /// The text that can be typed in at (x, y), and the byte of it nearest to there.
    fn place_at(&self, x: i32, y: i32) -> Option<(usize, usize)> {
        let i = (0..self.widgets.len()).find(|&i| self.live(i) && self.widgets[i].rect.contains(x, y))?;
        if self.popup.is_some() || !self.widgets[i].focusable() { return None; }
        self.fitting(i, "")?;
        Some((i, self.text_under(i, x, y)?.2))
    }
    /// Something is dragged over (x, y), or it left the window.
    pub(crate) fn over(&mut self, at: Option<(i32, i32)>) {
        let to = at.and_then(|(x, y)| self.place_at(x, y));
        if to == self.drags.mark { return; }
        for (i, _) in [self.drags.mark, to].into_iter().flatten() { if i < self.widgets.len() { self.touch(i); } }
        self.drags.mark = to;
    }

    /// Puts text that was let go at (x, y) into the text control there, selected; the control has the keyboard then. With
    /// `own` it is what [`Action::Drag`] took from this window, and within one control it moves. One change to undo. The
    /// control it is in now, or None if nothing changed.
    pub fn drop_text(&mut self, x: i32, y: i32, s: &str, own: bool) -> Option<WidgetId> {
        self.over(None);
        let from = self.drags.from.take().filter(|_| own);
        let (i, at) = self.place_at(x, y)?;
        let id = self.widgets[i].id;
        if self.secrets.iter().any(|s| s.0 == id) { return None; }
        let new = self.fitting(i, s).filter(|n| !n.is_empty())?;
        let text = text_of(&self.widgets[i].kind)?.0;
        // Only what is still there can move.
        let moved = from.filter(|f| f.0 == id && text.get(f.1..f.2) == Some(s)).map(|f| (f.1, f.2));
        let (range, put, start) = match moved {
            Some((a, b)) if (a..=b).contains(&at) => return None,
            Some((a, b)) if at < a => ((at, b), [&new, &text[at..a]].concat(), at),
            Some((a, b)) => ((a, at), [&text[b..at], &new].concat(), at - (b - a)),
            None => ((at, at), new.clone(), at),
        };
        self.focus(Some(id));
        self.part(i);
        self.replace(i, range, &put);
        self.part(i);
        let text = text_of(&self.widgets[i].kind)?.0;
        let first = text[..start].chars().count();
        self.select_text(id, first, first + new.chars().count());
        Some(id)
    }

    /// Where the mark for what is dragged over control `i` goes: its byte.
    pub(crate) fn mark_in(&self, i: usize) -> Option<usize> { self.drags.mark.filter(|m| m.0 == i).map(|m| m.1) }
}

/// A place in a text that got shorter meanwhile.
pub(crate) fn within(text: &str, at: usize) -> usize {
    let mut at = at.min(text.len());
    while !text.is_char_boundary(at) { at -= 1; }
    at
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::{Event, Key, Phase, Pointer};
    use crate::theme::Theme;
    use crate::ui::{Kind, Rect};
    use alloc::vec;

    const A: WidgetId = 1;
    const F: WidgetId = 2;
    const V: WidgetId = 3;

    /// An area at the top, a field under it, and a text to read. Every character is 10 pixels wide.
    fn ui() -> Ui {
        let mut u = Ui::new(300, 200, Theme::default());
        u.text_area(A, Rect::new(0, 0, 300, 100), "");
        u.text_field(F, Rect::new(0, 110, 300, 30), "");
        u.text_view(V, Rect::new(0, 150, 300, 50), "read only");
        u.set_text(A, "one two three\nfour");
        u.widths = crate::area::Widths::new(20.0);
        u.drag_texts(true);
        u
    }
    fn point(u: &mut Ui, x: i32, y: i32, phase: Phase) -> Vec<Action> { u.event(&Event::Pointer(Pointer { x, y, phase, buttons: 1 })) }
    /// The x of a gap between characters of the area, and of the field.
    fn ax(k: i32) -> i32 { crate::ui::AREA_PAD + k * 10 }
    const LINE: i32 = crate::ui::AREA_TOP + 5;

    #[test]
    fn what_is_selected_is_dragged() {
        let mut u = ui();
        u.select_text(A, 4, 7);
        // A press on it that stays in place puts the caret there.
        point(&mut u, ax(5), LINE, Phase::Down);
        assert_eq!(u.selected_text(A), "two", "it stays selected while it is held");
        assert!(point(&mut u, ax(5) + 3, LINE, Phase::Move).is_empty());
        assert!(point(&mut u, ax(5), LINE, Phase::Up).is_empty());
        assert_eq!((u.selected_text(A), u.caret(A)), ("", Some(5)));
        // One that moves takes it along, once.
        u.select_text(A, 4, 7);
        point(&mut u, ax(5), LINE, Phase::Down);
        assert_eq!(point(&mut u, ax(8), LINE, Phase::Move), vec![Action::Drag("two".into())]);
        assert!(point(&mut u, ax(9), LINE, Phase::Move).is_empty());
        assert_eq!(u.selected_text(A), "two", "and does not select on the way");
        // Beside it a press selects as ever, and so does one past the end of its line.
        for x in [ax(2), ax(9), 290] {
            u.select_text(A, 4, 7);
            point(&mut u, x, LINE, Phase::Down);
            assert_eq!(u.selected_text(A), "", "{x}");
            point(&mut u, x, LINE, Phase::Up);
        }
        // Where the system takes no drags, a press selects anew.
        u.drag_texts(false);
        u.select_text(A, 4, 7);
        point(&mut u, ax(5), LINE, Phase::Down);
        assert!(point(&mut u, ax(8), LINE, Phase::Move).is_empty());
        assert_eq!(u.selected_text(A), "wo ");
        // Text to read can be dragged too.
        u.drag_texts(true);
        point(&mut u, 0, 0, Phase::Up);
        u.select_text(V, 0, 4);
        point(&mut u, ax(1), 150 + LINE, Phase::Down);
        assert_eq!(point(&mut u, ax(1), 190, Phase::Move), vec![Action::Drag("read".into())]);
        // More than the system carries is not.
        u.set_text(A, &"x".repeat(gfx::sysabi::SURF_CLIP_MAX + 1));
        u.select_text(A, 0, usize::MAX);
        point(&mut u, ax(1), LINE, Phase::Down);
        assert!(point(&mut u, ax(9), LINE, Phase::Move).is_empty());
    }

    #[test]
    fn text_is_dropped_where_the_pointer_is() {
        let mut u = ui();
        // From elsewhere: it goes in there, selected, and is one step to undo.
        assert_eq!(u.drop_text(ax(4), LINE, "and ", false), Some(A));
        assert_eq!((u.text(A), u.selected_text(A), u.caret(A)), ("one and two three\nfour", "and ", Some(8)));
        assert!(u.undo(A) && u.text(A) == "one two three\nfour" && !u.undo(A));
        // Within one text it moves, forwards ...
        let drag = |u: &mut Ui| { u.select_text(A, 4, 8); point(u, ax(5), LINE, Phase::Down); assert_eq!(point(u, ax(9), LINE, Phase::Move), vec![Action::Drag("two ".into())]); };
        drag(&mut u);
        assert_eq!(u.drop_text(290, LINE, "two ", true), Some(A));
        assert_eq!((u.text(A), u.selected_text(A)), ("one threetwo \nfour", "two "));
        assert!(u.undo(A) && u.text(A) == "one two three\nfour" && !u.undo(A));
        // ... and backwards; on itself nothing changes.
        drag(&mut u);
        assert_eq!(u.drop_text(ax(0), LINE, "two ", true), Some(A));
        assert_eq!((u.text(A), u.selected_text(A)), ("two one three\nfour", "two "));
        assert!(u.undo(A));
        drag(&mut u);
        assert_eq!(u.drop_text(ax(6), LINE, "two ", true), None);
        assert_eq!((u.text(A), u.can_undo(A).0), ("one two three\nfour", false));
        // To another text it is copied, a line's end as a blank in a field.
        drag(&mut u);
        assert_eq!(u.drop_text(20, 120, "two\nand", true), Some(F));
        assert_eq!((u.text(F), u.text(A)), ("two and", "one two three\nfour"));
        // What changed meanwhile is not taken out.
        drag(&mut u);
        u.set_text(A, "new");
        assert_eq!(u.drop_text(ax(0), LINE, "two ", true), Some(A));
        assert_eq!(u.text(A), "two new");
        // Nothing goes into what cannot be typed in, or beside everything.
        assert_eq!((u.drop_text(20, 160, "x", false), u.drop_text(20, 104, "x", false), u.drop_text(ax(0), LINE, "", false)), (None, None, None));
        u.set_enabled(F, false);
        assert_eq!(u.drop_text(20, 120, "x", false), None);
    }

    #[test]
    fn a_text_shows_where_a_drop_would_go() {
        let mut u = ui();
        let mut fonts = crate::ui::tests::fonts();
        let mut cv = gfx::canvas::Canvas::new(300, 200, 0);
        u.draw(&mut cv, &mut fonts, 16);
        let plain = cv.px.clone();
        u.event(&Event::Over { x: ax(4), y: LINE });
        assert!(u.mark_in(0).is_some());
        assert!(u.needs_draw());
        u.draw(&mut cv, &mut fonts, 16);
        assert!(cv.px != plain);
        // The same place again changes nothing.
        u.event(&Event::Over { x: ax(4), y: LINE + 1 });
        assert!(!u.needs_draw());
        // Not in a text to read, and not once it left.
        for e in [Event::Over { x: 20, y: 160 }, Event::Away] {
            u.event(&Event::Over { x: ax(4), y: LINE });
            u.event(&e);
            assert_eq!(u.mark_in(0), None);
            u.draw(&mut cv, &mut fonts, 16);
            assert!(cv.px == plain, "{e:?}");
        }
        // It goes when the text is dropped, also if the app takes it itself; and a text that got shorter is no harm.
        u.event(&Event::Over { x: 290, y: LINE });
        u.set_text(A, "\u{e9}");
        u.draw(&mut cv, &mut fonts, 16);
        u.event(&Event::DropText { token: 1, x: 5, y: 5 });
        assert_eq!(u.mark_in(0), None);
        assert!(matches!(u.widget(A).unwrap().kind, Kind::TextArea { .. }) && u.event(&Event::Key(Key::Down)).is_empty());
    }
}
