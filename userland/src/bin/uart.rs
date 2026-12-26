//! 16550A serial port (COM2) driver, running in ring 3.
//!
//! The kernel keeps COM1 for its own log and starts this driver, from the signed copy built into its image,
//! when a 16550-compatible chip answers at 0x2F8. Its grant is the port's eight I/O addresses. Bytes to send come
//! through the transmit ring of a `sysabi::chr` mailbox and received bytes go into its receive ring; the line
//! runs at 115200 baud, 8 data bits, no parity, one stop bit, with the 16-byte FIFOs on. With `MODE_LOOPBACK`
//! the chip's internal loopback is turned on, so what is sent comes straight back (`serial test`).
//! The chip's interrupt (line 3) wakes the driver when bytes arrive; until it was seen to do so, and in loopback, which
//! cuts it off, the driver looks 100 times a second.
#![no_std]
#![no_main]
use aurora_userland::drv::{self, rd32, wr32, wr8};
use aurora_userland::*;
use sysabi::chr::*;
entry!(main);

const BASE: u16 = 0x2F8;
const THR: u16 = BASE; // transmit holding / receive buffer / divisor low
const IER: u16 = BASE + 1;
const FCR: u16 = BASE + 2;
const LCR: u16 = BASE + 3;
const MCR: u16 = BASE + 4;
const LSR: u16 = BASE + 5;
const SCR: u16 = BASE + 7;
// Line status: data ready, overrun, parity, framing, break, transmit holding empty.
const LSR_DR: u32 = 1 << 0;
const LSR_ERRORS: u32 = 0b1_1110;
const LSR_THRE: u32 = 1 << 5;

fn rd(p: u16) -> u32 { drv::pio_read(p, 1).unwrap_or(0xFF) }
fn wr(p: u16, v: u32) { drv::pio_write(p, 1, v); }

/// 115200 8N1, FIFOs on and cleared, an interrupt for received bytes, DTR and RTS on; `loopback` for the
/// self-test. False if the scratch register does not hold a value (no chip).
fn init(loopback: bool) -> bool {
    wr(SCR, 0x5A);
    if rd(SCR) != 0x5A { return false; }
    wr(IER, 0);
    wr(LCR, 0x80);
    wr(THR, 1);
    wr(IER, 0);
    wr(LCR, 0x03);
    wr(FCR, 0xC7);
    wr(MCR, 0x03 | if loopback { 0x10 } else { 0x08 });
    // Drain whatever was waiting.
    for _ in 0..64 { if rd(LSR) & LSR_DR == 0 { break; } rd(THR); }
    wr(IER, 1);
    true
}

fn main() -> i32 {
    let Some((mb, _)) = drv::dma(PAGES) else { return 3 };
    if !drv::chr_register(mb) || rd32(mb + O_MAGIC as u64) != MAGIC { Line::new().s("[fail] uart: the kernel refused the mailbox").say(); return 4; }
    let m = |o: usize| mb + o as u64;
    let mut mode = rd32(m(O_MODE));
    if !init(mode & MODE_LOOPBACK != 0) { Line::new().s("[fail] uart: no 16550 at 0x2f8").say(); return 5; }
    let mut epoch = rd32(m(O_EPOCH));
    wr32(m(O_KIND), KIND_UART);
    wr32(m(O_ACK), epoch);
    wr32(m(O_READY), 1);
    Line::new().s("uart: COM2 at 0x2f8 ready, 115200 8N1, FIFO").say();
    let mut idle = 0u32;
    let mut rest = drv::Rest::with(drv::dev().is_some_and(|d| d.interrupts()), 10, 500);
    let mut heard = false;
    loop {
        let (e, md) = (rd32(m(O_EPOCH)), rd32(m(O_MODE)));
        if e != epoch || md != mode { epoch = e; mode = md; init(mode & MODE_LOOPBACK != 0); rest.reset(); wr32(m(O_ACK), e); }
        let mut work = false;
        // Received bytes first, so the FIFO does not overrun while sending.
        loop {
            let lsr = rd(LSR);
            if lsr & LSR_ERRORS != 0 { wr32(m(O_ERRORS), rd32(m(O_ERRORS)).wrapping_add(1)); }
            if lsr & LSR_DR == 0 { break; }
            let (prod, cons) = (rd32(m(O_RX_PROD)), rd32(m(O_RX_CONS)));
            if prod.wrapping_sub(cons) >= RX_BYTES as u32 { break; } // the kernel is behind: leave it in the FIFO
            let b = rd(THR) as u8;
            wr8(mb + (RX_AT + prod as usize % RX_BYTES) as u64, b);
            wr32(m(O_RX_PROD), prod.wrapping_add(1));
            (work, heard) = (true, true);
        }
        let (prod, mut cons) = (rd32(m(O_TX_PROD)), rd32(m(O_TX_CONS)));
        if prod.wrapping_sub(cons) > TX_BYTES as u32 { cons = prod; }
        // Up to one FIFO's worth each time the holding register is empty.
        if cons != prod && rd(LSR) & LSR_THRE != 0 {
            for _ in 0..16 {
                if cons == prod { break; }
                wr(THR, drv::rd8(mb + (TX_AT + cons as usize % TX_BYTES) as u64) as u32);
                cons = cons.wrapping_add(1);
            }
            work = true;
        }
        wr32(m(O_TX_CONS), cons);
        wr32(m(O_STATUS), rd(LSR));
        if work { idle = 0; if core::mem::take(&mut heard) { rest.pass(true, true); ring_kernel(); } }
        else if idle < 50 { idle += 1; yield_now(); }
        // Something still to send, or bytes left in the chip for want of room: nothing says when to go on.
        else if cons != prod || rd(LSR) & LSR_DR != 0 { sleep(10); }
        else { rest.pass(false, false); }
    }
}
