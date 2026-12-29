//! A program that needs much memory (ABI 1.41): how much there is for it, a heap of large blocks of ever new sizes, a large
//! mapping filled at once, protected, cut and given back, and other programs' turn while that goes on.
//! `memlarge [MiB]`: how much its heap takes (three fifths of what it may map if nothing is said).
#![no_std]
#![no_main]
extern crate alloc;
use alloc::vec::Vec;
use aurora_userland::*;
use aurora_userland::sysabi::*;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering::SeqCst};
entry!(main);
#[global_allocator]
static HEAP: GrowHeap = GrowHeap::new(512 << 10, usize::MAX);

const PAGE: usize = 4096;
/// The large mapping: 64 MiB, eight slices of what the kernel does at once.
const LARGE: usize = 64 << 20;

fn ok(what: &str, good: bool) { Line::new().s("memlarge: ").s(what).s(if good { " ok" } else { " BAD" }).say(); }
fn resident() -> u64 { mem_info().1 }

/// A block that says of each of its pages which block and which page it is.
fn block(tag: u64, bytes: usize) -> Option<Vec<u64>> {
    let mut v: Vec<u64> = Vec::new();
    v.try_reserve_exact(bytes / 8).ok()?;
    v.resize(bytes / 8, 0);
    for (i, p) in v.chunks_mut(PAGE / 8).enumerate() { p[0] = tag << 32 | i as u64; }
    Some(v)
}
fn whole(tag: u64, v: &[u64]) -> bool { v.chunks(PAGE / 8).enumerate().all(|(i, p)| p[0] == tag << 32 | i as u64 && p[p.len() - 1] == 0) }

fn heap(want: usize) {
    let t0 = uptime_ms();
    let mut kept: Vec<(u64, Vec<u64>)> = Vec::new();
    let (mut total, mut tag, mut size) = (0, 1, 1 << 20);
    while total < want {
        let Some(b) = block(tag, size) else { break };
        (total, tag, size) = (total + size, tag + 1, size + size / 4 + 8 * PAGE);
        kept.push((tag - 1, b));
    }
    Line::new().s("memlarge: a heap of ").u(total as u64 >> 20).s(" MiB in ").u(kept.len() as u64).s(" blocks, after ").u(uptime_ms() - t0).s(" ms").say();
    ok("the heap grew to what was asked", total >= want);
    ok("every page is what was written", kept.iter().all(|(t, b)| whole(*t, b)));
    // Every second one goes, the others stay as they are, and new ones find room.
    let most = resident();
    let mut k = 0;
    kept.retain(|_| { k += 1; k % 2 == 1 });
    let mut more = Vec::new();
    for i in 0..4u64 { if let Some(b) = block(1000 + i, want / 16 + i as usize * 5 * PAGE) { more.push((1000 + i, b)); } }
    ok("blocks that were freed are given back", more.len() == 4 && resident() < most);
    ok("the others are as they were", kept.iter().chain(&more).all(|(t, b)| whole(*t, b)));
    // More blocks of one size than a program may have regions.
    (kept, more) = (Vec::new(), Vec::new());
    let each = want / 400 / PAGE * PAGE;
    for i in 0..300u64 { if let Some(b) = block(i, each) { more.push((i, b)); } }
    ok("300 blocks of one size", more.len() == 300 && more.iter().all(|(t, b)| whole(*t, b)) && mem_stat(STAT_REGIONS) < 100);
    drop((kept, more));
    // Many small ones besides.
    let small: Vec<alloc::boxed::Box<[u64; 5]>> = (0..20_000u64).map(|i| alloc::boxed::Box::new([i; 5])).collect();
    ok("small blocks", small.iter().enumerate().all(|(i, b)| b.iter().all(|x| *x == i as u64)));
}

static STOP: AtomicU32 = AtomicU32::new(0);
static PAUSE: AtomicU64 = AtomicU64::new(0);
/// Asks for the time again and again: the longest it waited for an answer is how long the others are kept.
fn watcher(_: u64) {
    let mut last = uptime_ms();
    while STOP.load(SeqCst) == 0 {
        yield_now();
        let t = uptime_ms();
        PAUSE.fetch_max(t - last, SeqCst);
        last = t;
    }
    STOP.store(2, SeqCst);
    futex_wake(&STOP, 1);
}

fn mapping() {
    let before = resident();
    let t0 = uptime_ms();
    let Ok(p) = mmap_anon(LARGE, true, true) else { ok("a large mapping filled at once", false); return };
    let filled = uptime_ms() - t0;
    ok("a large mapping filled at once", resident() - before == (LARGE / PAGE) as u64);
    let at = |i: usize| unsafe { (p.add(i * PAGE) as *mut u64).as_mut().unwrap() };
    let pages = LARGE / PAGE;
    ok("its pages are zero", (0..pages).all(|i| *at(i) == 0));
    for i in 0..pages { *at(i) = i as u64 ^ 0xA5A5; }
    let t1 = uptime_ms();
    ok("protected and opened again", mprotect(p, LARGE, false).is_ok() && mprotect(p, LARGE, true).is_ok());
    let protected = uptime_ms() - t1;
    ok("what is in them stays", (0..pages).all(|i| *at(i) == i as u64 ^ 0xA5A5));
    // A hole in the last quarter: a range over it is refused as a whole.
    let hole = pages / 4 * 3 + 7;
    ok("a part taken out", munmap(unsafe { p.add(hole * PAGE) }, 5 * PAGE).is_ok() && resident() - before == (pages - 5) as u64);
    ok("a range with a hole is refused", mprotect(p, LARGE, false) == Err(Errno::Inval) && munmap(p, LARGE) == Err(Errno::Inval));
    *at(0) = 1; // (would end the program if the first slice had been protected)
    ok("and nothing of it was done", *at(0) == 1 && *at(1) == 1 ^ 0xA5A5 && resident() - before == (pages - 5) as u64);
    let t2 = uptime_ms();
    ok("given back", munmap(p, hole * PAGE).is_ok() && munmap(unsafe { p.add((hole + 5) * PAGE) }, LARGE - (hole + 5) * PAGE).is_ok() && resident() == before);
    Line::new().s("memlarge: 64 MiB filled in ").u(filled).s(" ms, protected twice in ").u(protected).s(" ms, given back in ").u(uptime_ms() - t2).s(" ms").say();
    // The same with another thread running, which the kernel has to wait for at every slice.
    let Ok(stack) = mem_grow(4) else { ok("a stack for the thread", false); return };
    if thread(watcher, 0, stack, 4 * PAGE).is_err() { ok("the thread", false); return; }
    let good = (0..3).all(|_| mmap_anon(LARGE, true, true).is_ok_and(|p| { unsafe { p.add(LARGE - 1).write(9); } munmap(p, LARGE).is_ok() }));
    STOP.store(1, SeqCst);
    while STOP.load(SeqCst) != 2 { let _ = futex_wait(&STOP, 1, 1000); }
    ok("three times more with a thread beside it", good && resident() <= before + 8);
    Line::new().s("memlarge: the thread waited ").u(PAUSE.load(SeqCst)).s(" ms at most").say();
}

fn main() -> i32 {
    let (all, one) = (mem_stat(STAT_BUDGET), mem_stat(STAT_MAP_LIMIT));
    Line::new().s("memlarge: programs may have ").u(all / 256).s(" MiB together, this one ").u(one / 256).s(" MiB").say();
    ok("more than it may have is refused", mmap_anon((one as usize + 1) * PAGE, true, false).is_err());
    let mut b = [0u8; 32];
    let said = core::str::from_utf8(args_into(&mut b)).ok().and_then(|a| a.split('\0').next()?.trim().parse::<usize>().ok());
    heap(said.map_or(one as usize * PAGE / 5 * 3, |m| m << 20));
    if one as usize * PAGE >= LARGE * 5 / 4 { mapping(); }
    say("memlarge: done\n");
    0
}
