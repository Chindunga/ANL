//! Reclaim of a process that is blocked in a system call: a program waits in msg_recv while other programs
//! squeeze memory; afterwards the message is delivered and everything must be intact.
#![no_std]
#![no_main]
use aurora_userland::*;
use aurora_userland::sysabi::*;
entry!(main);
fn main() -> i32 {
    let waiter = match spawn("blockhog") { Ok(p) => p, Err(_) => return 1 };
    sleep(4500);
    let r0 = mem_stat(STAT_RECLAIMED);
    let mut hogs = 0;
    for _ in 0..4 { if spawn("hogrand").is_ok() { hogs += 1; } }
    let mut seen = 0;
    while seen < hogs { match wait(0) { Ok((p, _)) if p != waiter => seen += 1, Ok(_) => break, Err(_) => break } }
    Line::new().s("blocktest: ").u(hogs as u64).s(" hogs done, ").u(mem_stat(STAT_RECLAIMED) - r0).s(" pages reclaimed, kills ").u(mem_stat(STAT_OOM_KILLS)).say();
    let sent = msg_send(waiter, b"wake-pinned").is_ok();
    let code = loop { match wait(0) { Ok((p, c)) if p == waiter => break c, Ok(_) => {} Err(_) => break -1 } };
    Line::new().s("blocktest: the blocked program ended with code ").i(code).s(if sent && code == 0 { " ok" } else { " BAD" }).say();
    say("blocktest: done\n");
    0
}
