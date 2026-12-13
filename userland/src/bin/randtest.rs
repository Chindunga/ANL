//! getrandom from the kernel's generator (seeded from the CPU generator and the entropy pool, or the pool alone):
//! draws differ, bits are balanced, the size limit holds, and this run's random addresses are printed so two
//! runs can be compared.
#![no_std]
#![no_main]
use aurora_userland::*;
use aurora_userland::sysabi::*;
entry!(main);
fn ok(what: &str, good: bool) { Line::new().s("randtest: ").s(what).s(if good { " ok" } else { " BAD" }).say(); }
fn main() -> i32 {
    let (mut a, mut b) = ([0u8; 32], [0u8; 32]);
    let got = random(&mut a).is_ok() && random(&mut b).is_ok();
    ok("getrandom answers", got);
    ok("two draws differ and are not zero", a != b && a != [0; 32] && b != [0; 32]);
    let mut big = [0u8; 256];
    let mut ones = 0u32;
    for _ in 0..16 { if random(&mut big).is_err() { break; } ones += big.iter().map(|x| x.count_ones()).sum::<u32>(); }
    // 32768 bits: a fair source lands within about 6 standard deviations (90 bits) of half.
    Line::new().s("randtest: ones in 32768 bits: ").u(ones as u64).say();
    ok("bits are balanced", ones.abs_diff(16384) < 550);
    let mut one = [0u8; 257];
    ok("257 bytes are refused", syscall(SYS_GETRANDOM, one.as_mut_ptr() as u64, 257) == Errno::Inval.ret());
    let stack = &one as *const _ as u64;
    let page = syscall(SYS_GETID, ID_TIME_PAGE, 0);
    let heap = mem_grow(1).map_or(0, |p| p as u64);
    Line::new().s("randtest: addresses stack ").hex(stack).s(" clock ").hex(page).s(" heap ").hex(heap).say();
    say("randtest: done\n");
    0
}
