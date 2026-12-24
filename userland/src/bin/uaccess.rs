//! The kernel must not write where the program itself may not (docs/KERNEL-INVARIANTS.md, U-1): every system
//! call that writes to user memory is given a read-only page, and the priority-inheritance futexes are tried on
//! read-only, shared, copy-on-write and untouched pages.
#![no_std]
#![no_main]
use aurora_userland::*;
use aurora_userland::sysabi::*;
entry!(main);
static CONST: u32 = 0;
fn ok(what: &str, good: bool) { Line::new().s("uaccess: ").s(what).s(if good { " ok" } else { " BAD" }).say(); }
fn at(p: *const u8) -> u32 { unsafe { (p as *const u32).read_volatile() } }
fn set(p: *mut u8, v: u32) { unsafe { (p as *mut u32).write_volatile(v) } }
fn lock(p: *const u8) -> u64 { syscall4(SYS_FUTEX, p as u64, FUTEX_LOCK_PI, 0, 0) }
fn unlock(p: *const u8) -> u64 { syscall4(SYS_FUTEX, p as u64, FUTEX_UNLOCK_PI, 0, 0) }
fn idle(_: u64) {}
/// A second thread reads kernel memory: the crash report must show its stack, which lies in the process's memory.
fn fall(_: u64) {
    unsafe { core::arch::asm!("push r12", "mov rax, qword ptr [0x100000]", "pop r12", in("r12") 0x7472_6561_6421_2121u64, out("rax") _); }
    say("uaccess: read kernel memory: BAD\n");
}
fn crash_in_thread() -> i32 {
    let Ok(stack) = mmap_anon(16 * 1024, true, false) else { return 1; };
    if thread(fall, 0, stack, 16 * 1024).is_err() { say("uaccess: thread BAD\n"); }
    sleep(5000);
    say("uaccess: the process outlived its thread's crash: BAD\n");
    1
}

fn main() -> i32 {
    let mut b = [0u8; 256];
    let block = args_into(&mut b);
    if arg_block(block).0.next() == Some("thread") { return crash_in_thread(); }
    let fault = Errno::Fault.ret();
    let me = pid() as u32 & FUTEX_TID_MASK;
    let Ok(page) = mmap_anon(4096, true, true) else { say("uaccess: mapping BAD\n"); return 1; };
    let whole = |v: u8| (0..4096).all(|i| unsafe { page.add(i).read_volatile() } == v);

    // Calls that write a result: refused, and not one byte of the page changes.
    for i in 0..4096 { unsafe { page.add(i).write(0x5A); } }
    ok("page made read-only", mprotect(page, 4096, false).is_ok());
    let p = page as u64;
    let calls: [(&str, u64, [u64; 5]); 9] = [
        ("read", sysabi::SYS_READ, [p, 64, 0, 0, 0]),
        ("msg_recv", SYS_MSG_RECV, [p, 256, 0, 0, 0]),
        ("getrandom", SYS_GETRANDOM, [p, 64, 0, 0, 0]),
        ("args", SYS_ARGS, [p, 64, 0, 0, 0]),
        ("wait", SYS_WAIT, [0, p, WNOHANG, 0, 0]),
        ("power status", SYS_POWER, [POWER_STATUS, p, 256, 0, 0]),
        ("chan_create", SYS_CHAN_CREATE, [p, 0, 0, 0, 0]),
        ("pipe_create", SYS_PIPE_CREATE, [p, 0, 0, 0, 0]),
        ("thread stack", SYS_THREAD, [idle as usize as u64, p + 4096, 0, 0, 0]),
    ];
    for (name, nr, a) in calls {
        let r = syscall6(nr, a[0], a[1], a[2], a[3], a[4], 0);
        ok(name, r == fault && whole(0x5A));
    }
    let req = [0x12u8];
    ok("call reply", syscall4(sysabi::SYS_CALL, req.as_ptr() as u64, 1, p, 256) == fault && whole(0x5A));
    match chan_create() {
        Ok((a, b)) => {
            let _ = chan_write(a, b"kept", &[]);
            let mut buf = [0u8; 16];
            let r1 = syscall6(SYS_CHAN_READ, b as u64, p, 16, 0, 0, 0);
            let r2 = syscall6(SYS_CHAN_READ, b as u64, buf.as_mut_ptr() as u64, 16, p, 4, 0);
            ok("chan_read", r1 == fault && r2 == fault && whole(0x5A));
            ok("the refused message was not lost", matches!(chan_read(b, &mut buf, &mut []), Ok((4, 0))) && &buf[..4] == b"kept");
        }
        Err(_) => ok("chan_create", false),
    }
    match sock_listen("uaccess-test", false) {
        Ok(l) => ok("sock_accept", syscall(SYS_SOCK_ACCEPT, l as u64, p) == fault && whole(0x5A)),
        Err(_) => ok("sock_listen", false),
    }

    // Priority-inheritance futexes write the lock word.
    let _ = mprotect(page, 4096, true);
    set(page, 0);
    let _ = mprotect(page, 4096, false);
    ok("lock on a read-only page refused", lock(page) == fault && at(page) == 0);
    let _ = mprotect(page, 4096, true);
    set(page, me);
    let _ = mprotect(page, 4096, false);
    ok("unlock on a read-only page refused", unlock(page) == fault && at(page) == me);
    // Reading the word is all a plain wait does: it still works there.
    ok("wait on a read-only page allowed", syscall4(SYS_FUTEX, p, FUTEX_WAIT, 1 ^ me as u64, 10) == Errno::Again.ret());
    let c = &raw const CONST as *const u8;
    ok("lock on the program's constants refused", lock(c) == fault && at(c) == 0);
    let clock = syscall(SYS_GETID, ID_TIME_PAGE, 0);
    if clock != 0 {
        // The clock page is one page for every process; its last word is unused.
        let w = (clock + 4092) as *const u8;
        let v = at(w);
        ok("lock on the kernel's clock page refused", lock(w) == fault && at(w) == v);
    }

    // One object, mapped writable, read-only and copy-on-write.
    let id = match shm_open("uaccess", 1, SHM_CREATE | SHM_EXCL) { Ok(i) => i, Err(e) => { Line::new().s("uaccess: shm_open BAD: ").s(e.text()).say(); return 1; } };
    if let (Ok(rw), Ok(ro), Ok(cow)) = (mmap_shm(id, 1, true, false), mmap_shm(id, 1, false, false), mmap_shm(id, 1, true, true)) {
        ok("lock through the read-only side refused", lock(ro) == fault && at(rw) == 0);
        ok("lock through the writable side", lock(rw) == 0 && at(ro) == me);
        ok("unlock through the read-only side refused", unlock(ro) == fault && at(rw) == me);
        ok("unlock through the writable side", unlock(rw) == 0 && at(ro) == 0);
        ok("lock on a copy-on-write page stays private", lock(cow) == 0 && at(cow) == me && at(rw) == 0);
        for m in [rw, ro, cow] { let _ = munmap(m, 4096); }
    } else { ok("shared mappings", false); }
    let _ = shm_unlink("uaccess");
    match mmap_anon(4096, true, false) {
        Ok(fresh) => ok("lock on an untouched page", lock(fresh) == 0 && at(fresh) == me && unlock(fresh) == 0 && at(fresh) == 0),
        Err(_) => ok("lazy mapping", false),
    }
    say("uaccess: done\n");
    0
}
