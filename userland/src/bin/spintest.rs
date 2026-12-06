//! Three programs that run flat out while holding 14 MiB each: the background reclaim has to take pages from
//! processes that are running on another CPU (TLB shootdown), and nothing may be lost or ended.
#![no_std]
#![no_main]
use aurora_userland::*;
use aurora_userland::sysabi::*;
entry!(main);
fn main() -> i32 {
    let s0 = mem_stat(STAT_SHOOTDOWNS);
    let r0 = mem_stat(STAT_RECLAIMED);
    let mut n = 0;
    for _ in 0..3 { if spawn("spinhog").is_ok() { n += 1; } }
    let (mut clean, mut other) = (0, 0);
    for _ in 0..n { match wait(0) { Ok((_, 0)) => clean += 1, Ok(_) => other += 1, Err(_) => {} } }
    Line::new().s("spintest: ").u(n as u64).s(" started, ").u(clean).s(" intact, ").u(other).s(" ended early or damaged, ").u(mem_stat(STAT_SHOOTDOWNS) - s0).s(" shootdowns, ").u(mem_stat(STAT_RECLAIMED) - r0).s(" pages reclaimed, kills ").u(mem_stat(STAT_OOM_KILLS)).say();
    Line::new().s("spintest: all programs intact ").s(if clean == 3 && other == 0 { "ok" } else { "BAD" }).say();
    Line::new().s("spintest: pages taken from running programs ").s(if mem_stat(STAT_SHOOTDOWNS) > s0 { "ok" } else { "BAD" }).say();
    say("spintest: done\n");
    0
}
