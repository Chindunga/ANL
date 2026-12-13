//! The system-call filter (ABI 1.7): groups are given up and never come back, refused calls return Perm, flags
//! that reach files are checked, threads share the filter, children inherit it, and kill mode ends a child.
#![no_std]
#![no_main]
use aurora_userland::*;
use aurora_userland::sysabi::*;
use core::sync::atomic::{AtomicU32, Ordering::SeqCst};
entry!(main);
fn ok(what: &str, good: bool) { Line::new().s("filtertest: ").s(what).s(if good { " ok" } else { " BAD" }).say(); }
static GO: AtomicU32 = AtomicU32::new(0);
static SEEN: AtomicU32 = AtomicU32::new(0);
fn worker(_: u64) {
    while GO.load(SeqCst) == 0 { let _ = futex_wait(&GO, 0, 1000); }
    let r = match sock_connect("filtertest.none") { Err(Errno::Perm) => 1, Err(Errno::NoEnt) => 2, _ => 3 };
    SEEN.store(r, SeqCst);
    futex_wake(&SEEN, 1);
}
fn main() -> i32 {
    ok("a process starts with every group", allowed() == (ALLOW_ALL, false));
    ok("an unknown bit or flag is refused", syscall(SYS_RESTRICT, ALLOW_ALL as u64, 2) == Errno::Inval.ret());
    // A thread started before the filter changes is covered by it too.
    let Ok(stack) = mem_grow(4) else { return 1 };
    if thread(worker, 0, stack, 4 * 4096).is_err() { say("filtertest: thread BAD\n"); return 1; }
    let keep = ALLOW_ALL & !(ALLOW_SOCKET | ALLOW_FILES | ALLOW_SIGNAL);
    ok("giving up sockets, files and signals", restrict(keep, false) == Ok(keep));
    ok("a socket call is refused with Perm", sock_listen("filtertest.svc", false) == Err(Errno::Perm));
    ok("a file mapping is refused", mmap_file("/hello.txt", 4096, false).map(|_| ()) == Err(Errno::Perm));
    ok("a spawn by path is refused", spawn_path("/system/hello").map(|_| ()) == Err(Errno::Perm));
    ok("kill is refused", kill(99_999) == Err(Errno::Perm));
    ok("pipes still work", pipe().is_ok_and(|(r, w)| handle_close(r).is_ok() && handle_close(w).is_ok()));
    let mut buf = [0u8; 64];
    let anon = mmap_anon(4096, true, false).is_ok();
    ok("anonymous memory still works", anon);
    ok("a group cannot be taken back", restrict(ALLOW_ALL, false) == Ok(keep) && allowed() == (keep, false));
    GO.store(1, SeqCst);
    futex_wake(&GO, 1);
    while SEEN.load(SeqCst) == 0 { let _ = futex_wait(&SEEN, 0, 5000); }
    ok("a thread shares the filter", SEEN.load(SeqCst) == 1);
    // A child inherits it.
    let Ok((r, w)) = pipe() else { return 1 };
    let child = match spawn_with_handle("filterkid", w) { Ok(p) => p, Err(e) => { Line::new().s("filtertest: spawn BAD: ").s(e.text()).say(); return 1 } };
    let mut n = 0;
    while n < 6 {
        match stream_read(r, &mut buf[n..6]) {
            Ok(k) => n += k,
            Err(Errno::Again) => { if chan_wait(&[r], 10_000).is_err() { break; } }
            Err(_) => break,
        }
    }
    let inherited = u32::from_le_bytes(buf[..4].try_into().unwrap());
    ok("a child inherits the filter", n == 6 && inherited == keep && buf[4] == 0);
    ok("the child's socket call is refused", buf[5] == Errno::Perm as u8);
    let code = wait(child).map(|r| r.1).unwrap_or(0);
    Line::new().s("filtertest: filterkid ended with code ").i(code).say();
    ok("kill mode ends the child on a forbidden call", code == EXIT_SYSCALL_DENIED);
    ok("the child's narrowing left this process alone", allowed() == (keep, false));
    let _ = handle_close(r);
    say("filtertest: done\n");
    0
}
