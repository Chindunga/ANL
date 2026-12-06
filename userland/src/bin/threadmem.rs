//! munmap, mprotect and pageout in a process whose other threads are running flat out on other CPUs.
//! Two workers increment words in a shared page the whole time; none of their increments may be lost.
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
static LOOPS: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];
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
fn main() -> i32 {
    let w = match mmap_anon(4 * 4096, true, false) { Ok(p) => p, Err(_) => return 1 };
    let a = match mmap_anon(64 * 4096, true, true) { Ok(p) => p, Err(_) => return 1 };
    let b = match mmap_anon(64 * 4096, true, true) { Ok(p) => p, Err(_) => return 1 };
    unsafe { for i in 0..64 { a.add(i * 4096).write(0x5A); } }
    W.store(w as u64, SeqCst);
    let stacks = match mem_grow(8) { Ok(p) => p, Err(_) => return 1 };
    for i in 0..2u64 { if thread(worker, i, unsafe { stacks.add(i as usize * 4 * 4096) }, 4 * 4096).is_err() { return 1; } }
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
    for _ in 0..30 { moved += pageout_force(w, 4 * 4096).unwrap_or(0); sleep(20); }
    Line::new().s("threadmem: ").u(moved).s(" swap-outs of the pages the threads were writing, ").u(mem_stat(STAT_SHOOTDOWNS) - s0).s(" shootdowns").say();
    ok("pageout with running threads", moved > 0);
    ok("shootdowns happened", mem_stat(STAT_SHOOTDOWNS) > s0);
    STOP.store(1, SeqCst);
    while DONE.load(SeqCst) < 2 { let d = DONE.load(SeqCst); let _ = futex_wait(&DONE, d, 2000); }
    Line::new().s("threadmem: workers did ").u(LOOPS[0].load(SeqCst)).s(" and ").u(LOOPS[1].load(SeqCst)).s(" increments").say();
    ok("no increment lost", BAD.load(SeqCst) == 0 && LOOPS[0].load(SeqCst) > 0);
    say("threadmem: done\n");
    0
}
