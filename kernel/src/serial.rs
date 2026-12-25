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

///
/// Programs, files and devices name things that end up in here. A line break in one could make a line that looks like
/// the kernel's own, so what follows it is marked as belonging to the line before; other control characters (which
/// could steer the terminal the log is read on) are shown as `?`.
pub fn write_line(s: &str) {
    use core::sync::atomic::Ordering::{Acquire, Relaxed, Release};
    x86_64::instructions::interrupts::without_interrupts(|| {
        // Bounded: a CPU that stopped while holding the line (a panic, a fault in a handler) cannot silence the rest.
        let mut spins = 0u32;
        while LINE.compare_exchange_weak(false, true, Acquire, Relaxed).is_err() && spins < 20_000_000 {
            spins += 1;
            core::hint::spin_loop();
        }
        for c in s.chars() {
            match c {
                '\n' => for b in *b"\r\n  | " { put(b); },
                c if c.is_control() && c != '\t' => put(b'?'),
                c => for &b in c.encode_utf8(&mut [0; 4]).as_bytes() { put(b); },
            }
        }
        put(b'\r');
        put(b'\n');
        LINE.store(false, Release);
    });
}
