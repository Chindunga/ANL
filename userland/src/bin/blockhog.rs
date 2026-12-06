//! Fills 12 MiB of incompressible data, then blocks in a message receive. The system must be able to take its pages
//! while it waits, without disturbing the buffer the message is delivered into.
#![no_std]
#![no_main]
use aurora_userland::*;
use aurora_userland::sysabi::*;
entry!(main);
const N: usize = 3000;
fn word(seed: u64, pg: usize, w: usize) -> u64 { let mut x = seed ^ ((pg as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15)) ^ (w as u64).wrapping_mul(0xC2B2_AE3D_27D4_EB4F); x ^= x >> 29; x = x.wrapping_mul(0xBF58_476D_1CE4_E5B9); x ^ (x >> 32) }
fn main() -> i32 {
    let me = pid() as u64;
    let p = match mmap_anon((N + 1) * 4096, true, false) { Ok(p) => p, Err(_) => return 1 };
    for pg in 0..N {
        for w in 0..512usize { unsafe { (p.add(pg * 4096 + w * 8) as *mut u64).write_unaligned(word(me, pg, w)); } }
        if pg % 256 == 0 { yield_now(); }
    }
    let buf = unsafe { core::slice::from_raw_parts_mut(p.add(N * 4096), 128) };
    buf.fill(0xEE);
    Line::new().s("blockhog[").u(me).s("]: holding ").u(N as u64).s(" pages, waiting for a message").say();
    let got = msg_recv_wait(buf, MSG_FOREVER);
    let swapped = mem_stat(STAT_SWAPPED);
    Line::new().s("blockhog: ").u(swapped).s(" pages were taken while blocked").say();
    let mut good = swapped > 0;
    match got { Ok((_, n)) if n == 11 && &buf[4..4 + n] == b"wake-pinned" => {} _ => good = false }
    Line::new().s("blockhog: message arrived intact in the pinned buffer ").s(if good { "ok" } else { "BAD" }).say();
    let mut bad = 0u64;
    for pg in 0..N { for w in (0..512usize).step_by(41) { if unsafe { (p.add(pg * 4096 + w * 8) as *const u64).read_unaligned() } != word(me, pg, w) { bad += 1; } } }
    Line::new().s("blockhog: ").u(bad).s(" mismatches after the pages came back, ").u(mem_stat(STAT_DISK_READS)).s(" disk reads so far").say();
    Line::new().s("blockhog: contents identical after waiting ").s(if bad == 0 { "ok" } else { "BAD" }).say();
    if good && bad == 0 { 0 } else { 2 }
}
