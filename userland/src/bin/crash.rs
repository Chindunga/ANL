//! Tries to read kernel memory. The CPU raises a page fault (the kernel's
//! pages are supervisor-only), the kernel ends this process, and nothing
//! else is affected.
#![no_std]
#![no_main]
use aurora_userland::*;
entry!(main);
fn main() -> i32 {
    say("crash: reading kernel memory at 0x100000...\n");
    let v = unsafe { core::ptr::read_volatile(0x10_0000 as *const u64) };
    Line::new().s("crash: read ").hex(v).s(" - isolation is broken").say();
    1
}
