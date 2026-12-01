//! Sets a one second CPU limit and then burns CPU until the kernel stops it.
#![no_std]
#![no_main]
use aurora_userland::*;
entry!(main);
fn main() -> i32 {
    match cpu_limit(1) { Ok(()) => say("burn: limit 1 s set, burning\n"), Err(e) => { Line::new().s("burn: ").s(e.text()).say(); return 1; } }
    let mut x = 1u64;
    loop { x = x.wrapping_mul(6364136223846793005).wrapping_add(1); core::hint::black_box(x); }
}
