//! What the ring-3 PS/2 driver says the mouse did (`ups2`), until the main loop takes it.
use crate::klock::Mutex;
use crate::proc::sysabi::usb::Motion;

const CAP: usize = 256;
struct Ring { buf: [[u8; 8]; CAP], head: usize, tail: usize }
static MOTION: Mutex<Ring> = Mutex::new(Ring { buf: [[0; 8]; CAP], head: 0, tail: 0 });

/// One record of the driver's. When the main loop is a whole ring behind, the newest are dropped.
pub fn push(r: [u8; 8]) {
    let mut m = MOTION.lock();
    let next = (m.head + 1) % CAP;
    if next != m.tail { let h = m.head; m.buf[h] = r; m.head = next; }
}

pub fn pop() -> Option<Motion> {
    let mut m = MOTION.lock();
    if m.head == m.tail { return None; }
    let r = m.buf[m.tail];
    m.tail = (m.tail + 1) % CAP;
    Some(Motion::parse(&r))
}
