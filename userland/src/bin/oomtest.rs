//! Memory pressure: first compressible hogs (reclaim alone should cope), then incompressible ones (the disk swap must help).
#![no_std]
#![no_main]
use aurora_userland::*;
use aurora_userland::sysabi::*;
entry!(main);
fn round(name: &str) {
    let mut n = 0;
    for _ in 0..5 { if spawn(name).is_ok() { n += 1; } }
    let (mut ended, mut finished) = (0, 0);
    for _ in 0..n {
        match wait(0) {
            Ok((_, c)) if c == EXIT_OOM => ended += 1,
            Ok((_, 0)) => finished += 1,
            Ok((_, c)) => { Line::new().s("oomtest: ").s(name).s(" ended with code ").i(c).say(); }
            Err(_) => {}
        }
    }
    Line::new().s("oomtest: ").s(name).s(": ").u(n as u64).s(" started, ").u(ended).s(" ended by the memory policy (code -23), ").u(finished).s(" finished").say();
    Line::new().s("oomtest: ").s(name).s(": reclaimed ").u(mem_stat(STAT_RECLAIMED)).s(" pages so far, disk writes ").u(mem_stat(STAT_DISK_WRITES)).s(", disk reads ").u(mem_stat(STAT_DISK_READS)).s(", kills ").u(mem_stat(STAT_OOM_KILLS)).say();
}
fn main() -> i32 {
    let me = pid();
    Line::new().s("oomtest[").u(me).s("]: budget ").u(mem_stat(STAT_BUDGET)).s(" pages, in use ").u(mem_stat(STAT_USED)).s(", kernel heap free ").u(mem_stat(STAT_HEAP_FREE)).say();
    round("hog");
    sleep(300);
    Line::new().s("oomtest: after compressible round, pages in use ").u(mem_stat(STAT_USED)).s(", swapped ").u(mem_stat(STAT_SWAPPED)).say();
    round("hogrand");
    Line::new().s("oomtest: still running, pages in use ").u(mem_stat(STAT_USED)).s(", pages on disk ").u(mem_stat(STAT_DISK_PAGES)).say();
    say("oomtest: done\n");
    0
}
