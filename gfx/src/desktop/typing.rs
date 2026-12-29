//! The keyboard layouts the person types with, and Caps Lock. The kernel makes characters of keys, so it knows which layout is in
//! use and says so (`Cmd::Machine`); a key, or the sign on the bar and on the sign-in screen, goes to the next one. Which ones a
//! person has is chosen in Settings > Region or with the shell's `keyboard`.
use super::*;
use crate::a11y::{Live, Node, Role};
use crate::text::Face;
use intl::layout::Chosen;

/// How long the note with the layout's name stays.
const TOLD_MS: u64 = 1200;

#[derive(Default)]
pub(super) struct Typing {
    pub(super) keys: Chosen,
    pub(super) caps: bool,
    /// Until when the note shows.
    pub(super) told: Option<u64>,
}

impl Desktop {
    /// The layouts, the one in use first, and whether Caps Lock is on.
    pub fn typing(&self) -> (Chosen, bool) { (self.typing.keys, self.typing.caps) }

    pub(super) fn set_typing(&mut self, keys: Chosen, caps: bool) {
        if caps != self.typing.caps { self.trace.push(format!("keyboard: caps lock {}", if caps { "on" } else { "off" })); }
        if keys != self.typing.keys { self.trace.push(format!("keyboard: {}", keys.text())); }
        if (keys, caps) == (self.typing.keys, self.typing.caps) { return; }
        (self.typing.keys, self.typing.caps) = (keys, caps);
        self.settings.region.keys = keys;
        self.refresh_access_rows();
        self.mark(App::Settings);
        if self.typing.told.is_some() { self.present_rect(self.typing_note()); }
        // The sign-in screen says it under its field as well.
        if self.locked.is_some() { self.dirty_all(); } else { self.dirty_region(self.on_screen(Rect::new(0.0, 0.0, self.w as f32, BAR_H))); }
    }

    /// The next of the person's layouts is in use, and its name is shown.
    pub(super) fn turn_keyboard(&mut self, p: &mut dyn Provider) -> Redraw {
        let mut keys = self.typing.keys;
        if keys.list().len() > 1 {
            p.next_keyboard();
            keys.turn();
            self.set_typing(keys, self.typing.caps);
        } else { self.trace.push(String::from("keyboard: there is one layout")); }
        if core::mem::take(&mut self.desk_told).is_some() { self.present_rect(self.desk_panel()); }
        self.sound_away(true);
        self.typing.told = Some(self.now + TOLD_MS);
        self.present_rect(self.typing_note());
        Redraw::Full
    }

    pub(super) fn typing_tick(&mut self) -> bool {
        if self.typing.told.is_none_or(|t| self.now < t) { return false; }
        self.typing.told = None;
        self.present_rect(self.typing_note());
        true
    }

    /// Where that of the volume is too: on the sign-in screen it covers nobody.
    fn typing_note(&self) -> Rect {
        let (w, h) = (self.w as f32, self.h as f32);
        let v = crate::volume::note_rect(w, h, self.locked.is_some());
        let middle = if self.locked.is_some() { v.y + v.h * 0.5 } else { h * 0.5 };
        Rect::new(((w - 260.0) * 0.5) as i32 as f32, (middle - 26.0) as i32 as f32, 260.0, 52.0)
    }

    /// Where the keyboard's name is told, while it is.
    pub(super) fn typing_there(&self) -> Option<Rect> { self.typing.told.map(|_| self.typing_note()) }
    pub(super) fn draw_typing(&mut self) {
        if self.typing.told.is_none() { return; }
        let r = self.typing_note();
        self.comp.back.fill_rrect(r.x, r.y, r.w, r.h, 16.0, BLACK, 0.80);
        self.fonts.draw_centered(&mut self.comp.back, Face::Semibold, 15.0, r.x + r.w * 0.5, r.y + 31.5, self.typing.keys.now().label(), WHITE, 1.0);
    }

    /// The signs' right edge: on the bar, or on the sign-in screen.
    fn typing_right(&self) -> f32 {
        let w = self.w as f32;
        if self.locked.is_some() { lock::keys_right(w, self.battery.is_some()) } else { chrome::bar_keys_right(w, self.battery.is_some(), self.desks_used().is_some()) }
    }
    /// Where the layout's sign is, if the person has more than one.
    pub(super) fn typing_sign(&self) -> Option<Rect> { (self.typing.keys.list().len() > 1).then(|| chrome::keys_rect(self.typing_right(), if self.locked.is_some() { lock::STATUS_Y } else { BAR_H * 0.5 })) }

    pub(super) fn typing_node(&self) -> Option<Node> {
        let r = self.typing_sign()?;
        Some(Node::new(Role::Button, intl::msg(&self.locale, intl::Msg::KeyboardLayout), r).value(self.typing.keys.now().label()))
    }
    /// The note, which is said as it changes.
    pub(super) fn typing_told(&self) -> Option<Node> {
        self.typing.told?;
        Some(Node::new(Role::Status, intl::msg(&self.locale, intl::Msg::KeyboardLayout), self.typing_note()).value(self.typing.keys.now().label()).live(Live::Said))
    }
}
