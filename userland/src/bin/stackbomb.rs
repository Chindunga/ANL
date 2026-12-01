//! Recurses until the stack runs into its guard page.
#![no_std]
#![no_main]
use aurora_userland::*;
entry!(main);
#[inline(never)]
fn deeper(n: u64) -> u64 {
    let pad = [n as u8; 512];
    let r = if n < 1_000_000 { deeper(n + 1) } else { 0 };
    r + pad[(n % 512) as usize] as u64
}
fn main() -> i32 {
    say("stackbomb: recursing\n");
    let r = deeper(0);
    Line::new().s("stackbomb: NOT STOPPED ").u(r).say();
    0
}
