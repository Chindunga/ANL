//! Child for `rttest`: pins itself to CPU 1, waits for the next whole second so its sibling starts with it,
//! spins for 1.5 s and exits with the CPU ticks it got in that time.
#![no_std]
#![no_main]
use aurora_userland::*;
entry!(main);
fn main() -> i32 {
    let _ = set_affinity(0, Some(1));
    let start = (uptime_ms() / 1000 + 1) * 1000;
    sleep(start.saturating_sub(uptime_ms()));
    let t0 = cpu_ticks();
    while uptime_ms() < start + 1500 { core::hint::spin_loop(); }
    (cpu_ticks() - t0) as i32
}
