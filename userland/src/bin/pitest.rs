//! Priority-inheritance locks (ABI 1.13): a low-class owner inherits the class of a thread that waits for its
//! lock, the lock goes straight to that waiter, the class drops back, and three threads keep a count right.
#![no_std]
#![no_main]
use aurora_userland::*;
use aurora_userland::sysabi::{self, Errno};
use core::sync::atomic::{AtomicU32, Ordering::SeqCst};
entry!(main);
static M: PiMutex = PiMutex::new();
static COUNT: AtomicU32 = AtomicU32::new(0);
static DONE: AtomicU32 = AtomicU32::new(0);
static GOT: AtomicU32 = AtomicU32::new(0);
fn waiter(_: u64) {
    let _ = set_priority(0, 1);
    M.lock();
    // The owner handed the lock over: this thread owns it on waking.
    if M.owner() == pid() as u32 { GOT.store(1, SeqCst); }
    let _ = M.unlock();
    DONE.fetch_add(1, SeqCst); futex_wake(&DONE, 1);
}
fn counter(_: u64) {
    for _ in 0..1000 { M.lock(); let v = COUNT.load(SeqCst); COUNT.store(v + 1, SeqCst); let _ = M.unlock(); }
    DONE.fetch_add(1, SeqCst); futex_wake(&DONE, 1);
}
fn wait_done(n: u32) { loop { let d = DONE.load(SeqCst); if d >= n { break; } let _ = futex_wait(&DONE, d, 5000); } }
fn main() -> i32 {
    let stacks = match mem_grow(16) { Ok(p) => p, Err(e) => { Line::new().s("pitest: ").s(e.text()).say(); return 1; } };
    let _ = set_priority(0, 0);
    M.lock();
    let before = class();
    if thread(waiter, 0, stacks, 4 * 4096).is_err() { say("pitest: thread failed\n"); return 1; }
    // The owner's class rises once the waiter blocks.
    let t0 = uptime_ms();
    while class() == before && uptime_ms() - t0 < 2000 { sleep(10); }
    Line::new().s("pitest: owner class ").u(before).s(" -> ").u(class()).s(" while a class-1 thread waits").say();
    let busy = !M.try_lock();
    let bad = syscall4(sysabi::SYS_FUTEX, &COUNT as *const _ as u64, sysabi::FUTEX_UNLOCK_PI, 0, 0) == Errno::Perm.ret();
    let _ = M.unlock();
    wait_done(1);
    Line::new().s("pitest: handed over ").u(GOT.load(SeqCst) as u64).s(", class after unlock ").u(class()).say();
    say(if busy && bad { "pitest: unlock by a non-owner refused\n" } else { "pitest: non-owner unlock BAD\n" });
    for i in 0..3u64 {
        if thread(counter, i, unsafe { stacks.add((i as usize + 1) * 4 * 4096) }, 4 * 4096).is_err() { say("pitest: thread failed\n"); return 1; }
    }
    wait_done(4);
    Line::new().s("pitest: count ").u(COUNT.load(SeqCst) as u64).s(" of 3000").say();
    say("pitest: done\n");
    0
}
