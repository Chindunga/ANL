//! Read-only PCI inventory. No link training, hotplug or tunnel configuration.

pub fn external_host(vendor: u16, device: u16, class: u32) -> Option<&'static str> {
    match (vendor, device, class) {
        (0x8086, 0x5781, _) => Some("Thunderbolt 5 NHI (Barlow Ridge 80G)"),
        (0x8086, 0x5784, _) => Some("USB4 NHI (Barlow Ridge 40G)"),
        (_, _, 0x0c0340) => Some("USB4 host interface"),
        _ => None,
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Link {
    pub port: &'static str,
    pub speed: u8,
    pub width: u8,
    pub training: bool,
}

impl Link {
    pub fn rate(&self) -> Option<&'static str> {
        match self.speed {
            1 => Some("2.5"), 2 => Some("5"), 3 => Some("8"), 4 => Some("16"),
            5 => Some("32"), 6 => Some("64"), 7 => Some("128"), _ => None,
        }
    }
}

/// Read a type-0/type-1 device's standard PCIe capability, if it has a Link
/// Status register. Bounded reads stay inside the first 256 config bytes.
pub fn link(mut read: impl FnMut(u8) -> u32) -> Option<Link> {
    let command_status = read(0x04);
    if command_status == u32::MAX || command_status & (1 << 20) == 0 { return None; }
    if (read(0x0c) >> 16) & 0x7f > 1 { return None; }
    let mut at = (read(0x34) as u8) & !3;
    let mut seen = 0u64;
    while at >= 0x40 {
        let bit = 1u64 << (at / 4);
        if seen & bit != 0 { break; }
        seen |= bit;
        let cap = read(at);
        if cap == u32::MAX { break; }
        if cap as u8 == 0x10 {
            if at > 0xec { return None; }
            let port = match (cap >> 20) & 0xf {
                0 => "endpoint", 1 => "legacy endpoint", 4 => "root port",
                5 => "upstream port", 6 => "downstream port", 7 | 8 => "bridge",
                _ => return None, // e.g. RC integrated endpoints have no link registers
            };
            let controls = read(at + 0x10);
            if controls == u32::MAX { return None; }
            let status = (controls >> 16) as u16;
            return Some(Link {
                port,
                speed: (status & 0xf) as u8,
                width: ((status >> 4) & 0x3f) as u8,
                training: (status & 0x800) != 0,
            });
        }
        at = ((cap >> 8) as u8) & !3;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> [u32; 64] {
        let mut cfg = [0; 64];
        cfg[0x04 / 4] = 1 << 20;
        cfg[0x34 / 4] = 0x40;
        cfg[0x40 / 4] = 0x5001; // power management, then PCIe
        cfg[0x50 / 4] = 0x0042_0010; // PCIe v2, root port
        cfg[0x60 / 4] = 0x0045_0000; // x4, 32 GT/s
        cfg
    }

    #[test]
    fn negotiated_speed_and_width() {
        let cfg = fixture();
        let state = link(|p| cfg[p as usize / 4]).unwrap();
        assert_eq!(state, Link { port: "root port", speed: 5, width: 4, training: false });
        assert_eq!(state.rate(), Some("32"));
    }

    #[test]
    fn loops_truncated_and_non_link_capabilities_are_rejected() {
        let mut cfg = fixture();
        cfg[0x50 / 4] = 0x4005;
        let mut reads = 0;
        assert_eq!(link(|p| { reads += 1; cfg[p as usize / 4] }), None);
        assert_eq!(reads, 5);
        cfg[0x34 / 4] = 0xf8;
        cfg[0xf8 / 4] = 0x0042_0010;
        assert_eq!(link(|p| cfg[p as usize / 4]), None);
        cfg[0x34 / 4] = 0x50;
        cfg[0x50 / 4] = 0x0092_0010;
        assert_eq!(link(|p| cfg[p as usize / 4]), None);
    }

    #[test]
    fn external_host_classification_keeps_xhci_separate() {
        assert_eq!(external_host(0x1022, 0xffff, 0x0c0340), Some("USB4 host interface"));
        assert_eq!(external_host(0x8086, 0x5781, 0x088000), Some("Thunderbolt 5 NHI (Barlow Ridge 80G)"));
        assert_eq!(external_host(0x8086, 0x5784, 0x0c0340), Some("USB4 NHI (Barlow Ridge 40G)"));
        assert_eq!(external_host(0x1022, 0x5781, 0x0c0330), None);
    }
}
