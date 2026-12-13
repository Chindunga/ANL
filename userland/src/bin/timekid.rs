//! Child for `timetest`: tries to write the clock page, which is read-only; the kernel ends it with a fault.
#![no_std]
#![no_main]
use aurora_userland::*;
use aurora_userland::sysabi::*;
entry!(main);
fn main() -> i32 {
    let a = syscall(SYS_GETID, ID_TIME_PAGE, 0);
    if a == 0 { return 2; }
    unsafe { core::ptr::write_volatile((a + 16) as *mut u64, 0); }
    say("timekid: wrote the clock page\n");
    1
}
