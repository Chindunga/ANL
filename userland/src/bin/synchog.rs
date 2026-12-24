//! Holds 12 MiB of incompressible data, tells its parent it is ready, then runs flat out for 4 seconds and checks
//! that nothing was lost while pages were taken from it synchronously (see `synctest`).
#![no_std]
#![no_main]
use aurora_userland::*;
entry!(main);
const N: usize = 3000;
fn word(seed: u64, pg: usize, w: usize) -> u64 { let mut x = seed ^ ((pg as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15)) ^ (w as u64).wrapping_mul(0xC2B2_AE3D_27D4_EB4F); x ^= x >> 29; x = x.wrapping_mul(0xBF58_476D_1CE4_E5B9); x ^ (x >> 32) }
fn main() -> i32 {
    let me = pid() as u64;
    let p = match mmap_anon(N * 4096, true, false) { Ok(p) => p, Err(_) => return 1 };
    for pg in 0..N {
        for w in 0..512usize { unsafe { (p.add(pg * 4096 + w * 8) as *mut u64).write_unaligned(word(me, pg, w)); } }
        if pg % 256 == 0 { yield_now(); }
    }
    let _ = msg_send(parent() as u32, b"ready");
    let start = uptime_ms();
    let mut n: u64 = 0;
    while uptime_ms() - start < 4000 { unsafe { (p as *mut u64).write_volatile(word(me, 0, 0)); } n += 1; }
    let t0 = uptime_ms();
    let mut bad = 0u64;
    for pg in 0..N { for w in (0..512usize).step_by(61) { if unsafe { (p.add(pg * 4096 + w * 8) as *const u64).read_unaligned() } != word(me, pg, w) { bad += 1; } } }
    Line::new().s("synchog: ").u(bad).s(" mismatches after ").u(n).s(" loops, memory checked in ").u(uptime_ms() - t0).s(" ms").say();
    if bad == 0 { 0 } else { 2 }
}
