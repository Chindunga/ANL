//! USB descriptor parsing shared by the ring-3 host controller drivers (xHCI, EHCI, UHCI): the device
//! descriptor, the configuration descriptor with its interfaces and endpoints, the hub descriptor and string
//! descriptors. Every function takes the bytes a device returned, of any length and content: a short or
//! hostile descriptor reads as missing fields, never as a read past its end. Plain `core` and `alloc`, so the
//! fuzz crate includes it with `#[path]` (target `usb`).
use alloc::string::String;
use alloc::vec::Vec;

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
}

/// A configuration descriptor: its value for SET_CONFIGURATION, its first interface and that interface's
/// endpoints (the drivers drive one interface per device), and whether it describes a CDC MBIM modem.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Config { pub value: u8, pub ifnum: u8, pub class: u8, pub sub: u8, pub proto: u8, pub endpoints: Vec<Endpoint>, pub modem: bool }

/// The most endpoints kept for one interface (a USB interface has at most 30).
pub const MAX_ENDPOINTS: usize = 30;

impl Config {
    /// `None` unless the data starts with a configuration descriptor header (length 9, type 2).
    pub fn parse(c: &[u8]) -> Option<Config> {
        if c.len() < 9 || c[0] != 9 || c[1] != 2 { return None; }
        let mut cfg = Config { value: c[5], modem: mbim(c), ..Config::default() };
        let mut chosen = false;
        for d in descriptors(c) {
            match d[1] {
                4 if !chosen && d.len() >= 9 => { cfg.ifnum = d[2]; cfg.class = d[5]; cfg.sub = d[6]; cfg.proto = d[7]; chosen = true; }
                4 if chosen => break,
                5 if chosen && d.len() >= 7 && cfg.endpoints.len() < MAX_ENDPOINTS =>
                    cfg.endpoints.push(Endpoint { addr: d[2], attr: d[3], mps: u16::from_le_bytes([d[4], d[5]]) & 0x7FF, interval: d[6] }),
                _ => {}
            }
        }
        Some(cfg)
    }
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

/// The number of downstream ports (at most 15, as the drivers handle) and the power-on delay in milliseconds
/// (at least 20) from a hub descriptor. `None` for a descriptor shorter than 6 bytes.
pub fn hub(d: &[u8]) -> Option<(u8, u64)> {
    if d.len() < 6 { return None; }
    Some((d[2].min(15), (d[5] as u64 * 2).max(20)))
}

/// The text of a string descriptor (UTF-16LE after a 2-byte header). An odd trailing byte is ignored.
pub fn string(b: &[u8]) -> String {
    let n = usize::from(b.first().copied().unwrap_or(0)).min(b.len());
    if n < 2 { return String::new(); }
    let units: Vec<u16> = b[2..n].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    String::from(String::from_utf16_lossy(&units).trim())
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
        assert_eq!((c.value, c.ifnum, c.class, c.sub, c.proto, c.modem), (1, 0, 3, 1, 1, false));
        assert_eq!(c.interrupt_in(), Some(Endpoint { addr: 0x81, attr: 3, mps: 8, interval: 10 }));
        assert_eq!(c.bulk_in(), None);
    }

    #[test]
    fn broken_descriptors_stay_inside() {
        assert_eq!(Config::parse(&[9, 2, 0]), None);
        assert_eq!(Config::parse(&[]), None);
        // A zero-length descriptor stops the walk instead of looping.
        let mut k = keyboard(); k[9] = 0;
        assert_eq!(Config::parse(&k).unwrap().endpoints, Vec::new());
        // A descriptor that claims more than is there is dropped.
        let mut k = keyboard(); let n = k.len(); k[n - 7] = 200;
        assert_eq!(Config::parse(&k).unwrap().endpoints, Vec::new());
        assert_eq!(Device::parse(&[18, 1, 0, 2]), Device::default());
        assert_eq!(hub(&[9, 0x29, 4]), None);
        assert_eq!(hub(&[9, 0x29, 200, 0, 0, 0]), Some((15, 20)));
        assert_eq!(string(&[]), "");
        assert_eq!(string(&[255, 3, b'A', 0]), "A");
        assert_eq!(string(&[5, 3, b'A', 0, b'B']), "A");
    }
}
