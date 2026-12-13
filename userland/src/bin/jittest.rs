//! Executable and fixed-address mappings (ABI 1.5): code written to a private page runs once the page is made
//! executable (and with that read-only); W^X holds both ways; MAP_FIXED maps at a free address and never over another.
#![no_std]
#![no_main]
use aurora_userland::*;
use aurora_userland::sysabi::{self, Errno};
entry!(main);
fn ok(what: &str, good: bool) { Line::new().s("jittest: ").s(what).s(if good { " ok" } else { " BAD" }).say(); }
fn kid(cmd: &[u8]) -> i64 {
    let Ok(c) = spawn("jitkid") else { return 99 };
    let _ = msg_send(c, cmd);
    wait(c).map(|(_, code)| code).unwrap_or(98)
}
fn main() -> i32 {
    const RX: u64 = sysabi::PROT_READ | sysabi::PROT_EXEC;
    let Ok(page) = mmap_anon(4096, true, true) else { say("jittest: mmap BAD\n"); return 1 };
    unsafe { core::ptr::copy_nonoverlapping([0xB8u8, 42, 0, 0, 0, 0xC3].as_ptr(), page, 6); }
    ok("write and execute together refused", mprotect_prot(page, 4096, sysabi::PROT_READ | sysabi::PROT_WRITE | sysabi::PROT_EXEC) == Err(Errno::Inval));
    ok("made executable", mprotect_prot(page, 4096, RX).is_ok());
    let f: extern "C" fn() -> i32 = unsafe { core::mem::transmute(page) };
    let r = f();
    Line::new().s("jittest: generated code returned ").i(r as i64).say();
    // A JIT flips the page back to writable to change the code, then to executable again.
    ok("made writable again", mprotect(page, 4096, true).is_ok());
    unsafe { core::ptr::write_volatile(page.add(1), 7); }
    ok("executable again", mprotect_prot(page, 4096, RX).is_ok());
    Line::new().s("jittest: changed code returned ").i(f() as i64).say();
    match shm_open("jitshm", 1, sysabi::SHM_CREATE) {
        Ok(id) => {
            if let Ok(p) = mmap_shm(id, 1, true, false) { ok("shared memory cannot be executable", mprotect_prot(p, 4096, RX) == Err(Errno::Inval)); }
            let _ = shm_unlink("jitshm");
        }
        Err(e) => { Line::new().s("jittest: shm_open BAD: ").s(e.text()).say(); }
    }
    Line::new().s("jittest: code on a writable page ended the child with code ").i(kid(b"x")).say();
    Line::new().s("jittest: writing an executable page ended the child with code ").i(kid(b"w")).say();
    // Fixed addresses: 1 MiB above the first mapping is free in a fresh process.
    let at = (page as u64 + (1 << 20)) & !0xFFF;
    match mmap_fixed(at, 8192, true) {
        Ok(p) => {
            ok("MAP_FIXED at the requested address", p as u64 == at);
            unsafe { core::ptr::write_volatile(p.add(4096), 5); }
            ok("MAP_FIXED over a mapping refused", mmap_fixed(at, 4096, true) == Err(Errno::Exist));
            ok("MAP_FIXED on a guard page refused", mmap_fixed(at + 8192, 4096, true) == Err(Errno::Exist));
            ok("MAP_FIXED unaligned refused", mmap_fixed(at + (4 << 20) + 12, 4096, true) == Err(Errno::Inval));
            ok("MAP_FIXED outside the mapping area refused", mmap_fixed(0x40_0000, 4096, true) == Err(Errno::Inval));
            ok("MAP_FIXED unmapped", munmap(p, 8192).is_ok());
            ok("MAP_FIXED reuses the freed range", mmap_fixed(at, 4096, true).is_ok_and(|q| q as u64 == at));
        }
        Err(e) => { Line::new().s("jittest: MAP_FIXED BAD: ").s(e.text()).say(); }
    }
    say("jittest: done\n");
    0
}
