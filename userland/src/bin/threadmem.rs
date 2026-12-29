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
static JIT: AtomicU64 = AtomicU64::new(0);
static JIT_REQ: AtomicU32 = AtomicU32::new(0);
static JIT_DONE: AtomicU32 = AtomicU32::new(0);
static JIT_RET: AtomicU64 = AtomicU64::new(0);
const WORKERS: u64 = 3;
static LOOPS: [AtomicU64; WORKERS as usize] = [const { AtomicU64::new(0) }; WORKERS as usize];
fn ok(what: &str, good: bool) { Line::new().s("threadmem: ").s(what).s(if good { " ok" } else { " BAD" }).say(); }
fn worker(i: u64) {
    let p = W.load(SeqCst) as *mut u64;
    let mut n = 0u64;
    let mut jit_seen = 0;
    while STOP.load(SeqCst) == 0 {
        if i == 0 {
            let req = JIT_REQ.load(SeqCst);
            if req != jit_seen {
                let page = JIT.load(SeqCst) as *mut u8;
                // Cache the same page's writable/executable translations on a worker, then
                // switch its permissions on the leader before the next request.
                let value = match req {
                    1 | 3 => unsafe {
                        let v = if req == 1 { 42 } else { 7 };
                        page.add(1).write_volatile(v);
                        page.add(1).read_volatile() as u64
                    },
                    2 | 4 => unsafe { call_generated(page) as u64 },
                    _ => u64::MAX,
                };
                JIT_RET.store(value, SeqCst);
                jit_seen = req;
                JIT_DONE.store(req, SeqCst);
            }
        }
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
fn jit_step(req: u32) -> Option<u64> {
    JIT_REQ.store(req, SeqCst);
    for _ in 0..200 {
        if JIT_DONE.load(SeqCst) == req { return Some(JIT_RET.load(SeqCst)); }
        sleep(10);
    }
    None
}
fn jit_round_trip() -> bool {
    let Ok(page) = mmap_anon(4096, true, true) else { return false };
    unsafe { core::ptr::copy_nonoverlapping([0xB8u8, 42, 0, 0, 0, 0xC3].as_ptr(), page, 6); }
    JIT.store(page as u64, SeqCst);
    let rx = PROT_READ | PROT_EXEC;
    // Do not issue a worker command until the preceding protection call succeeds.
    if jit_step(1) != Some(42) || mprotect_prot(page, 4096, rx).is_err()
        || jit_step(2) != Some(42) || mprotect(page, 4096, true).is_err()
        || jit_step(3) != Some(7) || mprotect_prot(page, 4096, rx).is_err()
        || mprotect_prot(page, 4096, rx).is_err() || jit_step(4) != Some(7) {
        return false;
    }
    // The worker acknowledges only after it has finished accessing the mapping.
    munmap(page, 4096).is_ok()
}
/// Runs in a child of the harness for the expected fatal execution attempt.
fn fault_round_trip(revoke_probe: bool) -> i32 {
    let Ok(page) = mmap_anon(4096, true, true) else { return 90 };
    unsafe { core::ptr::copy_nonoverlapping([0xB8u8, 42, 0, 0, 0, 0xC3].as_ptr(), page, 6); }
    JIT.store(page as u64, SeqCst);
    if jit_step(1) != Some(42) { return 91; }
    let rx = PROT_READ | PROT_EXEC;
    let refused = mprotect_prot(page, 4096, rx) == Err(Errno::Again);
    ok("missing protection acknowledgement returns Again", refused);
    if !refused { return 92; }
    if revoke_probe {
        // The first flush result was withheld: execution must never have been granted.
        // The parent must observe a protection fault, not a normal return from this function.
        say("threadmem: attempting execution after refused revocation\n");
        let _ = unsafe { call_generated(page) };
        say("threadmem: execution after refused revocation BAD\n");
        return 93;
    }
    let retry = mprotect_prot(page, 4096, rx).is_ok() && jit_step(2) == Some(42);
    ok("retry restores executable mapping on a peer", retry);
    if !retry { return 94; }
    if munmap(page, 4096).is_err() { return 95; }
    STOP.store(1, SeqCst);
    while DONE.load(SeqCst) < WORKERS as u32 { let d = DONE.load(SeqCst); let _ = futex_wait(&DONE, d, 2000); }
    0
}
fn main() -> i32 {
    let mut buf = [0u8; 128];
    let mode = arg_block(args_into(&mut buf)).0.next().unwrap_or("");
    if mode == "gone" { return gone(); }
    if mode == "fault-revoke" {
        let code = spawn_with_args("threadmem", b"revoke-probe\0").and_then(wait).map(|(_, code)| code).unwrap_or(96);
        ok("unconfirmed revocation withholds executable permission", code == -11);
        return if code == -11 { 0 } else { 1 };
    }
    let w = match mmap_anon(4 * 4096, true, false) { Ok(p) => p, Err(_) => return 1 };
    let a = match mmap_anon(64 * 4096, true, true) { Ok(p) => p, Err(_) => return 1 };
    let b = match mmap_anon(64 * 4096, true, true) { Ok(p) => p, Err(_) => return 1 };
    unsafe { for i in 0..64 { a.add(i * 4096).write(0x5A); } }
    W.store(w as u64, SeqCst);
    let stacks = match mem_grow(4 * WORKERS) { Ok(p) => p, Err(_) => return 1 };
    for i in 0..WORKERS { if thread(worker, i, unsafe { stacks.add(i as usize * 4 * 4096) }, 4 * 4096).is_err() { return 1; } }
    sleep(200);
    if matches!(mode, "revoke-probe" | "fault-retry") { return fault_round_trip(mode == "revoke-probe"); }
    // The leader's heap is shared with its running threads too. Shrinking it must retire
    // the frame through the same shootdown protocol as an mmap region.
    let heap_page = match mem_grow(1) { Ok(p) => p, Err(_) => return 1 };
    unsafe { heap_page.write_volatile(0x6D); }
    let shrink_before = mem_stat(STAT_SHOOTDOWNS);
    ok("heap shrink with running threads", mem_shrink(1).is_ok() && mem_stat(STAT_SHOOTDOWNS) > shrink_before);
    let s0 = mem_stat(STAT_SHOOTDOWNS);
    let used = mem_stat(STAT_USED);
    ok("munmap with running threads", munmap(b, 64 * 4096).is_ok());
    ok("the frames came back", mem_stat(STAT_USED) + 60 <= used);
    ok("mprotect read-only with running threads", mprotect(a, 64 * 4096, false).is_ok());
    ok("contents unchanged", (0..64).all(|i| unsafe { a.add(i * 4096).read() } == 0x5A));
    ok("mprotect back to writable", mprotect(a, 64 * 4096, true).is_ok());
    ok("the page can be written again", { unsafe { a.write(7); a.read() == 7 } });
    ok("SMP W^X transitions", jit_round_trip());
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
