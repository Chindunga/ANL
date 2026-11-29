//! CPU-bound: counts primes below 400000 by trial division. Never yields, so
//! the desktop stays responsive only because the timer preempts it.
#![no_std]
#![no_main]
use aurora_userland::*;
entry!(main);
fn main() -> i32 {
    let t0 = uptime_ms();
    let me = pid();
    let mut count = 0u64;
    let mut n = 2u64;
    while n < 400_000 {
        let mut d = 2u64;
        let mut prime = true;
        while d * d <= n { if n % d == 0 { prime = false; break; } d += 1; }
        if prime { count += 1; }
        if n % 100_000 == 0 { Line::new().s("primes[").u(me).s("]: ").u(count).s(" below ").u(n).say(); }
        n += 1;
    }
    Line::new().s("primes[").u(me).s("]: done, ").u(count).s(" primes below 400000 in ").u(uptime_ms() - t0).s(" ms").say();
    0
}
