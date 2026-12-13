//! Child for `jittest`: told by message what to try, it breaks W^X and must be ended by the kernel (code -11).
//! "x": run code on a writable page. "w": write to an executable page.
#![no_std]
#![no_main]
use aurora_userland::*;
use aurora_userland::sysabi::{self, MSG_MAX};
entry!(main);
fn main() -> i32 {
    let mut buf = [0u8; 4 + MSG_MAX];
    let Ok((_, n)) = msg_recv_wait(&mut buf, 5000) else { return 2 };
    let Ok(page) = mmap_anon(4096, true, true) else { return 3 };
    unsafe { core::ptr::copy_nonoverlapping([0xB8u8, 42, 0, 0, 0, 0xC3].as_ptr(), page, 6); }
    match buf.get(4..4 + n).and_then(|m| m.first()) {
        Some(b'x') => {
            let f: extern "C" fn() -> i32 = unsafe { core::mem::transmute(page) };
            f();
            say("jitkid: ran code on a writable page BAD\n");
        }
        Some(b'w') => {
            if mprotect_prot(page, 4096, sysabi::PROT_READ | sysabi::PROT_EXEC).is_err() { return 4; }
            unsafe { core::ptr::write_volatile(page, 0x90); }
            say("jitkid: wrote to an executable page BAD\n");
        }
        _ => return 5,
    }
    0
}
