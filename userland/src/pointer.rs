//! Mice and tablets, and the keys for the sound: what a USB device's HID report descriptor says about its pointer and those
//! keys, its reports, and the packets of a PS/2 mouse. Everything becomes [`Motion`] or a few bits, all the kernel reads. Plain `core`, so
//! the fuzz crate includes it with `#[path]` (targets `usb` and `usbbus`): the bytes come from a device.
pub use crate::sysabi::usb::Motion;

/// Where a number is in a report: its first bit, how many, and the range the device says it has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Field { bit: u32, size: u32, min: i64, max: i64 }

impl Field {
    fn read(&self, r: &[u8]) -> Option<i64> {
        let mut v = 0u64;
        for i in 0..self.size {
            let at = self.bit + i;
            v |= ((*r.get(at as usize / 8)? >> (at % 8) & 1) as u64) << i;
        }
        Some(if self.min < 0 { ((v << (64 - self.size)) as i64) >> (64 - self.size) } else { v as i64 })
    }
}

/// The pointer a HID device describes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layout {
    /// The report it comes in, when the device has several: every report starts with its number then.
    id: Option<u8>,
    x: Field, y: Field, absolute: bool,
    buttons: [Option<Field>; 8], wheel: Option<Field>, pan: Option<Field>,
    /// How long the report is, its number included.
    bytes: usize,
}

/// Usages: the page in the high half.
const MOUSE: [u32; 2] = [0x0001_0001, 0x0001_0002];
const X: u32 = 0x0001_0030;
const Y: u32 = 0x0001_0031;
const WHEEL: u32 = 0x0001_0038;
const PAN: u32 = 0x000C_0238;
const BUTTONS: u32 = 0x0009_0000;
/// The longest report read (`usbbus::REPORT`), in bits.
const REPORT_BITS: u32 = 64 * 8;

#[derive(Clone, Copy, Default)]
struct Globals { page: u32, min: i64, max: i64, max_unsigned: i64, size: u32, count: u32, id: Option<u8> }

/// A main item of a report descriptor, for who looks at one.
enum Main<'a> {
    /// A collection begins, so many deep: its kind (1: an application), and its usage.
    Open(u32, u32, Option<u32>),
    /// The one so deep ends.
    Close(u32),
    Input(Input<'a>),
}

/// Fields of a report, one after the other from the bit `first`.
struct Input<'a> { flags: u32, first: u32, g: Globals, usages: &'a [u32], range: (u32, u32) }
impl Input<'_> {
    /// The fields that lie in a report that can be read, and are of a size that can: number, first bit.
    fn fields(&self) -> impl Iterator<Item = (u32, Field)> + '_ {
        let g = self.g;
        // A largest value below the smallest was meant without its sign.
        let max = if g.max < g.min { g.max_unsigned } else { g.max };
        (0..if (1..=32).contains(&g.size) { g.count.min(REPORT_BITS) } else { 0 })
            .map(move |k| (k, Field { bit: self.first + k * g.size, size: g.size, min: g.min, max })).take_while(|(_, f)| f.bit + f.size <= REPORT_BITS)
    }
    /// The usage of the field `k`. One without a page of its own is of the one in force.
    fn usage(&self, k: u32) -> u32 {
        let u = if self.usages.is_empty() { self.range.0.saturating_add(k).min(self.range.1) } else { self.usages[(k as usize).min(self.usages.len() - 1)] };
        self.g.full(u)
    }
}
impl Globals { fn full(&self, u: u32) -> u32 { if u >> 16 == 0 { self.page | u } else { u } } }

/// Goes through a report descriptor until `f` has seen enough, and says how many bits each report had by then, by its number.
/// `None`: it makes no sense.
fn walk(d: &[u8], mut f: impl FnMut(Main) -> bool) -> Option<[u32; 256]> {
    let mut g = Globals::default();
    let mut saved = [Globals::default(); 4];
    let mut depth = 0;
    // Local items: the usages of the next field, listed or as a range.
    let (mut usages, mut listed) = ([0u32; 16], 0usize);
    let mut range = (0u32, 0u32);
    let mut bits = [0u32; 256];
    let mut inside = 0u32;
    let mut at = 0;
    while let Some(&head) = d.get(at) {
        // A long item: nothing defined uses one.
        if head == 0xFE { at += 3 + *d.get(at + 1)? as usize; continue; }
        let n = [0, 1, 2, 4][head as usize & 3];
        let Some(b) = d.get(at + 1..at + 1 + n) else { break };
        at += 1 + n;
        let v = b.iter().rev().fold(0u32, |v, &b| v << 8 | b as u32);
        let signed = match n { 1 => v as u8 as i8 as i64, 2 => v as u16 as i16 as i64, _ => v as i32 as i64 };
        let enough = match head & 0xFC {
            0x04 => { g.page = v << 16; false }
            0x14 => { g.min = signed; false }
            0x24 => { (g.max, g.max_unsigned) = (signed, v as i64); false }
            0x74 => { g.size = v; false }
            0x84 => { g.id = Some(v as u8); false }
            0x94 => { g.count = v; false }
            0xA4 => { *saved.get_mut(depth)? = g; depth += 1; false }
            0xB4 => { depth = depth.checked_sub(1)?; g = saved[depth]; false }
            0x08 => { if let Some(u) = usages.get_mut(listed) { *u = v; listed += 1; } false }
            0x18 => { range.0 = v; false }
            0x28 => { range.1 = v; false }
            0xA0 => { inside += 1; f(Main::Open(inside, v, usages[..listed].first().map(|&u| g.full(u)))) }
            0xC0 => { let enough = f(Main::Close(inside)); if !enough { inside = inside.checked_sub(1)?; } enough }
            0x80 => {
                let start = &mut bits[g.id.unwrap_or(0) as usize];
                let first = *start;
                *start = first.saturating_add(g.size.saturating_mul(g.count)).min(REPORT_BITS + 1);
                f(Main::Input(Input { flags: v, first, g, usages: &usages[..listed], range }))
            }
            _ => false,
        };
        if enough { break; }
        // A main item ends what the local ones said.
        if head & 0x0C == 0 { listed = 0; range = (0, 0); }
    }
    Some(bits)
}

/// How long a report is, its number included.
fn length(bits: &[u32; 256], id: Option<u8>) -> usize { bits[id.unwrap_or(0) as usize].div_ceil(8) as usize + id.is_some() as usize }
/// What follows a report's number, if it is the one with that number (or the device has no numbers).
fn body(r: &[u8], id: Option<u8>) -> Option<&[u8]> { match id { Some(id) => r.split_first().filter(|(n, _)| **n == id).map(|(_, r)| r), None => Some(r) } }

impl Layout {
    /// The first mouse or pointer in a report descriptor that has an X and a Y in one report. `None` for anything
    /// else: a keyboard's volume keys, a joystick, or bytes that make no sense.
    pub fn parse(d: &[u8]) -> Option<Layout> {
        // At what depth the pointer's collection began.
        let mut pointer = None;
        let (mut id, mut x, mut y, mut wheel, mut pan) = (None, None::<(Field, bool)>, None::<Field>, None, None);
        let mut buttons = [None; 8];
        let bits = walk(d, |m| {
            match m {
                Main::Open(depth, 1, Some(u)) if pointer.is_none() && MOUSE.contains(&u) => pointer = Some(depth),
                Main::Close(depth) if pointer == Some(depth) => {
                    if x.is_some() && y.is_some() { return true; }
                    (pointer, id, x, y, wheel, pan, buttons) = (None, None, None, None, None, None, [None; 8]);
                }
                // Only variables, and all in one report.
                Main::Input(i) if pointer.is_some() && i.flags & 3 == 2 && (x.is_none() && y.is_none() || id == i.g.id) => for (k, f) in i.fields() {
                    match i.usage(k) {
                        X if x.is_none() && f.min < f.max => { x = Some((f, i.flags & 4 == 0)); id = i.g.id; }
                        Y if y.is_none() && f.min < f.max => { y = Some(f); id = i.g.id; }
                        WHEEL => wheel = Some((i.g.id, f)),
                        PAN => pan = Some((i.g.id, f)),
                        u => if let Some(b) = u.checked_sub(BUTTONS + 1).and_then(|b| buttons.get_mut(b as usize)) { *b = Some((i.g.id, f)); },
                    }
                },
                _ => {}
            }
            false
        })?;
        let ((x, absolute), y) = (x?, y?);
        let mine = |f: Option<(Option<u8>, Field)>| f.filter(|f| f.0 == id).map(|f| f.1);
        Some(Layout { id, x, y, absolute, buttons: buttons.map(mine), wheel: mine(wheel), pan: mine(pan), bytes: length(&bits, id) })
    }

    pub fn absolute(&self) -> bool { self.absolute }
    pub fn wheel(&self) -> bool { self.wheel.is_some() }
    pub fn bytes(&self) -> usize { self.bytes }

    /// A report as movement. `None` if it is another of the device's reports, or too short to have a place in it.
    pub fn read(&self, r: &[u8]) -> Option<Motion> {
        let r = body(r, self.id)?;
        let place = |f: &Field| -> Option<i16> {
            let v = f.read(r)?;
            Some(if self.absolute { ((v.clamp(f.min, f.max) - f.min) * i16::MAX as i64 / (f.max - f.min)) as i16 } else { v.clamp(i16::MIN as i64, i16::MAX as i64) as i16 })
        };
        let step = |f: &Option<Field>| f.and_then(|f| f.read(r)).unwrap_or(0).clamp(-127, 127) as i8;
        let mut m = Motion { absolute: self.absolute, x: place(&self.x)?, y: place(&self.y)?, wheel: -step(&self.wheel), pan: step(&self.pan), buttons: 0 };
        for (k, b) in self.buttons.iter().enumerate() { if b.and_then(|b| b.read(r)).unwrap_or(0) != 0 { m.buttons |= 1 << k; } }
        Some(m)
    }
}

/// The keys for the sound that a keyboard, a headset or a remote control has beside its others: the bits of what `Media::read`
/// gives, and the usages they have.
pub use crate::sysabi::usb::{MEDIA_LOUDER, MEDIA_MUTE, MEDIA_PLAY, MEDIA_QUIETER};
const MEDIA: [(u8, u32); 4] = [(MEDIA_LOUDER, 0x000C_00E9), (MEDIA_QUIETER, 0x000C_00EA), (MEDIA_MUTE, 0x000C_00E2), (MEDIA_PLAY, 0x000C_00CD)];
/// The collection they are in.
const CONSUMER: u32 = 0x000C_0001;

/// Where such keys are: in `count` numbers from `field` on, each the one of a key that is held. A key with a bit of its own is a
/// single number that is 1.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Keys { id: Option<u8>, field: Field, count: u32, values: [Option<i64>; 4] }

/// The keys for the sound a HID device describes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Media { keys: [Option<Keys>; 8] }

impl Media {
    /// Those in reports of at most `longest` bytes; `None` if there are none.
    pub fn parse(d: &[u8], longest: usize) -> Option<Media> {
        let (mut inside, mut keys, mut n) = (None, [None; 8], 0);
        let mut add = |k: Keys| if let Some(at) = keys.get_mut(n) { *at = Some(k); n += 1; };
        let bits = walk(d, |m| {
            match m {
                Main::Open(depth, 1, Some(CONSUMER)) if inside.is_none() => inside = Some(depth),
                Main::Close(depth) if inside == Some(depth) => inside = None,
                // An array: the numbers are those of the keys held, counted from the smallest one can have.
                Main::Input(i) if inside.is_some() && i.flags & 3 == 0 => {
                    let of = |u: u32| -> Option<i64> {
                        let k = if i.usages.is_empty() { (i.g.full(i.range.0)..=i.g.full(i.range.1)).contains(&u).then(|| u - i.g.full(i.range.0)) } else { i.usages.iter().position(|&l| i.g.full(l) == u).map(|k| k as u32) };
                        k.map(|k| i.g.min + k as i64)
                    };
                    let values = MEDIA.map(|(_, u)| of(u));
                    let count = i.fields().count() as u32;
                    if let Some((_, field)) = i.fields().next().filter(|_| values.iter().any(|v| v.is_some())) { add(Keys { id: i.g.id, field, count, values }); }
                }
                // Bits, one for each key.
                Main::Input(i) if inside.is_some() && i.flags & 3 == 2 && i.g.size == 1 => for (k, field) in i.fields() {
                    let u = i.usage(k);
                    let values = MEDIA.map(|(_, m)| (m == u).then_some(1));
                    if values.iter().any(|v| v.is_some()) { add(Keys { id: i.g.id, field: Field { min: 0, max: 1, ..field }, count: 1, values }); }
                },
                _ => {}
            }
            false
        })?;
        let keys = keys.map(|k| k.filter(|k| length(&bits, k.id) <= longest));
        keys.iter().any(|k| k.is_some()).then_some(Media { keys })
    }

    /// Which are held after a report, when `held` were before it.
    pub fn read(&self, r: &[u8], held: u8) -> u8 {
        let (mut seen, mut now) = (0, 0);
        for k in self.keys.iter().flatten() {
            let Some(r) = body(r, k.id) else { continue };
            for i in 0..k.count {
                let Some(v) = (Field { bit: k.field.bit + i * k.field.size, ..k.field }).read(r) else { break };
                for ((bit, _), at) in MEDIA.iter().zip(k.values).filter(|(_, at)| at.is_some()) {
                    seen |= bit;
                    if at == Some(v) { now |= bit; }
                }
            }
        }
        held & !seen | now
    }
}

/// A report of the boot protocol, which every mouse of that kind can be told to speak: buttons, X, Y.
pub fn boot(r: &[u8]) -> Option<Motion> {
    let &[b, x, y, ..] = r else { return None };
    Some(Motion { buttons: b & 7, x: x as i8 as i16, y: y as i8 as i16, ..Motion::default() })
}

/// The packets of a PS/2 mouse, from its bytes: three each, four with a wheel.
#[derive(Default)]
pub struct Packets { pub wheel: bool, b: [u8; 4], n: usize }

impl Packets {
    pub fn new(wheel: bool) -> Packets { Packets { wheel, ..Packets::default() } }
    /// Forgets a packet that was not finished.
    pub fn restart(&mut self) { self.n = 0; }
    pub fn push(&mut self, b: u8) -> Option<Motion> {
        // The first byte of a packet has bit 3 set: anything else is the rest of one whose start was lost.
        if self.n == 0 && b & 8 == 0 { return None; }
        self.b[self.n] = b;
        self.n += 1;
        if self.n < 3 + self.wheel as usize { return None; }
        self.n = 0;
        let [f, x, y, z] = self.b;
        if f & 0xC0 != 0 { return None; } // it moved further than the packet can say
        let nine = |v: u8, sign: u8| v as i16 - if f & sign != 0 { 256 } else { 0 };
        Some(Motion { buttons: f & 7, x: nine(x, 0x10), y: -nine(y, 0x20), wheel: if self.wheel { z as i8 } else { 0 }, ..Motion::default() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// QEMU's `usb-mouse`: five buttons, X, Y and a wheel.
    const QEMU_MOUSE: &[u8] = &[0x05, 0x01, 0x09, 0x02, 0xA1, 0x01, 0x09, 0x01, 0xA1, 0x00, 0x05, 0x09, 0x19, 0x01, 0x29, 0x05, 0x15, 0x00, 0x25, 0x01, 0x95, 0x05, 0x75, 0x01,
        0x81, 0x02, 0x95, 0x01, 0x75, 0x03, 0x81, 0x01, 0x05, 0x01, 0x09, 0x30, 0x09, 0x31, 0x09, 0x38, 0x15, 0x81, 0x25, 0x7F, 0x75, 0x08, 0x95, 0x03, 0x81, 0x06, 0xC0, 0xC0];
    /// A tablet: three buttons, X and Y from 0 to 32767, a wheel.
    const TABLET: &[u8] = &[0x05, 0x01, 0x09, 0x02, 0xA1, 0x01, 0x09, 0x01, 0xA1, 0x00, 0x05, 0x09, 0x19, 0x01, 0x29, 0x03, 0x15, 0x00, 0x25, 0x01, 0x95, 0x03, 0x75, 0x01,
        0x81, 0x02, 0x95, 0x01, 0x75, 0x05, 0x81, 0x01, 0x05, 0x01, 0x09, 0x30, 0x09, 0x31, 0x15, 0x00, 0x26, 0xFF, 0x7F, 0x35, 0x00, 0x46, 0xFF, 0x7F, 0x75, 0x10, 0x95, 0x02, 0x81, 0x02,
        0x05, 0x01, 0x09, 0x38, 0x15, 0x81, 0x25, 0x7F, 0x35, 0x00, 0x45, 0x00, 0x75, 0x08, 0x95, 0x01, 0x81, 0x06, 0xC0, 0xC0];
    /// The mouse of a wireless receiver: report 2 of several, 16 buttons, 12-bit X and Y, a wheel and a sideways one.
    const RECEIVER: &[u8] = &[0x05, 0x01, 0x09, 0x02, 0xA1, 0x01, 0x85, 0x02, 0x09, 0x01, 0xA1, 0x00, 0x05, 0x09, 0x19, 0x01, 0x29, 0x10, 0x15, 0x00, 0x25, 0x01, 0x95, 0x10, 0x75, 0x01, 0x81, 0x02,
        0x05, 0x01, 0x16, 0x01, 0xF8, 0x26, 0xFF, 0x07, 0x75, 0x0C, 0x95, 0x02, 0x09, 0x30, 0x09, 0x31, 0x81, 0x06, 0x15, 0x81, 0x25, 0x7F, 0x75, 0x08, 0x95, 0x01, 0x09, 0x38, 0x81, 0x06,
        0x05, 0x0C, 0x0A, 0x38, 0x02, 0x95, 0x01, 0x81, 0x06, 0xC0, 0xC0,
        0x05, 0x0C, 0x09, 0x01, 0xA1, 0x01, 0x85, 0x03, 0x75, 0x10, 0x95, 0x02, 0x15, 0x01, 0x26, 0xFF, 0x02, 0x19, 0x01, 0x2A, 0xFF, 0x02, 0x81, 0x00, 0xC0];

    fn motion(buttons: u8, x: i16, y: i16, wheel: i8) -> Motion { Motion { buttons, x, y, wheel, ..Motion::default() } }

    #[test]
    fn mice_as_they_describe_themselves() {
        let m = Layout::parse(QEMU_MOUSE).unwrap();
        assert!(m.wheel() && !m.absolute() && m.bytes() == 4);
        assert_eq!(m.read(&[1, 5, 0xFE, 0]), Some(motion(1, 5, -2, 0)));
        assert_eq!(m.read(&[0x1C, 0, 0, 1]), Some(motion(0x1C, 0, 0, -1)), "away from the person is up");
        assert_eq!(m.read(&[0xFF, 0x80, 0x7F]), Some(motion(0x1F, -128, 127, 0)), "without its wheel byte");
        assert_eq!(m.read(&[0, 1]), None);
        let t = Layout::parse(TABLET).unwrap();
        assert!(t.wheel() && t.absolute());
        assert_eq!(t.read(&[4, 0xFF, 0x7F, 0, 0x40, 0xFF]), Some(Motion { absolute: true, ..motion(4, 32767, 16384, 1) }));
        // Beyond what it says it can be.
        assert_eq!(t.read(&[0, 0xFF, 0xFF, 0, 0, 0]).unwrap().x, 32767);
        let r = Layout::parse(RECEIVER).unwrap();
        assert_eq!(r.read(&[2, 1, 0, 0xFF, 0x1F, 0x00, 0xFF, 0x02]), Some(Motion { pan: 2, ..motion(1, -1, 1, 1) }));
        assert_eq!(r.read(&[3, 1, 0, 0xFF, 0x1F, 0x00, 0xFF, 0x02]), None, "its volume keys");
        assert_eq!((r.read(&[]), r.bytes()), (None, 8));
    }

    /// The second interface of many keyboards: report 1 powers off, report 2 has one number for the key that is held.
    const KEYBOARD: &[u8] = &[0x05, 0x01, 0x09, 0x80, 0xA1, 0x01, 0x85, 0x01, 0x19, 0x81, 0x29, 0x83, 0x15, 0x00, 0x25, 0x01, 0x75, 0x01, 0x95, 0x03, 0x81, 0x02, 0x95, 0x05, 0x81, 0x01, 0xC0,
        0x05, 0x0C, 0x09, 0x01, 0xA1, 0x01, 0x85, 0x02, 0x19, 0x00, 0x2A, 0x3C, 0x02, 0x15, 0x00, 0x26, 0x3C, 0x02, 0x95, 0x01, 0x75, 0x10, 0x81, 0x00, 0xC0];
    /// A headset: a bit for each key, louder, quieter, mute, play, and four that are nothing.
    const HEADSET: &[u8] = &[0x05, 0x0C, 0x09, 0x01, 0xA1, 0x01, 0x15, 0x00, 0x25, 0x01, 0x09, 0xE9, 0x09, 0xEA, 0x09, 0xE2, 0x09, 0xCD, 0x75, 0x01, 0x95, 0x04, 0x81, 0x02, 0x95, 0x04, 0x81, 0x01, 0xC0];
    /// Keys as a list: number 1 is play, 2 is louder, 3 quieter; two at a time.
    const LISTED: &[u8] = &[0x05, 0x0C, 0x09, 0x01, 0xA1, 0x01, 0x15, 0x01, 0x25, 0x03, 0x09, 0xCD, 0x09, 0xE9, 0x09, 0xEA, 0x75, 0x04, 0x95, 0x02, 0x81, 0x00, 0xC0];

    #[test]
    fn keys_for_the_sound() {
        let k = Media::parse(KEYBOARD, 8).unwrap();
        assert_eq!([0xE9, 0xEA, 0xE2, 0xCD, 0xB5, 0].map(|b| k.read(&[2, b, 0], 0)), [MEDIA_LOUDER, MEDIA_QUIETER, MEDIA_MUTE, MEDIA_PLAY, 0, 0]);
        assert_eq!(k.read(&[2, 0, 0], MEDIA_LOUDER), 0, "let go of");
        // The device's other report, or one cut short, says nothing of them.
        for other in [&[1u8, 0xE9, 0][..], &[2, 0xE9], &[2], &[]] { assert_eq!(k.read(other, MEDIA_MUTE), MEDIA_MUTE); }
        let h = Media::parse(HEADSET, 8).unwrap();
        assert_eq!([1, 2, 4, 8, 0x13, 0xF0].map(|b| h.read(&[b], MEDIA_PLAY)), [MEDIA_LOUDER, MEDIA_QUIETER, MEDIA_MUTE, MEDIA_PLAY, MEDIA_LOUDER | MEDIA_QUIETER, 0]);
        let l = Media::parse(LISTED, 8).unwrap();
        assert_eq!([0x01, 0x23, 0x00, 0x44].map(|b| l.read(&[b], 0)), [MEDIA_PLAY, MEDIA_LOUDER | MEDIA_QUIETER, 0, 0]);
        // A receiver's are in the interface of its mouse, and each reads its own reports.
        let (m, k) = (Layout::parse(RECEIVER).unwrap(), Media::parse(RECEIVER, 8).unwrap());
        let louder = [3, 0xE9, 0, 0, 0];
        assert_eq!((m.read(&louder), k.read(&louder, 0)), (None, MEDIA_LOUDER));
        assert_eq!(k.read(&[2, 1, 0, 0xFF, 0x1F, 0x00, 0xFF, 0x02], MEDIA_LOUDER), MEDIA_LOUDER);
        // Reports that do not come whole are not read; mice have none.
        assert_eq!(Media::parse(KEYBOARD, 2), None);
        for none in [QEMU_MOUSE, TABLET, &[], &[0xC0]] { assert_eq!(Media::parse(none, 64), None); }
        for d in [KEYBOARD, HEADSET, LISTED, RECEIVER] {
            for n in 0..d.len() { let _ = Media::parse(&d[..n], 64); }
            for i in 0..d.len() { for b in 0..=255 {
                let mut e = d.to_vec(); e[i] = b;
                if let Some(m) = Media::parse(&e, 64) { for r in [&[0xFFu8; 64][..], &[0; 64], &[2; 3], &[0x80; 9]] { assert!(m.read(r, 0) < 16); } }
            } }
        }
    }

    #[test]
    fn what_is_no_mouse() {
        assert_eq!(Layout::parse(&[]), None);
        // A joystick has an X and a Y too.
        let mut j = QEMU_MOUSE.to_vec(); j[3] = 0x04;
        assert_eq!(Layout::parse(&j), None);
        // Cut short at any place, or with any byte another: no panic, and never a field outside the report.
        for d in [QEMU_MOUSE, TABLET, RECEIVER] {
            for n in 0..d.len() { let _ = Layout::parse(&d[..n]); }
            for i in 0..d.len() { for b in 0..=255 {
                let mut e = d.to_vec(); e[i] = b;
                if let Some(l) = Layout::parse(&e) { for r in [&[0xFFu8; 64][..], &[0; 64], &[2; 3], &[0x80; 9]] { let _ = l.read(r); } }
            } }
        }
        // Sizes and counts that would reach past every report, a stack without end, endings without a beginning.
        assert_eq!(Layout::parse(&[0x05, 1, 0x09, 2, 0xA1, 1, 0x77, 0xFF, 0xFF, 0xFF, 0xFF, 0x97, 0xFF, 0xFF, 0xFF, 0xFF, 0x81, 2, 0x81, 2, 0xC0]), None);
        assert_eq!(Layout::parse(&[0xA4; 100]), None);
        assert_eq!(Layout::parse(&[0xB4]), None);
        assert_eq!(Layout::parse(&[0xC0]), None);
        assert_eq!(Layout::parse(&[0xFE, 200, 0]), None);
    }

    #[test]
    fn ps2_packets() {
        let mut p = Packets::new(false);
        let all = |p: &mut Packets, b: &[u8]| b.iter().filter_map(|b| p.push(*b)).collect::<std::vec::Vec<_>>();
        assert_eq!(all(&mut p, &[0x09, 5, 3, 0x38, 0xFF, 0xFE]), [motion(1, 5, -3, 0), motion(0, -1, 2, 0)]);
        // A lost byte costs the packets up to the next one that can only be a start; too much motion is dropped.
        assert_eq!(all(&mut p, &[5, 3, 0x08, 1, 0]), [motion(0, 1, 0, 0)]);
        assert_eq!(all(&mut p, &[0x48, 5, 3, 0x08, 7]), []);
        p.restart();
        assert_eq!(all(&mut p, &[0x08, 2, 0]), [motion(0, 2, 0, 0)]);
        // With a wheel: towards the person is down.
        let mut p = Packets::new(true);
        assert_eq!(all(&mut p, &[0x08, 0, 0, 1, 0x0A, 0, 0, 0xFF]), [motion(0, 0, 0, 1), motion(2, 0, 0, -1)]);
        assert_eq!(boot(&[7, 0xFF, 1, 9]), Some(motion(7, -1, 1, 0)));
        assert_eq!(boot(&[7, 0xFF]), None);
    }

    #[test]
    fn the_kernel_reads_what_the_driver_wrote() {
        for m in [motion(0xFF, -32768, 32767, -127), Motion { absolute: true, pan: -3, ..motion(1, 32767, 0, 1) }, Motion::default()] { assert_eq!(Motion::parse(&m.record()), m); }
    }
}
