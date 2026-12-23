//! devd - the device daemon: the one authority for restarting drivers started after boot (docs/DAEMONS.md).
//! Supervised by initd. When such a driver ends, the kernel tells devd (`ended <slot> <driver> <restarts so
//! far>`, a message from pid 0) and waits for its answer, a line `devd: restart <slot> <n>` (after a back-off of
//! 250 ms, doubling with each restart) or `devd: give-up <slot> <n>` (past `MAX` restarts). A driver that ran
//! for `STABLE_MS` since its last restart starts its count again. The drivers built into the kernel image (the
//! storage the system lives on) stay with the kernel, and the kernel decides by itself when devd is not running
//! or does not answer within 10 s.
//!
//! devd also matches devices that arrive after boot (PCI Express hot plug): the kernel sends `arrived <slot>
//! <vendor>:<device> <class><subclass><prog-if>` and devd answers `devd: bind <slot> <driver>` or `devd: none
//! <slot>`. The kernel checks the driver it names against that driver's signed identity before it binds it, so
//! devd chooses but cannot hand a device to a driver that does not fit it. Matching at boot stays in the kernel
//! (it runs before devd exists, and serves the disk devd itself is read from).
#![no_std]
#![no_main]
extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;
use aurora_userland::*;
use aurora_userland::svc;
heap!(64 * 1024);
entry!(main);

const MAX: u32 = 3;
const BACKOFF_MS: u64 = 250;
const STABLE_MS: u64 = 60_000;
/// Devices remembered (each driver's slot).
const SLOTS_MAX: usize = 64;

struct Slot { slot: String, count: u32, last: u64 }

/// Hot-plug drivers by device class (class, subclass, prog-if): which installed driver serves a device that
/// arrives after boot. Matching by class, as the drivers' packages declare (`Id::Compatible`).
const HOTPLUG: &[((u8, u8, u8), &str, &str)] = &[((0x01, 0x08, 0x02), "nvme", "NVMe drive")];

fn hex2(s: &str) -> Option<u8> { (s.len() == 2).then(|| u8::from_str_radix(s, 16).ok()).flatten() }

/// USB class drivers (class, subclass, protocol; 0xFF matches any): which one serves an interface. The kernel
/// checks the name devd gives against the class before the controller's driver sets the device up.
const USB: &[((u8, u8, u8), &str, &str)] = &[
    ((3, 1, 1), "hid-keyboard", "keyboard"),
    ((3, 0xFF, 0xFF), "hid-mouse", "pointing device"),
    ((8, 6, 0x50), "usb-storage", "storage device (SCSI, bulk-only)"),
    ((7, 1, 0xFF), "usb-printer", "printer"),
];

/// Disk drivers for drive bays (the bus a disk arrived on): which one serves it. The kernel checks the name
/// against the controller before it mounts the disk.
const BAYS: &[(&str, &str, &str)] = &[("sata", "sata-disk", "SATA disk"), ("sas", "sas-disk", "SAS disk")];

/// The answer for a disk that arrived in a drive bay (`key` is its name, e.g. sas3).
fn disk(key: &str, bus: &str, mib: &str, model: &str) {
    match BAYS.iter().find(|b| b.0 == bus) {
        Some((_, drv, what)) => {
            Line::new().s("devd: ").s(key).s(" (").s(model).s(", ").s(mib).s(" MiB) arrived in a drive bay: a ").s(what).s("; binding ").s(drv).say();
            Line::new().s("devd: bind ").s(key).s(" ").s(drv).say();
        }
        None => {
            Line::new().s("devd: ").s(key).s(" arrived on bus ").s(bus).s(", which has no disk driver").say();
            Line::new().s("devd: none ").s(key).say();
        }
    }
}

/// The answer for a USB device that appeared at `key` (controller and port path).
fn usb(key: &str, ids: &str, class: &str) {
    let c = (class.len() == 6).then(|| Some((hex2(&class[0..2])?, hex2(&class[2..4])?, hex2(&class[4..6])?))).flatten();
    let fits = |m: (u8, u8, u8), c: (u8, u8, u8)| m.0 == c.0 && (m.1 == 0xFF || m.1 == c.1) && (m.2 == 0xFF || m.2 == c.2);
    match c.and_then(|c| USB.iter().find(|u| fits(u.0, c))) {
        Some((_, drv, what)) => {
            Line::new().s("devd: USB ").s(ids).s(" at ").s(key).s(" is a ").s(what).s("; binding ").s(drv).say();
            Line::new().s("devd: bind ").s(key).s(" ").s(drv).say();
        }
        None => {
            Line::new().s("devd: USB ").s(ids).s(" (class ").s(class).s(") at ").s(key).s(" has no driver").say();
            Line::new().s("devd: none ").s(key).say();
        }
    }
}

/// The answer for a device that arrived in `slot`.
fn arrived(slot: &str, ids: &str, class: &str) {
    let c = (class.len() == 6).then(|| Some((hex2(&class[0..2])?, hex2(&class[2..4])?, hex2(&class[4..6])?))).flatten();
    match c.and_then(|c| HOTPLUG.iter().find(|h| h.0 == c)) {
        Some((_, drv, what)) => {
            Line::new().s("devd: ").s(ids).s(" in hot-plug slot ").s(slot).s(" is an ").s(what).s("; binding ").s(drv).say();
            Line::new().s("devd: bind ").s(slot).s(" ").s(drv).say();
        }
        None => {
            Line::new().s("devd: ").s(ids).s(" (class ").s(class).s(") in hot-plug slot ").s(slot).s(" has no hot-plug driver").say();
            Line::new().s("devd: none ").s(slot).say();
        }
    }
}

fn main() -> i32 {
    heap_init();
    let init = parent() as u32;
    let mut slots: Vec<Slot> = Vec::new();
    // Restarts waiting for their back-off: (when, slot, number).
    let mut due: Vec<(u64, String, u32)> = Vec::new();
    if !svc::ready() { say("devd: could not reach init\n"); return 1; }
    Line::new().s("devd[").u(pid()).s("]: ready; decides restarts for drivers started after boot (at most ").u(MAX as u64).s(", backing off from ").u(BACKOFF_MS).s(" ms)").say();
    let mut b: svc::Buf = [0; 4 + sysabi::MSG_MAX];
    loop {
        let now = uptime_ms();
        // Restarts whose back-off is over.
        let mut i = 0;
        while i < due.len() {
            if due[i].0 <= now { let (_, s, n) = due.remove(i); Line::new().s("devd: restart ").s(&s).s(" ").u(n as u64).say(); } else { i += 1; }
        }
        let wait = due.iter().map(|d| d.0.saturating_sub(now)).min().unwrap_or(sysabi::MSG_FOREVER).max(1);
        let Ok((from, n)) = msg_recv_wait(&mut b, wait) else { continue };
        let msg = &b[4..4 + n];
        if from == init { let _ = svc::answer_ping(msg); continue; }
        if from != 0 { continue; }
        let Ok(t) = core::str::from_utf8(msg) else { continue };
        let mut w = t.split(' ');
        if t.starts_with("disk ") {
            let _ = w.next();
            if let (Some(key), Some(bus), Some(mib), Some(model)) = (w.next(), w.next(), w.next(), w.next()) { disk(key, bus, mib, model); }
            continue;
        }
        if t.starts_with("usb ") {
            let _ = w.next();
            if let (Some(key), Some(ids), Some(class)) = (w.next(), w.next(), w.next()) { usb(key, ids, class); }
            continue;
        }
        if t.starts_with("arrived ") {
            let _ = w.next();
            if let (Some(slot), Some(ids), Some(class)) = (w.next(), w.next(), w.next()) { arrived(slot, ids, class); }
            continue;
        }
        let (Some("ended"), Some(slot), Some(name), Some(so_far)) = (w.next(), w.next(), w.next(), w.next().and_then(|n| n.parse::<u32>().ok())) else { continue };
        let now = uptime_ms();
        let i = match slots.iter().position(|s| s.slot == slot) {
            Some(i) => i,
            None => {
                if slots.len() >= SLOTS_MAX { slots.remove(0); }
                // Not seen before (or devd restarted): take the kernel's count.
                slots.push(Slot { slot: String::from(slot), count: so_far, last: now });
                slots.len() - 1
            }
        };
        let s = &mut slots[i];
        if s.count > 0 && now.saturating_sub(s.last) >= STABLE_MS {
            Line::new().s("devd: ").s(name).s(" at ").s(slot).s(" ran ").u(now.saturating_sub(s.last) / 1000).s(" s since its last restart; its count starts again").say();
            s.count = 0;
        }
        if s.count >= MAX {
            Line::new().s("devd: give-up ").s(slot).s(" ").u(s.count as u64).say();
            Line::new().s("devd: ").s(name).s(" at ").s(slot).s(" ended after ").u(s.count as u64).s(" restarts; left stopped").say();
            continue;
        }
        s.count += 1;
        s.last = now;
        let delay = BACKOFF_MS << (s.count - 1).min(6);
        Line::new().s("devd: ").s(name).s(" at ").s(slot).s(" ended; restarting it in ").u(delay).s(" ms (restart ").u(s.count as u64).s(" of ").u(MAX as u64).s(")").say();
        if !due.iter().any(|d| d.1 == slot) { due.push((now + delay, String::from(slot), s.count)); }
    }
}
