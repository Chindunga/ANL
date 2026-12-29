//! PS/2 keyboard and mouse (i8042 controller) driver, running in ring 3.
//!
//! The kernel starts it from the signed copy built into its image and grants it two I/O ports only: 0x60
//! (data) and 0x64 (status and command), each access going through the kernel's `pio` call. It has no
//! configuration space and its DMA memory holds nothing but the mailbox it shares with the kernel.
//!
//! The kernel's IRQ1 and IRQ12 handlers no longer touch the controller: they wake this driver, which reads
//! the bytes waiting in the controller and passes them to the kernel through the input ring of a
//! `sysabi::usb` mailbox (`KIND_PS2`). Keyboard bytes are scancode set 1 (the controller translates), which the
//! kernel decodes; the mouse's packets, of 3 bytes or 4 with a wheel, become `sysabi::usb::Motion` here. The ring is
//! never overwritten: while the kernel is behind, the driver leaves the bytes in the controller, and the devices hold
//! the rest.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::format;
use alloc::string::String;
use aurora_userland::drv::{self, rd32, wr32, wr8};
use aurora_userland::*;
use core::sync::atomic::{fence, Ordering::SeqCst};
#[path = "../pointer.rs"]
#[allow(dead_code)]
mod pointer;
use pointer::Packets;
#[path = "../kbdlights.rs"]
mod kbdlights;
use kbdlights::{Heard, Lights};
entry!(main);
heap!(64 * 1024);

const DATA: u16 = 0x60;
const CMD: u16 = 0x64;
/// The longest pause within a packet. This program may be held up in between, so it is a generous one.
const PACKET_MS: u64 = 500;

fn status() -> u8 { drv::pio_read(CMD, 1).unwrap_or(0xFF) as u8 }
fn wait_write() -> bool { (0..20_000).any(|_| status() & 2 == 0) }
fn wait_read() -> bool { (0..20_000).any(|_| status() & 1 != 0) }
fn cmd(c: u8) { wait_write(); drv::pio_write(CMD, 1, c as u32); }
fn data_out(v: u8) { wait_write(); drv::pio_write(DATA, 1, v as u32); }
fn data_in() -> Option<u8> { if wait_read() { drv::pio_read(DATA, 1).map(|v| v as u8) } else { None } }
fn flush() { for _ in 0..64 { if status() & 1 == 0 { break; } let _ = drv::pio_read(DATA, 1); } }

/// A command to the mouse; true on ACK.
fn aux(v: u8) -> bool { cmd(0xD4); data_out(v); data_in() == Some(0xFA) }

/// Whether the mouse has a wheel: one that has takes three sample rates in a row as the question, says so in its
/// number and sends a fourth byte from then on.
fn wheel() -> bool {
    let asked = [200, 100, 80].iter().all(|&r| aux(0xF3) && aux(r)) && aux(0xF2);
    let is = asked && data_in() == Some(3);
    let _ = aux(0xF3) && aux(100);
    is
}

/// Sets the controller up: interrupts on for both ports, translation to set 1, both clocks running, the
/// mouse streaming. Returns whether there is a keyboard, and the mouse if there is one.
fn bring_up() -> (bool, Option<Packets>) {
    flush();
    cmd(0x20);
    let cfg = data_in().unwrap_or(0x47);
    cmd(0xA8);
    cmd(0x60);
    data_out((cfg | 0x01 | 0x02 | 0x40) & !0x30);
    cmd(0xAE);
    let mouse = if aux(0xF6) { let w = wheel(); aux(0xF4).then(|| Packets::new(w)) } else { None };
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
    fn describe(&self, kbd: bool, mouse: Option<&Packets>) {
        use sysabi::usb::*;
        let mut s = String::new();
        if kbd { s.push_str("i8042 port 1: PS/2 keyboard (scancode set 1)\n"); }
        if let Some(m) = mouse { s.push_str(if m.wheel { "i8042 port 2: PS/2 mouse with a wheel (4-byte packets)\n" } else { "i8042 port 2: PS/2 mouse (3-byte packets)\n" }); }
        let b = s.as_bytes();
        let n = b.len().min(DESC_BYTES);
        for (i, &c) in b[..n].iter().enumerate() { wr8(self.va + (DESC_AT + i) as u64, c); }
        wr32(self.va + O_DESC_LEN as u64, n as u32);
        wr32(self.va + O_DEVICES as u64, kbd as u32 + mouse.is_some() as u32);
    }
}

fn main() -> i32 {
    use sysabi::usb::*;
    heap_init();
    let Some((va, _)) = drv::dma(PAGES) else { say("[fail] ps2: no memory for the mailbox"); return 1 };
    if !drv::usb_register(va) || rd32(va + O_MAGIC as u64) != MAGIC { say("[fail] ps2: the kernel refused the input mailbox"); return 1; }
    wr32(va + O_KIND as u64, KIND_PS2);
    let ring = Ring { va };
    let (kbd, mut mouse) = bring_up();
    if !kbd { say("[warn] ps2: no i8042 controller answers"); }
    ring.describe(kbd, mouse.as_ref());
    say(&format!("[ ok ] ps2: i8042 keyboard{}, served from ring 3 through ports 0x60/0x64", match &mouse { Some(m) if m.wheel => " and mouse with a wheel", Some(_) => " and mouse", None => "; no mouse answered" }));
    let mut seen = rd32(va + O_EPOCH as u64);
    wr32(va + O_ACK as u64, seen);
    fence(SeqCst);
    wr32(va + O_READY as u64, 1);
    let mut loops = 0u32;
    let mut rest = drv::Rest::with(true, 20, 500);
    // When the mouse last sent a byte.
    let mut last = 0u64;
    let mut lights = Lights::new();
    loop {
        // After wake from sleep the kernel moves the epoch: the controller lost its setup.
        let e = rd32(va + O_EPOCH as u64);
        if e != seen {
            seen = e;
            let k;
            (k, mouse) = bring_up();
            lights = Lights::new();
            ring.describe(k, mouse.as_ref());
            wr32(va + O_ACK as u64, seen);
            rest.reset();
            say("[ ok ] resume: PS/2 controller back");
        }
        // Up to 12 scancodes per ring entry, one movement; all in arrival order.
        let mut buf = [0u8; 12];
        let mut n = 0;
        let mut news = false;
        while !ring.full() {
            let s = status();
            if s == 0xFF || s & 1 == 0 { break; }
            let of_mouse = s & 0x20 != 0;
            if n > 0 && of_mouse { ring.push(ROLE_KEYBOARD, &buf[..n]); n = 0; if ring.full() { break; } }
            let Some(b) = drv::pio_read(DATA, 1) else { break };
            news = true;
            if of_mouse {
                // The bytes of one packet follow each other at once: after a pause this one starts another.
                let now = uptime_ms();
                let Some(m) = &mut mouse else { continue };
                if now.saturating_sub(last) > PACKET_MS { m.restart(); }
                last = now;
                if let Some(m) = m.push(b as u8) { ring.push(ROLE_MOUSE, &m.record()); }
                continue;
            }
            match lights.heard(b as u8, uptime_ms()) {
                Heard::Key => {}
                Heard::Answer(next) => { if let Some(b) = next { data_out(b); } continue; }
            }
            buf[n] = b as u8;
            n += 1;
            if n == buf.len() { ring.push(ROLE_KEYBOARD, &buf[..n]); n = 0; }
        }
        if n > 0 { ring.push(ROLE_KEYBOARD, &buf[..n]); }
        if let Some(b) = lights.want(rd32(va + O_LIGHTS as u64), uptime_ms()) { data_out(b); }
        loops = loops.wrapping_add(1);
        if loops % 64 == 0 { wr32(va + O_HEARTBEAT as u64, loops); }
        // IRQ1 and IRQ12 cut this short. Until one was seen to do so, it looks 50 times a second.
        if ring.full() { sleep(20); } else { rest.pass_within(news, false, if lights.busy() { 20 } else { u64::MAX }); }
    }
}
