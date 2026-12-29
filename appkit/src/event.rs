//! Input as an app sees it: keys, the pointer, touch, focus and presentation. [`Decoder`] turns the kernel's
//! surface messages (`SURF_EV_*`, see `abi/syscall.rs`) into [`Event`]s; on systems older than ABI 1.22
//! (clicks only) a click becomes a press and a release at the same point, so apps need not care.

use gfx::sysabi as abi;

/// Where a key moves the caret.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Way { Left, Right, Up, Down, Home, End, PageUp, PageDown }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Char(char), Enter, Backspace, Escape, Up, Down, Left, Right, Tab, BackTab, Home, End, Delete,
    /// Ctrl held with a letter (`Ctrl('c')` copy, `Ctrl('v')` paste, `Ctrl('x')` cut, `Ctrl('a')` all).
    Ctrl(char),
    /// 1.3, on ABI 1.30.
    PageUp, PageDown,
    /// A key that moves with Shift held, which selects text (1.3; before ABI 1.30 it comes without Shift).
    Select(Way),
    /// The Menu key, or Shift+F10 (1.8, on ABI 1.33). In a text it opens the menu of the text.
    Menu,
}

impl Key {
    /// The way a key moves, if it does.
    pub(crate) fn way(self) -> Option<Way> {
        Some(match self {
            Key::Left => Way::Left, Key::Right => Way::Right, Key::Up => Way::Up, Key::Down => Way::Down,
            Key::Home => Way::Home, Key::End => Way::End, Key::PageUp => Way::PageUp, Key::PageDown => Way::PageDown,
            _ => return None,
        })
    }
    /// The key without Shift, for controls that have no text to select.
    pub(crate) fn plain(self) -> Key {
        let Key::Select(w) = self else { return self };
        match w {
            Way::Left => Key::Left, Way::Right => Key::Right, Way::Up => Key::Up, Way::Down => Key::Down,
            Way::Home => Key::Home, Way::End => Key::End, Way::PageUp => Key::PageUp, Way::PageDown => Key::PageDown,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase { Down, Up, Move }

/// A pointer event in the window's content (pixels from its top-left corner). `buttons`: bit 0 is the
/// primary button, held during the event (so a release has it clear).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pointer { pub x: i32, pub y: i32, pub phase: Phase, pub buttons: u8 }

/// A touch point. Touch screens report up to ten points with their own ids; with only a pointer, the
/// [`Decoder`] (when `touch_from_pointer` is set) reports the primary button as touch point 0, so an app
/// written for touch works with a mouse too.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Touch { pub id: u8, pub x: i32, pub y: i32, pub phase: Phase }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    Key(Key),
    Pointer(Pointer),
    Touch(Touch),
    /// The window took (true) or lost (false) the keyboard focus.
    Focus(bool),
    /// Submissions up to `seq` reached the screen at `at_ms`.
    Presented { seq: u32, at_ms: u32 },
    /// The person closed the window; it is gone.
    Closed,
    /// A file was dropped on the window at (x, y) (ABI 1.23): take its path, and one read of it, with the
    /// token (`aurora_sdk::Cx::take_drop`).
    Drop { token: u32, x: i32, y: i32 },
    /// The mouse wheel turned over the window at (x, y), so many steps down, or up for less than 0 (ABI 1.29). The
    /// controls take it by themselves.
    Scroll { x: i32, y: i32, by: i32 },
    /// The person gave the window's content this size (ABI 1.31); the runner has made it so and tells the app with
    /// `App::resized`.
    Size { w: u32, h: u32 },
    /// The other mouse button was pressed at (x, y) (1.8, on ABI 1.33). A text there opens its menu by itself.
    Menu { x: i32, y: i32 },
    /// Text is dragged over the window at (x, y), or left it again (1.9, on ABI 1.34). A text that can be typed in shows
    /// where it would go by itself.
    Over { x: i32, y: i32 },
    Away,
    /// Text was dropped on the window at (x, y) (1.9, on ABI 1.34). A text that can be typed in takes it by itself, unless
    /// the app does with `aurora_sdk::Cx::take_text`.
    DropText { token: u32, x: i32, y: i32 },
    /// An item of the app's menus on the bar was chosen (1.11, on ABI 1.35): it comes as `Action::Menu`. `of` is the number the
    /// system gave the menus it was chosen in.
    BarMenu { menu: usize, item: usize, of: u32 },
    /// Something was done about the app's notification `number` (1.16, on ABI 1.39): this button was pressed, or for None the
    /// notification itself, which brought the window to the front. The runner tells the app with `App::notice`.
    Notice { number: u32, button: Option<usize> },
    /// Another number of pixels to a point suits the screen now, in percent (1.23, on ABI 1.45). The runner takes it, and calls
    /// `App::resized`.
    Fine(u32),
}

/// Decodes surface messages. Keep one per window.
#[derive(Clone, Copy, Debug, Default)]
pub struct Decoder {
    /// Also report the primary button as touch point 0.
    pub touch_from_pointer: bool,
    /// The system sends pointer press and release (ABI 1.22); clicks are then not turned into them.
    pointer_seen: bool,
    presses: u8,
}


impl Decoder {
    pub fn new() -> Self { Self::default() }

    /// How often in a row the button was pressed there, as the system counted, once a press was decoded: 1, 2, 3, then from 1
    /// again. 0 if it does not say (before ABI 1.44). For [`Ui::presses`](crate::Ui::presses) (1.21).
    pub fn presses(&self) -> u8 { self.presses }

    /// One surface message (kind, a, b) as events, in order.
    pub fn decode(&mut self, kind: u8, a: i32, b: i32) -> alloc::vec::Vec<Event> {
        let mut out = alloc::vec::Vec::new();
        match kind {
            abi::SURF_EV_KEY => if let Some(c) = char::from_u32(a as u32) { out.push(Event::Key(Key::Char(c))) },
            abi::SURF_EV_SPECIAL => if let Some(k) = special(a) {
                let shift = b & abi::SURF_MOD_SHIFT != 0;
                out.push(Event::Key(k.way().filter(|_| shift).map_or(k, Key::Select)));
            },
            abi::SURF_EV_CLICK => if !self.pointer_seen {
                // An older system: a click is a press and a release.
                self.pointer(&mut out, Pointer { x: a, y: b, phase: Phase::Down, buttons: 1 });
                self.pointer(&mut out, Pointer { x: a, y: b, phase: Phase::Up, buttons: 0 });
            },
            abi::SURF_EV_POINTER => {
                self.pointer_seen = true;
                let (x, y) = ((a as u32 & 0xFFFF) as i32, (a as u32 >> 16) as i32);
                let phase = match b & 0xFF {
                    abi::SURF_PTR_DOWN => { self.presses = (b >> abi::SURF_PTR_COUNT & 3) as u8; Phase::Down }
                    abi::SURF_PTR_UP => Phase::Up,
                    abi::SURF_PTR_MENU => { out.push(Event::Menu { x, y }); return out; }
                    abi::SURF_PTR_OVER => { out.push(Event::Over { x, y }); return out; }
                    abi::SURF_PTR_AWAY => { out.push(Event::Away); return out; }
                    _ => Phase::Move,
                };
                self.pointer(&mut out, Pointer { x, y, phase, buttons: (b >> 8) as u8 });
            }
            abi::SURF_EV_CLOSED => out.push(Event::Closed),
            abi::SURF_EV_PRESENTED => out.push(Event::Presented { seq: a as u32, at_ms: b as u32 }),
            abi::SURF_EV_FOCUS => out.push(Event::Focus(a != 0)),
            abi::SURF_EV_DROP => out.push(Event::Drop { token: a as u32, x: (b & 0xFFFF) as i32, y: ((b >> 16) & 0xFFFF) as i32 }),
            abi::SURF_EV_DROP_TEXT => out.push(Event::DropText { token: a as u32, x: (b & 0xFFFF) as i32, y: ((b >> 16) & 0xFFFF) as i32 }),
            abi::SURF_EV_MENU => out.push(Event::BarMenu { menu: (a & 0xFFFF) as usize, item: ((a >> 16) & 0xFFFF) as usize, of: b as u32 }),
            abi::SURF_EV_NOTICE => out.push(Event::Notice { number: a as u32, button: usize::try_from(b).ok() }),
            abi::SURF_EV_SCALE => out.push(Event::Fine(a.max(0) as u32)),
            abi::SURF_EV_SCROLL => out.push(Event::Scroll { x: (a & 0xFFFF) as i32, y: ((a >> 16) & 0xFFFF) as i32, by: b }),
            abi::SURF_EV_SIZE => out.push(Event::Size { w: a as u32 & 0xFFFF, h: a as u32 >> 16 }),
            _ => {}
        }
        out
    }

    fn pointer(&self, out: &mut alloc::vec::Vec<Event>, p: Pointer) {
        out.push(Event::Pointer(p));
        if self.touch_from_pointer && (p.phase != Phase::Move || p.buttons & 1 != 0) {
            out.push(Event::Touch(Touch { id: 0, x: p.x, y: p.y, phase: p.phase }));
        }
    }
}

/// `SURF_KEY_*` as a [`Key`].
pub fn special(a: i32) -> Option<Key> {
    if a & abi::SURF_KEY_CTRL != 0 { return char::from_u32((a & 0xFF) as u32).map(Key::Ctrl); }
    Some(match a {
        abi::SURF_KEY_ENTER => Key::Enter, abi::SURF_KEY_BACKSPACE => Key::Backspace, abi::SURF_KEY_ESCAPE => Key::Escape,
        abi::SURF_KEY_UP => Key::Up, abi::SURF_KEY_DOWN => Key::Down, abi::SURF_KEY_LEFT => Key::Left, abi::SURF_KEY_RIGHT => Key::Right,
        abi::SURF_KEY_TAB => Key::Tab, abi::SURF_KEY_BACKTAB => Key::BackTab, abi::SURF_KEY_HOME => Key::Home,
        abi::SURF_KEY_END => Key::End, abi::SURF_KEY_DELETE => Key::Delete,
        abi::SURF_KEY_PAGE_UP => Key::PageUp, abi::SURF_KEY_PAGE_DOWN => Key::PageDown, abi::SURF_KEY_MENU => Key::Menu,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn keys_and_specials() {
        let mut d = Decoder::new();
        assert_eq!(d.decode(abi::SURF_EV_KEY, 'é' as i32, 0), vec![Event::Key(Key::Char('é'))]);
        assert_eq!(d.decode(abi::SURF_EV_SPECIAL, abi::SURF_KEY_BACKTAB, 0), vec![Event::Key(Key::BackTab)]);
        assert_eq!(d.decode(abi::SURF_EV_SPECIAL, abi::SURF_KEY_CTRL | 'v' as i32, 0), vec![Event::Key(Key::Ctrl('v'))]);
        assert_eq!(d.decode(abi::SURF_EV_SPECIAL, abi::SURF_KEY_HOME, 0), vec![Event::Key(Key::Home)]);
        assert_eq!(d.decode(abi::SURF_EV_SPECIAL, abi::SURF_KEY_HOME, abi::SURF_MOD_SHIFT), vec![Event::Key(Key::Select(Way::Home))]);
        assert_eq!(d.decode(abi::SURF_EV_SPECIAL, abi::SURF_KEY_ENTER, abi::SURF_MOD_SHIFT), vec![Event::Key(Key::Enter)]);
        assert_eq!(d.decode(abi::SURF_EV_SPECIAL, abi::SURF_KEY_MENU, 0), vec![Event::Key(Key::Menu)]);
        assert_eq!(d.decode(abi::SURF_EV_POINTER, 30 | (40 << 16), abi::SURF_PTR_MENU), vec![Event::Menu { x: 30, y: 40 }]);
        assert_eq!(d.decode(abi::SURF_EV_POINTER, 30 | (40 << 16), abi::SURF_PTR_OVER), vec![Event::Over { x: 30, y: 40 }]);
        assert_eq!(d.decode(abi::SURF_EV_POINTER, 0, abi::SURF_PTR_AWAY), vec![Event::Away]);
        assert_eq!(d.decode(abi::SURF_EV_DROP_TEXT, 4, 30 | (40 << 16)), vec![Event::DropText { token: 4, x: 30, y: 40 }]);
        assert_eq!(d.decode(abi::SURF_EV_MENU, 1 | 3 << 16, 5), vec![Event::BarMenu { menu: 1, item: 3, of: 5 }]);
        assert_eq!(d.decode(abi::SURF_EV_NOTICE, 7, 1), vec![Event::Notice { number: 7, button: Some(1) }]);
        assert_eq!(d.decode(abi::SURF_EV_NOTICE, 7, -1), vec![Event::Notice { number: 7, button: None }]);
        assert_eq!(d.decode(abi::SURF_EV_SCALE, 150, 0), vec![Event::Fine(150)]);
        assert!(d.decode(abi::SURF_EV_SPECIAL, 99, 0).is_empty());
        assert!(d.decode(200, 0, 0).is_empty(), "unknown kinds are ignored, so newer systems can add more");
    }

    #[test]
    fn clicks_become_press_and_release_until_the_system_sends_both() {
        let mut d = Decoder::new();
        assert_eq!(d.decode(abi::SURF_EV_CLICK, 5, 6), vec![
            Event::Pointer(Pointer { x: 5, y: 6, phase: Phase::Down, buttons: 1 }),
            Event::Pointer(Pointer { x: 5, y: 6, phase: Phase::Up, buttons: 0 })]);
        let a = 300 | (40 << 16);
        assert_eq!(d.decode(abi::SURF_EV_POINTER, a, abi::SURF_PTR_DOWN | 1 << 8), vec![Event::Pointer(Pointer { x: 300, y: 40, phase: Phase::Down, buttons: 1 })]);
        assert!(d.decode(abi::SURF_EV_CLICK, 300, 40).is_empty(), "the click that comes with a press is not doubled");
        assert_eq!(d.decode(abi::SURF_EV_POINTER, a, abi::SURF_PTR_UP), vec![Event::Pointer(Pointer { x: 300, y: 40, phase: Phase::Up, buttons: 0 })]);
    }

    #[test]
    fn touch_from_the_pointer() {
        let mut d = Decoder { touch_from_pointer: true, ..Decoder::new() };
        let ev = d.decode(abi::SURF_EV_POINTER, 7 | (8 << 16), abi::SURF_PTR_MOVE | 1 << 8);
        assert_eq!(ev[1], Event::Touch(Touch { id: 0, x: 7, y: 8, phase: Phase::Move }));
        assert_eq!(d.decode(abi::SURF_EV_POINTER, 7 | (8 << 16), abi::SURF_PTR_MOVE).len(), 1, "a hover is no touch");
        assert_eq!(d.decode(abi::SURF_EV_FOCUS, 1, 0), vec![Event::Focus(true)]);
        assert_eq!(d.decode(abi::SURF_EV_DROP, 4, 30 | (40 << 16)), vec![Event::Drop { token: 4, x: 30, y: 40 }]);
        assert_eq!(d.decode(abi::SURF_EV_SCROLL, 30 | (40 << 16), -2), vec![Event::Scroll { x: 30, y: 40, by: -2 }]);
        assert_eq!(d.decode(abi::SURF_EV_PRESENTED, 3, 900), vec![Event::Presented { seq: 3, at_ms: 900 }]);
    }
}
