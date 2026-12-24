//! COM1 16550 UART driver (polling).
use crate::arch::cpu::{in8, out8};

const COM1: u16 = 0x3F8;

pub fn init() {
    out8(COM1 + 1, 0x00); // no UART interrupts
    out8(COM1 + 3, 0x80); // DLAB
    out8(COM1, 0x01);     // 115200 baud
    out8(COM1 + 1, 0x00);
    out8(COM1 + 3, 0x03); // 8N1
    out8(COM1 + 2, 0xC7); // FIFO
    out8(COM1 + 4, 0x0B);
}

fn put(b: u8) {
    let mut spins = 0u32;
    while in8(COM1 + 5) & 0x20 == 0 && spins < 100_000 { spins += 1; }
    out8(COM1, b);
}

/// Held while one line goes out, so lines from different CPUs do not interleave byte by byte.
static LINE: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

pub fn write_line(s: &str) {
    use core::sync::atomic::Ordering::{Acquire, Relaxed, Release};
    x86_64::instructions::interrupts::without_interrupts(|| {
        // Bounded: a CPU that stopped while holding the line (a panic, a fault in a handler) cannot silence the rest.
        let mut spins = 0u32;
        while LINE.compare_exchange_weak(false, true, Acquire, Relaxed).is_err() && spins < 20_000_000 {
            spins += 1;
            core::hint::spin_loop();
        }
        for b in s.bytes() { put(b); }
        put(b'\r');
        put(b'\n');
        LINE.store(false, Release);
    });
}
