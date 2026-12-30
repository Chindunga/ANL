//! Windows placed with the keyboard: a half or a quarter of their display, another display, and moved or sized step by
//! step with the arrow keys (docs/ACCESSIBILITY.md).
use super::*;
use crate::{text::Face, theme::tr};

/// What a window fills of its display.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Spot { Full, Left, TopLeft, BottomLeft, Right, TopRight, BottomRight }

impl Spot {
    fn name(self) -> &'static str {
        match self {
            Spot::Full => "maximise", Spot::Left => "left half", Spot::TopLeft => "top left", Spot::BottomLeft => "bottom left",
            Spot::Right => "right half", Spot::TopRight => "top right", Spot::BottomRight => "bottom right",
        }
    }

    /// Its part of `area`, with a gap to the others.
    fn of(self, area: Rect) -> Rect {
        let (w, h) = ((area.w - WINDOW_MARGIN) * 0.5, (area.h - WINDOW_MARGIN) * 0.5);
        let (right, below) = (area.x + w + WINDOW_MARGIN, area.y + h + WINDOW_MARGIN);
        match self {
            Spot::Full => area,
            Spot::Left => Rect::new(area.x, area.y, w, area.h), Spot::TopLeft => Rect::new(area.x, area.y, w, h), Spot::BottomLeft => Rect::new(area.x, below, w, h),
            Spot::Right => Rect::new(right, area.y, w, area.h), Spot::TopRight => Rect::new(right, area.y, w, h), Spot::BottomRight => Rect::new(right, below, w, h),
        }
    }
}

/// A step of the arrow keys, and one with Shift held.
const STEP: f32 = 16.0;
const FINE: f32 = 1.0;

/// A window being moved or sized with the arrow keys.
pub(super) struct Placing {
    app: App,
    sizing: bool,
    /// Where it was, for Escape.
    before: (Rect, Option<(Rect, Spot)>),
    /// What the keys do, on the screen.
    text: &'static str,
    panel: Rect,
}

impl Desktop {
    /// What windows may fill of the display that `r` is on (the middle of its title bar, or the nearest to that).
    pub(super) fn room(&self, r: Rect) -> (usize, Rect) {
        let (x, y) = self.onto_outputs((r.x + r.w * 0.5) as i32, (r.y + TITLE_H * 0.5) as i32);
        let on = |x0: i32, y0: i32, w: i32, h: i32| x >= x0 && x < x0 + w && y >= y0 && y < y0 + h;
        let k = if on(0, 0, self.w as i32, self.h as i32) { 0 } else { self.parts.iter().position(|p| on(p.ex, p.ey, p.w, p.h)).map_or(0, |k| k + 1) };
        (k, self.room_of(k))
    }

    /// The display a point is on (or the nearest), and where a menu may be on it.
    pub(super) fn display_at(&self, x: f32, y: f32) -> (usize, Rect) {
        let (k, r) = self.room(Rect::new(x, y - TITLE_H * 0.5, 0.0, TITLE_H));
        // Over the shelf too.
        (k, if k == 0 { Rect::new(r.x, r.y, r.w, self.h as f32 - r.y - WINDOW_MARGIN) } else { r })
    }

    /// The same for display `k` (0 the primary, which has the bar and the shelf).
    fn room_of(&self, k: usize) -> Rect {
        let m = WINDOW_MARGIN;
        match k.checked_sub(1).and_then(|k| self.parts.get(k)) {
            Some(p) => Rect::new(p.ex as f32 + m, p.ey as f32 + m, p.w as f32 - 2.0 * m, p.h as f32 - 2.0 * m),
            None => { let top = BAR_H + m; Rect::new(m, top, self.w as f32 - 2.0 * m, self.h as f32 - top - SHELF_H - 24.0) }
        }
    }

    /// A window that would be at `r`, so that all of it is on display `k`, if it can be: moved as little as that needs, and no larger
    /// than the room for windows.
    pub(super) fn whole(&self, r: Rect, k: usize) -> Rect {
        let area = self.room_of(k);
        let (w, h) = (r.w.min(area.w).max(MIN_W.min(r.w)), r.h.min(area.h).max(MIN_H.min(r.h)));
        // (The least a window can be may be more than a very small display has: its beginning is there.)
        Rect::new(r.x.min(area.x + area.w - w).max(area.x), r.y.min(area.y + area.h - h).max(area.y), w, h).snap()
    }

    /// Puts window `i` at `r`; its body is drawn again if its size changed, and a program is asked for that size.
    pub(super) fn put(&mut self, i: usize, r: Rect) {
        let r = r.snap();
        let cur = self.wins[i].r;
        if (r.x, r.y, r.w, r.h) == (cur.x, cur.y, cur.w, cur.h) { return; }
        self.wins[i].r = r;
        let f = self.comp.fold;
        self.dirty_region(win_extent(f, cur));
        self.dirty_region(win_extent(f, r));
        if (r.w, r.h) != (cur.w, cur.h) {
            self.wins[i].dirty = true;
            if let App::Client(slot) = self.wins[i].app { self.ask_size(slot); }
        }
    }

    /// Window `i` fills `spot` of `area`, as far as its sizes allow, and stands in the middle of it otherwise.
    pub(super) fn fill(&mut self, i: usize, spot: Spot, area: Rect) {
        let (app, own) = (self.wins[i].app, self.wins[i].r);
        let (least, most) = self.size_range(app).unwrap_or(((own.w, own.h), (own.w, own.h)));
        let c = spot.of(area);
        let (w, h) = (c.w.min(most.0).max(least.0), c.h.min(most.1).max(least.1));
        // One too large for its part reaches into the other, not out of the display.
        let along = |at: f32, room: f32, size: f32, first: f32, all: f32| if size <= room { at + (room - size) * 0.5 } else { (at + room - size).max(first).min((first + all - size).max(first)) };
        let mut r = Rect::new(along(c.x, c.w, w, area.x, area.w), along(c.y, c.h, h, area.y, area.h), w, h);
        if spot == Spot::Full { r.y = c.y; }
        let back = self.wins[i].placed.map_or(own, |p| p.0);
        self.wins[i].placed = Some((back, spot));
        self.put(i, r);
        let r = self.wins[i].r;
        self.trace.push(format!("wm: {} {} {}x{} at {},{}", spot.name(), app.name(), r.w, r.h, r.x, r.y));
    }

    /// Window `i` goes back to where it was before it was placed. False if it was not.
    fn unplace(&mut self, i: usize) -> bool {
        let Some((r, _)) = self.wins[i].placed.take() else { return false };
        self.put(i, r);
        self.trace.push(format!("wm: restore {} {}x{}", self.wins[i].app.name(), r.w, r.h));
        true
    }

    pub(super) fn toggle_max(&mut self, i: usize) {
        if self.size_range(self.wins[i].app).is_none() { return; }
        if self.wins[i].placed.is_some_and(|p| p.1 == Spot::Full) { self.unplace(i); return; }
        let area = self.room(self.wins[i].r).1;
        self.fill(i, Spot::Full, area);
    }

    /// Fills a half of the display with window `i`.
    pub(super) fn half(&mut self, i: usize, right: bool) {
        let area = self.room(self.wins[i].r).1;
        self.fill(i, if right { Spot::Right } else { Spot::Left }, area);
    }

    /// Super with an arrow: a half of the display, then its upper and its lower quarter; down puts the window back, and
    /// takes one away that was not placed.
    pub(super) fn place_key(&mut self, way: Way) -> Redraw {
        let Some(i) = self.focused().and_then(|a| self.idx(a)) else { return Redraw::None };
        self.keyboard_window = true;
        let now = self.wins[i].placed.map(|p| p.1);
        let spot = match (way, now) {
            (Way::Left, Some(Spot::Left)) => Spot::TopLeft, (Way::Left, Some(Spot::TopLeft)) => Spot::BottomLeft, (Way::Left, _) => Spot::Left,
            (Way::Right, Some(Spot::Right)) => Spot::TopRight, (Way::Right, Some(Spot::TopRight)) => Spot::BottomRight, (Way::Right, _) => Spot::Right,
            (Way::Down, _) => { if !self.unplace(i) { self.minimise(i); } return Redraw::Full; }
            _ => return Redraw::None,
        };
        let area = self.room(self.wins[i].r).1;
        self.fill(i, spot, area);
        Redraw::Full
    }

    /// Super+Shift with an arrow: the window goes to the next display on that side, to the same part of it.
    pub(super) fn display_key(&mut self, way: Way) -> Redraw {
        let Some(i) = self.focused().and_then(|a| self.idx(a)) else { return Redraw::None };
        let r = self.wins[i].r;
        let (k, from) = self.room(r);
        // The displays wholly on that side, and how far away: along the way first, then beside it.
        let whole = |k: usize| k.checked_sub(1).and_then(|k| self.parts.get(k)).map_or((0, 0, self.w as i32, self.h as i32), |p| (p.ex, p.ey, p.w, p.h));
        let (x, y, w, h) = whole(k);
        let to = (0..=self.parts.len()).filter(|&n| n != k).filter_map(|n| {
            let (ox, oy, ow, oh) = whole(n);
            let gap = match way { Way::Left => x - (ox + ow), Way::Right => ox - (x + w), Way::Up => y - (oy + oh), _ => oy - (y + h) };
            let aside = if matches!(way, Way::Left | Way::Right) { (oy - y).max(y - oy) } else { (ox - x).max(x - ox) };
            (gap >= 0).then_some((gap, aside, n))
        }).min().map(|t| t.2);
        let Some(to) = to else { return Redraw::None };
        self.keyboard_window = true;
        let area = self.room_of(to);
        self.trace.push(format!("wm: {} to display {}", self.wins[i].app.name(), to + 1));
        if let Some((back, spot)) = self.wins[i].placed {
            self.fill(i, spot, area);
            // Put back, it stays on the display it is on now.
            self.wins[i].placed = Some((moved(back, from, area), spot));
        } else {
            self.put(i, moved(r, from, area));
            let r = self.wins[i].r;
            self.trace.push(format!("wm: moved {} to {},{}", self.wins[i].app.name(), r.x, r.y));
        }
        Redraw::Full
    }

    /// Starts moving or sizing the window in front with the arrow keys.
    pub(super) fn start_placing(&mut self, sizing: bool) -> Redraw {
        self.stop_placing(true);
        let Some(i) = self.focused().and_then(|a| self.idx(a)) else { return Redraw::None };
        let app = self.wins[i].app;
        if sizing && self.size_range(app).is_none() { return Redraw::None; }
        let (text, panel) = self.placing_panel(sizing);
        self.keyboard_window = true;
        if self.switcher.is_some() { self.hide_switcher(); }
        self.placing = Some(Placing { app, sizing, before: (self.wins[i].r, self.wins[i].placed), text, panel });
        self.trace.push(format!("wm: {} {} with the keys", if sizing { "size" } else { "move" }, app.name()));
        self.present_rect(panel);
        Redraw::Full
    }

    /// What the keys do, and where that is shown.
    fn placing_panel(&mut self, sizing: bool) -> (&'static str, Rect) {
        let text = tr(if sizing { "Size the window with the arrow keys. Enter keeps it, Escape puts it back." } else { "Move the window with the arrow keys. Enter keeps it, Escape puts it back." });
        let (wf, hf) = (self.w as f32, self.h as f32);
        let w = (self.fonts.measure(Face::Semibold, 13.0, text, 0.0) + 40.0).min(wf - 16.0) as i32 as f32;
        (text, Rect::new(((wf - w) * 0.5) as i32 as f32, hf - SHELF_H - 80.0, w, 40.0))
    }

    /// Ends it: the window stays, or goes back to where it was.
    pub(super) fn stop_placing(&mut self, keep: bool) {
        let Some(m) = self.placing.take() else { return };
        self.present_rect(m.panel);
        let Some(i) = self.idx(m.app) else { return };
        if !keep {
            self.put(i, m.before.0);
            self.wins[i].placed = m.before.1;
        }
        let (r, name) = (self.wins[i].r, m.app.name());
        self.trace.push(match (keep, m.sizing) {
            (false, _) => format!("wm: put {} back to {},{} {}x{}", name, r.x, r.y, r.w, r.h),
            (_, true) => format!("wm: resized {} to {}x{}", name, r.w, r.h),
            _ => format!("wm: moved {} to {},{}", name, r.x, r.y),
        });
    }

    /// Another window came to the front, or something has the keys: the window stays where it is.
    pub(super) fn settle_placing(&mut self) {
        let Some((app, sizing)) = self.placing.as_ref().map(|m| (m.app, m.sizing)) else { return };
        if self.keyboard_app() != Some(app) { self.stop_placing(true); return; }
        // The text may be larger now, or in another language.
        let (text, panel) = self.placing_panel(sizing);
        let Some(m) = self.placing.as_mut() else { return };
        if (text, panel.w) == (m.text, m.panel.w) { return; }
        let old = core::mem::replace(&mut m.panel, panel);
        m.text = text;
        self.present_rect(old);
        self.present_rect(panel);
    }

    /// Every key while a window is moved or sized. None: that is over, and the key is for the desktop.
    pub(super) fn placing_key(&mut self, k: Key) -> Option<Redraw> {
        let (app, sizing) = self.placing.as_ref().map(|m| (m.app, m.sizing))?;
        let step = if self.shift { FINE } else { STEP };
        let (dx, dy) = match k {
            Key::Left => (-step, 0.0), Key::Right => (step, 0.0), Key::Up => (0.0, -step), Key::Down => (0.0, step),
            Key::Enter | Key::Escape => { self.stop_placing(k == Key::Enter); return Some(Redraw::Full); }
            Key::Char(_) | Key::Backspace | Key::Delete | Key::Home | Key::End | Key::PageUp | Key::PageDown | Key::Tab | Key::BackTab | Key::Ctrl(_) | Key::Copy | Key::SwitchTab(_) => return Some(Redraw::None),
            _ => { self.stop_placing(true); return None; }
        };
        let i = self.idx(app)?;
        let mut r = self.wins[i].r;
        let (lo, _, hi, bottom) = self.bounds();
        if sizing {
            // The lower right corner moves, as far as it can be dragged.
            let (least, most) = self.size_range(app)?;
            r.w = (r.w + dx).clamp(least.0, (hi as f32 - r.x).min(most.0).max(least.0));
            r.h = (r.h + dy).clamp(least.1, (bottom as f32 - r.y).min(most.1).max(least.1));
        } else { (r.x, r.y) = self.within(r.x + dx, r.y + dy, r.w, (lo, hi, bottom)); }
        let cur = self.wins[i].r;
        if (r.x, r.y, r.w, r.h) == (cur.x, cur.y, cur.w, cur.h) { return Some(Redraw::None); }
        self.wins[i].placed = None;
        self.put(i, r);
        Some(Redraw::Full)
    }

    /// Where a window of this width may be moved: enough of its title bar stays in reach.
    pub(super) fn within(&self, x: f32, y: f32, w: f32, (lo, hi, bottom): (i32, i32, i32)) -> (f32, f32) {
        (x.clamp(lo as f32 + 80.0 - w, hi as f32 - 80.0), y.clamp(self.top_limit(), bottom as f32 - 60.0))
    }

    pub(super) fn draw_placing(&mut self) {
        let Some(m) = &self.placing else { return };
        let p = m.panel;
        let text = self.fonts.fit(Face::Semibold, 13.0, m.text, p.w - 16.0, "\u{2026}");
        self.comp.back.fill_rrect(p.x, p.y, p.w, p.h, 10.0, BLACK, 0.88);
        self.fonts.draw_centered(&mut self.comp.back, Face::Semibold, 13.0, p.x + p.w * 0.5, p.y + 25.0, &text, WHITE, 1.0);
    }

    /// For the screen reader: what the keys do, and after each step where the window is or how large.
    pub(super) fn placing_nodes(&self) -> Vec<crate::a11y::Node> {
        use crate::a11y::{Live, Node, Role};
        let Some((m, r)) = self.placing.as_ref().and_then(|m| Some((m, self.wins[self.idx(m.app)?].r))) else { return Vec::new() };
        let at = if m.sizing { format!("{} \u{d7} {}", r.w, r.h) } else { format!("{}, {}", r.x, r.y) };
        vec![Node::new(Role::Status, m.text, m.panel).live(Live::Said), Node::new(Role::Status, at, m.panel).live(Live::Said)]
    }
}

/// `r`, which is somewhere on the display with the room `from`, at the like place of the one with the room `to`.
fn moved(r: Rect, from: Rect, to: Rect) -> Rect {
    let along = |at: f32, size: f32, a: f32, al: f32, b: f32, bl: f32| {
        let share = if al > size { ((at - a) / (al - size)).clamp(0.0, 1.0) } else { 0.0 };
        b + (bl - size).max(0.0) * share
    };
    Rect::new(along(r.x, r.w, from.x, from.w, to.x, to.w), along(r.y, r.h, from.y, from.h, to.y, to.h), r.w, r.h).snap()
}
