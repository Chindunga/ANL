//! What a screen says about itself: the first block of its EDID (VESA E-EDID, versions 1.0 to 1.4), 128 bytes that a graphics card
//! reads from the cable and firmware or a driver passes on. They come from outside, so nothing in them is believed that can't be:
//! [`Monitor::read`] takes any bytes, needs no memory of its own, and never reads past what it was given.

/// The block's length. What may follow (`b[126]` more blocks) is not looked at.
pub const BLOCK: usize = 128;

/// A screen, as far as it told. Its serial number is in the block too; it is of no use here and is left there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Monitor {
    /// Three letters that stand for who made it.
    maker: [u8; 3],
    name: [u8; 13],
    named: u8,
    /// The pixels it is made for (0: it does not say), and how often it shows them, in thousandths of a hertz (0: the same).
    pub px: (u16, u16),
    pub mhz: u32,
    /// Its picture in millimetres, as said: [`Monitor::size`] is what can be believed.
    mm: [(u16, u16); 2],
}

/// Makers of screens that are windows on another computer: how large those are nobody knows, and they say something all the same.
const WINDOWS: [&[u8; 3]; 6] = [b"RHT", b"VBX", b"VMW", b"PRL", b"MSH", b"XEN"];

impl Monitor {
    /// None: that is no EDID, or it was damaged on its way.
    pub fn read(b: &[u8]) -> Option<Monitor> {
        let b: &[u8; BLOCK] = b.get(..BLOCK)?.try_into().ok()?;
        if b[..8] != [0, 255, 255, 255, 255, 255, 255, 0] || b.iter().fold(0u8, |n, v| n.wrapping_add(*v)) != 0 { return None; }
        let id = u16::from_be_bytes([b[8], b[9]]);
        let letter = |by: u16| match (id >> by & 31) as u8 { n @ 1..=26 => b'@' + n, _ => b'?' };
        let mut m = Monitor { maker: [letter(10), letter(5), letter(0)], name: [0; 13], named: 0, px: (0, 0), mhz: 0, mm: [(0, 0), (b[21] as u16 * 10, b[22] as u16 * 10)] };
        for (i, d) in b[54..126].chunks_exact(18).enumerate() {
            if (d[0], d[1]) != (0, 0) {
                // The first timing is the one it is made for.
                if i == 0 { m.timing(d); }
            } else if d[3] == 0xFC && m.named == 0 {
                for &c in d[5..].iter().take_while(|c| **c != b'\n') {
                    if !(b' '..=b'~').contains(&c) { continue; }
                    m.name[m.named as usize] = c;
                    m.named += 1;
                }
            }
        }
        Some(m)
    }
    fn timing(&mut self, d: &[u8]) {
        let of = |low: u8, high: u8| low as u32 | (high as u32) << 8;
        let (w, blank_w) = (of(d[2], d[4] >> 4), of(d[3], d[4] & 15));
        let (h, blank_h) = (of(d[5], d[7] >> 4), of(d[6], d[7] & 15));
        if w == 0 || h == 0 { return; }
        // (Interlaced: that is one of two fields, which come one after the other.)
        let fields = if d[17] & 0x80 != 0 { 2 } else { 1 };
        self.px = (w as u16, (h * fields) as u16);
        let all = ((w + blank_w) * (h + blank_h)) as u64;
        self.mhz = (of(d[0], d[1]) as u64 * 10_000_000 / all).min(1_000_000) as u32;
        self.mm[0] = (of(d[12], d[14] >> 4) as u16, of(d[13], d[14] & 15) as u16);
    }

    pub fn maker(&self) -> &str { core::str::from_utf8(&self.maker).unwrap_or("???") }
    /// The name its maker gave it; empty if there is none.
    pub fn name(&self) -> &str { core::str::from_utf8(&self.name[..(self.named as usize).min(13)]).unwrap_or("").trim() }
    /// It is a window on another computer, or something else without a size.
    pub fn is_window(&self) -> bool { WINDOWS.contains(&&self.maker) }
    /// Its picture in millimetres, if that can be: many screens, projectors before all, give the shape (16 by 9) or nonsense instead.
    pub fn size(&self) -> Option<(u16, u16)> {
        if self.is_window() { return None; }
        self.mm.into_iter().find(|&(w, h)| {
            let (w, h, pw, ph) = (w as u32, h as u32, self.px.0 as u32, self.px.1 as u32);
            // From a telephone to a wall; and of the shape that its pixels have, or if it doesn't say those, any real one.
            let shape = if pw > 0 && ph > 0 { (w * ph).abs_diff(h * pw) * 8 <= w * ph } else { w <= h * 6 && h <= w * 6 };
            (60..=3500).contains(&w) && (40..=3500).contains(&h) && ![(160, 90), (160, 100), (1600, 900), (1600, 1000)].contains(&(w, h)) && shape
        })
    }
    /// From corner to corner, in tenths of an inch.
    pub fn inches(&self) -> Option<u32> {
        self.size().map(|(w, h)| { let (w, h) = (w as u32, h as u32); ((w * w + h * h).isqrt() * 100 + 127) / 254 })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;

    /// A block with a timing and a name; `mm` in the timing, `cm` in the head.
    pub fn block(maker: &[u8; 3], name: &str, (w, h): (u32, u32), clock: u32, blank: (u32, u32), mm: (u32, u32), cm: (u8, u8)) -> [u8; BLOCK] {
        let mut b = [0u8; BLOCK];
        b[1..7].fill(255);
        let id = maker.iter().fold(0u16, |n, c| n << 5 | (c - b'@') as u16);
        b[8..10].copy_from_slice(&id.to_be_bytes());
        (b[18], b[19], b[21], b[22]) = (1, 4, cm.0, cm.1);
        let d = &mut b[54..72];
        d[..2].copy_from_slice(&(clock as u16).to_le_bytes());
        (d[2], d[3], d[4]) = (w as u8, blank.0 as u8, (w >> 8 << 4 | blank.0 >> 8) as u8);
        (d[5], d[6], d[7]) = (h as u8, blank.1 as u8, (h >> 8 << 4 | blank.1 >> 8) as u8);
        (d[12], d[13], d[14]) = (mm.0 as u8, mm.1 as u8, (mm.0 >> 8 << 4 | mm.1 >> 8) as u8);
        b[75] = 0xFC;
        b[77..90].fill(b' ');
        b[77..77 + name.len()].copy_from_slice(name.as_bytes());
        if name.len() < 13 { b[77 + name.len()] = b'\n'; }
        sum(&mut b);
        b
    }
    fn sum(b: &mut [u8; BLOCK]) { b[127] = 0; b[127] = b.iter().fold(0u8, |n, v| n.wrapping_sub(*v)); }

    #[test]
    fn a_monitor_is_read() {
        // 3840 x 2160 at 60 Hz, 27 inches: 533.25 MHz with 160 and 62 blank.
        let m = Monitor::read(&block(b"DEL", "DELL U2723QE", (3840, 2160), 53325, (160, 62), (597, 336), (60, 34))).unwrap();
        assert_eq!((m.maker(), m.name(), m.px, m.size(), m.inches()), ("DEL", "DELL U2723QE", (3840, 2160), Some((597, 336)), Some(270)));
        assert!((59_900..60_100).contains(&m.mhz), "{}", m.mhz);
        // A name of thirteen letters has no end mark.
        assert_eq!(Monitor::read(&block(b"AUO", "THIRTEEN CHAR", (1920, 1080), 14000, (100, 50), (344, 194), (34, 19))).unwrap().name(), "THIRTEEN CHAR");
    }

    #[test]
    fn a_size_that_cannot_be_is_not_believed() {
        let of = |maker: &[u8; 3], mm, cm| Monitor::read(&block(maker, "TV", (1920, 1080), 14850, (280, 45), mm, cm)).unwrap().size();
        assert_eq!(of(b"SAM", (1210, 680), (121, 68)), Some((1210, 680)));
        for mm in [(160, 90), (1600, 900), (16, 9), (0, 0), (597, 597), (10, 1000)] { assert_eq!(of(b"SAM", mm, (0, 0)), None, "{mm:?}"); }
        // The head says it in centimetres: that will do where the timing does not.
        assert_eq!(of(b"SAM", (160, 90), (52, 29)), Some((520, 290)));
        // One zero there means a shape.
        assert_eq!(of(b"SAM", (0, 0), (79, 0)), None);
        // A window on another computer has a size only for that.
        assert_eq!(of(b"RHT", (487, 274), (49, 27)), None);
    }

    #[test]
    fn what_is_damaged_is_no_monitor() {
        let good = block(b"DEL", "X", (1280, 800), 8350, (400, 31), (303, 190), (30, 19));
        assert!(Monitor::read(&good).is_some() && Monitor::read(&good[..127]).is_none() && Monitor::read(&[]).is_none() && Monitor::read(&[0; 256]).is_none());
        for i in 0..BLOCK { for bit in 0..8 { let mut b = good; b[i] ^= 1 << bit; assert_eq!(Monitor::read(&b), None, "{i} {bit}"); } }
        // With a right sum, whatever is in it, it can be read and gives nothing that can't be.
        let mut seed = 7u32;
        for _ in 0..20_000 {
            let mut b = good;
            for v in b[8..127].iter_mut() { seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345); *v = (seed >> 16) as u8; }
            sum(&mut b);
            let m = Monitor::read(&b).unwrap();
            assert!(m.name().bytes().all(|c| (b' '..=b'~').contains(&c)) && m.maker().len() == 3 && m.mhz <= 1_000_000);
            if let Some((w, h)) = m.size() { assert!(w >= 60 && h >= 40 && m.inches().unwrap() < 2_000); }
        }
        // The most that the fields can hold.
        let mut b = [255u8; BLOCK];
        b[0] = 0; b[7] = 0;
        sum(&mut b);
        let m = Monitor::read(&b).unwrap();
        assert_eq!((m.maker(), m.px), ("???", (4095, 8190)));
        assert!(Vec::from(m.name()).is_empty());
    }
}
