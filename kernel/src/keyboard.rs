//! PS/2 keyboard: the ring-3 `ps2` driver passes raw scancodes on (`ups2`); the main loop decodes set 1.
use aurora_gfx::Key;
use crate::klock::Mutex;

const CAP: usize = 1024;
struct Ring { buf: [u8; CAP], head: usize, tail: usize }
static RAW: Mutex<Ring> = Mutex::new(Ring { buf: [0; CAP], head: 0, tail: 0 });
// Keep each modifier side independent so releasing one does not clear both.
struct Modifiers { e0: bool, bits: u8 }
static STATE: Mutex<Modifiers> = Mutex::new(Modifiers { e0: false, bits: 0 });

/// One byte from the ring-3 PS/2 driver (see `ups2`).
pub fn push(sc: u8) {
    let mut r = RAW.lock();
    let next = (r.head + 1) % CAP;
    if next != r.tail { let h = r.head; r.buf[h] = sc; r.head = next; }
}

fn pop_raw() -> Option<u8> {
    x86_64::instructions::interrupts::without_interrupts(|| {
        let mut r = RAW.lock();
        if r.head == r.tail { return None; }
        let v = r.buf[r.tail];
        r.tail = (r.tail + 1) % CAP;
        Some(v)
    })
}

/// Set-1 scancode -> (plain, shifted), US layout.
const KEYS: [(u8, char, char); 47] = [
    (0x10, 'q', 'Q'), (0x11, 'w', 'W'), (0x12, 'e', 'E'), (0x13, 'r', 'R'), (0x14, 't', 'T'), (0x15, 'y', 'Y'),
    (0x16, 'u', 'U'), (0x17, 'i', 'I'), (0x18, 'o', 'O'), (0x19, 'p', 'P'), (0x1E, 'a', 'A'), (0x1F, 's', 'S'),
    (0x20, 'd', 'D'), (0x21, 'f', 'F'), (0x22, 'g', 'G'), (0x23, 'h', 'H'), (0x24, 'j', 'J'), (0x25, 'k', 'K'),
    (0x26, 'l', 'L'), (0x2C, 'z', 'Z'), (0x2D, 'x', 'X'), (0x2E, 'c', 'C'), (0x2F, 'v', 'V'), (0x30, 'b', 'B'),
    (0x31, 'n', 'N'), (0x32, 'm', 'M'), (0x02, '1', '!'), (0x03, '2', '@'), (0x04, '3', '#'), (0x05, '4', '$'),
    (0x06, '5', '%'), (0x07, '6', '^'), (0x08, '7', '&'), (0x09, '8', '*'), (0x0A, '9', '('), (0x0B, '0', ')'),
    (0x0C, '-', '_'), (0x0D, '=', '+'), (0x1A, '[', '{'), (0x1B, ']', '}'), (0x27, ';', ':'), (0x28, '\'', '"'),
    (0x29, '`', '~'), (0x2B, '\\', '|'), (0x33, ',', '<'), (0x34, '.', '>'), (0x35, '/', '?'),
];

pub fn pop_key() -> Option<Key> {
    while let Some(sc) = pop_raw() {
        let mut s = STATE.lock();
        if sc == 0xE0 { s.e0 = true; continue; }
        let ext = core::mem::replace(&mut s.e0, false);
        let release = sc & 0x80 != 0;
        let code = sc & 0x7F;
        let bit = match (ext, code) {
            (false, 0x1D) => 0x01, (true, 0x1D) => 0x10,
            (false, 0x2A) => 0x02, (false, 0x36) => 0x20,
            (false, 0x38) => 0x04, (true, 0x38) => 0x40,
            (true, 0x5B) => 0x08, (true, 0x5C) => 0x80,
            _ => 0,
        };
        if bit != 0 {
            if release { s.bits &= !bit; } else { s.bits |= bit; }
            continue;
        }
        if release { continue; }
        let (super_key, ctrl, shift, alt) = (s.bits & 0x88 != 0, s.bits & 0x11 != 0, s.bits & 0x22 != 0, s.bits & 0x44 != 0);
        let key = match (ext, code) {
            (false, 0x39) if super_key || ctrl => Key::ToggleFind,
            (false, 0x26) if super_key => Key::Lock,
            (false, 0x40) if super_key => Key::FocusShelf,
            (false, 0x0F) if alt => Key::CycleWindow(shift),
            (false, 0x3E) if alt => Key::CloseWindow,
            (true, 0x48) if super_key => Key::MaximizeWindow,
            (false, 0x0D) if super_key => Key::Zoom(1),
            (false, 0x0C) if super_key => Key::Zoom(-1),
            (false, 0x0B) if super_key => Key::Zoom(0),
            (false, 0x39) => Key::Char(' '),
            (false, 0x01) if ctrl && shift => Key::TaskManager,
            (false, 0x01) => Key::Escape,
            (false, 0x0E) => Key::Backspace,
            (_, 0x1C) => Key::Enter,
            (true, 0x48) => Key::Up,
            (true, 0x50) => Key::Down,
            (true, 0x4B) => Key::Left,
            (true, 0x4D) => Key::Right,
            (true, 0x47) => Key::Home,
            (true, 0x4F) => Key::End,
            (true, 0x49) => Key::PageUp,
            (true, 0x51) => Key::PageDown,
            (true, 0x35) => Key::Char('/'),
            (true, 0x53) => Key::Delete,
            (false, 0x0F) => if shift { Key::BackTab } else { Key::Tab },
            (false, c) => match KEYS.iter().find(|(k, _, _)| *k == c) {
                Some((_, lo, _)) if ctrl && lo.is_ascii_lowercase() => Key::Ctrl(*lo),
                Some((_, lo, hi)) => Key::Char(if shift { *hi } else { *lo }),
                None => continue,
            },
            _ => continue,
        };
        return Some(key);
    }
    None
}
