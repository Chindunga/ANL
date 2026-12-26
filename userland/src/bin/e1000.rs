//! Intel 8254x (e1000) Ethernet driver, running in ring 3.
//!
//! The kernel starts it for the adapter's PCI ID. It gets only that device:
//! its registers, its memory BAR and DMA memory. It owns the hardware rings
//! and exchanges raw Ethernet frames with the kernel's TCP/IP stack through
//! one mailbox in its DMA memory (layout: `sysabi::nic`). The hardware is
//! polled; no interrupts. The MAC address is chosen by the kernel (a fresh
//! locally administered one each boot). When the kernel raises the mailbox
//! epoch (after wake from sleep) the driver resets and reprograms the device.
#![no_std]
#![no_main]
use aurora_userland::drv::{self, rd32, rd8, wr32, wr8, wr16, rd16};
use aurora_userland::*;
use sysabi::nic::*;
entry!(main);

const N: usize = 32;
const BUF: usize = 2048;

struct Hw { base: u64, rx: u64, tx: u64, rxbuf: u64, txbuf: u64, rx_i: usize, tx_i: usize, rx_discard: bool }

fn r(base: u64, off: u64) -> u32 { rd32(base + off) }
fn w(base: u64, off: u64, v: u32) { wr32(base + off, v) }
fn wait(mut n: u32, f: impl Fn() -> bool) -> bool { while n > 0 { if f() { return true; } n -= 1; core::hint::spin_loop(); } false }

impl Hw {
    /// Resets the adapter and programs the rings. `rx`/`tx` are descriptor pages and
    /// `rxbuf`/`txbuf` buffer areas, each given as (address here, address for the device).
    fn init(&mut self, mac: [u8; 6], phys: [u64; 4]) -> bool {
        let base = self.base;
        w(base, 0xD8, 0xFFFF_FFFF);
        w(base, 0, r(base, 0) | 1 << 26);
        wait(1_000_000, || r(base, 0) & (1 << 26) == 0);
        w(base, 0xD8, 0xFFFF_FFFF);
        w(base, 0, (r(base, 0) | 1 << 6 | 1 << 5) & !(1 << 3 | 1 << 31)); // SLU + ASDE
        let lo = u32::from_le_bytes([mac[0], mac[1], mac[2], mac[3]]);
        let hi = u16::from_le_bytes([mac[4], mac[5]]) as u32 | 1 << 31;
        w(base, 0x5400, lo);
        w(base, 0x5404, hi);
        if r(base, 0x5400) != lo || r(base, 0x5404) & 0x8000_ffff != hi { return false; }
        for i in 0..128 { w(base, 0x5200 + i * 4, 0); }
        let [rx_p, tx_p, rxbuf_p, txbuf_p] = phys;
        for i in 0..N as u64 {
            let d = self.rx + i * 16;
            drv::wr64(d, rxbuf_p + i * BUF as u64);
            wr8(d + 12, 0);
            let t = self.tx + i * 16;
            drv::wr64(t, txbuf_p + i * BUF as u64);
            wr8(t + 12, 1);
        }
        w(base, 0x2800, rx_p as u32); w(base, 0x2804, (rx_p >> 32) as u32);
        w(base, 0x2808, (N * 16) as u32); w(base, 0x2810, 0); w(base, 0x2818, N as u32 - 1);
        w(base, 0x100, 1 << 1 | 1 << 15 | 1 << 26 | 1 << 4); // EN, BAM, SECRC, MPE
        w(base, 0x3800, tx_p as u32); w(base, 0x3804, (tx_p >> 32) as u32);
        w(base, 0x3808, (N * 16) as u32); w(base, 0x3810, 0); w(base, 0x3818, 0);
        w(base, 0x400, 1 << 1 | 1 << 3 | 0x10 << 4 | 0x40 << 12);
        w(base, 0x410, 0x0060_200A);
        // Interrupts for received frames (RXT0, RXDMT0, RXO) and link changes (LSC); the kernel turns them into
        // wake-ups. Reading ICR acknowledges them.
        w(base, 0xD0, 1 << 7 | 1 << 6 | 1 << 4 | 1 << 2);
        self.rx_i = 0; self.tx_i = 0; self.rx_discard = false;
        true
    }

    fn send(&mut self, pkt: &[u8]) {
        let d = self.tx + self.tx_i as u64 * 16;
        let buf = self.txbuf + (self.tx_i * BUF) as u64;
        let len = pkt.len().max(60).min(1514);
        unsafe {
            core::ptr::write_bytes(buf as *mut u8, 0, len);
            core::ptr::copy_nonoverlapping(pkt.as_ptr(), buf as *mut u8, pkt.len().min(1514));
        }
        wr16(d + 8, len as u16);
        wr8(d + 11, 1 | 2 | 8); // EOP IFCS RS
        wr8(d + 12, 0);
        self.tx_i = (self.tx_i + 1) % N;
        w(self.base, 0x3818, self.tx_i as u32);
        wait(1_000_000, || rd8(d + 12) & 1 != 0);
    }

    /// Next received frame as (slot index, length), or None.
    fn rx_ready(&self) -> Option<(u64, u8, u8, usize)> {
        let d = self.rx + self.rx_i as u64 * 16;
        let st = rd8(d + 12);
        if st & 1 == 0 { return None; }
        Some((d, st, rd8(d + 13), rd16(d + 8) as usize))
    }

    fn rx_done(&mut self) {
        let d = self.rx + self.rx_i as u64 * 16;
        wr8(d + 12, 0);
        w(self.base, 0x2818, self.rx_i as u32);
        self.rx_i = (self.rx_i + 1) % N;
    }
}

fn main() -> i32 {
    let Some(dev) = drv::dev() else { return 1 };
    if dev.vendor != 0x8086 { return 1; }
    let Some(base) = drv::map_bar(0) else { return 2 };
    let Some((mb, _)) = drv::dma(PAGES) else { return 3 };
    let Some((rx, rx_p)) = drv::dma(1) else { return 3 };
    let Some((tx, tx_p)) = drv::dma(1) else { return 3 };
    let Some((rxbuf, rxbuf_p)) = drv::dma(N * BUF / 4096) else { return 3 };
    let Some((txbuf, txbuf_p)) = drv::dma(N * BUF / 4096) else { return 3 };
    if !drv::nic_register(mb) { return 4; }
    if rd32(mb + O_MAGIC as u64) != MAGIC { return 4; }
    let mut mac = [0u8; 6];
    for i in 0..6 { mac[i] = rd8(mb + (O_MAC + i) as u64); }
    let mut hw = Hw { base, rx, tx, rxbuf, txbuf, rx_i: 0, tx_i: 0, rx_discard: false };
    let phys = [rx_p, tx_p, rxbuf_p, txbuf_p];
    let mut epoch = rd32(mb + O_EPOCH as u64);
    if !hw.init(mac, phys) { return 5; }
    // The link before READY: the kernel looks at both together.
    let tell_link = || {
        let st = r(base, 8);
        wr32(mb + O_LINK as u64, (st >> 1) & 1);
        wr32(mb + O_SPEED as u64, match (st >> 6) & 3 { 0 => 10, 1 => 100, _ => 1000 });
    };
    tell_link();
    wr32(mb + O_ACK as u64, epoch);
    wr32(mb + O_READY as u64, 1);
    let (mut idle, mut loops, mut asked) = (0u32, 0u32, 0u32);
    let mut rest = drv::Rest::new(&dev, 1, 250);
    let mut news = false;
    let m = |o: usize| mb + o as u64;
    drv::pm_take();
    loop {
        // Read-to-clear: acknowledges the interrupt (and lowers a legacy line) before the rings are looked at.
        let icr = r(base, 0xC0);
        let pm = drv::pm_check(|| wr32(m(O_READY), 0));
        let e = rd32(m(O_EPOCH));
        if e != epoch || pm.is_some() {
            epoch = e;
            wr32(m(O_READY), 0);
            if !hw.init(mac, phys) { return 5; }
            rest.reset();
            asked = 0;
            tell_link();
            wr32(m(O_ACK), e);
            wr32(m(O_READY), 1);
            if let Some(s) = pm { drv::pm_answer(s, true); }
        }
        let mut work = false;
        // Frames from the kernel to the wire.
        loop {
            let (prod, cons) = (rd32(m(O_TX_PROD)), rd32(m(O_TX_CONS)));
            if prod == cons { break; }
            if prod.wrapping_sub(cons) > SLOTS { wr32(m(O_TX_CONS), prod); break; } // never trust an index
            let slot = mb + (TX_AT + (cons % SLOTS) as usize * SLOT_BYTES) as u64;
            let len = (rd32(slot) as usize).min(1514);
            let mut frame = [0u8; 1514];
            for i in 0..len { frame[i] = rd8(slot + 8 + i as u64); }
            hw.send(&frame[..len]);
            wr32(m(O_TX_CONS), cons.wrapping_add(1));
            work = true;
        }
        // Frames from the wire to the kernel.
        loop {
            let (prod, cons) = (rd32(m(O_RX_PROD)), rd32(m(O_RX_CONS)));
            if prod.wrapping_sub(cons) >= SLOTS { break; } // kernel is behind: leave the frame in the ring
            let Some((d, st, errors, len)) = hw.rx_ready() else { break };
            let end = st & 2 != 0;
            let valid = end && !hw.rx_discard && errors == 0 && (14..=MAX_FRAME).contains(&len);
            hw.rx_discard = !end;
            if valid {
                let buf = hw.rxbuf + (hw.rx_i * BUF) as u64;
                let slot = mb + (RX_AT + (prod % SLOTS) as usize * SLOT_BYTES) as u64;
                for i in 0..len { wr8(slot + 8 + i as u64, rd8(buf + i as u64)); }
                wr32(slot, len as u32);
                wr32(m(O_RX_PROD), prod.wrapping_add(1));
            }
            let _ = d;
            hw.rx_done();
            work = true;
            news = true;
        }
        loops = loops.wrapping_add(1);
        if icr & (1 << 2) != 0 { news = true; }
        if loops % 256 == 0 || icr & (1 << 2) != 0 {
            tell_link();
            wr32(m(O_HEARTBEAT), rd32(m(O_HEARTBEAT)).wrapping_add(1));
        }
        // The adapter can raise an interrupt on request (ICS). Without that the driver looked 100 times a second until
        // a frame happened to prove that interrupts arrive.
        if !work && idle == 500 && !rest.proven() && asked < 8 { asked += 1; w(base, 0xC8, 1 << 2); }
        rest.after(work, &mut idle, &mut news);
    }
}
