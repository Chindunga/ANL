//! PS/2 mouse on the i8042 auxiliary port (IRQ12). Raw bytes are queued by
//! the interrupt handler; the main loop assembles 3-byte packets.
use spin::Mutex;
use x86_64::instructions::port::Port;

const CAP: usize = 256;
struct Ring { buf: [u8; CAP], head: usize, tail: usize }
static RAW: Mutex<Ring> = Mutex::new(Ring { buf: [0; CAP], head: 0, tail: 0 });
static PKT: Mutex<([u8; 3], usize)> = Mutex::new(([0; 3], 0));

fn wait_write() { let mut n = 0; while unsafe { Port::<u8>::new(0x64).read() } & 2 != 0 && n < 100_000 { n += 1; } }
fn wait_read() -> bool { let mut n = 0; while unsafe { Port::<u8>::new(0x64).read() } & 1 == 0 { n += 1; if n > 100_000 { return false; } } true }
fn cmd(c: u8) { wait_write(); unsafe { Port::<u8>::new(0x64).write(c) } }
fn data_out(v: u8) { wait_write(); unsafe { Port::<u8>::new(0x60).write(v) } }
fn data_in() -> Option<u8> { if wait_read() { Some(unsafe { Port::<u8>::new(0x60).read() }) } else { None } }

fn aux(v: u8) -> bool { cmd(0xD4); data_out(v); data_in() == Some(0xFA) }

/// Enables the aux port, its interrupt, and streaming. Returns true on ACK.
pub fn init() -> bool {
    cmd(0xA8);
    cmd(0x20);
    let cfg = data_in().unwrap_or(0x47);
    cmd(0x60);
    data_out((cfg | 0x02) & !0x20);
    let a = aux(0xF6);
    let b = aux(0xF4);
    a && b
}

/// Called from IRQ12 (and from IRQ1 if the controller reports aux data).
pub fn irq() {
    let b = unsafe { Port::<u8>::new(0x60).read() };
    push(b);
}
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
