//! Spins forever (yielding). Stop it with `end <pid>`.
#![no_std]
#![no_main]
use aurora_userland::*;
entry!(main);
fn main() -> i32 {
    Line::new().s("spin[").u(pid()).s("]: running until ended").say();
    loop { for _ in 0..100_000 { core::hint::spin_loop(); } yield_now(); }
}
