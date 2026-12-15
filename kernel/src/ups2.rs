//! The PS/2 keyboard and mouse, served by the ring-3 `ps2` driver.
//!
//! The driver is granted the i8042's two ports (see `udrv::start_ps2`); IRQ1 and IRQ12 only wake it. It hands
//! the raw controller bytes to the kernel through the input ring of a `sysabi::usb` mailbox (`KIND_PS2`), and
//! `poll` feeds them to `keyboard` (scancode set 1) and `mouse` (3-byte packets), which decode them. The kernel
//! reads fixed-size entries only and takes at most 12 bytes from each, so a bad driver can send wrong keys but
//! reach nothing else; a driver that crashes is restarted by `udrv` and sets the controller up again.
use crate::proc::sysabi::usb::*;
use core::sync::atomic::{fence, Ordering};

fn rd32(b: u64, o: usize) -> u32 { unsafe { core::ptr::read_volatile((b + o as u64) as *const u32) } }
fn wr32(b: u64, o: usize, v: u32) { unsafe { core::ptr::write_volatile((b + o as u64) as *mut u32, v) } }
fn rd8(b: u64, o: usize) -> u8 { unsafe { core::ptr::read_volatile((b + o as u64) as *const u8) } }

/// Whether the driver has registered its mailbox and set the controller up.
pub fn ready() -> bool {
    crate::udrv::ps2_with(|u, _| rd32(u, O_MAGIC) == MAGIC && rd32(u, O_READY) == 1).unwrap_or(false)
}

/// Devices the driver found (keyboard, mouse).
pub fn devices() -> usize {
    crate::udrv::ps2_with(|u, _| (rd32(u, O_DEVICES) as usize).min(2)).unwrap_or(0)
}

/// Moves the bytes the driver passed on into the keyboard and mouse queues; returns how many.
pub fn poll() -> usize {
    crate::udrv::ps2_with(|u, _| {
        if rd32(u, O_MAGIC) != MAGIC { return 0; }
        let head = rd32(u, O_EV_HEAD);
        let mut tail = rd32(u, O_EV_TAIL);
        // A driver that claims more than a ring's worth is wrong; skip to what the ring can hold.
        if head.wrapping_sub(tail) > EV_SLOTS as u32 { tail = head.wrapping_sub(EV_SLOTS as u32); }
        fence(Ordering::SeqCst);
        let mut n = 0;
        while tail != head {
            let e = EV_AT + (tail as usize % EV_SLOTS) * EV_BYTES;
            let role = rd8(u, e);
            let len = (rd8(u, e + 1) as usize).min(EV_BYTES - 4);
            for i in 0..len {
                let b = rd8(u, e + 4 + i);
                match role { ROLE_KEYBOARD => crate::keyboard::push(b), ROLE_MOUSE => crate::mouse::push(b), _ => {} }
            }
            n += len;
            tail = tail.wrapping_add(1);
        }
        wr32(u, O_EV_TAIL, tail);
        n
    }).unwrap_or(0)
}

/// After wake from sleep: the driver sets the controller up again.
pub fn resume() {
    crate::udrv::ps2_with(|u, pid| { wr32(u, O_EPOCH, rd32(u, O_EPOCH).wrapping_add(1)); crate::proc::nudge(pid); });
}
