//! Keyboard layouts: a key's position (its PC set-1 scancode) to the character it types, with Shift and
//! AltGr, and dead keys that compose with the next letter (´ then e gives é).
//!
//! USB keyboards report HID usages; [`usage_to_set1`] maps them to the same positions, so one table serves
//! both PS/2 and USB.

/// A dead key: types nothing by itself, then changes the next character.
pub const DEAD_ACUTE: char = '\u{B4}';
pub const DEAD_GRAVE: char = '`';
pub const DEAD_CIRCUMFLEX: char = '^';
pub const DEAD_DIAERESIS: char = '\u{A8}';
pub const DEAD_TILDE: char = '~';

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout { Us, Gb, De, Fr, Dvorak }

pub const LAYOUTS: [(Layout, &str, &str); 5] = [
    (Layout::Us, "us", "English (US)"),
    (Layout::Gb, "gb", "English (UK)"),
    (Layout::De, "de", "German (QWERTZ, dead keys)"),
    (Layout::Fr, "fr", "French (AZERTY, dead keys)"),
    (Layout::Dvorak, "dvorak", "English (Dvorak)"),
];

impl Layout {
    pub fn name(self) -> &'static str { LAYOUTS.iter().find(|l| l.0 == self).map(|l| l.1).unwrap_or("us") }
    pub fn from_name(s: &str) -> Option<Layout> { LAYOUTS.iter().find(|l| l.1.eq_ignore_ascii_case(s)).map(|l| l.0) }
    pub fn id(self) -> u8 { self as u8 }
    pub fn from_id(i: u8) -> Layout { LAYOUTS.get(i as usize).map(|l| l.0).unwrap_or(Layout::Us) }
}

/// (scancode, plain, shifted). '\0' means nothing.
const US: [(u8, char, char); 47] = [
    (0x10, 'q', 'Q'), (0x11, 'w', 'W'), (0x12, 'e', 'E'), (0x13, 'r', 'R'), (0x14, 't', 'T'), (0x15, 'y', 'Y'),
    (0x16, 'u', 'U'), (0x17, 'i', 'I'), (0x18, 'o', 'O'), (0x19, 'p', 'P'), (0x1E, 'a', 'A'), (0x1F, 's', 'S'),
    (0x20, 'd', 'D'), (0x21, 'f', 'F'), (0x22, 'g', 'G'), (0x23, 'h', 'H'), (0x24, 'j', 'J'), (0x25, 'k', 'K'),
    (0x26, 'l', 'L'), (0x2C, 'z', 'Z'), (0x2D, 'x', 'X'), (0x2E, 'c', 'C'), (0x2F, 'v', 'V'), (0x30, 'b', 'B'),
    (0x31, 'n', 'N'), (0x32, 'm', 'M'), (0x02, '1', '!'), (0x03, '2', '@'), (0x04, '3', '#'), (0x05, '4', '$'),
    (0x06, '5', '%'), (0x07, '6', '^'), (0x08, '7', '&'), (0x09, '8', '*'), (0x0A, '9', '('), (0x0B, '0', ')'),
    (0x0C, '-', '_'), (0x0D, '=', '+'), (0x1A, '[', '{'), (0x1B, ']', '}'), (0x27, ';', ':'), (0x28, '\'', '"'),
    (0x29, '`', '~'), (0x2B, '\\', '|'), (0x33, ',', '<'), (0x34, '.', '>'), (0x35, '/', '?'),
];

/// Differences from US: (scancode, plain, shifted, AltGr).
const GB: &[(u8, char, char, char)] = &[
    (0x03, '2', '"', '\0'), (0x04, '3', '£', '\0'), (0x28, '\'', '@', '\0'), (0x2B, '#', '~', '\0'),
    (0x29, '`', '¬', '\0'), (0x56, '\\', '|', '\0'), (0x05, '4', '$', '€'),
];
const DE: &[(u8, char, char, char)] = &[
    (0x15, 'z', 'Z', '\0'), (0x2C, 'y', 'Y', '\0'), (0x10, 'q', 'Q', '@'), (0x12, 'e', 'E', '€'),
    (0x02, '1', '!', '\0'), (0x03, '2', '"', '²'), (0x04, '3', '§', '³'), (0x05, '4', '$', '\0'), (0x06, '5', '%', '\0'),
    (0x07, '6', '&', '\0'), (0x08, '7', '/', '{'), (0x09, '8', '(', '['), (0x0A, '9', ')', ']'), (0x0B, '0', '=', '}'),
    (0x0C, 'ß', '?', '\\'), (0x0D, DEAD_ACUTE, DEAD_GRAVE, '\0'), (0x1A, 'ü', 'Ü', '\0'), (0x1B, '+', '*', '~'),
    (0x27, 'ö', 'Ö', '\0'), (0x28, 'ä', 'Ä', '\0'), (0x29, DEAD_CIRCUMFLEX, '°', '\0'), (0x2B, '#', '\'', '\0'),
    (0x33, ',', ';', '\0'), (0x34, '.', ':', '\0'), (0x35, '-', '_', '\0'), (0x56, '<', '>', '|'), (0x32, 'm', 'M', 'µ'),
];
const FR: &[(u8, char, char, char)] = &[
    (0x10, 'a', 'A', '\0'), (0x11, 'z', 'Z', '\0'), (0x1E, 'q', 'Q', '\0'), (0x2C, 'w', 'W', '\0'), (0x12, 'e', 'E', '€'),
    (0x27, 'm', 'M', '\0'), (0x32, ',', '?', '\0'), (0x33, ';', '.', '\0'), (0x34, ':', '/', '\0'), (0x35, '!', '§', '\0'),
    (0x02, '&', '1', '\0'), (0x03, 'é', '2', '~'), (0x04, '"', '3', '#'), (0x05, '\'', '4', '{'), (0x06, '(', '5', '['),
    (0x07, '-', '6', '|'), (0x08, 'è', '7', '`'), (0x09, '_', '8', '\\'), (0x0A, 'ç', '9', '^'), (0x0B, 'à', '0', '@'),
    (0x0C, ')', '°', ']'), (0x0D, '=', '+', '}'), (0x1A, DEAD_CIRCUMFLEX, DEAD_DIAERESIS, '\0'), (0x1B, '$', '£', '¤'),
    (0x28, 'ù', '%', '\0'), (0x2B, '*', 'µ', '\0'), (0x29, '²', '\0', '\0'), (0x56, '<', '>', '\0'),
];
const DVORAK: &[(u8, char, char, char)] = &[
    (0x10, '\'', '"', '\0'), (0x11, ',', '<', '\0'), (0x12, '.', '>', '\0'), (0x13, 'p', 'P', '\0'), (0x14, 'y', 'Y', '\0'),
    (0x15, 'f', 'F', '\0'), (0x16, 'g', 'G', '\0'), (0x17, 'c', 'C', '\0'), (0x18, 'r', 'R', '\0'), (0x19, 'l', 'L', '\0'),
    (0x1A, '/', '?', '\0'), (0x1B, '=', '+', '\0'), (0x0C, '[', '{', '\0'), (0x0D, ']', '}', '\0'),
    (0x1E, 'a', 'A', '\0'), (0x1F, 'o', 'O', '\0'), (0x20, 'e', 'E', '\0'), (0x21, 'u', 'U', '\0'), (0x22, 'i', 'I', '\0'),
    (0x23, 'd', 'D', '\0'), (0x24, 'h', 'H', '\0'), (0x25, 't', 'T', '\0'), (0x26, 'n', 'N', '\0'), (0x27, 's', 'S', '\0'),
    (0x28, '-', '_', '\0'), (0x2C, ';', ':', '\0'), (0x2D, 'q', 'Q', '\0'), (0x2E, 'j', 'J', '\0'), (0x2F, 'k', 'K', '\0'),
    (0x30, 'x', 'X', '\0'), (0x31, 'b', 'B', '\0'), (0x32, 'm', 'M', '\0'), (0x33, 'w', 'W', '\0'), (0x34, 'v', 'V', '\0'),
    (0x35, 'z', 'Z', '\0'),
];

/// The character a key types (dead keys come back as their `DEAD_*` character; see [`Composer`]).
pub fn lookup(layout: Layout, code: u8, shift: bool, altgr: bool) -> Option<char> {
    let over: &[(u8, char, char, char)] = match layout { Layout::Us => &[], Layout::Gb => GB, Layout::De => DE, Layout::Fr => FR, Layout::Dvorak => DVORAK };
    let pick = |c: char| if c == '\0' { None } else { Some(c) };
    if let Some(&(_, p, s, a)) = over.iter().find(|e| e.0 == code) {
        return if altgr { pick(a) } else if shift { pick(s) } else { pick(p) };
    }
    if altgr { return None; }
    US.iter().find(|e| e.0 == code).map(|e| if shift { e.2 } else { e.1 })
}

/// True for the characters dead keys produce.
pub fn is_dead(layout: Layout, c: char) -> bool {
    match layout {
        Layout::De => matches!(c, DEAD_ACUTE | DEAD_GRAVE | DEAD_CIRCUMFLEX),
        Layout::Fr => matches!(c, DEAD_CIRCUMFLEX | DEAD_DIAERESIS),
        _ => false,
    }
}

const COMPOSE: &[(char, &str, &str)] = &[
    (DEAD_ACUTE, "aeiouyAEIOUY", "áéíóúýÁÉÍÓÚÝ"),
    (DEAD_GRAVE, "aeiouAEIOU", "àèìòùÀÈÌÒÙ"),
    (DEAD_CIRCUMFLEX, "aeiouAEIOU", "âêîôûÂÊÎÔÛ"),
    (DEAD_DIAERESIS, "aeiouyAEIOUY", "äëïöüÿÄËÏÖÜŸ"),
    (DEAD_TILDE, "anoANO", "ãñõÃÑÕ"),
];

/// The composed character for a dead key and a base letter.
pub fn compose(dead: char, base: char) -> Option<char> {
    let (_, from, to) = COMPOSE.iter().find(|e| e.0 == dead)?;
    let i = from.chars().position(|c| c == base)?;
    to.chars().nth(i)
}

/// The input method's state: a dead key waiting for the next character.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Composer { pending: Option<char> }

/// What a key gives after composition: nothing yet, one character, or two (a dead key that did not
/// compose is typed as itself, then the character).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Out { None, One(char), Two(char, char) }

impl Composer {
    pub const fn new_const() -> Self { Composer { pending: None } }
    pub fn pending(&self) -> Option<char> { self.pending }

    pub fn feed(&mut self, layout: Layout, c: char) -> Out {
        if let Some(d) = self.pending.take() {
            if c == ' ' { return Out::One(d); }
            if let Some(x) = compose(d, c) { return Out::One(x); }
            if is_dead(layout, c) && c == d { return Out::One(d); }
            if is_dead(layout, c) { self.pending = Some(c); return Out::One(d); }
            return Out::Two(d, c);
        }
        if is_dead(layout, c) { self.pending = Some(c); return Out::None; }
        Out::One(c)
    }

    /// A non-character key (Enter, an arrow) drops a waiting dead key.
    pub fn reset(&mut self) { self.pending = None; }
}

/// HID keyboard usage (0x04..0x64) to the set-1 scancode of the same position; 0 for none.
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
    T.get(u as usize).copied().unwrap_or(0)
}
