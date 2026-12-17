//! Calls a function through a pointer of the wrong type (as a corrupted function pointer would); the
//! KCFI check before the call must stop it.
#![no_std]
#![no_main]
use aurora_userland::*;
entry!(main);
#[inline(never)]
fn takes_two(a: u64, b: u64) -> u64 { a ^ b }
fn main() -> i32 {
    let right: fn(u64, u64) -> u64 = takes_two;
    let wrong: fn(&str) -> u64 = unsafe { core::mem::transmute(core::hint::black_box(right as *const ())) };
    let r = core::hint::black_box(wrong)("not two numbers");
    say("cfikid: the wrongly typed call went through (BAD)\n");
    r as i32
}
