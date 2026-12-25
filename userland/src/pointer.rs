//! Mice and tablets: what a USB device's HID report descriptor says about its pointer, its reports, and the packets
//! of a PS/2 mouse. Everything becomes [`Motion`], the only thing about pointers the kernel reads. Plain `core`, so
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

impl Layout {
    /// The first mouse or pointer in a report descriptor that has an X and a Y in one report. `None` for anything
    /// else: a keyboard's volume keys, a joystick, or bytes that make no sense.
    pub fn parse(d: &[u8]) -> Option<Layout> {
        let mut g = Globals::default();
        let mut saved = [Globals::default(); 4];
        let mut depth = 0;
        // Local items: the usages of the next field, listed or as a range.
        let (mut usages, mut listed) = ([0u32; 16], 0usize);
        let mut range = (0u32, 0u32);
        // How many bits each report has so far, by its number.
        let mut bits = [0u32; 256];
        // Collections: how deep, and at what depth the pointer's began.
        let (mut inside, mut pointer) = (0u32, None);
        let (mut id, mut x, mut y, mut wheel, mut pan) = (None, None::<(Field, bool)>, None::<Field>, None, None);
        let mut buttons = [None; 8];
        let mut at = 0;
        while let Some(&head) = d.get(at) {
            // A long item: nothing defined uses one.
            if head == 0xFE { at += 3 + *d.get(at + 1)? as usize; continue; }
            let n = [0, 1, 2, 4][head as usize & 3];
            let Some(b) = d.get(at + 1..at + 1 + n) else { break };
            at += 1 + n;
            let v = b.iter().rev().fold(0u32, |v, &b| v << 8 | b as u32);
            let signed = match n { 1 => v as u8 as i8 as i64, 2 => v as u16 as i16 as i64, _ => v as i32 as i64 };
            // A usage without a page of its own is of the one in force at the main item.
            let page = g.page;
            let full = |u: u32| if u >> 16 == 0 { page | u } else { u };
            match head & 0xFC {
                0x04 => g.page = v << 16,
                0x14 => g.min = signed,
                0x24 => (g.max, g.max_unsigned) = (signed, v as i64),
                0x74 => g.size = v,
                0x84 => g.id = Some(v as u8),
                0x94 => g.count = v,
                0xA4 => { *saved.get_mut(depth)? = g; depth += 1; }
                0xB4 => { depth = depth.checked_sub(1)?; g = saved[depth]; }
                0x08 => { if let Some(u) = usages.get_mut(listed) { *u = v; listed += 1; } }
                0x18 => range.0 = v,
                0x28 => range.1 = v,
                0xA0 => {
                    inside += 1;
                    if v == 1 && pointer.is_none() && listed > 0 && MOUSE.contains(&full(usages[0])) { pointer = Some(inside); }
                }
                0xC0 => {
                    if pointer == Some(inside) {
                        if x.is_some() && y.is_some() { break; }
                        (pointer, id, x, y, wheel, pan, buttons) = (None, None, None, None, None, None, [None; 8]);
                    }
                    inside = inside.checked_sub(1)?;
                }
                0x80 => {
                    let start = &mut bits[g.id.unwrap_or(0) as usize];
                    let first = *start;
                    *start = first.saturating_add(g.size.saturating_mul(g.count)).min(REPORT_BITS + 1);
                    // Of the pointer's fields only variables in reports that can be read, and all in one report.
                    let good = pointer.is_some() && v & 3 == 2 && (1..=32).contains(&g.size) && (x.is_none() && y.is_none() || id == g.id);
                    for k in 0..if good { g.count.min(REPORT_BITS) } else { 0 } {
                        let bit = first + k * g.size;
                        if bit + g.size > REPORT_BITS { break; }
                        let u = full(if listed > 0 { usages[(k as usize).min(listed - 1)] } else { range.0.saturating_add(k).min(range.1) });
                        // A largest value below the smallest was meant without its sign.
                        let f = Field { bit, size: g.size, min: g.min, max: if g.max < g.min { g.max_unsigned } else { g.max } };
                        match u {
                            X if x.is_none() && f.min < f.max => { x = Some((f, v & 4 == 0)); id = g.id; }
                            Y if y.is_none() && f.min < f.max => { y = Some(f); id = g.id; }
                            WHEEL => wheel = Some((g.id, f)),
                            PAN => pan = Some((g.id, f)),
                            _ => if let Some(b) = u.checked_sub(BUTTONS + 1).and_then(|b| buttons.get_mut(b as usize)) { *b = Some((g.id, f)); },
                        }
                    }
                }
                _ => {}
            }
            // A main item ends what the local ones said.
            if head & 0x0C == 0 { listed = 0; range = (0, 0); }
        }
        let ((x, absolute), y) = (x?, y?);
        let mine = |f: Option<(Option<u8>, Field)>| f.filter(|f| f.0 == id).map(|f| f.1);
        let bytes = bits[id.unwrap_or(0) as usize].div_ceil(8) as usize + id.is_some() as usize;
        Some(Layout { id, x, y, absolute, buttons: buttons.map(mine), wheel: mine(wheel), pan: mine(pan), bytes })
    }

    pub fn absolute(&self) -> bool { self.absolute }
    pub fn wheel(&self) -> bool { self.wheel.is_some() }
    pub fn bytes(&self) -> usize { self.bytes }

    /// A report as movement. `None` if it is another of the device's reports, or too short to have a place in it.
    pub fn read(&self, r: &[u8]) -> Option<Motion> {
        let r = match self.id { Some(id) => { let (n, r) = r.split_first()?; if *n != id { return None; } r } None => r };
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
