//! Keyboard layouts: a key's position (its PC set-1 scancode) to the character it types, with Shift, AltGr and Caps Lock, and
//! dead keys that compose with the next letter (´ then e gives é).
//!
//! USB keyboards report HID usages; [`usage_to_set1`] maps them to the same positions, so one table serves both PS/2 and USB.
//! The tables are in `keytables.rs`, made by `scripts/gen-layouts.py`.

use crate::keytables::{COMPOSE, TABLES};
pub use crate::keytables::Layout;
use alloc::{string::String, vec::Vec};

/// Every layout, in the order they are listed in.
pub const LAYOUTS: usize = TABLES.len();

/// The keys of a table, in its order: the digits' row, three rows of letters, and two keys that only some keyboards have.
const KEYS: [u8; 49] = [
    0x29, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0A, 0x0B, 0x0C, 0x0D,
    0x10, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18, 0x19, 0x1A, 0x1B,
    0x1E, 0x1F, 0x20, 0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0x27, 0x28, 0x2B,
    0x56, 0x2C, 0x2D, 0x2E, 0x2F, 0x30, 0x31, 0x32, 0x33, 0x34, 0x35, 0x73,
];

impl Layout {
    pub fn all() -> impl Iterator<Item = Layout> { (0..LAYOUTS as u8).map(Layout::from_id) }
    pub fn name(self) -> &'static str { TABLES[self as usize].id }
    /// Its name in its own language, and in English.
    pub fn label(self) -> &'static str { TABLES[self as usize].label }
    pub fn english(self) -> &'static str { TABLES[self as usize].english }
    pub fn from_name(s: &str) -> Option<Layout> { Layout::all().find(|l| l.name().eq_ignore_ascii_case(s)) }
    pub fn id(self) -> u8 { self as u8 }
    pub fn from_id(i: u8) -> Layout {
        use Layout::*;
        const ALL: [Layout; LAYOUTS] = [Us, Gb, De, Fr, Dvorak, Intl, Es, Latam, It, Pt, Br, Ch, ChFr, Be, Ca, Se, No, Dk, Pl, Cz, Hu, Tr, Gr, Ru, Ua, Ar, He];
        ALL.get(i as usize).copied().unwrap_or(Us)
    }
    /// What stands for it on the bar.
    pub fn sign(self) -> &'static str { TABLES[self as usize].sign }
    /// Whether it has the letters a to z: one that has not is of little use alone.
    pub fn latin(self) -> bool { !matches!(self, Layout::Gr | Layout::Ru | Layout::Ua | Layout::Ar | Layout::He) }
    /// Whether the right Alt key is AltGr.
    pub fn altgr(self) -> bool { self != Layout::Us }
}

/// A letter's capital, where it is one character.
fn capital(c: char) -> char { let mut u = c.to_uppercase(); match (u.next(), u.next()) { (Some(x), None) if c != 'µ' => x, _ => c } }

/// The character a key types (a dead key comes back as its combining mark: see [`is_dead`] and [`Composer`]). Caps Lock makes
/// capitals of letters, and small ones of them with Shift; other keys do not mind it.
pub fn lookup(layout: Layout, code: u8, shift: bool, altgr: bool, caps: bool) -> Option<char> {
    let at = KEYS.iter().position(|k| *k == code)?;
    let key = |row: usize| TABLES[layout as usize].keys[row].chars().nth(at).filter(|c| *c != ' ');
    if altgr && layout.altgr() { return key(2).map(|c| if shift != caps { capital(c) } else { c }); }
    if altgr { return None; }
    let (plain, with) = (key(0), key(1));
    // (Turkish has its capital of i under the same key, but no other language says so.)
    let pair = matches!((plain, with), (Some(p), Some(w)) if p != w && (capital(p) == w || w.to_lowercase().next() == Some(p)));
    match (caps, shift) {
        (true, _) if pair => if shift { plain } else { with },
        (true, true) => with.map(capital), (true, false) => plain.map(capital),
        (false, true) => with, (false, false) => plain,
    }
}

/// Whether what [`lookup`] says is a dead key's mark.
pub fn is_dead(c: char) -> bool { ('\u{300}'..'\u{370}').contains(&c) }

/// The sign of a dead key alone: what it types with Space after it.
fn alone(mark: char) -> char {
    const SIGNS: [(char, char); 13] = [
        ('\u{300}', '`'), ('\u{301}', '´'), ('\u{302}', '^'), ('\u{303}', '~'), ('\u{304}', '¯'), ('\u{306}', '˘'), ('\u{307}', '˙'), ('\u{308}', '¨'),
        ('\u{30A}', '˚'), ('\u{30B}', '˝'), ('\u{30C}', 'ˇ'), ('\u{327}', '¸'), ('\u{328}', '˛'),
    ];
    SIGNS.iter().find(|s| s.0 == mark).map_or(mark, |s| s.1)
}

/// The composed character for a dead key's mark and a letter.
pub fn compose(mark: char, base: char) -> Option<char> {
    let (_, from, to) = COMPOSE.iter().find(|e| e.0 == mark)?;
    let i = from.chars().position(|c| c == base)?;
    to.chars().nth(i)
}

/// The input method's state: a dead key waiting for the next character.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Composer { pending: Option<char> }

/// What a key gives after composition: nothing yet, one character, or two (a dead key that did not compose is typed as its sign,
/// then the character; and the Arabic key for lam and alef).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Out { None, One(char), Two(char, char) }

impl Composer {
    pub const fn new_const() -> Self { Composer { pending: None } }

    pub fn feed(&mut self, c: char) -> Out {
        if let Some(d) = self.pending.take() {
            if c == ' ' || c == d { return Out::One(alone(d)); }
            if is_dead(c) { self.pending = Some(c); return Out::One(alone(d)); }
            return compose(d, c).map_or(Out::Two(alone(d), c), Out::One);
        }
        if is_dead(c) { self.pending = Some(c); return Out::None; }
        match c {
            '\u{FEFB}' => Out::Two('\u{644}', '\u{627}'), '\u{FEF7}' => Out::Two('\u{644}', '\u{623}'),
            '\u{FEF9}' => Out::Two('\u{644}', '\u{625}'), '\u{FEF5}' => Out::Two('\u{644}', '\u{622}'),
            c => Out::One(c),
        }
    }

    /// A non-character key (Enter, an arrow) drops a waiting dead key.
    pub fn reset(&mut self) { self.pending = None; }
}

/// The layouts a person types with, the one in use first; a key goes to the next. Written `he,us`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Chosen { list: [Layout; Chosen::MOST], len: u8 }

impl Default for Chosen { fn default() -> Self { Chosen::new() } }

impl Chosen {
    pub const MOST: usize = 4;
    pub const fn new() -> Chosen { Chosen { list: [Layout::Us; Chosen::MOST], len: 1 } }
    /// None: a name that is not known, one twice, none, or too many. Without a layout with the letters a to z, `us` comes along:
    /// commands, addresses and most passphrases need them.
    pub fn parse(t: &str) -> Option<Chosen> {
        let mut c = Chosen { len: 0, ..Chosen::new() };
        for n in t.split([',', ' ']).filter(|n| !n.is_empty()) {
            let l = Layout::from_name(n)?;
            if c.has(l) || !c.push(l) { return None; }
        }
        if c.len == 0 { return None; }
        if !c.list().iter().any(|l| l.latin()) && !c.push(Layout::Us) { return None; }
        Some(c)
    }
    fn push(&mut self, l: Layout) -> bool {
        let Some(slot) = self.list.get_mut(self.len as usize) else { return false };
        *slot = l;
        self.len += 1;
        true
    }
    pub fn list(&self) -> &[Layout] { &self.list[..self.len as usize] }
    pub fn has(&self, l: Layout) -> bool { self.list().contains(&l) }
    pub fn now(&self) -> Layout { self.list[0] }
    /// The next one is in use, and the one that was comes last.
    pub fn turn(&mut self) { let n = self.len as usize; self.list[..n].rotate_left(1); }
    /// With `l` as well, or without it. None: too many, or none with the letters a to z would be left.
    pub fn with(&self, l: Layout, on: bool) -> Option<Chosen> {
        let mut c = Chosen { len: 0, ..Chosen::new() };
        for &x in self.list().iter().filter(|x| **x != l) { c.push(x); }
        if on && !c.push(l) || !c.list().iter().any(|l| l.latin()) { return None; }
        Some(c)
    }
    pub fn text(&self) -> String { self.list().iter().map(|l| l.name()).collect::<Vec<_>>().join(",") }
}

/// HID keyboard usage to the set-1 scancode of the same position; 0 for none.
pub fn usage_to_set1(u: u8) -> u8 {
    const T: [u8; 0x65] = {
        let mut t = [0u8; 0x65];
        // Letters a..z.
        let letters: [u8; 26] = [0x1E, 0x30, 0x2E, 0x20, 0x12, 0x21, 0x22, 0x23, 0x17, 0x24, 0x25, 0x26, 0x32, 0x31, 0x18, 0x19,
                                 0x10, 0x13, 0x1F, 0x14, 0x16, 0x2F, 0x11, 0x2D, 0x15, 0x2C];
        let mut i = 0;
        while i < 26 { t[0x04 + i] = letters[i]; i += 1; }
        // 1..9, 0.
        let mut d = 0;
        while d < 10 { t[0x1E + d] = 0x02 + d as u8; d += 1; }
        t[0x2D] = 0x0C; t[0x2E] = 0x0D; t[0x2F] = 0x1A; t[0x30] = 0x1B; t[0x31] = 0x2B; t[0x32] = 0x2B;
        t[0x33] = 0x27; t[0x34] = 0x28; t[0x35] = 0x29; t[0x36] = 0x33; t[0x37] = 0x34; t[0x38] = 0x35; t[0x64] = 0x56;
        t
    };
    // (One key more, left of the right Shift: Brazil has / there.)
    if u == 0x87 { return 0x73; }
    T.get(u as usize).copied().unwrap_or(0)
}
