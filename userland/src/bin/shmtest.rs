//! Shared memory between processes, copy-on-write private mappings and the object rules.
#![no_std]
#![no_main]
use aurora_userland::*;
use aurora_userland::sysabi::*;
entry!(main);
fn ok(what: &str, good: bool) { Line::new().s("shmtest: ").s(what).s(if good { " ok" } else { " BAD" }).say(); }
fn put(p: *mut u8, text: &str) { for (i, b) in text.bytes().enumerate() { unsafe { p.add(i).write(b); } } unsafe { p.add(text.len()).write(0); } }
fn get<'a>(p: *const u8, buf: &'a mut [u8; 48]) -> &'a str {
    let mut n = 0;
    while n < 47 { let b = unsafe { p.add(n).read() }; if b == 0 { break; } buf[n] = b; n += 1; }
    core::str::from_utf8(&buf[..n]).unwrap_or("?")
}
fn main() -> i32 {
    ok("opening a missing object refused", shm_open("nope", 0, 0) == Err(Errno::NoEnt));
    ok("bad name refused", shm_open("a/b", 1, SHM_CREATE) == Err(Errno::Inval));
    ok("oversized object refused", shm_open("big", 1000, SHM_CREATE) == Err(Errno::Inval));
    ok("overflow-sized object refused before reclaim", shm_open("big", usize::MAX, SHM_CREATE) == Err(Errno::Inval));
    let id = match shm_open("buf", 2, SHM_CREATE | SHM_EXCL) { Ok(i) => i, Err(e) => { Line::new().s("shmtest: create failed: ").s(e.text()).say(); return 1; } };
    ok("exclusive create twice refused", shm_open("buf", 2, SHM_CREATE | SHM_EXCL) == Err(Errno::Exist));
    ok("open by name returns the same id", shm_open("buf", 0, 0) == Ok(id));
    let shared = mmap_shm(id, 2, true, false).unwrap_or(core::ptr::null_mut());
    let cow = mmap_shm(id, 2, true, true).unwrap_or(core::ptr::null_mut());
    ok("two mappings of one object", !shared.is_null() && !cow.is_null() && shared != cow);
    put(shared, "written by the parent");
    let mut b = [0u8; 48];
    ok("a second mapping sees the write", get(cow, &mut b) == "written by the parent");
    // Copy-on-write: a private write must not reach the shared object.
    let (_, r0) = mem_info();
    put(cow, "private edit");
    let (_, r1) = mem_info();
    let mut b2 = [0u8; 48];
    ok("copy-on-write keeps the edit private", get(cow, &mut b) == "private edit" && get(shared, &mut b2) == "written by the parent");
    Line::new().s("shmtest: copy-on-write copied ").u(r1.saturating_sub(r0)).s(" page").say();
    // A write through the shared mapping after the copy is not seen by the private one.
    put(shared, "second shared write");
    ok("private page no longer follows the object", get(cow, &mut b) == "private edit");
    // Another process of the same user opens it by name and answers.
    put(shared, "ask");
    match spawn("shmkid") {
        Ok(c) => {
            Line::new().s("shmtest: child started, ").u(c as u64).say();
            let r = wait(c);
            Line::new().s("shmtest: child ").s(if matches!(r, Ok((_, 0))) { "finished" } else { "FAILED" }).say();
        }
        Err(e) => { Line::new().s("shmtest: spawn failed: ").s(e.text()).say(); }
    }
    ok("the child's write is visible here", get(shared, &mut b) == "answered by the child");
    // Unlinking removes the name but not live mappings.
    ok("unlink", shm_unlink("buf").is_ok());
    ok("name gone after unlink", shm_open("buf", 0, 0) == Err(Errno::NoEnt));
    ok("mapping survives unlink", get(shared, &mut b) == "answered by the child");
    // A shared region can only be unmapped whole.
    ok("partial unmap of a shared region refused", munmap(shared, 4096) == Err(Errno::Inval));
    ok("whole unmap", munmap(shared, 2 * 4096).is_ok() && munmap(cow, 2 * 4096).is_ok());
    // The other process's memory, and with it its mapping, is given back a moment after `wait` has told of its end.
    for _ in 0..200 { if mem_stat(STAT_SHM_PAGES) == 0 { break; } sleep(10); }
    Line::new().s("shmtest: shared pages left in the system ").u(mem_stat(STAT_SHM_PAGES)).say();
    // Unlinking the name does not release a live object's charge against its owner's quota.
    let mut mapped = [core::ptr::null_mut(); 8];
    for p in &mut mapped {
        let id = match shm_open("held", 1, SHM_CREATE | SHM_EXCL) { Ok(id) => id, Err(_) => return 1 };
        *p = match mmap_shm(id, 1, true, false) { Ok(p) => p, Err(_) => return 1 };
        if shm_unlink("held").is_err() { return 1; }
    }
    ok("unlinked live objects still count against quota", shm_open("held", 1, SHM_CREATE) == Err(Errno::NoMem));
    for p in mapped { let _ = munmap(p, 4096); }
    ok("quota returned after unmap", shm_open("held", 1, SHM_CREATE | SHM_EXCL).is_ok() && shm_unlink("held").is_ok());
    say("shmtest: done\n");
    0
}
