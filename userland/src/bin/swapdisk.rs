//! Disk-backed swap: incompressible pages are forced out, written to the swap area on disk, and read back intact.
#![no_std]
#![no_main]
use aurora_userland::*;
use aurora_userland::sysabi::*;
entry!(main);
fn ok(what: &str, good: bool) { Line::new().s("swapdisk: ").s(what).s(if good { " ok" } else { " BAD" }).say(); }
const N: usize = 640;
const MARK: &[u8] = b"AURORA-SWAP-MARKER-0123456789-abcdefghijklmnopqrstuvwxyz";
fn word(pg: usize, w: usize) -> u64 { let mut x = (pg as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ (w as u64).wrapping_mul(0xC2B2_AE3D_27D4_EB4F); x ^= x >> 29; x = x.wrapping_mul(0xBF58_476D_1CE4_E5B9); x ^ (x >> 32) }
fn main() -> i32 {
    let p = match mmap_anon(N * 4096, true, false) { Ok(p) => p, Err(_) => return 1 };
    for pg in 0..N {
        for w in 0..512 { unsafe { (p.add(pg * 4096 + w * 8) as *mut u64).write_unaligned(word(pg, w)); } }
        for (i, b) in MARK.iter().enumerate() { unsafe { p.add(pg * 4096 + i).write(*b); } }
    }
    let moved = pageout_force(p, N * 4096).unwrap_or(0);
    Line::new().s("swapdisk: ").u(moved).s(" pages forced out, swap holds ").u(mem_stat(STAT_SWAP_BYTES)).s(" bytes in memory").say();
    ok("pages forced out", moved as usize == N);
    let w0 = mem_stat(STAT_DISK_WRITES);
    let mut waited = 0;
    while mem_stat(STAT_DISK_PAGES) < (N as u64) / 2 && waited < 600 { sleep(50); waited += 1; }
    Line::new().s("swapdisk: ").u(mem_stat(STAT_DISK_PAGES)).s(" pages on disk after ").u(waited * 50).s(" ms, ").u(mem_stat(STAT_DISK_WRITES) - w0).s(" disk writes").say();
    ok("pages written to disk", mem_stat(STAT_DISK_PAGES) >= (N as u64) / 2);
    let r0 = mem_stat(STAT_DISK_READS);
    let mut good = true;
    for pg in (0..N).step_by(5) {
        for w in (0..512).step_by(37) {
            if w * 8 < MARK.len() { continue; }
            if unsafe { (p.add(pg * 4096 + w * 8) as *const u64).read_unaligned() } != word(pg, w) { good = false; }
        }
        for (i, b) in MARK.iter().enumerate() { if unsafe { p.add(pg * 4096 + i).read() } != *b { good = false; } }
    }
    ok("contents identical after page-in from disk", good);
    Line::new().s("swapdisk: ").u(mem_stat(STAT_DISK_READS) - r0).s(" disk reads, ").u(mem_stat(STAT_DISK_PAGES)).s(" pages still on disk").say();
    ok("disk reads happened", mem_stat(STAT_DISK_READS) > r0);
    // A walk through all of it: how long a program waits for its memory from disk.
    let _ = pageout_force(p, N * 4096);
    let mut waited = 0;
    while mem_stat(STAT_DISK_PAGES) < (N as u64) / 2 && waited < 600 { sleep(50); waited += 1; }
    let (on_disk, t0) = (mem_stat(STAT_DISK_PAGES), uptime_ms());
    let mut good = true;
    for pg in 0..N { if unsafe { (p.add(pg * 4096 + 4088) as *const u64).read_unaligned() } != word(pg, 511) { good = false; } }
    Line::new().s("swapdisk: walked ").u(N as u64).s(" pages, ").u(on_disk).s(" of them on disk, in ").u(uptime_ms() - t0).s(" ms").say();
    ok("the walk found every page intact", good);
    let _ = pageout_force(p, N * 4096);
    waited = 0;
    while mem_stat(STAT_DISK_PAGES) < (N as u64) / 2 && waited < 600 { sleep(50); waited += 1; }
    // A system call that fills a disk-swapped buffer is restarted after the page arrives.
    let buf = unsafe { core::slice::from_raw_parts_mut(p.add(3 * 4096 + 64), 32) };
    ok("system call into a disk-swapped page", random(buf).is_ok());
    ok("unmap releases the swap", munmap(p, N * 4096).is_ok() && mem_stat(STAT_SWAPPED) == 0 && mem_stat(STAT_DISK_PAGES) == 0);
    say("swapdisk: done\n");
    0
}
