//! Legacy character devices, served by ring-3 drivers: the parallel printer port (LPT1, driver `lpt`) and the
//! second serial port (COM2, driver `uart`; COM1 stays the kernel's own log).
//!
//! Each driver is granted its port's eight I/O addresses and nothing else (see `udrv::start_chr`), and talks to
//! the kernel through a `sysabi::chr` mailbox: a transmit ring the kernel fills and the driver drains, a receive
//! ring the other way round, and a few status words. The kernel holds what is waiting to be printed or sent in
//! its own queue (at most `QUEUE_MAX` bytes per device) and moves it into the transmit ring as the driver frees
//! room, on every pass of the main loop. Every index the driver writes is checked against the ring sizes, so a
//! broken driver can garble its own device's bytes but reach nothing else.
use crate::proc::sysabi::chr::*;
use crate::udrv::{chr_with, COM2_BDF, LPT_BDF};
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{fence, Ordering};

/// Bytes waiting in the kernel for one device, at most.
pub const QUEUE_MAX: usize = 4 << 20;

fn rd32(b: u64, o: usize) -> u32 { unsafe { core::ptr::read_volatile((b + o as u64) as *const u32) } }
fn wr32(b: u64, o: usize, v: u32) { unsafe { core::ptr::write_volatile((b + o as u64) as *mut u32, v) } }
fn rd8(b: u64, o: usize) -> u8 { unsafe { core::ptr::read_volatile((b + o as u64) as *const u8) } }
fn wr8(b: u64, o: usize, v: u8) { unsafe { core::ptr::write_volatile((b + o as u64) as *mut u8, v) } }

struct Dev { queue: VecDeque<u8>, sent: u64, jobs: u32 }
static DEVS: crate::klock::Mutex<[Dev; 2]> = crate::klock::Mutex::new([Dev { queue: VecDeque::new(), sent: 0, jobs: 0 }, Dev { queue: VecDeque::new(), sent: 0, jobs: 0 }]);
fn slot(bdf: (u8, u8, u8)) -> usize { if bdf == LPT_BDF { 0 } else { 1 } }

/// Whether the driver for `bdf` has registered its mailbox and set its port up.
pub fn ready(bdf: (u8, u8, u8)) -> bool {
    chr_with(bdf, |u, _| rd32(u, O_MAGIC) == MAGIC && rd32(u, O_READY) == 1).unwrap_or(false)
}

/// Whether a chip answers at the printer port: the data latch reads back what was written.
pub fn lpt_present() -> bool {
    use x86_64::instructions::port::Port;
    let mut data = Port::<u8>::new(crate::udrv::LPT_PORT as u16);
    unsafe {
        data.write(0xA5);
        let a = data.read();
        data.write(0x5A);
        let b = data.read();
        data.write(0);
        a == 0xA5 && b == 0x5A
    }
}

/// Whether a 16550-compatible chip answers at COM2: its scratch register holds a value.
pub fn com2_present() -> bool {
    use x86_64::instructions::port::Port;
    let mut scr = Port::<u8>::new(crate::udrv::COM2_PORT as u16 + 7);
    unsafe {
        scr.write(0xA5);
        let a = scr.read();
        scr.write(0x5A);
        let b = scr.read();
        a == 0xA5 && b == 0x5A
    }
}

/// Queues `data` for the device; Err if no driver is ready or the queue would pass `QUEUE_MAX`.
pub fn queue(bdf: (u8, u8, u8), data: &[u8]) -> Result<usize, String> {
    if !ready(bdf) { return Err(String::from("the port's driver is not running")); }
    let n = {
        let mut devs = DEVS.lock();
        let d = &mut devs[slot(bdf)];
        if d.queue.len() + data.len() > QUEUE_MAX { return Err(format!("the queue is full ({} KiB waiting)", d.queue.len() / 1024)); }
        d.queue.extend(data.iter().copied());
        d.jobs += 1;
        d.queue.len()
    };
    pump();
    Ok(n)
}

/// Moves queued bytes into each driver's transmit ring as room frees up, and wakes the driver when it has work.
pub fn pump() {
    for bdf in [LPT_BDF, COM2_BDF] {
        let mut devs = DEVS.lock();
        let d = &mut devs[slot(bdf)];
        if d.queue.is_empty() { continue; }
        let moved = chr_with(bdf, |u, pid| {
            if rd32(u, O_MAGIC) != MAGIC || rd32(u, O_READY) != 1 { return 0; }
            let prod = rd32(u, O_TX_PROD);
            let cons = rd32(u, O_TX_CONS);
            let used = prod.wrapping_sub(cons);
            // A consumer index past the producer, or more than a ring behind it, is the driver's error: wait.
            if used > TX_BYTES as u32 { return 0; }
            let room = TX_BYTES - used as usize;
            let n = room.min(d.queue.len());
            for i in 0..n {
                let b = d.queue.pop_front().unwrap_or(0);
                wr8(u, TX_AT + (prod.wrapping_add(i as u32) as usize % TX_BYTES), b);
            }
            fence(Ordering::SeqCst);
            wr32(u, O_TX_PROD, prod.wrapping_add(n as u32));
            if n > 0 { crate::proc::nudge(pid); }
            n
        }).unwrap_or(0);
        d.sent += moved as u64;
    }
}

/// Bytes the device received, up to `max` (serial port only).
pub fn read(bdf: (u8, u8, u8), max: usize) -> Vec<u8> {
    chr_with(bdf, |u, _| {
        let mut out = Vec::new();
        if rd32(u, O_MAGIC) != MAGIC { return out; }
        let prod = rd32(u, O_RX_PROD);
        let mut cons = rd32(u, O_RX_CONS);
        if prod.wrapping_sub(cons) > RX_BYTES as u32 { cons = prod.wrapping_sub(RX_BYTES as u32); }
        fence(Ordering::SeqCst);
        while cons != prod && out.len() < max {
            out.push(rd8(u, RX_AT + cons as usize % RX_BYTES));
            cons = cons.wrapping_add(1);
        }
        wr32(u, O_RX_CONS, cons);
        out
    }).unwrap_or_default()
}

/// What the driver reports: port status, errors, plus bytes still waiting (kernel queue and ring).
pub struct Status { pub status: u32, pub errors: u32, pub waiting: usize, pub sent: u64, pub jobs: u32, pub pid: u32 }
pub fn status(bdf: (u8, u8, u8)) -> Option<Status> {
    let (status, errors, ring, pid) = chr_with(bdf, |u, pid| {
        let used = rd32(u, O_TX_PROD).wrapping_sub(rd32(u, O_TX_CONS)).min(TX_BYTES as u32) as usize;
        (rd32(u, O_STATUS) & 0xFF, rd32(u, O_ERRORS), used, pid)
    })?;
    let d = DEVS.lock();
    let d = &d[slot(bdf)];
    Some(Status { status, errors, waiting: d.queue.len() + ring, sent: d.sent.saturating_sub(ring as u64), jobs: d.jobs, pid })
}

/// Sets the driver's mode (`MODE_LOOPBACK` for the serial self-test, 0 for normal) and waits until it has set
/// the chip up again; false if it did not within about a second.
pub fn set_mode(bdf: (u8, u8, u8), mode: u32) -> bool {
    // A machine with one CPU runs the driver only when the timer can preempt this wait.
    if !x86_64::instructions::interrupts::are_enabled() && crate::smp::online() < 2 { return false; }
    let Some(epoch) = chr_with(bdf, |u, pid| {
        let e = rd32(u, O_EPOCH).wrapping_add(1);
        wr32(u, O_MODE, mode);
        fence(Ordering::SeqCst);
        wr32(u, O_EPOCH, e);
        crate::proc::nudge(pid);
        e
    }) else { return false };
    let t0 = crate::arch::idt::TICKS.load(Ordering::Relaxed);
    while crate::arch::idt::TICKS.load(Ordering::Relaxed) < t0 + 100 {
        if chr_with(bdf, |u, _| rd32(u, O_ACK) == epoch).unwrap_or(false) { return true; }
        core::hint::spin_loop();
    }
    false
}

/// The serial self-test: turns the chip's internal loopback on, sends a pattern, checks that the same bytes come
/// back, and turns loopback off again. Answers what happened.
pub fn loopback_test() -> Result<String, String> {
    const PATTERN: &[u8] = b"AuroraOS serial loopback 0123456789 \x00\xff";
    if !ready(COM2_BDF) { return Err(String::from("the COM2 driver is not running")); }
    let _ = read(COM2_BDF, RX_BYTES);
    if !set_mode(COM2_BDF, MODE_LOOPBACK) { return Err(String::from("the driver did not turn loopback on")); }
    let r = (|| {
        queue(COM2_BDF, PATTERN)?;
        let t0 = crate::arch::idt::TICKS.load(Ordering::Relaxed);
        let mut got = Vec::new();
        while got.len() < PATTERN.len() && crate::arch::idt::TICKS.load(Ordering::Relaxed) < t0 + 200 {
            pump();
            got.extend(read(COM2_BDF, PATTERN.len() - got.len()));
            for _ in 0..256 { core::hint::spin_loop(); }
        }
        let ms = (crate::arch::idt::TICKS.load(Ordering::Relaxed) - t0) * 10;
        if got == PATTERN { Ok(format!("loopback passed: {} bytes sent and received intact ({} ms)", got.len(), ms)) }
        else { Err(format!("loopback failed: {} of {} bytes came back{}", got.len(), PATTERN.len(), if got.is_empty() { "" } else { ", different" })) }
    })();
    set_mode(COM2_BDF, 0);
    r
}

/// After wake from sleep: each driver sets its port up again.
pub fn resume() {
    for bdf in [LPT_BDF, COM2_BDF] {
        chr_with(bdf, |u, pid| { wr32(u, O_EPOCH, rd32(u, O_EPOCH).wrapping_add(1)); crate::proc::nudge(pid); });
    }
}

/// Text for a printer: line feeds become CR LF (what most line printers want), other control characters
/// except tab and form feed are dropped. Binary print data (PCL, PostScript, ESC/P) goes through unchanged.
pub fn printable(data: &[u8]) -> Vec<u8> {
    let text = data.iter().all(|&b| b >= 0x20 || matches!(b, b'\n' | b'\r' | b'\t' | 0x0C)) ;
    if !text { return data.to_vec(); }
    let mut out = Vec::with_capacity(data.len() + data.len() / 32);
    let mut prev = 0u8;
    for &b in data {
        if b == b'\n' && prev != b'\r' { out.push(b'\r'); }
        out.push(b);
        prev = b;
    }
    out
}

