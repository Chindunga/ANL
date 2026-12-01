//! Starts several memory hogs together; the out-of-memory policy must end some and spare the rest and this program.
#![no_std]
#![no_main]
use aurora_userland::*;
use aurora_userland::sysabi::*;
entry!(main);
fn main() -> i32 {
    let me = pid();
    Line::new().s("oomtest[").u(me).s("]: budget ").u(mem_stat(STAT_BUDGET)).s(" pages, in use ").u(mem_stat(STAT_USED)).s(", kernel heap free ").u(mem_stat(STAT_HEAP_FREE)).say();
    let mut kids = [0u32; 5];
    let mut n = 0;
    for _ in 0..5 { if let Ok(c) = spawn("hog") { kids[n] = c; n += 1; } }
    let (mut ended, mut finished) = (0, 0);
    for _ in 0..n {
        match wait(0) {
            Ok((_, c)) if c == EXIT_OOM => ended += 1,
            Ok((_, 0)) => finished += 1,
            Ok((_, c)) => { Line::new().s("oomtest: hog ended with code ").i(c).say(); }
            Err(_) => {}
        }
    }
    Line::new().s("oomtest: ").u(n as u64).s(" hogs, ").u(ended).s(" ended by the memory policy (code -23), ").u(finished).s(" finished, kills so far ").u(mem_stat(STAT_OOM_KILLS)).say();
    Line::new().s("oomtest: still running, pages in use ").u(mem_stat(STAT_USED)).say();
    say("oomtest: done\n");
    0
}
