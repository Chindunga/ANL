//! The ACPI power-device daemon: batteries, AC adapters, lids, fans and thermal zones, read outside the kernel.
//!
//! The firmware describes these devices in AML, which has to be run to get a reading. A bug in an AML
//! interpreter, or hostile AML, must not reach ring 0, so the interpreter (the `acpidev` crate's own, with every
//! limit an error) runs here. The kernel starts this program with the console, memory and messages only, and lets it
//! read the embedded controller through its two ports when the firmware describes one. It hands
//! over the DSDT and SSDTs and reads back text lines. The protocol is in `abi/acpiipc.rs`.
#![no_std]
#![no_main]
extern crate alloc;
use acpidev::ec::Ports;
use alloc::vec::Vec;
use aurora_userland::sysabi as s;
use aurora_userland::*;

#[path = "../../../abi/acpiipc.rs"]
#[allow(dead_code)]
mod ipc;

entry!(main);

/// The embedded controller's ports, through the kernel.
struct Pio;
impl Ports for Pio {
    fn status(&mut self) -> u8 { drv::pio_read(ipc::EC_COMMAND, 1).unwrap_or(0) as u8 }
    fn command(&mut self, c: u8) { let _ = drv::pio_write(ipc::EC_COMMAND, 1, c as u32); }
    fn data(&mut self) -> u8 { drv::pio_read(ipc::EC_DATA, 1).unwrap_or(0) as u8 }
    fn send(&mut self, b: u8) { let _ = drv::pio_write(ipc::EC_DATA, 1, b as u32); }
    /// Most answers take microseconds, some a few milliseconds.
    fn pause(&mut self, n: u32) { if n >= acpidev::ec::TRIES - 20 { sleep(1); } }
}
type Acpi = acpidev::Acpi<Pio>;

const ALLOWED: u32 = s::ALLOW_CONSOLE | s::ALLOW_MEMORY | s::ALLOW_IPC;

/// A large DSDT's namespace takes a few MiB; the heap grows 2 MiB at a time (mapped, not in the image).
#[global_allocator]
static ALLOC: GrowHeap = GrowHeap::new(2 << 20, HEAP_LIMIT);
pub const HEAP_LIMIT: usize = 32 << 20;
/// Most events named to the kernel.
const MAX_EVENTS: usize = 40;

fn say_line(text: &str) {
    let mut l = Line::new();
    l.s("acpid: ").s(text).say();
}

/// The table blob: count, lengths, then the tables.
fn tables(blob: &[u8]) -> Vec<&[u8]> {
    let u32_at = |o: usize| blob.get(o..o + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize);
    let Some(count) = u32_at(0) else { return Vec::new() };
    let count = count.min(acpidev::MAX_TABLES);
    let mut at = 4 + count * 4;
    let mut out = Vec::new();
    for i in 0..count {
        let Some(n) = u32_at(4 + i * 4) else { break };
        let Some(t) = blob.get(at..at.saturating_add(n)) else { break };
        out.push(t);
        at += n;
    }
    out
}

/// Readings for `power status`, then the same readings as telemetry records. acpid decides nothing: the
/// thermal, battery and lid policy is powerd's (the kernel keeps a safety fallback while powerd is not running).
fn report(acpi: &mut Acpi) {
    let now = acpi.readings();
    let lines = acpidev::lines(&now);
    for l in &lines { say_line(l); }
    let tele = acpidev::telemetry(&now);
    for r in &tele { say_line(&acpidev::tele_line(r)); }
    let mut l = Line::new();
    l.s("acpid: done ").u((lines.len() + tele.len()) as u64).say();
}

extern "C" fn serve() -> ! {
    let mut b = [0u8; s::MSG_MAX + 4];
    // 1. The blob's size.
    let len = loop {
        if let Ok((0, n)) = msg_recv_wait(&mut b, s::MSG_FOREVER) {
            if n >= 5 && b[4] == ipc::MSG_START { break u32::from_le_bytes([b[5], b[6], b[7], b[8]]) as usize; }
        }
    };
    // No tables (the firmware has no AML): nothing to read, a clean end (initd does not restart it).
    if len == 0 { say_line("no AML tables; nothing to read"); exit(0); }
    if len < 4 || len > ipc::MAX_BLOB { say_line("problem the table blob has an impossible size"); exit(1); }
    let buf = match mmap_anon(len, true, true) { Ok(p) => p, Err(_) => { say_line("problem no memory for the tables"); exit(1) } };
    Line::new().s("acpid: buf ").h(buf as u64).say();
    // 2. The kernel copies the tables in, then says so.
    loop {
        if let Ok((0, n)) = msg_recv_wait(&mut b, s::MSG_FOREVER) { if n >= 1 && b[4] == ipc::MSG_LOAD { break; } }
    }
    let blob = unsafe { core::slice::from_raw_parts(buf as *const u8, len) };
    let list = tables(blob);
    let mut acpi = Acpi::load(&list);
    for p in &acpi.problems { let mut l = Line::new(); l.s("acpid: problem ").s(p).say(); }
    let mut l = Line::new();
    l.s("acpid: loaded ").u(acpi.loaded as u64).s(" of ").u(list.len() as u64).s(" table(s), ").u(acpi.devices().len() as u64).s(" power device(s)").say();
    // 3. The embedded controller, if the kernel agrees. Without one, this process needs no port ever again.
    let mut ec = false;
    if let Some(c) = acpi.controller() {
        Line::new().s("acpid: ec ").h(c.data as u64).s(" ").h(c.command as u64).say();
        ec = loop {
            if let Ok((0, n)) = msg_recv_wait(&mut b, s::MSG_FOREVER) { if n >= 2 && b[4] == ipc::MSG_EC { break b[5] == 1; } }
        };
    }
    if ec { acpi.connect(Pio); } else { let _ = restrict(ALLOWED, true); }
    let mut l = Line::new();
    l.s("acpid: events");
    for n in acpi.events().iter().take(MAX_EVENTS) { l.s(" ").u(*n as u64); }
    l.say();
    report(&mut acpi);
    // 4. Refreshes and events.
    loop {
        if let Ok((0, n)) = msg_recv_wait(&mut b, s::MSG_FOREVER) {
            if n >= 1 && b[4] == ipc::MSG_REFRESH { report(&mut acpi); }
            if n >= 2 && b[4] == ipc::MSG_GPE {
                let ok = acpi.event(b[5]);
                let mut l = Line::new();
                l.s("acpid: event ").u(b[5] as u64).s(if ok { " ok" } else { " refused" });
                for t in acpi.told().iter().take(6) { l.s(" ").s(t); }
                l.say();
                report(&mut acpi);
            }
        }
    }
}

fn main() -> i32 {
    // Nothing but the console, memory and messages, and `pio` for the embedded controller (the kernel refuses acpid
    // every other driver call); anything else ends the process.
    let _ = restrict(ALLOWED | s::ALLOW_DRIVER, true);
    // The AML parser recurses deeply: give it a large stack.
    run_on_stack(1 << 20, serve)
}
