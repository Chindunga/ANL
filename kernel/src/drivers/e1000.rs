//! Intel 8254x (e1000) Ethernet driver: descriptor rings, polled send and
//! receive of raw Ethernet frames. Everything above Ethernet (ARP, IPv4,
//! DHCP, ICMP, UDP, DNS, TCP) is smoltcp, wired up in `stack.rs`.
use super::mmio::{r32, w32, wait};
use crate::paging::frame;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

const N: usize = 32;

pub struct E1000 {
    base: u64, rx: u64, tx: u64, rx_i: usize, tx_i: usize,
    rx_discard: bool,
    pub mac: [u8; 6],
    pub rx_packets: u64, pub tx_packets: u64,
}

pub fn ip_str(a: &[u8; 4]) -> String { format!("{}.{}.{}.{}", a[0], a[1], a[2], a[3]) }
pub fn mac_str(m: &[u8; 6]) -> String { format!("{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}", m[0], m[1], m[2], m[3], m[4], m[5]) }

impl E1000 {
    pub fn init(base: u64) -> Option<E1000> {
        // A fresh locally administered unicast address each boot. Do not
        // read or transmit the factory EEPROM address.
        let mut mac = aurora_crypto::rng::bytes::<6>();
        mac[0] = (mac[0] & 0xfc) | 0x02;
        Self::with_address(base, mac)
    }

    pub fn at(&self, base: u64) -> bool { self.base == base }

    /// Restore the active NIC after S3 without changing its boot-scoped MAC.
    pub fn restart(&self) -> Option<Self> { Self::with_address(self.base, self.mac) }

    fn with_address(base: u64, mac: [u8; 6]) -> Option<Self> {
        w32(base + 0xD8, 0xFFFF_FFFF);           // mask all interrupts (polled)
        w32(base, r32(base) | 1 << 26);          // reset
        wait(1_000_000, || r32(base) & (1 << 26) == 0);
        w32(base + 0xD8, 0xFFFF_FFFF);
        w32(base, (r32(base) | 1 << 6 | 1 << 5) & !(1 << 3 | 1 << 31)); // SLU + ASDE
        w32(base + 0x5400, u32::from_le_bytes([mac[0], mac[1], mac[2], mac[3]]));
        w32(base + 0x5404, u16::from_le_bytes([mac[4], mac[5]]) as u32 | 1 << 31);
        if r32(base + 0x5400) != u32::from_le_bytes([mac[0], mac[1], mac[2], mac[3]])
            || r32(base + 0x5404) & 0x8000_ffff != u16::from_le_bytes([mac[4], mac[5]]) as u32 | 1 << 31
        { return None; }
        for i in 0..128 { w32(base + 0x5200 + i * 4, 0); }
        let (rx, tx) = (frame(), frame());
        let mut e = E1000 { base, rx, tx, rx_i: 0, tx_i: 0, rx_discard: false, mac, rx_packets: 0, tx_packets: 0 };
        for i in 0..N as u64 {
            let b = frame();
            unsafe { *((rx + i * 16) as *mut u64) = b; *((rx + i * 16 + 12) as *mut u8) = 0; }
            let t = frame();
            unsafe { *((tx + i * 16) as *mut u64) = t; *((tx + i * 16 + 12) as *mut u8) = 1; }
        }
        w32(base + 0x2800, rx as u32); w32(base + 0x2804, (rx >> 32) as u32);
        w32(base + 0x2808, (N * 16) as u32); w32(base + 0x2810, 0); w32(base + 0x2818, N as u32 - 1);
        w32(base + 0x100, 1 << 1 | 1 << 15 | 1 << 26 | 1 << 4); // EN, BAM, SECRC, MPE
        w32(base + 0x3800, tx as u32); w32(base + 0x3804, (tx >> 32) as u32);
        w32(base + 0x3808, (N * 16) as u32); w32(base + 0x3810, 0); w32(base + 0x3818, 0);
        w32(base + 0x400, 1 << 1 | 1 << 3 | 0x10 << 4 | 0x40 << 12);
        w32(base + 0x410, 0x0060_200A);
        e.rx_i = 0;
        Some(e)
    }

    pub fn link_up(&self) -> bool { r32(self.base + 8) & 2 != 0 }
    pub fn speed(&self) -> u32 { match (r32(self.base + 8) >> 6) & 3 { 0 => 10, 1 => 100, _ => 1000 } }

    pub fn send(&mut self, pkt: &[u8]) {
        let d = self.tx + self.tx_i as u64 * 16;
        let buf = unsafe { *(d as *const u64) };
        let len = pkt.len().max(60).min(1514);
        unsafe {
            core::ptr::write_bytes(buf as *mut u8, 0, len);
            core::ptr::copy_nonoverlapping(pkt.as_ptr(), buf as *mut u8, pkt.len().min(1514));
            *((d + 8) as *mut u16) = len as u16;
            *((d + 11) as *mut u8) = 1 | 2 | 8; // EOP IFCS RS
            core::ptr::write_volatile((d + 12) as *mut u8, 0);
        }
        self.tx_i = (self.tx_i + 1) % N;
        w32(self.base + 0x3818, self.tx_i as u32);
        wait(1_000_000, || unsafe { core::ptr::read_volatile((d + 12) as *const u8) } & 1 != 0);
        self.tx_packets += 1;
    }

    pub fn recv(&mut self) -> Option<Vec<u8>> {
        let d = self.rx + self.rx_i as u64 * 16;
        let st = unsafe { core::ptr::read_volatile((d + 12) as *const u8) };
        if st & 1 == 0 { return None; }
        let len = unsafe { *((d + 8) as *const u16) } as usize;
        let errors = unsafe { core::ptr::read_volatile((d + 13) as *const u8) };
        let end = st & 2 != 0;
        let valid = end && !self.rx_discard && errors == 0 && (14..=1518).contains(&len);
        self.rx_discard = !end;
        let packet = valid.then(|| {
            let buf = unsafe { *(d as *const u64) };
            unsafe { core::slice::from_raw_parts(buf as *const u8, len) }.to_vec()
        });
        unsafe { core::ptr::write_volatile((d + 12) as *mut u8, 0) };
        w32(self.base + 0x2818, self.rx_i as u32);
        self.rx_i = (self.rx_i + 1) % N;
        if packet.is_some() { self.rx_packets += 1; }
        packet
    }

}
