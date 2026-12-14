//! Writes to a relocated pointer (in the RELRO segment): the page must be read-only, so this faults.
#![no_std]
#![no_main]
use aurora_userland::*;
entry!(main);
static TEXT: &str = "relocated at load";
fn main() -> i32 {
    let p = core::hint::black_box(core::ptr::addr_of!(TEXT) as *mut usize);
    unsafe { p.write_volatile(0) };
    say("relrokid: wrote to relocated data (BAD)\n");
    0
}
