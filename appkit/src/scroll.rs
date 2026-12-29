//! Scroll bars: lists and text areas have one when they hold more than they show.
use crate::event::Phase;
use crate::ui::{Kind, Rect, Ui, WidgetId};
use gfx::canvas::Canvas;

/// The width a scroll bar takes at the right edge.
pub(crate) const BAR_W: i32 = 14;
const HANDLE_MIN: i32 = 20;

impl Ui {
    /// Moves a list or text area by `by` rows or lines (down for more than 0) without moving its selection or caret
    /// (1.2). Returns whether it moved.
    pub fn scroll(&mut self, id: WidgetId, by: isize) -> bool {
        let Some(i) = self.idx(id) else { return false };
        let Some((_, _, top)) = self.extent(i) else { return false };
        self.scroll_to(i, top.saturating_add_signed(by))
    }

    /// The wheel turned `by` steps over (x, y): what is open scrolls, or else the control there, three lines a step.
    pub(crate) fn wheel(&mut self, x: i32, y: i32, by: i32) {
        let by = by.clamp(-100, 100) as isize * 3;
        if self.popup.is_some() { return self.scroll_popup(by); }
        let at = (0..self.widgets.len()).rev().find(|&i| self.live(i) && self.at(i).contains(x, y));
        if let Some(id) = at.map(|i| self.widgets[i].id) { self.scroll(id, by); }
    }

    fn scroll_to(&mut self, i: usize, to: usize) -> bool {
        let Some((total, rows, was)) = self.extent(i) else { return false };
        let to = to.min(total.saturating_sub(rows));
        if to == was { return false; }
        if let Kind::List { top, .. } | Kind::TextArea { top, .. } = &mut self.widgets[i].kind { *top = to; }
        self.touch(i);
        true
    }

    /// The bar's track and its handle, if there is anything to scroll.
    pub(crate) fn bar(&self, i: usize) -> Option<(Rect, Rect)> {
        let (total, rows, top) = self.extent(i).filter(|e| e.0 > e.1)?;
        let r = self.at(i);
        let track = Rect::new(if self.flips(i) { r.x + 3 } else { r.x + r.w - BAR_W + 3 }, r.y + 4, BAR_W - 6, (r.h - 8).max(1));
        let h = ((track.h as i64 * rows as i64 / total as i64) as i32).max(HANDLE_MIN).min(track.h);
        let free = (track.h - h) as i64;
        // The control may just have been given less to show: `top` counts no further than the end.
        let y = (free * top.min(total - rows) as i64 / (total - rows) as i64) as i32;
        Some((track, Rect::new(track.x, track.y + y, track.w, h)))
    }

    /// A press on control `i`: true if it was on the scroll bar. The handle is taken; beside it a page is moved.
    pub(crate) fn press_bar(&mut self, i: usize, x: i32, y: i32) -> bool {
        let Some((track, handle)) = self.bar(i) else { return false };
        if x < track.x - 3 || x >= track.x + track.w + 3 { return false; }
        if y >= handle.y && y < handle.y + handle.h { self.drag = Some((i, y - handle.y)); self.touch(i); return true; }
        if let Some((_, rows, top)) = self.extent(i) { self.scroll_to(i, if y < handle.y { top.saturating_sub(rows) } else { top + rows }); }
        true
    }

    pub(crate) fn drag_to(&mut self, y: i32, phase: Phase) {
        let Some((i, grab)) = self.drag else { return };
        if phase == Phase::Up { self.drag = None; self.touch(i); return; }
        let (Some((track, handle)), Some((total, rows, _))) = (self.bar(i), self.extent(i)) else { self.drag = None; return };
        let free = (track.h - handle.h).max(1) as i64;
        let at = ((y - grab - track.y) as i64).clamp(0, free);
        self.scroll_to(i, ((at * (total - rows) as i64 + free / 2) / free) as usize);
    }

    pub(crate) fn draw_bar(&self, i: usize, cv: &mut Canvas) {
        let Some((_, h)) = self.bar(i) else { return };
        let pal = self.theme.palette();
        let held = self.drag.is_some_and(|d| d.0 == i);
        cv.fill_rrect(h.x as f32, h.y as f32, h.w as f32, h.h as f32, h.w as f32 * 0.5, if held { pal.accent } else { pal.dim }, if held { 1.0 } else { 0.6 });
    }
}
