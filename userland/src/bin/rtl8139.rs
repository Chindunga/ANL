//! Realtek RTL8139 Fast Ethernet driver, running in ring 3.
//!
//! The kernel starts it for PCI 10ec:8139. It gets only that device: its register window (BAR 1, memory) and DMA
//! memory. It exchanges raw Ethernet frames with the kernel's network service through the same mailbox as the
//! Intel driver (`sysabi::nic`), so the stack above does not know which card it has. The receive side is the
//! chip's single ring buffer (32 KiB plus room for one frame past its end, `WRAP` set); sending uses the four
//! transmit slots in turn. Interrupts (receive OK, transmit OK, link change) only wake the driver.
//!
//! Everything the chip writes into memory is checked before it is used: a frame header with a bad length or
//! error bits resets the receive side instead of being followed.
#![no_std]
#![no_main]
use aurora_userland::drv::{self, rd16, rd32, rd8, wr16, wr32, wr8};
use aurora_userland::*;
use sysabi::nic::*;
entry!(main);

// Registers (offsets in the register window).
const IDR: u64 = 0x00;
const TSD: u64 = 0x10;
const TSAD: u64 = 0x20;
const RBSTART: u64 = 0x30;
const CR: u64 = 0x37;
const CAPR: u64 = 0x38;
const IMR: u64 = 0x3C;
const ISR: u64 = 0x3E;
const TCR: u64 = 0x40;
const RCR: u64 = 0x44;
const CR9346: u64 = 0x50;
const CONFIG1: u64 = 0x52;
const MSR: u64 = 0x58;
// Command register bits.
const CR_RST: u8 = 0x10;
const CR_RE: u8 = 0x08;
const CR_TE: u8 = 0x04;
const CR_BUFE: u8 = 0x01;
// Interrupt bits: receive OK, receive error, transmit OK, transmit error, overflow, link change, FIFO overflow.
const INT_ROK: u16 = 1 << 0;
const INT_RER: u16 = 1 << 1;
const INT_TOK: u16 = 1 << 2;
const INT_TER: u16 = 1 << 3;
const INT_RXOVW: u16 = 1 << 4;
const INT_LINK: u16 = 1 << 5;
const INT_FOVW: u16 = 1 << 6;
// Transmit status bits.
const TSD_OWN: u32 = 1 << 13;
const TSD_TOK: u32 = 1 << 15;
const TSD_TUN: u32 = 1 << 14;
const TSD_TABT: u32 = 1 << 30;

/// The receive ring: 32 KiB, with 16 bytes and a full frame of slack after it for `WRAP` mode. A TCP peer may send
/// 16 full frames before it waits (netd's `BURST`): 24 KB.
const RX_LEN: usize = 32768;
const RX_PAGES: usize = 9;
/// Receive: broadcast, multicast and our own address (AB, AM, APM), WRAP, unlimited DMA burst, 32 KiB ring.
const RCR_ON: u32 = 0x0E | 1 << 7 | 7 << 8 | 2 << 11;
const TX_SLOTS: usize = 4;
const TX_BUF: usize = 2048;

struct Hw { base: u64, rx: u64, rx_p: u64, tx: u64, tx_p: u64, rx_off: usize, tx_i: usize, resets: u32 }


fn wait(mut n: u32, f: impl Fn() -> bool) -> bool { while n > 0 { if f() { return true; } n -= 1; core::hint::spin_loop(); } false }

impl Hw {
    fn r8(&self, o: u64) -> u8 { rd8(self.base + o) }
    fn r16(&self, o: u64) -> u16 { rd16(self.base + o) }
    fn r32(&self, o: u64) -> u32 { rd32(self.base + o) }
    fn w8(&self, o: u64, v: u8) { wr8(self.base + o, v) }
    fn w16(&self, o: u64, v: u16) { wr16(self.base + o, v) }
    fn w32(&self, o: u64, v: u32) { wr32(self.base + o, v) }

    /// Wakes the chip, resets it, sets the station address and both directions.
    fn init(&mut self, mac: [u8; 6]) -> bool {
        self.w8(CONFIG1, 0);
        self.w8(CR, CR_RST);
        if !wait(1_000_000, || self.r8(CR) & CR_RST == 0) { return false; }
        // The station address registers are written only with the configuration registers unlocked.
        self.w8(CR9346, 0xC0);
        self.w32(IDR, u32::from_le_bytes([mac[0], mac[1], mac[2], mac[3]]));
        self.w32(IDR + 4, u16::from_le_bytes([mac[4], mac[5]]) as u32);
        self.w8(CR9346, 0);
        for i in 0..6 { if self.r8(IDR + i) != mac[i as usize] { return false; } }
        unsafe { core::ptr::write_bytes(self.rx as *mut u8, 0, RX_PAGES * 4096) };
        self.w32(RBSTART, self.rx_p as u32);
        self.w16(CAPR, 0u16.wrapping_sub(16));
        for i in 0..TX_SLOTS as u64 { self.w32(TSAD + i * 4, (self.tx_p + i * TX_BUF as u64) as u32); }
        self.w8(CR, CR_RE | CR_TE);
        self.w32(RCR, RCR_ON);
        // Transmit: unlimited DMA burst, standard inter-frame gap.
        self.w32(TCR, 7 << 8 | 3 << 24);
        self.w16(IMR, INT_ROK | INT_RER | INT_TOK | INT_TER | INT_RXOVW | INT_LINK | INT_FOVW);
        self.w16(ISR, 0xFFFF);
        self.rx_off = 0;
        self.tx_i = 0;
        true
    }

    /// Sends one frame through the next transmit slot, padded to the 60-byte minimum.
    fn send(&mut self, frame: &[u8]) -> bool {
        let slot = self.tx_i;
        let tsd = TSD + slot as u64 * 4;
        // A slot is free once the chip has finished with it (OWN set) or it was never used.
        if !wait(2_000_000, || { let s = self.r32(tsd); s & TSD_OWN != 0 || s == 0 || s & (TSD_TOK | TSD_TABT | TSD_TUN) != 0 }) { return false; }
        let len = frame.len().clamp(60, 1514);
        let buf = self.tx + (slot * TX_BUF) as u64;
        unsafe {
            core::ptr::write_bytes(buf as *mut u8, 0, len);
            core::ptr::copy_nonoverlapping(frame.as_ptr(), buf as *mut u8, frame.len().min(1514));
        }
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
        // Writing the size (OWN clear) starts the transmission.
        self.w32(tsd, len as u32);
        self.tx_i = (slot + 1) % TX_SLOTS;
        true
    }

    /// The next received frame, checked: Some(Ok(bytes)) for a good one, Some(Err) when the ring is damaged.
    fn recv(&mut self, out: &mut [u8; MAX_FRAME]) -> Option<Result<usize, ()>> {
        if self.r8(CR) & CR_BUFE != 0 { return None; }
        let at = self.rx + self.rx_off as u64;
        let status = rd16(at);
        let len = rd16(at + 2) as usize; // includes the 4-byte CRC
        // Receive OK, no alignment, CRC, runt or long-frame error, and a length that fits.
        if status & 1 == 0 || status & (1 << 1 | 1 << 2 | 1 << 3 | 1 << 4) != 0 || !(18..=MAX_FRAME + 4).contains(&len) { return Some(Err(())); }
        let n = len - 4;
        // WRAP mode: the frame may run past the end of the ring into the slack, so it is always contiguous here.
        for i in 0..n { out[i] = rd8(at + 4 + i as u64); }
        self.rx_off = (self.rx_off + len + 4 + 3) & !3;
        self.rx_off %= RX_LEN;
        // CAPR trails the read position by 16 (a quirk of the chip).
        self.w16(CAPR, (self.rx_off as u16).wrapping_sub(16));
        Some(Ok(n))
    }

    /// Starts receiving again after a damaged frame header or an overflow.
    fn rx_reset(&mut self) {
        self.resets += 1;
        if self.resets <= 3 { Line::new().s("rtl8139: receive ring reset (").u(self.resets as u64).s(")").say(); }
        self.w8(CR, CR_TE);
        self.rx_off = 0;
        self.w32(RBSTART, self.rx_p as u32);
        self.w16(CAPR, 0u16.wrapping_sub(16));
        self.w8(CR, CR_RE | CR_TE);
        self.w32(RCR, RCR_ON);
    }

    /// Link up, and the speed in Mb/s.
    fn link(&self) -> (bool, u32) {
        let msr = self.r8(MSR);
        (msr & (1 << 2) == 0, if msr & (1 << 3) != 0 { 10 } else { 100 })
    }
}

fn main() -> i32 {
    let Some(dev) = drv::dev() else { return 1 };
    if (dev.vendor, dev.device) != (0x10EC, 0x8139) { return 1; }
    // Bus mastering and memory decoding on, I/O decoding off (the memory window is used).
    let cmd = drv::cfg_read(0x04);
    drv::cfg_write(0x04, (cmd & !1) | 1 << 1 | 1 << 2);
    let Some(base) = drv::map_bar(1) else { Line::new().s("[fail] rtl8139: no memory register window").say(); return 2 };
    let Some((mb, _)) = drv::dma(PAGES) else { return 3 };
    let Some((rx, rx_p)) = drv::dma(RX_PAGES) else { return 3 };
    let Some((tx, tx_p)) = drv::dma(TX_SLOTS * TX_BUF / 4096) else { return 3 };
    // The chip addresses memory with 32 bits only.
    if (rx_p + (RX_PAGES * 4096) as u64) >> 32 != 0 || (tx_p + (TX_SLOTS * TX_BUF) as u64) >> 32 != 0 {
        Line::new().s("[fail] rtl8139: DMA memory above 4 GiB, which this chip cannot reach").say();
        return 3;
    }
    if !drv::nic_register(mb) { return 4; }
    if rd32(mb + O_MAGIC as u64) != MAGIC { return 4; }
    let mut mac = [0u8; 6];
    for (i, b) in mac.iter_mut().enumerate() { *b = rd8(mb + (O_MAC + i) as u64); }
    let mut hw = Hw { base, rx, rx_p, tx, tx_p, rx_off: 0, tx_i: 0, resets: 0 };
    let m = |o: usize| mb + o as u64;
    let mut epoch = rd32(m(O_EPOCH));
    if !hw.init(mac) { Line::new().s("[fail] rtl8139: the chip did not reset or keep its address").say(); return 5; }
    // The link before READY: the kernel looks at both together.
    let tell_link = |hw: &Hw| { let (up, speed) = hw.link(); wr32(m(O_LINK), up as u32); wr32(m(O_SPEED), speed); };
    tell_link(&hw);
    wr32(m(O_ACK), epoch);
    wr32(m(O_READY), 1);
    Line::new().s("rtl8139: ready, ring 32 KiB, 4 transmit slots").say();
    let mut rest = drv::Rest::new(&dev, 1, 250);
    let (mut idle, mut loops, mut news) = (0u32, 0u32, false);
    let mut frame = [0u8; MAX_FRAME];
    drv::pm_take();
    loop {
        // Acknowledge what is pending (write 1 to clear) before looking at the rings.
        let isr = hw.r16(ISR);
        if isr != 0 { hw.w16(ISR, isr); }
        let pm = drv::pm_check(|| wr32(m(O_READY), 0));
        let e = rd32(m(O_EPOCH));
        if e != epoch || pm.is_some() {
            epoch = e;
            wr32(m(O_READY), 0);
            if !hw.init(mac) { return 5; }
            rest.reset();
            tell_link(&hw);
            wr32(m(O_ACK), e);
            wr32(m(O_READY), 1);
            if let Some(s) = pm { drv::pm_answer(s, true); }
        }
        if isr & (INT_RXOVW | INT_FOVW | INT_RER) != 0 { hw.rx_reset(); }
        let mut work = false;
        // Frames from the kernel to the wire.
        loop {
            let (prod, cons) = (rd32(m(O_TX_PROD)), rd32(m(O_TX_CONS)));
            if prod == cons { break; }
            if prod.wrapping_sub(cons) > SLOTS { wr32(m(O_TX_CONS), prod); break; } // never trust an index
            let slot = mb + (TX_AT + (cons % SLOTS) as usize * SLOT_BYTES) as u64;
            let len = (rd32(slot) as usize).min(1514);
            let mut f = [0u8; 1514];
            for (i, b) in f.iter_mut().enumerate().take(len) { *b = rd8(slot + 8 + i as u64); }
            if !hw.send(&f[..len]) { break; }
            wr32(m(O_TX_CONS), cons.wrapping_add(1));
            work = true;
        }
        // Frames from the wire to the kernel.
        loop {
            let (prod, cons) = (rd32(m(O_RX_PROD)), rd32(m(O_RX_CONS)));
            if prod.wrapping_sub(cons) >= SLOTS { break; } // the kernel is behind: leave the frame in the ring
            match hw.recv(&mut frame) {
                None => break,
                Some(Err(())) => { hw.rx_reset(); break; }
                Some(Ok(n)) => {
                    let slot = mb + (RX_AT + (prod % SLOTS) as usize * SLOT_BYTES) as u64;
                    for (i, b) in frame.iter().enumerate().take(n) { wr8(slot + 8 + i as u64, *b); }
                    wr32(slot, n as u32);
                    wr32(m(O_RX_PROD), prod.wrapping_add(1));
                    work = true;
                    news = true;
                }
            }
        }
        loops = loops.wrapping_add(1);
        if isr & INT_LINK != 0 { news = true; }
        if loops % 256 == 0 || isr & INT_LINK != 0 {
            tell_link(&hw);
            wr32(m(O_HEARTBEAT), rd32(m(O_HEARTBEAT)).wrapping_add(1));
        }
        rest.after(work, &mut idle, &mut news);
    }
}
