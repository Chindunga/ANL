//! In-memory swap: compressible pages leave RAM on request and return intact on the next touch.
#![no_std]
#![no_main]
use aurora_userland::*;
use aurora_userland::sysabi::*;
entry!(main);
fn ok(what: &str, good: bool) { Line::new().s("swaptest: ").s(what).s(if good { " ok" } else { " BAD" }).say(); }
fn pat(page: usize, i: usize) -> u8 { ((page * 7) as u8).wrapping_add((i / 64) as u8) }
fn main() -> i32 {
    const N: usize = 48;
    let p = match mmap_anon(N * 4096, true, false) { Ok(p) => p, Err(_) => return 1 };
    for pg in 0..N { for i in 0..4096 { unsafe { p.add(pg * 4096 + i).write(pat(pg, i)); } } }
    // Pages 40..48 hold random bytes: they do not compress, so they must stay in memory.
    let noisy = unsafe { core::slice::from_raw_parts_mut(p.add(40 * 4096), 8 * 4096) };
    ok("random fill", noisy.chunks_mut(64).all(|c| random(c).is_ok()));
    let (_, before) = mem_info();
    let used = mem_stat(STAT_USED);
    let moved = pageout(p, N * 4096).unwrap_or(0);
    let (_, after) = mem_info();
    Line::new().s("swaptest: ").u(moved).s(" pages moved to swap, resident ").u(before).s(" to ").u(after).s(", swap holds ").u(mem_stat(STAT_SWAP_BYTES)).s(" bytes, system pages in use ").u(used).s(" to ").u(mem_stat(STAT_USED)).say();
    ok("the compressible pages moved", moved == 40 && before - after == 40);
    ok("the system frees the frames", mem_stat(STAT_USED) + 40 <= used);
    ok("swap uses far less than the pages it holds", mem_stat(STAT_SWAP_BYTES) > 0 && mem_stat(STAT_SWAP_BYTES) < 40 * 4096 / 4);
    ok("swapped count", mem_stat(STAT_SWAPPED) == 40);
    // Touching a page brings it back, byte for byte.
    let ins0 = mem_stat(STAT_SWAP_INS);
    let good = (0..40).step_by(3).all(|pg| (0..4096).step_by(31).all(|i| unsafe { p.add(pg * 4096 + i).read() } == pat(pg, i)));
    ok("contents identical after swap-in", good);
    Line::new().s("swaptest: ").u(mem_stat(STAT_SWAP_INS) - ins0).s(" swap-ins, ").u(mem_stat(STAT_SWAPPED)).s(" pages still in swap").say();
    // A system call that writes into a swapped page brings it back first.
    let word = unsafe { core::slice::from_raw_parts_mut(p.add(1 * 4096 + 100), 8) };
    ok("system call into a swapped page", random(word).is_ok() && mem_stat(STAT_SWAPPED) < 40);
    // Unmapping drops what is still in swap.
    ok("unmap releases the swap", munmap(p, N * 4096).is_ok() && mem_stat(STAT_SWAPPED) == 0 && mem_stat(STAT_SWAP_BYTES) == 0);
    ok("pageout of an unmapped range refused", pageout(p, 4096) == Err(Errno::Inval));
    ok("pageout of a huge region refused to move anything", { let h = mmap_huge(1, true); match h { Ok(h) => { let r = pageout(h, 2 * 1024 * 1024); let _ = munmap(h, 2 * 1024 * 1024); r == Ok(0) } Err(_) => false } });
    say("swaptest: done\n");
    0
}
