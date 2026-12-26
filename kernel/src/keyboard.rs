//! PS/2 keyboard: the ring-3 `ps2` driver passes raw scancodes on (`ups2`); the main loop decodes set 1.
//!
//! Characters come from the keyboard layout (`keyboard <layout>` in the shell; `intl::layout`), which USB
//! keyboards share through [`typed`]. With a layout other than US the right Alt key is AltGr, and dead keys
//! compose with the next letter (one composer for every keyboard).
use aurora_gfx::{desktop::{desks::To, Shot, Way}, Key};
use aurora_gfx::intl::layout::{self, Composer, Layout, Out};
use core::sync::atomic::{AtomicU8, Ordering};
use crate::keyrepeat::{pace, Held, Pace};
use crate::klock::Mutex;

static LAYOUT: AtomicU8 = AtomicU8::new(0);
static COMPOSER: Mutex<Composer> = Mutex::new(Composer::new_const());
/// A second key from one keystroke (a dead key that did not compose), handed out next.
static PENDING: Mutex<Option<Key>> = Mutex::new(None);

pub fn layout() -> Layout { Layout::from_id(LAYOUT.load(Ordering::Relaxed)) }
pub fn set_layout(l: Layout) { LAYOUT.store(l.id(), Ordering::Relaxed); COMPOSER.lock().reset(); }
/// True when the right Alt key is AltGr (every layout but US).
pub fn altgr_layout() -> bool { layout() != Layout::Us }

/// The key a character position types (`code` is the set-1 scancode of the position), through the layout
/// and the dead-key composer. None: nothing yet (a dead key) or no character there.
pub fn typed(code: u8, shift: bool, altgr: bool, ctrl: bool) -> Option<Key> {
    let lay = layout();
    let c = layout::lookup(lay, code, shift, altgr)?;
    if ctrl && !altgr {
        let lo = layout::lookup(lay, code, false, false)?;
        COMPOSER.lock().reset();
        return lo.is_ascii_lowercase().then_some(Key::Ctrl(lo).with_shift(shift));
    }
    match COMPOSER.lock().feed(lay, c) {
        Out::None => None,
        Out::One(x) => Some(Key::Char(x)),
        Out::Two(a, b) => { *PENDING.lock() = Some(Key::Char(b)); Some(Key::Char(a)) }
    }
}

/// The number the repeater knows a key by: the set-1 code of a PS/2 keyboard (bit 7: an extended one), or a usage.
const USB_KEY: u16 = 0x100;
static HELD: Mutex<Held> = Mutex::new(Held::new());
/// The pace keys repeat at (`keyrepeat::pace`), and the modifiers in the last report of a USB keyboard.
static PACE: AtomicU8 = AtomicU8::new(2);
static USB_MODIFIERS: AtomicU8 = AtomicU8::new(0);
fn now_ms() -> u64 { crate::arch::idt::TICKS.load(Ordering::Relaxed) * 10 }
fn chosen() -> Option<Pace> { pace(PACE.load(Ordering::Relaxed)) }

pub fn set_repeat(n: u8) { PACE.store(n, Ordering::Relaxed); }

/// A report of a USB keyboard: what went down (`new`, in order) becomes keys, and what is no longer down stops repeating.
pub fn usb_report(new: &[(u8, u8)], report: &[u8; 8], out: &mut alloc::vec::Vec<Key>) {
    USB_MODIFIERS.store(report[0], Ordering::Relaxed);
    let mut held = HELD.lock();
    if let Some(k) = held.key().filter(|k| *k >= USB_KEY && !report[2..8].contains(&(*k as u8))) { held.up(k); }
    for &(usage, mods) in new {
        // A dead key types nothing yet, so it does not repeat; neither does the key before it any more.
        let key = crate::hw::usb_key(usage, mods);
        held.down(USB_KEY | usage as u16, now_ms(), if key.is_some() { chosen() } else { None });
        out.extend(key);
        out.extend(take_pending());
    }
}

/// Whether Ctrl and Shift are held, on either kind of keyboard (for a press of the pointer's button).
pub fn ctrl_shift() -> (bool, bool) {
    let bits = STATE.lock().bits | USB_MODIFIERS.load(Ordering::Relaxed);
    (bits & 0x11 != 0, bits & 0x22 != 0)
}

/// The key that is still held and types again now.
pub fn repeated() -> Option<Key> {
    let k = HELD.lock().due(now_ms(), chosen())?;
    if k >= USB_KEY { crate::hw::usb_key(k as u8, USB_MODIFIERS.load(Ordering::Relaxed)) }
    else { let bits = STATE.lock().bits; decode(k & 0x80 != 0, k as u8 & 0x7F, bits) }
}

/// Forgets what is held: the machine slept, and may not hear of the release.
pub fn let_go() { HELD.lock().clear(); }

/// The second key of the last keystroke, if it gave two.
pub fn take_pending() -> Option<Key> { PENDING.lock().take() }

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



pub fn pop_key() -> Option<Key> {
    if let Some(k) = take_pending() { return Some(k); }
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
        let id = (ext as u16) << 7 | code as u16;
        let bits = s.bits;
        drop(s);
        // The keyboard repeats a held key by itself; ours do that here (`repeated`).
        if release { HELD.lock().up(id); continue; }
        if HELD.lock().key() == Some(id) { continue; }
        let key = decode(ext, code, bits);
        HELD.lock().down(id, now_ms(), if key.is_some() { chosen() } else { None });
        if key.is_some() { return key; }
    }
    None
}

/// What a set-1 code of a PS/2 keyboard means with these modifiers.
fn decode(ext: bool, code: u8, bits: u8) -> Option<Key> {
    let altgr = altgr_layout() && bits & 0x40 != 0;
    let (super_key, ctrl, shift, alt) = (bits & 0x88 != 0, bits & 0x11 != 0, bits & 0x22 != 0, if altgr_layout() { bits & 0x04 != 0 } else { bits & 0x44 != 0 });
    let key = match (ext, code) {
        (false, 0x39) if super_key || ctrl => Key::ToggleFind,
        (false, 0x26) if super_key => Key::Lock,
        (false, 0x31) if super_key => Key::Notifications,
        (false, 0x40) if super_key => Key::FocusShelf,
        (false, 0x44) if super_key => Key::FocusMenus,
        (false, 0x44) if shift => Key::ContextMenu,
        (true, 0x5D) => Key::ContextMenu,
        (false, 0x0F) if alt => Key::CycleWindow(shift),
        (false, 0x3E) if alt => Key::CloseWindow,
        (false, 0x41) if alt => Key::MoveWindow,
        (false, 0x42) if alt => Key::SizeWindow,
        (false, 0x3C) => Key::Rename,
        (true, 0x48) if super_key => Key::MaximizeWindow,
        (true, 0x50) if super_key => Key::Place(Way::Down),
        (true, 0x4B) if super_key && ctrl => Key::Desk(To::Before),
        (true, 0x4D) if super_key && ctrl => Key::Desk(To::Next),
        (true, 0x4B) if super_key => Key::Place(Way::Left),
        (true, 0x4D) if super_key => Key::Place(Way::Right),
        (false, 0x0D) if super_key => Key::Zoom(1),
        (false, 0x0C) if super_key => Key::Zoom(-1),
        (false, 0x0B) if super_key => Key::Zoom(0),
        // Print; with Alt it has a code of its own.
        (false, 0x54) => Key::Shot(Shot::Window),
        (true, 0x37) => Key::Shot(if bits & 0x44 != 0 { Shot::Window } else if shift { Shot::Area } else { Shot::Screen }),
        (false, 0x04) if super_key && shift => Key::Shot(Shot::Screen),
        (false, 0x05) if super_key && shift => Key::Shot(Shot::Area),
        (false, 0x06) if super_key && shift => Key::Shot(Shot::Window),
        (false, 0x02..=0x05) if super_key && !shift => Key::Desk(To::Nr(code - 0x02)),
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
        (false, 0x0F) if ctrl => Key::SwitchTab(shift),
        (false, 0x0F) => if shift { Key::BackTab } else { Key::Tab },
        (false, c) => match typed(c, shift, altgr, ctrl) { Some(k) => k, None => return None },
        _ => return None,
    };
    Some(key.with_shift(shift))
}
