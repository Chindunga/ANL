//! Sleeps between lines: shows blocking in the kernel scheduler.
#![no_std]
#![no_main]
use aurora_userland::*;
entry!(main);
fn main() -> i32 {
    for i in 1..=5u64 {
        Line::new().s("ticker[").u(pid()).s("]: tick ").u(i).s(" at ").u(uptime_ms()).s(" ms").say();
        sleep(1000);
    }
    0
}
