//! Overruns a stack buffer past its end (over the canary); the canary check must stop it on return.
#![no_std]
#![no_main]
use aurora_userland::*;
entry!(main);
#[inline(never)]
fn overrun(n: usize) -> u8 {
    let mut buf = [0u8; 32];
    let p = core::hint::black_box(buf.as_mut_ptr());
    for i in 0..n { unsafe { p.add(i).write_volatile(0x41) }; }
    core::hint::black_box(&buf);
    buf[0]
}
fn main() -> i32 {
    let v = overrun(core::hint::black_box(48));
    say("smashkid: returned past a smashed canary (BAD)\n");
    v as i32
}
