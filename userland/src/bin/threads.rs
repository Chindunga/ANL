//! Three threads share a counter under a futex lock, each with its own thread-local word.
#![no_std]
#![no_main]
use aurora_userland::*;
use aurora_userland::sysabi::Errno;
use core::sync::atomic::{AtomicU32, Ordering::SeqCst};
entry!(main);
static LOCK: AtomicU32 = AtomicU32::new(0);
static COUNTER: AtomicU32 = AtomicU32::new(0);
static DONE: AtomicU32 = AtomicU32::new(0);
static TLS_OK: AtomicU32 = AtomicU32::new(0);
static mut TLS: [[u64; 2]; 3] = [[0; 2]; 3];
fn lock() {
    while LOCK.compare_exchange(0, 1, SeqCst, SeqCst).is_err() { let _ = futex_wait(&LOCK, 1, 1000); }
}
fn unlock() { LOCK.store(0, SeqCst); futex_wake(&LOCK, 1); }
fn worker(i: u64) {
    unsafe { TLS[i as usize][0] = 100 + i; let _ = set_tls(core::ptr::addr_of_mut!(TLS[i as usize]) as *mut u8); }
    for _ in 0..1000 { lock(); let v = COUNTER.load(SeqCst); COUNTER.store(v + 1, SeqCst); unlock(); }
    let mine: u64;
    unsafe { core::arch::asm!("mov {}, fs:[0]", out(reg) mine); }
    if mine == 100 + i { TLS_OK.fetch_add(1, SeqCst); }
    DONE.fetch_add(1, SeqCst);
    futex_wake(&DONE, 1);
}
fn main() -> i32 {
    let me = pid();
    let stacks = match mem_grow(12) { Ok(p) => p, Err(e) => { Line::new().s("threads: ").s(e.text()).say(); return 1; } };
    for i in 0..3u64 {
        match thread(worker, i, unsafe { stacks.add(i as usize * 4 * 4096) }, 4 * 4096) {
            Ok(tid) => { Line::new().s("threads[").u(me).s("]: started thread ").u(tid as u64).s(" of group ").u(group()).say(); }
            Err(e) => { Line::new().s("threads: start failed: ").s(e.text()).say(); return 1; }
        }
    }
    loop { let d = DONE.load(SeqCst); if d >= 3 { break; } let _ = futex_wait(&DONE, d, 5000); }
    Line::new().s("threads: counter ").u(COUNTER.load(SeqCst) as u64).s(", thread-local ok ").u(TLS_OK.load(SeqCst) as u64).s(" of 3").say();
    // Threads share the address space but not the memory quota.
    match mem_grow(1) { Ok(_) => say("threads: leader grow ok\n"), Err(_) => say("threads: leader grow failed\n") }
    // A wait that nobody wakes times out.
    let t0 = uptime_ms();
    match futex_wait(&LOCK, 0, 200) { Err(Errno::Again) if uptime_ms() - t0 >= 150 => say("threads: futex timeout ok\n"), _ => say("threads: futex timeout BAD\n") }
    say("threads: done\n");
    0
}
