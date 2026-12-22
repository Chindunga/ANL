//! COM1 16550 UART driver (polling).
use x86_64::instructions::port::Port;

const COM1: u16 = 0x3F8;

pub fn init() {
    unsafe {
        Port::<u8>::new(COM1 + 1).write(0x00); // no UART interrupts
        Port::<u8>::new(COM1 + 3).write(0x80); // DLAB
        Port::<u8>::new(COM1).write(0x01);     // 115200 baud
        Port::<u8>::new(COM1 + 1).write(0x00);
        Port::<u8>::new(COM1 + 3).write(0x03); // 8N1
        Port::<u8>::new(COM1 + 2).write(0xC7); // FIFO
        Port::<u8>::new(COM1 + 4).write(0x0B);
    }
}

fn put(b: u8) {
    unsafe {
        let mut lsr = Port::<u8>::new(COM1 + 5);
        let mut spins = 0u32;
        while lsr.read() & 0x20 == 0 && spins < 100_000 { spins += 1; }
        Port::<u8>::new(COM1).write(b);
    }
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
