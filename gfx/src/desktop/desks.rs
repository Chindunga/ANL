//! Several desktops on the same screens (docs/GRAPHICS.md): each has windows of its own, and one of them shows. A window on
//! another desktop is as one that is minimised, but it remembers whether it is; whatever brings it to the front goes to
//! its desktop.
use super::*;
use crate::{text::Face, theme::tr};

pub const DESKS: u8 = 4;
pub(super) const NAMES: [&str; DESKS as usize] = ["Desktop 1", "Desktop 2", "Desktop 3", "Desktop 4"];
/// How long its name shows after one is gone to.
const TOLD_MS: u64 = 900;

/// Which desktop a key goes to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum To { /** Counted from 0. */ Nr(u8), Before, Next, /** With the window in front. */ TakeBefore, TakeNext }

impl Desktop {
    /// Which one shows, from 0.
    pub fn desk(&self) -> u8 { self.desk }
    /// The desktop window `w` is on, if that is not the one that shows.
    pub(super) fn elsewhere(&self, w: &Win) -> Option<&'static str> { (w.desk != self.desk).then(|| tr(NAMES[w.desk as usize % NAMES.len()])) }
    /// For the bar, once there is more than one in use: which one shows, and those with windows as bits.
    pub(super) fn desks_used(&self) -> Option<(u8, u8)> {
        let bits = self.wins.iter().fold(0, |b, w| b | 1 << w.desk);
        (self.desk != 0 || bits & !1 != 0).then_some((self.desk, bits))
    }

    /// Goes to desktop `to`, and the window in front with it if `take`.
    pub(super) fn go_desk(&mut self, to: u8, take: bool) -> Redraw {
        let taken = self.focused().filter(|_| take);
        if to >= DESKS || to == self.desk || (take && taken.is_none()) { return Redraw::None; }
        self.stop_placing(true);
        let from = self.desk;
        for w in &mut self.wins {
            if Some(w.app) == taken { w.desk = to; }
            else if w.desk == from { (w.min_there, w.min) = (w.min, true); }
            else if w.desk == to { w.min = w.min_there; }
        }
        self.desk = to;
        // What shows is over what does not, and the one that came over all.
        self.wins.sort_by_key(|w| (!w.min, Some(w.app) == taken));
        (self.keyboard_window, self.shelf_focus) = (false, None);
        (self.desk_told, self.typing.told) = (Some(self.now + TOLD_MS), None);
        self.sound_away(true);
        self.trace.push(format!("wm: desktop {} ({} window(s)){}", to + 1, self.wins.iter().filter(|w| !w.min).count(), taken.map(|a| format!(", with {}", a.name())).unwrap_or_default()));
        self.dirty_all();
        Redraw::Full
    }

    pub(super) fn desk_key(&mut self, to: To, p: &mut dyn Provider) -> Redraw {
        // Not while something is dragged.
        if self.button { return Redraw::None; }
        if self.find_open { self.set_find(false, p); }
        if self.switcher.is_some() { self.hide_switcher(); }
        let (n, take) = match to {
            To::Nr(n) => (n, false),
            To::Before | To::TakeBefore => (self.desk.wrapping_sub(1), to == To::TakeBefore),
            To::Next | To::TakeNext => (self.desk + 1, to == To::TakeNext),
        };
        self.go_desk(n, take);
        Redraw::Full
    }

    /// The name goes when its time is over.
    pub(super) fn desk_tick(&mut self) -> bool {
        if self.desk_told.is_none_or(|t| self.now < t) { return false; }
        self.desk_told = None;
        self.present_rect(self.desk_panel());
        true
    }

    pub(super) fn desk_panel(&self) -> Rect { Rect::new(((self.w as f32 - 190.0) * 0.5) as i32 as f32, ((self.h as f32 - 84.0) * 0.5) as i32 as f32, 190.0, 84.0) }

    pub(super) fn draw_desk(&mut self) {
        if self.desk_told.is_none() { return; }
        let r = self.desk_panel();
        let cv = &mut self.comp.back;
        cv.fill_rrect(r.x, r.y, r.w, r.h, 16.0, BLACK, 0.80);
        for i in 0..DESKS {
            let on = i == self.desk;
            cv.fill_rrect(r.x + 23.0 + i as f32 * 38.0, r.y + 18.0, 30.0, 20.0, 4.0, if on { self.accent } else { WHITE }, if on { 1.0 } else { 0.28 });
        }
        self.fonts.draw_centered(cv, Face::Semibold, 14.0, r.x + r.w * 0.5, r.y + 63.0, tr(NAMES[self.desk as usize]), WHITE, 1.0);
    }

    pub(super) fn desk_node(&self) -> Option<crate::a11y::Node> {
        use crate::a11y::{Live, Node, Role};
        self.desk_told?;
        Some(Node::new(Role::Status, tr(NAMES[self.desk as usize]), self.desk_panel()).live(Live::Said))
    }
}
