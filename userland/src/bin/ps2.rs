//! PS/2 keyboard and mouse (i8042 controller) driver, running in ring 3.
//!
//! The kernel starts it from the signed copy built into its image and grants it two I/O ports only: 0x60
//! (data) and 0x64 (status and command), each access going through the kernel's `pio` call. It has no
//! configuration space and its DMA memory holds nothing but the mailbox it shares with the kernel.
//!
//! The kernel's IRQ1 and IRQ12 handlers no longer touch the controller: they wake this driver, which reads
//! the bytes waiting in the controller and passes them, raw, to the kernel through the input ring of a
//! `sysabi::usb` mailbox (`KIND_PS2`). Keyboard bytes are scancode set 1 (the controller translates);
//! mouse bytes are 3-byte packets. The kernel decodes both. The ring is never overwritten: while the
//! kernel is behind, the driver leaves the bytes in the controller, and the devices hold the rest.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::format;
use alloc::string::String;
use aurora_userland::drv::{self, rd32, wr32, wr8};
use aurora_userland::*;
use core::sync::atomic::{fence, Ordering::SeqCst};
entry!(main);
heap!(64 * 1024);

const DATA: u16 = 0x60;
const CMD: u16 = 0x64;

fn status() -> u8 { drv::pio_read(CMD, 1).unwrap_or(0xFF) as u8 }
fn wait_write() -> bool { (0..20_000).any(|_| status() & 2 == 0) }
fn wait_read() -> bool { (0..20_000).any(|_| status() & 1 != 0) }
fn cmd(c: u8) { wait_write(); drv::pio_write(CMD, 1, c as u32); }
fn data_out(v: u8) { wait_write(); drv::pio_write(DATA, 1, v as u32); }
fn data_in() -> Option<u8> { if wait_read() { drv::pio_read(DATA, 1).map(|v| v as u8) } else { None } }
fn flush() { for _ in 0..64 { if status() & 1 == 0 { break; } let _ = drv::pio_read(DATA, 1); } }

/// A command to the mouse; true on ACK.
fn aux(v: u8) -> bool { cmd(0xD4); data_out(v); data_in() == Some(0xFA) }

/// Sets the controller up: interrupts on for both ports, translation to set 1, both clocks running, the
/// mouse streaming at its defaults. Returns (keyboard, mouse) presence.
fn bring_up() -> (bool, bool) {
    flush();
    cmd(0x20);
    let cfg = data_in().unwrap_or(0x47);
    cmd(0xA8);
    cmd(0x60);
    data_out((cfg | 0x01 | 0x02 | 0x40) & !0x30);
    cmd(0xAE);
    let mouse = aux(0xF6) && aux(0xF4);
    flush();
    // The status register reads 0xFF where there is no controller at all.
    (status() != 0xFF, mouse)
}

struct Ring { va: u64 }

impl Ring {
    fn full(&self) -> bool {
        use sysabi::usb::*;
        let head = rd32(self.va + O_EV_HEAD as u64);
        let tail = rd32(self.va + O_EV_TAIL as u64);
        head.wrapping_sub(tail) >= EV_SLOTS as u32
    }
    fn push(&self, role: u8, bytes: &[u8]) {
        use sysabi::usb::*;
        let head = rd32(self.va + O_EV_HEAD as u64);
        let e = self.va + (EV_AT + (head as usize % EV_SLOTS) * EV_BYTES) as u64;
        wr8(e, role);
        wr8(e + 1, bytes.len() as u8);
        for (i, &b) in bytes.iter().enumerate() { wr8(e + 4 + i as u64, b); }
        fence(SeqCst);
        wr32(self.va + O_EV_HEAD as u64, head.wrapping_add(1));
    }
    fn describe(&self, kbd: bool, mouse: bool) {
        use sysabi::usb::*;
        let mut s = String::new();
        if kbd { s.push_str("i8042 port 1: PS/2 keyboard (scancode set 1)\n"); }
        if mouse { s.push_str("i8042 port 2: PS/2 mouse (3-byte packets)\n"); }
        let b = s.as_bytes();
        let n = b.len().min(DESC_BYTES);
        for (i, &c) in b[..n].iter().enumerate() { wr8(self.va + (DESC_AT + i) as u64, c); }
        wr32(self.va + O_DESC_LEN as u64, n as u32);
        wr32(self.va + O_DEVICES as u64, kbd as u32 + mouse as u32);
    }
}

fn main() -> i32 {
    use sysabi::usb::*;
    heap_init();
    let Some((va, _)) = drv::dma(PAGES) else { say("[fail] ps2: no memory for the mailbox"); return 1 };
    if !drv::usb_register(va) || rd32(va + O_MAGIC as u64) != MAGIC { say("[fail] ps2: the kernel refused the input mailbox"); return 1; }
    wr32(va + O_KIND as u64, KIND_PS2);
    let ring = Ring { va };
    let (kbd, mouse) = bring_up();
    if !kbd { say("[warn] ps2: no i8042 controller answers"); }
    ring.describe(kbd, mouse);
    say(&format!("[ ok ] ps2: i8042 keyboard{}, served from ring 3 through ports 0x60/0x64", if mouse { " and mouse" } else { "; no mouse answered" }));
    let mut seen = rd32(va + O_EPOCH as u64);
    wr32(va + O_ACK as u64, seen);
    fence(SeqCst);
    wr32(va + O_READY as u64, 1);
    let mut loops = 0u32;
    loop {
        // After wake from sleep the kernel moves the epoch: the controller lost its setup.
        let e = rd32(va + O_EPOCH as u64);
        if e != seen {
            seen = e;
            let (k, m) = bring_up();
            ring.describe(k, m);
            wr32(va + O_ACK as u64, seen);
            say("[ ok ] resume: PS/2 controller back");
        }
        // Up to 12 bytes per ring entry and role, in arrival order.
        let mut buf = [0u8; 12];
        let mut n = 0;
        let mut role = 0u8;
        while !ring.full() {
            let s = status();
            if s == 0xFF || s & 1 == 0 { break; }
            let r = if s & 0x20 != 0 { ROLE_MOUSE } else { ROLE_KEYBOARD };
            if n > 0 && r != role { ring.push(role, &buf[..n]); n = 0; if ring.full() { break; } }
            let Some(b) = drv::pio_read(DATA, 1) else { break };
            role = r;
            buf[n] = b as u8;
            n += 1;
            if n == buf.len() { ring.push(role, &buf[..n]); n = 0; }
        }
        if n > 0 { ring.push(role, &buf[..n]); }
        loops = loops.wrapping_add(1);
        if loops % 64 == 0 { wr32(va + O_HEARTBEAT as u64, loops); }
        // IRQ1 and IRQ12 cut this short.
        sleep(20);
    }
}
