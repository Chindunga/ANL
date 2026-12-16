//! PS/2 mouse on the i8042 auxiliary port. The ring-3 `ps2` driver passes raw
//! bytes on (`ups2`); the main loop assembles 3-byte packets.
use crate::klock::Mutex;

const CAP: usize = 256;
struct Ring { buf: [u8; CAP], head: usize, tail: usize }
static RAW: Mutex<Ring> = Mutex::new(Ring { buf: [0; CAP], head: 0, tail: 0 });
static PKT: Mutex<([u8; 3], usize)> = Mutex::new(([0; 3], 0));

/// One byte from the ring-3 PS/2 driver (see `ups2`).
pub fn push(b: u8) {
    let mut r = RAW.lock();
    let next = (r.head + 1) % CAP;
    if next != r.tail { let h = r.head; r.buf[h] = b; r.head = next; }
}

fn pop_raw() -> Option<u8> {
    x86_64::instructions::interrupts::without_interrupts(|| {
        let mut r = RAW.lock();
        if r.head == r.tail { return None; }
        let v = r.buf[r.tail];
        r.tail = (r.tail + 1) % CAP;
        Some(v)
    })
}

/// (dx, dy screen-down-positive, left button)
pub fn pop_packet() -> Option<(i32, i32, bool)> {
    let mut p = PKT.lock();
    while let Some(b) = pop_raw() {
        if p.1 == 0 && b & 0x08 == 0 { continue; } // resync: byte 0 always has bit 3
        let i = p.1; p.0[i] = b; p.1 += 1;
        if p.1 == 3 {
            p.1 = 0;
            let f = p.0[0];
            if f & 0xC0 != 0 { continue; } // overflow
            let dx = p.0[1] as i32 - if f & 0x10 != 0 { 256 } else { 0 };
            let dy = p.0[2] as i32 - if f & 0x20 != 0 { 256 } else { 0 };
            return Some((dx, -dy, f & 1 != 0));
        }
    }
    None
}
