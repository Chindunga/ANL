//! Tries to read kernel memory. The CPU raises a page fault (the kernel's
//! pages are supervisor-only), the kernel ends this process, and nothing
//! else is affected.
#![no_std]
#![no_main]
use aurora_userland::*;
entry!(main);
fn main() -> i32 {
    say("crash: reading kernel memory at 0x100000...\n");
    // Known values in r12 and r13, so the crash report's registers can be checked.
    let v: u64;
    unsafe { core::arch::asm!("mov rax, qword ptr [0x100000]", in("r12") 0x1234_5678_9abc_def0u64, in("r13") 0x0bad_cafe_u64, out("rax") v); }
    Line::new().s("crash: read ").hex(v).s(" - isolation is broken").say();
    1
}
