//! Like `hog`, but fills 12 MiB with data that does not compress, so the system can only make room by writing it to disk.
#![no_std]
#![no_main]
use aurora_userland::*;
entry!(main);
fn main() -> i32 {
    const N: usize = 3072;
    let me = pid();
    let p = match mmap_anon(N * 4096, true, false) { Ok(p) => p, Err(e) => { Line::new().s("hogrand: map failed: ").s(e.text()).say(); return 1; } };
    let mut x: u64 = 0x9E37_79B9_7F4A_7C15 ^ ((me as u64) << 32 | me as u64);
    for pg in 0..N {
        for w in 0..512usize {
            x ^= x << 13; x ^= x >> 7; x ^= x << 17;
            unsafe { (p.add(pg * 4096 + w * 8) as *mut u64).write_unaligned(x); }
        }
        if pg % 128 == 0 { yield_now(); }
    }
    Line::new().s("hogrand[").u(me).s("]: filled all ").u(N as u64).s(" pages").say();
    sleep(2500);
    0
}
