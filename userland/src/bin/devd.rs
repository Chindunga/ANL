//! devd - the device daemon: the one authority for restarting drivers started after boot (docs/DAEMONS.md).
//! Supervised by initd. When such a driver ends, the kernel tells devd (`ended <slot> <driver> <restarts so
//! far>`, a message from pid 0) and waits for its answer, a line `devd: restart <slot> <n>` (after a back-off of
//! 250 ms, doubling with each restart) or `devd: give-up <slot> <n>` (past `MAX` restarts). A driver that ran
//! for `STABLE_MS` since its last restart starts its count again. The drivers built into the kernel image (the
//! storage the system lives on) stay with the kernel, and the kernel decides by itself when devd is not running
//! or does not answer within 10 s.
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
