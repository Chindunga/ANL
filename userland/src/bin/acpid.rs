//! The ACPI power-device daemon: batteries, AC adapters, lids, fans and thermal zones, read outside the kernel.
//!
//! The firmware describes these devices in AML, which has to be run to get a reading. A bug in an AML
//! interpreter, or hostile AML, must not reach ring 0, so the interpreter (the `acpidev` crate, on rust-osdev's
//! `aml`) runs here. The kernel starts this program with the console, memory and messages only. It hands
//! over the DSDT and SSDTs and reads back text lines. The protocol is in `abi/acpiipc.rs`.
#![no_std]
#![no_main]
extern crate alloc;
use acpidev::{Acpi, Action, Readings};
use alloc::vec::Vec;
use aurora_userland::sysabi as s;
use aurora_userland::*;

#[path = "../../../abi/acpiipc.rs"]
#[allow(dead_code)]
mod ipc;

entry!(main);

/// A large DSDT's namespace takes a few MiB; the heap grows 2 MiB at a time (mapped, not in the image).
#[global_allocator]
static ALLOC: GrowHeap = GrowHeap::new(2 << 20, HEAP_LIMIT);
pub const HEAP_LIMIT: usize = 32 << 20;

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

fn report(acpi: &mut Acpi, prev: &mut Option<Readings>, thermal: &mut acpidev::Thermal) {
    let now = acpi.readings();
    let mut lines = acpidev::lines(&now);
    let mut acts = acpidev::actions(prev.as_ref(), &now);
    let (next, more) = acpidev::thermal(thermal, &now);
    acts.extend(more);
    *thermal = next;
    lines.push(acpidev::thermal_line(thermal, now.zones.len()));
    for l in &lines { say_line(l); }
    for a in acts {
        let mut l = Line::new();
        match a {
            Action::Sleep(why) => l.s("acpid: action sleep ").s(&why),
            Action::Note(t) => l.s("acpid: action note ").s(&t),
            Action::Throttle(n, why) => l.s("acpid: action throttle ").u(n as u64).s(" ").s(&why),
            Action::Shutdown(why) => l.s("acpid: action shutdown ").s(&why),
        };
        l.say();
    }
    let mut l = Line::new();
    l.s("acpid: done ").u(lines.len() as u64).say();
    *prev = Some(now);
}

extern "C" fn serve() -> ! {
    let mut b = [0u8; s::MSG_MAX + 4];
    // 1. The blob's size.
    let len = loop {
        if let Ok((0, n)) = msg_recv_wait(&mut b, s::MSG_FOREVER) {
            if n >= 5 && b[4] == ipc::MSG_START { break u32::from_le_bytes([b[5], b[6], b[7], b[8]]) as usize; }
        }
    };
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
    let mut prev = None;
    let mut thermal = acpidev::Thermal::default();
    report(&mut acpi, &mut prev, &mut thermal);
    // 3. Refreshes.
    loop {
        if let Ok((0, n)) = msg_recv_wait(&mut b, s::MSG_FOREVER) {
            if n >= 1 && b[4] == ipc::MSG_REFRESH { report(&mut acpi, &mut prev, &mut thermal); }
        }
    }
}

fn main() -> i32 {
    // Nothing but the console, memory and messages; anything else ends the process.
    let _ = restrict(s::ALLOW_CONSOLE | s::ALLOW_MEMORY | s::ALLOW_IPC, true);
    // The AML parser recurses deeply: give it a large stack.
    run_on_stack(1 << 20, serve)
}
