//! munmap, mprotect and pageout in a process whose other threads are running flat out on other CPUs.
//! Three workers increment words in a shared page the whole time; none of their increments may be lost. Between
//! page-outs the main thread maps, fills and checks fresh pages, so freed frames are reused at once: a worker that
//! still wrote through a stale translation after a shootdown would corrupt one of them.
#![no_std]
#![no_main]
use aurora_userland::*;
use aurora_userland::sysabi::*;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering::SeqCst};
entry!(main);
static STOP: AtomicU32 = AtomicU32::new(0);
static DONE: AtomicU32 = AtomicU32::new(0);
static BAD: AtomicU32 = AtomicU32::new(0);
static W: AtomicU64 = AtomicU64::new(0);
const WORKERS: u64 = 3;
static LOOPS: [AtomicU64; WORKERS as usize] = [const { AtomicU64::new(0) }; WORKERS as usize];
fn ok(what: &str, good: bool) { Line::new().s("threadmem: ").s(what).s(if good { " ok" } else { " BAD" }).say(); }
fn worker(i: u64) {
    let p = W.load(SeqCst) as *mut u64;
    let mut n = 0u64;
    while STOP.load(SeqCst) == 0 {
        unsafe { let v = p.add(i as usize * 8).read_volatile(); p.add(i as usize * 8).write_volatile(v + 1); }
        n += 1;
    }
    let seen = unsafe { p.add(i as usize * 8).read_volatile() };
    LOOPS[i as usize].store(n, SeqCst);
    if seen != n { BAD.fetch_add(1, SeqCst); }
    DONE.fetch_add(1, SeqCst);
    futex_wake(&DONE, 1);
}
/// Memory given back in ways where the kernel may think that nobody uses it any more (`threadmem gone`): if the processor of the
/// other thread still knew the page, that thread would write to whatever the frame is used for next.
///
/// First a page whose thread was ended while it ran, and has hardly left its processor. Then a page of the heap, while a
/// thread writes to it: that thread must be stopped by a page fault.
fn gone() -> i32 {
    let (Ok(stack), Ok(p)) = (mem_grow(4), mem_grow(1)) else { return 1 };
    let mut strange = 0u64;
    for _ in 0..30 {
        let Ok(q) = mmap_anon(4096, true, true) else { return 1 };
        W.store(q as u64, SeqCst);
        let Ok(t) = thread(worker, 0, stack, 4 * 4096) else { return 1 };
        while unsafe { q.cast::<u64>().read_volatile() } == 0 { sleep(1); }
        if kill(t).is_err() || munmap(q, 4096).is_err() { return 1; }
        strange += others(20);
    }
    ok("a page whose thread was ended is nobody's any more", strange == 0);
    W.store(p as u64, SeqCst);
    if thread(worker, 0, stack, 4 * 4096).is_err() { return 1; }
    sleep(100);
    ok("a page of the heap given back", mem_shrink(1).is_ok());
    ok("that page is nobody's any more", others(500) == 0);
    say("threadmem: gone\n");
    0
}
/// How often somebody else writes into fresh pages of ours within `ms`.
fn others(ms: u64) -> u64 {
    let mut n = 0;
    let until = uptime_ms() + ms;
    while uptime_ms() < until {
        let Ok(c) = mmap_anon(64 * 4096, true, true) else { continue };
        for _ in 0..5 { n += (0..64 * 512).filter(|i| unsafe { (c as *const u64).add(*i).read_volatile() } != 0).count() as u64; }
        let _ = munmap(c, 64 * 4096);
    }
    n
}
fn main() -> i32 {
    let mut b = [0u8; 16];
    if args_into(&mut b).starts_with(b"gone") { return gone(); }
    let w = match mmap_anon(4 * 4096, true, false) { Ok(p) => p, Err(_) => return 1 };
    let a = match mmap_anon(64 * 4096, true, true) { Ok(p) => p, Err(_) => return 1 };
    let b = match mmap_anon(64 * 4096, true, true) { Ok(p) => p, Err(_) => return 1 };
    unsafe { for i in 0..64 { a.add(i * 4096).write(0x5A); } }
    W.store(w as u64, SeqCst);
    let stacks = match mem_grow(4 * WORKERS) { Ok(p) => p, Err(_) => return 1 };
    for i in 0..WORKERS { if thread(worker, i, unsafe { stacks.add(i as usize * 4 * 4096) }, 4 * 4096).is_err() { return 1; } }
    sleep(200);
    let s0 = mem_stat(STAT_SHOOTDOWNS);
    let used = mem_stat(STAT_USED);
    ok("munmap with running threads", munmap(b, 64 * 4096).is_ok());
    ok("the frames came back", mem_stat(STAT_USED) + 60 <= used);
    ok("mprotect read-only with running threads", mprotect(a, 64 * 4096, false).is_ok());
    ok("contents unchanged", (0..64).all(|i| unsafe { a.add(i * 4096).read() } == 0x5A));
    ok("mprotect back to writable", mprotect(a, 64 * 4096, true).is_ok());
    ok("the page can be written again", { unsafe { a.write(7); a.read() == 7 } });
    let mut moved = 0;
    let mut churn_bad = 0u64;
    for round in 0..60u64 {
        moved += pageout_force(w, 4 * 4096).unwrap_or(0);
        // Fresh pages, likely the frames just taken from the workers' page: fill, wait, check, give back.
        if let Ok(c) = mmap_anon(16 * 4096, true, false) {
            let tag = 0xC0DE_0000_0000_0000u64 | round;
            unsafe { for i in 0..16 * 512 { (c as *mut u64).add(i).write_volatile(tag ^ i as u64); } }
            sleep(10);
            unsafe { for i in 0..16 * 512 { if (c as *mut u64).add(i).read_volatile() != tag ^ i as u64 { churn_bad += 1; } } }
            let _ = munmap(c, 16 * 4096);
        }
        sleep(10);
    }
    Line::new().s("threadmem: ").u(moved).s(" swap-outs of the pages the threads were writing, ").u(mem_stat(STAT_SHOOTDOWNS) - s0).s(" shootdowns").say();
    ok("pageout with running threads", moved > 0);
    ok("shootdowns happened", mem_stat(STAT_SHOOTDOWNS) > s0);
    ok("reused frames intact", churn_bad == 0);
    STOP.store(1, SeqCst);
    while DONE.load(SeqCst) < WORKERS as u32 { let d = DONE.load(SeqCst); let _ = futex_wait(&DONE, d, 2000); }
    Line::new().s("threadmem: workers did ").u(LOOPS[0].load(SeqCst)).s(", ").u(LOOPS[1].load(SeqCst)).s(" and ").u(LOOPS[2].load(SeqCst)).s(" increments").say();
    ok("no increment lost", BAD.load(SeqCst) == 0 && LOOPS.iter().all(|l| l.load(SeqCst) > 0));
    say("threadmem: done\n");
    0
}
