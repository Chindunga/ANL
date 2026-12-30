//! The keys that are the desktop's: which presses are, what each does, and what a person chose instead.
//!
//! The kernel gets keys from the keyboard drivers, and asks [`press`] about each. What types or edits becomes a character or
//! an editing key there. A press that only the desktop can mean something by (Super or Alt is held, a function key, Print,
//! Menu) comes here as a [`Stroke`], and [`Own`] says what it does. One table for every keyboard, outside the kernel.
//!
//! The person's own keys are kept as `keys` in `~/.aura-prefs`: `Super+E files;Super+Shift+N /home/alice/notes.md`.
use crate::desktop::{desks::To, App, Shot, Way};
use crate::intl::layout::{self, Layout};
use crate::Key;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

pub const CTRL: u8 = 1;
pub const SHIFT: u8 = 2;
pub const ALT: u8 = 4;
pub const SUPER: u8 = 8;
/// In the order they are written.
const MODS: [(u8, &str); 4] = [(SUPER, "Super"), (CTRL, "Ctrl"), (ALT, "Alt"), (SHIFT, "Shift")];

/// A key pressed with others held. `key` is a letter (as the layout has it), a digit or a sign in ASCII, or one of [`NAMED`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stroke { pub mods: u8, pub key: u8 }

const SPACE: u8 = b' ';
const TAB: u8 = 0x81;
const ESC: u8 = 0x82;
const PRINT: u8 = 0x8E;
const MENU: u8 = 0x8F;
const F1: u8 = 0x91;
/// Keys without a sign of their own: the number here, the name, the HID usage.
const NAMED: [(u8, &str, u8); 29] = [
    (SPACE, "Space", 0x2C), (0x80, "Enter", 0x28), (TAB, "Tab", 0x2B), (ESC, "Esc", 0x29), (0x83, "Backspace", 0x2A), (0x84, "Delete", 0x4C),
    (0x85, "Insert", 0x49), (0x86, "Home", 0x4A), (0x87, "End", 0x4D), (0x88, "PageUp", 0x4B), (0x89, "PageDown", 0x4E), (0x8A, "Left", 0x50),
    (0x8B, "Right", 0x4F), (0x8C, "Up", 0x52), (0x8D, "Down", 0x51), (PRINT, "Print", 0x46), (MENU, "Menu", 0x65),
    (F1, "F1", 0x3A), (0x92, "F2", 0x3B), (0x93, "F3", 0x3C), (0x94, "F4", 0x3D), (0x95, "F5", 0x3E), (0x96, "F6", 0x3F), (0x97, "F7", 0x40),
    (0x98, "F8", 0x41), (0x99, "F9", 0x42), (0x9A, "F10", 0x43), (0x9B, "F11", 0x44), (0x9C, "F12", 0x45),
];

impl Stroke {
    pub fn text(&self) -> String {
        let mut t = String::new();
        for (m, name) in MODS { if self.mods & m != 0 { t.push_str(name); t.push('+'); } }
        match NAMED.iter().find(|n| n.0 == self.key) { Some(n) => t.push_str(n.1), None => t.push(self.key as char) }
        t
    }
    /// `Super+Shift+E`, however the letters are written.
    pub fn parse(text: &str) -> Option<Stroke> {
        let (mut mods, mut rest) = (0, text);
        while let Some((m, more)) = rest.split_once('+').filter(|(_, more)| !more.is_empty()) {
            mods |= match m.to_ascii_lowercase().as_str() { "super" | "win" | "cmd" | "meta" => SUPER, "ctrl" | "control" => CTRL, "alt" | "option" => ALT, "shift" => SHIFT, _ => return None };
            rest = more;
        }
        let key = match NAMED.iter().find(|n| n.1.eq_ignore_ascii_case(rest)) {
            Some(n) => n.0,
            None => match rest.as_bytes() { [c] if c.is_ascii_graphic() => sign(*c), _ => return None },
        };
        Some(Stroke { mods, key }).filter(Stroke::is_desk)
    }
    /// Whether such a press comes to the desktop: any other types, or edits.
    fn is_desk(&self) -> bool {
        self.mods & (SUPER | ALT) != 0 || self.key >= PRINT || match self.key { SPACE | TAB => self.mods & CTRL != 0, ESC => self.mods & (CTRL | SHIFT) == CTRL | SHIFT, _ => false }
    }
}
/// A letter in capitals, and the sign a key has without Shift where one with it was written.
fn sign(c: u8) -> u8 { match c { b'+' => b'=', b'_' => b'-', c => c.to_ascii_uppercase() } }

/// What a press is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Press { Desk(Stroke), Edit(Key), /// A character: the layout says which.
    Types, Nothing }

/// `usage` is the key's HID usage, `held` the modifiers as a USB keyboard reports them (Ctrl 1, Shift 2, Alt 4, Super 8; the right
/// ones 16 times that).
pub fn press(lay: Layout, usage: u8, held: u8) -> Press {
    let on = |bits: u8| held & bits != 0;
    // With any layout but US the right Alt key is AltGr, which types. Print has no other meaning with it.
    let (ctrl, shift, alt) = (on(0x11), on(0x22), on(if !lay.altgr() || usage == 0x46 { 0x44 } else { 0x04 }));
    let mods = if ctrl { CTRL } else { 0 } | if shift { SHIFT } else { 0 } | if alt { ALT } else { 0 } | if on(0x88) { SUPER } else { 0 };
    let named = NAMED.iter().find(|n| n.2 == usage || n.2 == 0x28 && usage == 0x58).map(|n| n.0);
    if let Some(key) = named.or_else(|| letter(lay, usage)) {
        let s = Stroke { mods, key };
        if s.is_desk() { return Press::Desk(s); }
    } else if mods & (SUPER | ALT) != 0 { return Press::Nothing; }
    let k = match usage {
        0x28 | 0x58 => Key::Enter, 0x29 => Key::Escape, 0x2A => Key::Backspace, 0x2B if shift => Key::BackTab, 0x2B => Key::Tab,
        0x4A => Key::Home, 0x4B => Key::PageUp, 0x4C => Key::Delete, 0x4D => Key::End, 0x4E => Key::PageDown,
        0x4F => Key::Right, 0x50 => Key::Left, 0x51 => Key::Down, 0x52 => Key::Up,
        // The number pad has digits, with NumLock or without: the keyboard has the other keys too.
        0x54..=0x57 => Key::Char(b"/*-+"[usage as usize - 0x54] as char), 0x59..=0x62 => Key::Char(b"1234567890"[usage as usize - 0x59] as char), 0x63 => Key::Char('.'),
        // Louder, quieter, off and on; and play or pause, which has no number of its own among a keyboard's.
        0x7F => Key::Volume(0), 0x80 => Key::Volume(1), 0x81 => Key::Volume(-1), PLAY => Key::Play,
        0x2C => return Press::Types,
        u if layout::usage_to_set1(u) != 0 => return Press::Types,
        _ => return Press::Nothing,
    };
    Press::Edit(k.with_shift(shift))
}

/// The key's own sign: letters as the layout has them; digits, `-` and `=` by their place, as they are elsewhere on some.
fn letter(lay: Layout, usage: u8) -> Option<u8> {
    let code = layout::usage_to_set1(usage);
    if code == 0 { return None; }
    // Without the letters a to z a key is the one it is on an English keyboard: Ctrl+C is where it is there.
    let here = if (0x1E..=0x27).contains(&usage) || matches!(usage, 0x2D | 0x2E) || !lay.latin() { Layout::Us } else { lay };
    layout::lookup(here, code, false, false, false).and_then(|c| u8::try_from(c).ok()).filter(u8::is_ascii_graphic).map(sign)
}

/// What a key is with Ctrl held (`Key::Ctrl`): a small letter, a digit or a sign.
pub fn with_ctrl(lay: Layout, usage: u8) -> Option<char> { letter(lay, usage).map(|c| c.to_ascii_lowercase() as char) }

/// Caps Lock. It is no press for [`press`]: whoever makes characters of keys turns it over.
pub const CAPS: u8 = 0x39;
/// What `press` is asked for the play key: a usage the standard keeps free, and with which some keyboards mean just that.
pub const PLAY: u8 = 0xE8;

/// The HID usage of a PS/2 set-1 code; `ext`: with E0 before it. 0: a key that is not known.
pub fn from_set1(ext: bool, code: u8) -> u8 {
    if ext {
        return match code { 0x1C => 0x58, 0x35 => 0x54, 0x37 => 0x46, 0x47 => 0x4A, 0x48 => 0x52, 0x49 => 0x4B, 0x4B => 0x50, 0x4D => 0x4F, 0x4F => 0x4D, 0x50 => 0x51, 0x51 => 0x4E,
            0x52 => 0x49, 0x53 => 0x4C, 0x5D => 0x65, 0x20 => 0x7F, 0x30 => 0x80, 0x2E => 0x81, 0x22 => PLAY, _ => 0 };
    }
    match code {
        0x01 => 0x29, 0x0E => 0x2A, 0x0F => 0x2B, 0x1C => 0x28, 0x39 => 0x2C,
        0x3B..=0x44 => 0x3A + (code - 0x3B), 0x57 => 0x44, 0x58 => 0x45,
        // Print has a code of its own with Alt.
        0x54 => 0x46, 0x3A => CAPS, 0x73 => 0x87,
        0x37 => 0x55, 0x4A => 0x56, 0x4E => 0x57,
        0x47..=0x53 => [0x5F, 0x60, 0x61, 0, 0x5C, 0x5D, 0x5E, 0, 0x59, 0x5A, 0x5B, 0x62, 0x63][code as usize - 0x47],
        0 => 0,
        c => (0x04..0x65).find(|&u| layout::usage_to_set1(u) == c).unwrap_or(0),
    }
}

/// What can be done with a key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Does { Key(Key), /** Light to dark and back. */ Dark, App(App) }

pub struct Action {
    /// Its name in the shell and in what is kept.
    pub id: &'static str,
    pub about: &'static str,
    pub does: Does,
    /// The standard keys.
    pub keys: &'static [&'static str],
    /// Others can be chosen for it. Those that go together by a digit or an arrow stay as they are.
    pub free: bool,
}
const fn a(id: &'static str, about: &'static str, key: Key, keys: &'static [&'static str]) -> Action { Action { id, about, does: Does::Key(key), keys, free: true } }
const fn fixed(about: &'static str, key: Key, keys: &'static [&'static str]) -> Action { Action { id: "", about, does: Does::Key(key), keys, free: false } }
const fn app(id: &'static str, app: App) -> Action { Action { id, about: "", does: Does::App(app), keys: &[], free: true } }

pub const ACTIONS: [Action; 51] = [
    a("find", "Find apps, files and folders", Key::ToggleFind, &["Super+Space", "Ctrl+Space"]),
    a("bar", "The menus on the bar", Key::FocusMenus, &["Super+F10"]),
    a("menu", "The menu for what is chosen, as with the right button", Key::ContextMenu, &["Shift+F10", "Menu"]),
    a("shelf", "The shelf", Key::FocusShelf, &["Super+F6"]),
    a("windows", "Switch between windows", Key::CycleWindow(false), &["Alt+Tab"]),
    a("windows-back", "Switch between windows, the other way round", Key::CycleWindow(true), &["Alt+Shift+Tab"]),
    a("maximise", "Maximise or restore the window", Key::MaximizeWindow, &["Super+Up"]),
    a("left", "Left Half", Key::Place(Way::Left), &["Super+Left"]),
    a("right", "Right Half", Key::Place(Way::Right), &["Super+Right"]),
    a("restore", "Restore or minimise the window", Key::Place(Way::Down), &["Super+Down"]),
    a("move", "Move the window with the arrow keys", Key::MoveWindow, &["Alt+F7"]),
    a("size", "Size the window with the arrow keys", Key::SizeWindow, &["Alt+F8"]),
    a("close", "Close the window", Key::CloseWindow, &["Alt+F4"]),
    a("desktop-before", "Previous Desktop", Key::Desk(To::Before), &["Super+Ctrl+Left"]),
    a("desktop-next", "Next Desktop", Key::Desk(To::Next), &["Super+Ctrl+Right"]),
    a("take-before", "Move to Previous Desktop", Key::Desk(To::TakeBefore), &["Super+Ctrl+Shift+Left"]),
    a("take-next", "Move to Next Desktop", Key::Desk(To::TakeNext), &["Super+Ctrl+Shift+Right"]),
    a("tasks", "Task Manager", Key::TaskManager, &["Ctrl+Shift+Esc"]),
    a("keyboard", "Next Keyboard Layout", Key::NextKeyboard, &["Super+Shift+Space"]),
    a("notifications", "Notifications", Key::Notifications, &["Super+N"]),
    a("screenshot", "Take a screenshot", Key::Shot(Shot::Screen), &["Print", "Super+Shift+3"]),
    a("screenshot-window", "Screenshot of the Window", Key::Shot(Shot::Window), &["Alt+Print", "Super+Shift+5"]),
    a("screenshot-area", "Screenshot of an Area\u{2026}", Key::Shot(Shot::Area), &["Shift+Print", "Super+Shift+4"]),
    a("lock", "Lock the screen", Key::Lock, &["Super+L"]),
    a("zoom-in", "Zoom In", Key::Zoom(1), &["Super+=", "Super+Shift+="]),
    a("zoom-out", "Zoom Out", Key::Zoom(-1), &["Super+-"]),
    a("zoom-off", "Actual Size", Key::Zoom(0), &["Super+0"]),
    // Many keyboards have keys of their own for these, and nothing else does.
    a("louder", "Louder", Key::Volume(1), &[]),
    a("quieter", "Quieter", Key::Volume(-1), &[]),
    a("mute", "Sound off or on", Key::Volume(0), &[]),
    a("play", "Play or pause", Key::Play, &[]),
    Action { id: "dark", about: "Dark Appearance", does: Does::Dark, keys: &[], free: true },
    app("files", App::Files), app("terminal", App::Terminal), app("settings", App::Settings), app("notes", App::Notes), app("player", App::Player), app("software", App::Software),
    fixed("Rename or delete in Files", Key::Rename, &["F2"]),
    fixed("The next tab of a window", Key::SwitchTab(false), &["Ctrl+Tab"]), fixed("The next tab of a window", Key::SwitchTab(true), &["Ctrl+Shift+Tab"]),
    fixed("Move the window to another display", Key::Display(Way::Left), &["Super+Shift+Left"]), fixed("Move the window to another display", Key::Display(Way::Right), &["Super+Shift+Right"]),
    fixed("Move the window to another display", Key::Display(Way::Up), &["Super+Shift+Up"]), fixed("Move the window to another display", Key::Display(Way::Down), &["Super+Shift+Down"]),
    fixed("Go to a desktop", Key::Desk(To::Nr(0)), &["Super+1"]), fixed("Go to a desktop", Key::Desk(To::Nr(1)), &["Super+2"]), fixed("Go to a desktop", Key::Desk(To::Nr(2)), &["Super+3"]), fixed("Go to a desktop", Key::Desk(To::Nr(3)), &["Super+4"]),
    // (Alt+Print with Shift too, as before there was a choice.)
    fixed("Screenshot of the Window", Key::Shot(Shot::Window), &["Alt+Shift+Print"]),
    fixed("The menu for what is chosen, as with the right button", Key::ContextMenu, &["Shift+Menu"]),
];

/// Keys that belong to what is in a window, for the list: they cannot be changed.
pub const PLAIN: [(&str, &str); 16] = [
    ("Super+Shift+Arrow", "Move the window to another display"),
    ("Super+1  to  Super+4", "Go to a desktop"),
    ("Tab  Shift+Tab", "The next control of a window, the one before"),
    ("Ctrl+Tab", "The next tab of a window"),
    ("Ctrl+X  Ctrl+C  Ctrl+V", "Cut, copy and paste in Files"),
    ("F2  Delete", "Rename or delete in Files"),
    ("Space", "A quick look at what is chosen in Files, without opening it"),
    ("Ctrl+Z  Ctrl+Y", "Undo the last change in Files, or do it again"),
    ("Shift+Delete", "Delete for good in Files"),
    ("Shift+Arrow  Ctrl+A", "Choose several in Files, or all"),
    ("Ctrl+N", "New folder in Files"),
    ("Ctrl+P", "Print in Files and Notes"),
    ("Ctrl+E", "Edit in Text Editor"),
    ("Ctrl+U", "Type a character by its code"),
    ("Ctrl+C", "Stop a program in the Terminal"),
    ("Ctrl+Shift+C", "Copy what is selected in the Terminal"),
];

pub fn action(id: &str) -> Option<usize> { ACTIONS.iter().position(|a| a.free && a.id == id) }
fn standard(s: Stroke) -> Option<usize> { ACTIONS.iter().position(|a| a.keys.iter().any(|k| Stroke::parse(k) == Some(s))) }

/// What a person has a key for: one of [`ACTIONS`], or an app, file or folder that it opens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum What { Action(usize), Open(String) }

impl What {
    pub fn parse(t: &str) -> Option<What> {
        if t.starts_with('/') { return (t.len() <= PATH_MOST && !t.contains(|c: char| c == ';' || c.is_control())).then(|| What::Open(String::from(t))); }
        action(t).map(What::Action)
    }
    pub fn text(&self) -> &str { match self { What::Action(i) => ACTIONS[*i].id, What::Open(p) => p } }
}

/// Most keys of one's own, and the longest path.
pub const MOST: usize = 24;
const PATH_MOST: usize = 200;

/// The keys a person chose. What has some of its own has none of the standard ones.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Own(Vec<(Stroke, What)>);

impl Own {
    pub fn parse(text: &str) -> Option<Own> {
        let mut own = Own::default();
        for part in text.split(';').filter(|p| !p.is_empty()) {
            let (s, w) = part.split_once(' ')?;
            let (s, w) = (Stroke::parse(s)?, What::parse(w)?);
            if own.0.len() == MOST || own.0.iter().any(|o| o.0 == s) || standard(s).is_some_and(|i| !ACTIONS[i].free) { return None; }
            own.0.push((s, w));
        }
        Some(own)
    }
    pub fn text(&self) -> String { self.0.iter().map(|(s, w)| format!("{} {}", s.text(), w.text())).collect::<Vec<_>>().join(";") }
    pub fn is_empty(&self) -> bool { self.0.is_empty() }
    /// What is opened by keys of one's own.
    pub fn opened(&self) -> impl Iterator<Item = &str> { self.0.iter().filter_map(|o| match &o.1 { What::Open(p) => Some(p.as_str()), _ => None }) }
    pub fn has(&self, w: &What) -> bool { self.0.iter().any(|o| o.1 == *w) }

    /// What a press does now.
    pub fn find(&self, s: Stroke) -> Option<What> {
        if let Some(o) = self.0.iter().find(|o| o.0 == s) { return Some(o.1.clone()); }
        standard(s).map(What::Action).filter(|w| !self.has(w))
    }
    /// The keys something has now.
    pub fn keys(&self, w: &What) -> Vec<Stroke> {
        let own: Vec<Stroke> = self.0.iter().filter(|o| o.1 == *w).map(|o| o.0).collect();
        match w { What::Action(i) if own.is_empty() => ACTIONS[*i].keys.iter().filter_map(|k| Stroke::parse(k)).filter(|s| !self.0.iter().any(|o| o.0 == *s)).collect(), _ => own }
    }
    /// Other keys for something, in place of what it had. Not what already does something else: that is the answer then.
    pub fn set(&mut self, w: What, s: Stroke) -> Result<(), What> {
        if let Some(other) = self.find(s).filter(|o| *o != w) { return Err(other); }
        self.reset(&w);
        self.0.push((s, w));
        Ok(())
    }
    /// Back to the standard keys. What another thing has taken meanwhile stays with that.
    pub fn reset(&mut self, w: &What) { self.0.retain(|o| o.1 != *w); }
    pub fn is_full(&self) -> bool { self.0.len() >= MOST }
}

/// How the keys of something are written in a list.
pub fn written(keys: &[Stroke]) -> String { keys.iter().map(Stroke::text).collect::<Vec<_>>().join("  ") }

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    fn s(t: &str) -> Stroke { Stroke::parse(t).unwrap_or_else(|| panic!("{t}")) }

    #[test]
    fn strokes_are_read_as_they_are_written() {
        for t in ["Super+Space", "Super+Ctrl+Alt+Shift+E", "F5", "Print", "Super+=", "Alt+-", "Ctrl+Shift+Esc", "Alt+F12", "Super+;", "Menu"] { assert_eq!(s(t).text(), t); }
        assert_eq!(s("win+shift+e"), s("Shift+Super+E"));
        assert_eq!((s("super++"), s("Cmd+_")), (s("Super+="), s("Super+-")));
        // What types or edits is no key for the desktop.
        for t in ["", "E", "+", "Shift+E", "Ctrl+E", "Ctrl+Shift+E", "Space", "Esc", "Ctrl+Esc", "Left", "Super+", "Super+EE", "Hyper+E", "Super+é", "Super+ "] { assert_eq!(Stroke::parse(t), None, "{t}"); }
    }

    #[test]
    fn presses() {
        use Press::*;
        let us = |u: u8, held: u8| press(Layout::Us, u, held);
        assert_eq!((us(0x04, 0), us(0x04, 0x02), us(0x04, 0x01), us(0x2C, 0)), (Types, Types, Types, Types));
        assert_eq!((us(0x04, 0x08), us(0x04, 0x80)), (Desk(s("Super+A")), Desk(s("Super+A"))));
        assert_eq!((us(0x52, 0), us(0x52, 0x02), us(0x4C, 0x20), us(0x2B, 0x02)), (Edit(Key::Up), Edit(Key::Shift(Way::Up)), Edit(Key::Erase), Edit(Key::BackTab)));
        // The number pad.
        assert_eq!((0x54..0x64).map(|u| us(u, 0)).collect::<Vec<_>>(), "/*-+\n1234567890.".chars().map(|c| Edit(if c == '\n' { Key::Enter } else { Key::Char(c) })).collect::<Vec<_>>());
        // AltGr types; the left Alt key does not. A key without a sign of its own does nothing with Super.
        assert_eq!((press(Layout::De, 0x14, 0x40), press(Layout::De, 0x14, 0x04), us(0x14, 0x40)), (Types, Desk(s("Alt+Q")), Desk(s("Alt+Q"))));
        assert_eq!((press(Layout::De, 0x33, 0x08), us(0x64, 0), us(0xF0, 0), us(0, 8)), (Nothing, Types, Nothing, Nothing));
        // Letters where the layout has them, digits and the magnifier's keys where they always are.
        assert_eq!((press(Layout::De, 0x1D, 0x08), press(Layout::Fr, 0x14, 0x08), press(Layout::Dvorak, 0x13, 0x08)), (Desk(s("Super+Y")), Desk(s("Super+A")), Desk(s("Super+L"))));
        assert_eq!((press(Layout::Fr, 0x1E, 0x08), press(Layout::De, 0x2E, 0x08), press(Layout::De, 0x30, 0x08)), (Desk(s("Super+1")), Desk(s("Super+=")), Desk(s("Super+="))));
    }

    #[test]
    fn what_ctrl_is_held_with() {
        // The keys 1, 0, =, A by its place, `;` by its place, and the space bar.
        let all = |l| [0x1E, 0x27, 0x2E, 0x04, 0x33, 0x2C].map(|u| with_ctrl(l, u));
        assert_eq!(all(Layout::Us), [Some('1'), Some('0'), Some('='), Some('a'), Some(';'), None]);
        // Digits need Shift on a French keyboard; with Ctrl they do not.
        assert_eq!(all(Layout::Fr), [Some('1'), Some('0'), Some('='), Some('q'), Some('m'), None]);
        assert_eq!(all(Layout::De), [Some('1'), Some('0'), Some('='), Some('a'), None, None]);
        assert_eq!(all(Layout::Dvorak), [Some('1'), Some('0'), Some('='), Some('a'), Some('s'), None]);
        // Where the letters are others, the keys are those of an English keyboard.
        for l in [Layout::He, Layout::Ar, Layout::Ru, Layout::Gr] {
            assert_eq!((all(l), with_ctrl(l, 0x06), press(l, 0x0F, 0x08)), (all(Layout::Us), Some('c'), Press::Desk(s("Super+L"))));
        }
    }

    #[test]
    fn one_table_for_both_kinds_of_keyboard() {
        for u in 0x04..0x65 {
            let c = layout::usage_to_set1(u);
            // (The sign beside Enter has two usages and one code.)
            if c != 0 && u != 0x32 { assert_eq!(from_set1(false, c), u, "{u:#x}"); }
        }
        for (code, ext, usage) in [(0x48, true, 0x52), (0x48, false, 0x60), (0x3B, false, 0x3A), (0x44, false, 0x43), (0x57, false, 0x44), (0x54, false, 0x46), (0x37, true, 0x46), (0x2A, true, 0), (0x46, false, 0), (0x7F, false, 0), (0, false, 0)] {
            assert_eq!(from_set1(ext, code), usage, "{code:#x} {ext}");
        }
    }

    #[test]
    fn the_standard_keys_are_each_for_one_thing() {
        let mut all: Vec<String> = ACTIONS.iter().flat_map(|a| a.keys).map(|k| s(k).text()).collect();
        assert!(ACTIONS.iter().flat_map(|a| a.keys).all(|k| s(k).text() == *k));
        let n = all.len();
        all.sort();
        all.dedup();
        assert_eq!(all.len(), n);
        let ids: Vec<&str> = ACTIONS.iter().filter(|a| a.free).map(|a| a.id).collect();
        assert!(ids.iter().enumerate().all(|(i, id)| !id.is_empty() && !id.contains(['/', ' ', ';']) && ids[..i].iter().all(|o| o != id)));
    }

    #[test]
    fn keys_of_ones_own() {
        let (lock, files, find) = (What::parse("lock").unwrap(), What::parse("files").unwrap(), What::parse("find").unwrap());
        let mut o = Own::default();
        assert_eq!((o.find(s("Super+L")), o.find(s("Super+E"))), (Some(lock.clone()), None));
        o.set(files.clone(), s("Super+E")).unwrap();
        assert_eq!(o.find(s("Super+E")), Some(files.clone()));
        // What does something already is not taken; what was given up can be.
        assert_eq!(o.set(files.clone(), s("Super+L")), Err(lock.clone()));
        assert!(matches!(o.set(files.clone(), s("Super+1")), Err(What::Action(i)) if !ACTIONS[i].free));
        o.set(lock.clone(), s("Super+Shift+Q")).unwrap();
        assert_eq!(o.find(s("Super+L")), None);
        o.set(files.clone(), s("Super+L")).unwrap();
        assert_eq!((o.find(s("Super+L")), o.find(s("Super+E")), o.keys(&files)), (Some(files.clone()), None, vec![s("Super+L")]));
        // Its standard keys come back, but for what is somebody else's now.
        o.reset(&lock);
        assert_eq!((o.keys(&lock), o.find(s("Super+Shift+Q"))), (vec![], None));
        o.reset(&files);
        assert_eq!((o.keys(&lock), o.keys(&find)), (vec![s("Super+L")], vec![s("Super+Space"), s("Ctrl+Space")]));
        assert!(o.is_empty());
        // One of two standard keys can be said to be the only one.
        o.set(find.clone(), s("Ctrl+Space")).unwrap();
        assert_eq!((o.find(s("Super+Space")), o.keys(&find)), (None, vec![s("Ctrl+Space")]));
        o.set(What::Open("/home/alice/my notes.md".into()), s("Alt+N")).unwrap();
        let t = o.text();
        assert_eq!(t, "Ctrl+Space find;Alt+N /home/alice/my notes.md");
        assert_eq!(Own::parse(&t), Some(o));
        for bad in ["Super+E", "Super+E nothing", "E files", "Super+E files;Super+E lock", "Super+1 files", "Super+E ", "F2 lock"] { assert_eq!(Own::parse(bad), None, "{bad}"); }
        assert!(Own::parse(&(0..=MOST).map(|i| format!("Super+Alt+{} files", (b'A' + i as u8) as char)).collect::<Vec<_>>().join(";")).is_none());
    }
}
