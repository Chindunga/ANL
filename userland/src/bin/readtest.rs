//! Reclaim of a process that is blocked in a console read: the shell holds memory and waits at its prompt
//! while four hogs squeeze the system. Start with `memprobe 12`, then `run readtest`, then `memprobe check`.
#![no_std]
#![no_main]
use aurora_userland::*;
use aurora_userland::sysabi::*;
entry!(main);
fn main() -> i32 {
    let r0 = mem_stat(STAT_RECLAIMED);
    let mut hogs = 0;
    for _ in 0..4 { if spawn("hogrand").is_ok() { hogs += 1; } }
    let mut seen = 0;
    while seen < hogs { match wait(0) { Ok(_) => seen += 1, Err(_) => break } }
    Line::new().s("readtest: ").u(hogs as u64).s(" hogs done, ").u(mem_stat(STAT_RECLAIMED) - r0).s(" pages reclaimed, kills ").u(mem_stat(STAT_OOM_KILLS)).say();
    say("readtest: done\n");
    0
}
