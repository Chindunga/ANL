//! PS/2 keyboard: IRQ1 pushes raw scancodes; the main loop decodes set 1.
use aurora_gfx::Key;
use spin::Mutex;
use x86_64::instructions::port::Port;

const CAP: usize = 1024;
struct Ring { buf: [u8; CAP], head: usize, tail: usize }
static RAW: Mutex<Ring> = Mutex::new(Ring { buf: [0; CAP], head: 0, tail: 0 });
static STATE: Mutex<(bool, bool, bool, bool)> = Mutex::new((false, false, false, false)); // (e0, super, ctrl, shift)

fn wait_write() { let mut n = 0; while unsafe { Port::<u8>::new(0x64).read() } & 2 != 0 && n < 100_000 { n += 1; } }
fn wait_read() -> bool { let mut n = 0; while unsafe { Port::<u8>::new(0x64).read() } & 1 == 0 { n += 1; if n > 100_000 { return false; } } true }

/// Make sure the i8042 raises IRQ1 and translates to scancode set 1.
pub fn init() {
    unsafe {
        while Port::<u8>::new(0x64).read() & 1 != 0 { Port::<u8>::new(0x60).read(); }
        wait_write(); Port::<u8>::new(0x64).write(0x20);
        let cfg = if wait_read() { Port::<u8>::new(0x60).read() } else { 0x45 };
        wait_write(); Port::<u8>::new(0x64).write(0x60);
        wait_write(); Port::<u8>::new(0x60).write((cfg | 0x01 | 0x40) & !0x10);
        wait_write(); Port::<u8>::new(0x64).write(0xAE);
    }
}

/// Called from the IRQ1 handler.
pub fn irq() {
    // Aux (mouse) bytes can arrive here if the controller merges the streams.
    if unsafe { Port::<u8>::new(0x64).read() } & 0x20 != 0 { crate::mouse::irq(); return; }
    let sc = unsafe { Port::<u8>::new(0x60).read() };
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
        if sc == 0xE0 { s.0 = true; continue; }
        let ext = core::mem::replace(&mut s.0, false);
        let release = sc & 0x80 != 0;
        let code = sc & 0x7F;
        if ext && (code == 0x5B || code == 0x5C) { s.1 = !release; continue; }
        if code == 0x1D { s.2 = !release; continue; }
        if !ext && (code == 0x2A || code == 0x36) { s.3 = !release; continue; }
        if release { continue; }
        let key = match (ext, code) {
            (false, 0x39) if s.1 || s.2 => Key::ToggleFind,
            (false, 0x26) if s.1 => Key::Lock, // Super+L
            (false, 0x39) => Key::Char(' '),
            (false, 0x01) if s.2 && s.3 => Key::TaskManager,
            (false, 0x01) => Key::Escape,
            (false, 0x0E) => Key::Backspace,
            (_, 0x1C) => Key::Enter,
            (true, 0x48) => Key::Up,
            (true, 0x50) => Key::Down,
            (true, 0x4B) => Key::Left,
            (true, 0x4D) => Key::Right,
            (true, 0x49) => Key::PageUp,
            (true, 0x51) => Key::PageDown,
            (true, 0x35) => Key::Char('/'),
            (false, 0x0F) => Key::Tab,
            (false, c) => match KEYS.iter().find(|(k, _, _)| *k == c) {
                Some((_, lo, hi)) => Key::Char(if s.3 { *hi } else { *lo }),
                None => continue,
            },
            _ => continue,
        };
        return Some(key);
    }
    None
}
