//! USB descriptor parsing shared by the ring-3 host controller drivers (xHCI, EHCI, UHCI): the device
//! descriptor, the configuration descriptor with its interfaces and endpoints, the hub descriptor and string
//! descriptors. Every function takes the bytes a device returned, of any length and content: a short or
//! hostile descriptor reads as missing fields, never as a read past its end. Plain `core` and `alloc`, so the
//! fuzz crate includes it with `#[path]` (target `usb`).
use alloc::string::String;
use alloc::vec::Vec;

/// A device's speed, slowest first.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Speed { Low, Full, High, Super, SuperPlus }

impl Speed {
    pub fn name(self) -> &'static str {
        match self {
            Speed::Low => "low speed (1.5 Mb/s)", Speed::Full => "full speed (12 Mb/s)", Speed::High => "high speed (480 Mb/s)",
            Speed::Super => "SuperSpeed (5 Gb/s)", Speed::SuperPlus => "SuperSpeed+ (10 Gb/s)",
        }
    }
    /// Endpoint 0's packet size before the device descriptor was read.
    pub fn first_mps0(self) -> u16 { match self { Speed::Low | Speed::Full => 8, Speed::High => 64, _ => 512 } }
    /// Endpoint 0's packet size for what the device descriptor says. Only a full-speed device has a choice
    /// (USB 2.0, 5.5.3); anything a device may not say is the size it was asked with.
    pub fn mps0(self, said: u8) -> u16 {
        match (self, said) { (Speed::Full, 8 | 16 | 32 | 64) => said as u16, _ => self.first_mps0() }
    }
}

/// The descriptors packed in a configuration: each item is one descriptor, at least 2 bytes long. Iteration
/// stops at the first descriptor whose length is below 2 or runs past the data.
pub fn descriptors(mut data: &[u8]) -> impl Iterator<Item = &[u8]> {
    core::iter::from_fn(move || {
        let len = usize::from(*data.first()?);
        if len < 2 || len > data.len() { data = &[]; return None; }
        let (item, rest) = data.split_at(len);
        data = rest;
        Some(item)
    })
}

/// The fields of a device descriptor the drivers use. Bytes a short descriptor lacks read as zero.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Device { pub class: u8, pub mps0: u8, pub vendor: u16, pub product: u16, pub maker: u8, pub name: u8 }

impl Device {
    pub fn parse(d: &[u8]) -> Device {
        let b = |i: usize| d.get(i).copied().unwrap_or(0);
        Device { class: b(4), mps0: b(7), vendor: u16::from_le_bytes([b(8), b(9)]), product: u16::from_le_bytes([b(10), b(11)]), maker: b(14), name: b(15) }
    }
}

/// One endpoint of the chosen interface.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Endpoint { pub addr: u8, pub attr: u8, pub mps: u16, pub interval: u8 }

impl Endpoint {
    pub fn is_in(&self) -> bool { self.addr & 0x80 != 0 }
    pub fn is_interrupt(&self) -> bool { self.attr & 3 == 3 }
    pub fn is_bulk(&self) -> bool { self.attr & 3 == 2 }
    /// The packet size the controller is told: what the device says, brought to a size that exists at its speed
    /// (USB 2.0, 5.7.3 and 5.8.3; USB 3.2, 9.6.6). A controller given another one stops, or divides by it.
    pub fn packet(&self, speed: Speed) -> u16 {
        if self.is_bulk() {
            return match speed {
                Speed::Low => 8,
                Speed::Full => match self.mps { 0..=8 => 8, 9..=16 => 16, 17..=32 => 32, _ => 64 },
                Speed::High => 512,
                _ => 1024,
            };
        }
        self.mps.clamp(1, match speed { Speed::Low => 8, Speed::Full => 64, _ => 1024 })
    }
}

/// One function of a device: an interface as it is before another setting is chosen.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Interface {
    pub number: u8, pub class: u8, pub sub: u8, pub proto: u8, pub endpoints: Vec<Endpoint>,
    /// How long its HID report descriptor is, 0 without one.
    pub hid_report: u16,
}

/// A configuration descriptor: its value for SET_CONFIGURATION, its interfaces in the order they come, and whether it
/// describes a CDC MBIM modem.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Config { pub value: u8, pub interfaces: Vec<Interface>, pub modem: bool }

/// The most endpoints kept for one interface (a USB interface has at most 30), and the most interfaces.
pub const MAX_ENDPOINTS: usize = 30;
pub const MAX_INTERFACES: usize = 16;

impl Config {
    /// `None` unless the data starts with a configuration descriptor header (length 9, type 2).
    pub fn parse(c: &[u8]) -> Option<Config> {
        if c.len() < 9 || c[0] != 9 || c[1] != 2 { return None; }
        let mut cfg = Config { value: c[5], modem: mbim(c), ..Config::default() };
        // What follows belongs to the interface just added; not after another setting of one that is there.
        let mut inside = false;
        for d in descriptors(c) {
            if d[1] == 4 {
                inside = d.len() >= 9 && cfg.interfaces.len() < MAX_INTERFACES && !cfg.interfaces.iter().any(|i| i.number == d[2]);
                if inside { cfg.interfaces.push(Interface { number: d[2], class: d[5], sub: d[6], proto: d[7], ..Interface::default() }); }
                continue;
            }
            let Some(i) = cfg.interfaces.last_mut().filter(|_| inside) else { continue };
            match d[1] {
                0x21 if i.class == 3 && d.len() >= 9 && d[6] == 0x22 => i.hid_report = u16::from_le_bytes([d[7], d[8]]),
                // Endpoint 0 is the control pipe; no descriptor may name it.
                5 if d.len() >= 7 && d[2] & 0xF != 0 && i.endpoints.len() < MAX_ENDPOINTS =>
                    i.endpoints.push(Endpoint { addr: d[2], attr: d[3], mps: u16::from_le_bytes([d[4], d[5]]) & 0x7FF, interval: d[6] }),
                _ => {}
            }
        }
        Some(cfg)
    }
}

impl Interface {
    pub fn interrupt_in(&self) -> Option<Endpoint> { self.endpoints.iter().copied().find(|e| e.is_in() && e.is_interrupt()) }
    pub fn bulk_in(&self) -> Option<Endpoint> { self.endpoints.iter().copied().find(|e| e.is_in() && e.is_bulk()) }
    pub fn bulk_out(&self) -> Option<Endpoint> { self.endpoints.iter().copied().find(|e| !e.is_in() && e.is_bulk()) }
}

/// Whether a configuration has a CDC MBIM control interface (class 2, subclass 0x0e) with its MBIM functional
/// descriptor (CS_INTERFACE subtype 0x1b).
pub fn mbim(data: &[u8]) -> bool {
    let mut control = false;
    for d in descriptors(data) {
        match d[1] {
            4 => control = d.len() >= 9 && d[5..8] == [0x02, 0x0e, 0x00],
            0x24 if control && d.len() >= 12 && d[2] == 0x1b => return true,
            _ => {}
        }
    }
    false
}

/// The number of downstream ports (at most 15, as the drivers handle), the power-on delay in milliseconds (at
/// least 20) and the think time (0 to 3, for split transactions) from a hub descriptor. `None` for a descriptor
/// shorter than 6 bytes.
pub fn hub(d: &[u8]) -> Option<(u8, u64, u8)> {
    if d.len() < 6 { return None; }
    Some((d[2].min(15), (d[5] as u64 * 2).max(20), d[3] >> 5 & 3))
}

/// The text of a string descriptor (UTF-16LE after a 2-byte header). An odd trailing byte is ignored. Drivers put
/// it in log lines and device lists, so what would end a line, move the cursor or turn the text around is `?`.
pub fn string(b: &[u8]) -> String {
    let n = usize::from(b.first().copied().unwrap_or(0)).min(b.len());
    if n < 2 { return String::new(); }
    let units: Vec<u16> = b[2..n].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    let text: String = String::from_utf16_lossy(&units).chars().map(|c| if hidden(c) { '?' } else { c }).collect();
    String::from(text.trim())
}

/// Control characters, line and paragraph separators, and the marks that change the direction of text.
fn hidden(c: char) -> bool {
    c.is_control() || matches!(c, '\u{200B}'..='\u{200F}' | '\u{2028}'..='\u{202E}' | '\u{2060}'..='\u{206F}' | '\u{FEFF}')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keyboard() -> Vec<u8> {
        let mut c = alloc::vec![9, 2, 34, 0, 1, 1, 0, 0xA0, 50];
        c.extend_from_slice(&[9, 4, 0, 0, 1, 3, 1, 1, 0]);
        c.extend_from_slice(&[9, 0x21, 0x11, 1, 0, 1, 0x22, 63, 0]);
        c.extend_from_slice(&[7, 5, 0x81, 3, 8, 0, 10]);
        c
    }

    #[test]
    fn keyboard_configuration() {
        let c = Config::parse(&keyboard()).unwrap();
        assert_eq!((c.value, c.interfaces.len(), c.modem), (1, 1, false));
        let i = &c.interfaces[0];
        assert_eq!((i.number, i.class, i.sub, i.proto), (0, 3, 1, 1));
        assert_eq!(i.interrupt_in(), Some(Endpoint { addr: 0x81, attr: 3, mps: 8, interval: 10 }));
        assert_eq!((i.bulk_in(), i.hid_report), (None, 63));
    }

    /// A receiver has a keyboard and a mouse; the second setting of an interface is not another one.
    #[test]
    fn several_interfaces() {
        let mut c = keyboard();
        c.extend_from_slice(&[9, 4, 0, 1, 1, 3, 1, 1, 0]);
        c.extend_from_slice(&[7, 5, 0x84, 3, 64, 0, 1]);
        c.extend_from_slice(&[9, 4, 1, 0, 1, 3, 1, 2, 0]);
        c.extend_from_slice(&[9, 0x21, 0x11, 1, 0, 1, 0x22, 90, 0]);
        c.extend_from_slice(&[7, 5, 0x82, 3, 20, 0, 2]);
        let i = Config::parse(&c).unwrap().interfaces;
        assert_eq!(i.iter().map(|i| (i.number, i.proto, i.hid_report, i.endpoints.len())).collect::<Vec<_>>(), [(0, 1, 63, 1), (1, 2, 90, 1)]);
        assert_eq!(i[1].interrupt_in().unwrap().addr, 0x82);
        for n in 2..=255 { c.extend_from_slice(&[9, 4, n, 0, 0, 3, 0, 0, 0]); }
        assert_eq!(Config::parse(&c).unwrap().interfaces.len(), MAX_INTERFACES);
    }

    #[test]
    fn broken_descriptors_stay_inside() {
        assert_eq!(Config::parse(&[9, 2, 0]), None);
        assert_eq!(Config::parse(&[]), None);
        // A zero-length descriptor stops the walk instead of looping.
        let mut k = keyboard(); k[9] = 0;
        assert_eq!(Config::parse(&k).unwrap().interfaces, Vec::new());
        // A descriptor that claims more than is there is dropped.
        let mut k = keyboard(); let n = k.len(); k[n - 7] = 200;
        assert_eq!(Config::parse(&k).unwrap().interfaces[0].endpoints, Vec::new());
        assert_eq!(Device::parse(&[18, 1, 0, 2]), Device::default());
        assert_eq!(hub(&[9, 0x29, 4]), None);
        assert_eq!(hub(&[9, 0x29, 200, 0x60, 0, 0]), Some((15, 20, 3)));
        assert_eq!(string(&[]), "");
        assert_eq!(string(&[255, 3, b'A', 0]), "A");
        assert_eq!(string(&[5, 3, b'A', 0, b'B']), "A");
        // A name cannot end its log line and start another, nor turn it around.
        assert_eq!(string(&[12, 3, b'A', 0, b'\n', 0, b'[', 0, 0x2E, 0x20, b'B', 0]), "A?[?B");
    }

    #[test]
    fn packet_sizes_exist_at_the_speed() {
        let e = |attr, mps| Endpoint { addr: 0x81, attr, mps, interval: 1 };
        for mps in 0..=0x7FF {
            for s in [Speed::Low, Speed::Full, Speed::High, Speed::Super, Speed::SuperPlus] {
                assert!(matches!((s, e(2, mps).packet(s)), (Speed::Low, 8) | (Speed::Full, 8 | 16 | 32 | 64) | (Speed::High, 512) | (_, 1024)));
                assert!((1..=1024).contains(&e(3, mps).packet(s)));
            }
        }
        assert_eq!((e(2, 0).packet(Speed::Full), e(3, 0).packet(Speed::Low), e(3, 2047).packet(Speed::Full)), (8, 1, 64));
        assert_eq!((Speed::Full.mps0(64), Speed::Full.mps0(0), Speed::Low.mps0(64), Speed::Super.mps0(9)), (64, 8, 8, 512));
        // Endpoint 0 is not one to use.
        let mut k = keyboard(); let n = k.len(); k[n - 5] = 0x80;
        assert_eq!(Config::parse(&k).unwrap().interfaces[0].interrupt_in(), None);
    }
}
