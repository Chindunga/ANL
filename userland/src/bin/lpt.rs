//! Parallel printer port (LPT1, IEEE 1284 compatibility mode) driver, running in ring 3.
//!
//! The kernel starts it from the signed copy built into its image when a port answers at 0x378, and grants it
//! the port's eight I/O addresses and nothing else. Bytes to print come from the kernel through the transmit
//! ring of a `sysabi::chr` mailbox; the driver hands each one to the printer with the classic handshake (wait
//! until the printer is not busy, put the byte on the data lines, pulse STROBE) and reports the printer's status
//! (busy, paper out, error, selected) back. A printer that stays busy for 10 s counts as an error and the byte
//! is retried, so the kernel's queue simply waits.
#![no_std]
#![no_main]
use aurora_userland::drv::{self, rd32, wr32};
use aurora_userland::*;
use sysabi::chr::*;
entry!(main);

const BASE: u16 = 0x378;
const DATA: u16 = BASE;
const STATUS: u16 = BASE + 1;
const CONTROL: u16 = BASE + 2;
// Control register: STROBE (bit 0, inverted on the wire), INIT (bit 2, active low), SELECT IN (bit 3).
const STROBE: u32 = 1 << 0;
const INIT_N: u32 = 1 << 2;
const SELECT_IN: u32 = 1 << 3;

fn status() -> u32 { drv::pio_read(STATUS, 1).unwrap_or(0xFF) & 0xF8 }
fn control(v: u32) { drv::pio_write(CONTROL, 1, v); }

/// Resets the printer (INIT low for a moment) and selects it.
fn init() {
    control(SELECT_IN);
    for _ in 0..2000 { core::hint::spin_loop(); }
    control(SELECT_IN | INIT_N);
}

/// One byte to the printer: false if it stayed busy for `ms`.
fn put(b: u8, ms: u64) -> bool {
    let t0 = uptime_ms();
    while status() & LPT_BUSY_N == 0 {
        if uptime_ms() > t0 + ms { return false; }
        yield_now();
    }
    drv::pio_write(DATA, 1, b as u32);
    control(SELECT_IN | INIT_N | STROBE);
    for _ in 0..50 { core::hint::spin_loop(); }
    control(SELECT_IN | INIT_N);
    true
}

fn main() -> i32 {
    let Some((mb, _)) = drv::dma(PAGES) else { return 3 };
    if !drv::chr_register(mb) || rd32(mb + O_MAGIC as u64) != MAGIC { Line::new().s("[fail] lpt: the kernel refused the mailbox").say(); return 4; }
    let m = |o: usize| mb + o as u64;
    init();
    let mut epoch = rd32(m(O_EPOCH));
    wr32(m(O_KIND), KIND_LPT);
    wr32(m(O_STATUS), status());
    wr32(m(O_ACK), epoch);
    wr32(m(O_READY), 1);
    Line::new().s("lpt: LPT1 at 0x378 ready, status ").hex(status() as u64).say();
    let mut idle = 0u32;
    loop {
        let e = rd32(m(O_EPOCH));
        if e != epoch { epoch = e; init(); wr32(m(O_ACK), e); }
        let mut work = false;
        let (prod, mut cons) = (rd32(m(O_TX_PROD)), rd32(m(O_TX_CONS)));
        // Never trust an index: a producer more than a ring ahead resets the ring.
        if prod.wrapping_sub(cons) > TX_BYTES as u32 { cons = prod; wr32(m(O_TX_CONS), cons); }
        while cons != prod {
            let b = drv::rd8(mb + (TX_AT + cons as usize % TX_BYTES) as u64);
            if !put(b, 10_000) { wr32(m(O_ERRORS), rd32(m(O_ERRORS)).wrapping_add(1)); break; }
            cons = cons.wrapping_add(1);
            // Publish progress every so often so the kernel can queue more.
            if cons % 256 == 0 { wr32(m(O_TX_CONS), cons); }
            work = true;
        }
        wr32(m(O_TX_CONS), cons);
        wr32(m(O_STATUS), status());
        if work { idle = 0; } else if idle < 50 { idle += 1; yield_now(); } else { sleep(500); } // (the kernel wakes it when it has something to print)
    }
}
