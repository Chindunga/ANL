//! PS/2 keyboard: the ring-3 `ps2` driver passes raw scancodes on (`ups2`); the main loop decodes set 1.
//!
//! What a key means is the desktop crate's to say, for these and USB keyboards alike (`aurora_gfx::keys`). Characters come
//! from the keyboard layout (`keyboard <layout>…` in the shell; `intl::layout`): a person has up to four, and the desktop's key goes
//! to the next. With a layout other than US the right Alt key is AltGr, and dead keys compose with the next letter (one composer
//! for every keyboard). Caps Lock is one for every keyboard too; the bar shows it.
use aurora_gfx::{keys::{self, Press}, Key};
use aurora_gfx::intl::layout::{self, Chosen, Composer, Layout, Out};
use core::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use crate::keyrepeat::{pace, Held, Pace};
use crate::klock::Mutex;
use crate::together::Boards;

const SPACE: u8 = 0x2C;
static CHOSEN: Mutex<Chosen> = Mutex::new(Chosen::new());
static CAPS: AtomicBool = AtomicBool::new(false);
/// The desktop does not know yet what is chosen, or that Caps Lock went on or off.
static UNTOLD: AtomicBool = AtomicBool::new(false);
static COMPOSER: Mutex<Composer> = Mutex::new(Composer::new_const());
/// A second key from one keystroke (a dead key that did not compose), handed out next.
static PENDING: Mutex<Option<Key>> = Mutex::new(None);

/// The person's layouts, the one in use first.
pub fn chosen_layouts() -> Chosen { *CHOSEN.lock() }
fn layout() -> Layout { chosen_layouts().now() }
pub fn choose_layouts(c: Chosen) { *CHOSEN.lock() = c; COMPOSER.lock().reset(); UNTOLD.store(true, Ordering::Relaxed); }
/// The next of them is in use.
pub fn next_layout() { let mut c = chosen_layouts(); c.turn(); choose_layouts(c); }
pub fn caps_lock() -> bool { CAPS.load(Ordering::Relaxed) }
/// The lights that keyboards are to show: their drivers find them in the mailbox and tell every keyboard.
pub fn light(mailbox: u64, driver: u32) {
    use crate::{drivers::mmio::{rd32, wr32}, proc::sysabi::usb::{LIGHT_CAPS, O_LIGHTS}};
    let on = if caps_lock() { LIGHT_CAPS } else { 0 };
    if rd32(mailbox, O_LIGHTS) != on { wr32(mailbox, O_LIGHTS, on); crate::proc::nudge(driver); }
}
/// Whether the desktop is to be told of the layouts or of Caps Lock.
pub fn take_untold() -> bool { UNTOLD.swap(false, Ordering::Relaxed) }

/// What a key means as it goes down: Caps Lock is turned over, and types nothing.
fn pressed(usage: u8, held: u8) -> Option<Key> {
    if usage != keys::CAPS { return meaning(usage, held); }
    CAPS.fetch_xor(true, Ordering::Relaxed);
    UNTOLD.store(true, Ordering::Relaxed);
    None
}

/// The key a character position types, through the layout and the dead-key composer. None: nothing yet (a dead key) or no
/// character there.
fn typed(usage: u8, shift: bool, altgr: bool, ctrl: bool) -> Option<Key> {
    let (lay, code) = (layout(), layout::usage_to_set1(usage));
    if ctrl && !altgr {
        COMPOSER.lock().reset();
        return keys::with_ctrl(lay, usage).map(|c| Key::Ctrl(c).with_shift(shift));
    }
    let c = if usage == SPACE { ' ' } else { layout::lookup(lay, code, shift, altgr, caps_lock())? };
    let got = COMPOSER.lock().feed(c);
    match got {
        Out::None => None,
        Out::One(x) => Some(Key::Char(x)),
        Out::Two(a, b) => { *PENDING.lock() = Some(Key::Char(b)); Some(Key::Char(a)) }
    }
}

/// The number the repeater knows a key by: the set-1 code of a PS/2 keyboard (bit 7: an extended one), or a usage.
const USB_KEY: u16 = 0x100;
/// A key for the sound on a USB device that need not be a keyboard: what one reports says nothing of the other.
const MEDIA_KEY: u16 = 0x200;
static HELD: Mutex<Held> = Mutex::new(Held::new());
/// What is held on each USB keyboard. The modifiers among it are also in `USB_MODIFIERS`.
static BOARDS: Mutex<Boards> = Mutex::new(Boards::new());
/// The pace keys repeat at (`keyrepeat::pace`), and the modifiers held on the USB keyboards.
static PACE: AtomicU8 = AtomicU8::new(2);
static USB_MODIFIERS: AtomicU8 = AtomicU8::new(0);
fn now_ms() -> u64 { crate::arch::idt::TICKS.load(Ordering::Relaxed) * 10 }
fn chosen() -> Option<Pace> { pace(PACE.load(Ordering::Relaxed)) }

pub fn set_repeat(n: u8) { PACE.store(n, Ordering::Relaxed); }

/// The modifiers held on any keyboard.
fn modifiers() -> u8 { STATE.lock().bits | USB_MODIFIERS.load(Ordering::Relaxed) }

/// A report of the USB keyboard `board`: what went down (in order) becomes keys, and what is no longer down stops repeating.
pub fn usb_report(board: u32, report: &[u8; 8], out: &mut alloc::vec::Vec<Key>) {
    let (change, usb) = { let mut b = BOARDS.lock(); (b.report(board, report), b.modifiers()) };
    USB_MODIFIERS.store(usb, Ordering::Relaxed);
    let mods = modifiers();
    let mut held = HELD.lock();
    for k in change.up { held.up(USB_KEY | k as u16); }
    for usage in change.down {
        // A dead key types nothing yet, so it does not repeat; neither does the key before it any more.
        let key = pressed(usage, mods);
        held.down(USB_KEY | usage as u16, now_ms(), if key.is_some() { chosen() } else { None });
        out.extend(key);
        out.extend(take_pending());
    }
}

/// The USB keyboards of the controller `host` are gone, or found anew: nothing is held on them.
pub fn gone(host: u32) {
    let usb = { let mut b = BOARDS.lock(); b.gone(|b| b >> 16 == host >> 16); b.modifiers() };
    USB_MODIFIERS.store(usb, Ordering::Relaxed);
    let_go();
}

/// Keys for the sound (`sysabi::usb::MEDIA_*`) of a USB keyboard, headset or remote control: those that went down, and those that
/// were let go. They mean what a keyboard's own with the same names do.
pub fn media_report(down: u8, up: u8, out: &mut alloc::vec::Vec<Key>) {
    use crate::proc::sysabi::usb::*;
    let mods = modifiers();
    let mut held = HELD.lock();
    for (bit, usage) in [(MEDIA_LOUDER, 0x80), (MEDIA_QUIETER, 0x81), (MEDIA_MUTE, 0x7F), (MEDIA_PLAY, keys::PLAY)] {
        if up & bit != 0 { held.up(MEDIA_KEY | usage as u16); }
        if down & bit != 0 { held.down(MEDIA_KEY | usage as u16, now_ms(), chosen()); out.extend(meaning(usage, mods)); }
    }
}

/// Whether Ctrl and Shift are held, on either kind of keyboard (for a press of the pointer's button).
pub fn ctrl_shift() -> (bool, bool) {
    let bits = modifiers();
    (bits & 0x11 != 0, bits & 0x22 != 0)
}

/// The key that is still held and types again now.
pub fn repeated() -> Option<Key> {
    let k = HELD.lock().due(now_ms(), chosen())?;
    meaning(if k >= USB_KEY { k as u8 } else { keys::from_set1(k & 0x80 != 0, k as u8 & 0x7F) }, modifiers())
}

/// Forgets which key repeats: the machine may not hear of the release.
pub fn let_go() { HELD.lock().clear(); }
/// The machine slept: nothing is held on a PS/2 keyboard either (the USB drivers find theirs anew: `gone`).
pub fn slept() { *STATE.lock() = Modifiers { e0: false, bits: 0 }; let_go(); }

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
        drop(s);
        // The keyboard repeats a held key by itself; ours do that here (`repeated`).
        if release { HELD.lock().up(id); continue; }
        if HELD.lock().key() == Some(id) { continue; }
        let key = pressed(keys::from_set1(ext, code), modifiers());
        HELD.lock().down(id, now_ms(), if key.is_some() { chosen() } else { None });
        if key.is_some() { return key; }
    }
    None
}

/// What a key means with these modifiers held (their bits are the same on both kinds of keyboard): a press for the desktop, a key
/// that edits, or a character by the layout.
fn meaning(usage: u8, held: u8) -> Option<Key> {
    match keys::press(layout(), usage, held) {
        Press::Desk(s) => { COMPOSER.lock().reset(); Some(Key::Stroke(s)) }
        // (A dead key waits for the next character.)
        Press::Edit(k) => { COMPOSER.lock().reset(); Some(k) }
        Press::Types => typed(usage, held & 0x22 != 0, layout().altgr() && held & 0x40 != 0, held & 0x11 != 0),
        Press::Nothing => None,
    }
}
