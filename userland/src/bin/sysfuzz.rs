//! System-call fuzzer: starts `sysfuzzkid` children one after another (four at a time), each making
//! thousands of system calls with random numbers and arguments; a child still running after its time is
//! killed. The kernel must stay up and answer; a child's end code is its own business. Prints a summary.
#![no_std]
#![no_main]
use aurora_userland::*;
entry!(main);

const KIDS: usize = 160;
const AT_ONCE: usize = 4;
const LIMIT_MS: u64 = 3000;

fn main() -> i32 {
    let (mut started, mut normal, mut killed, mut faulted, mut refused) = (0usize, 0usize, 0usize, 0usize, 0usize);
    let mut live: [(u32, u64); AT_ONCE] = [(0, 0); AT_ONCE];
    let t0 = uptime_ms();
    while started < KIDS || live.iter().any(|l| l.0 != 0) {
        for slot in live.iter_mut() {
            if slot.0 == 0 && started < KIDS {
                match spawn("sysfuzzkid") { Ok(p) => { *slot = (p, uptime_ms()); started += 1; } Err(_) => { refused += 1; started += 1; } }
            }
            if slot.0 == 0 { continue; }
            match try_wait(slot.0) {
                Ok((_, code)) => { if code == 0 { normal += 1; } else { faulted += 1; } slot.0 = 0; }
                Err(sysabi::Errno::Again) => {
                    if uptime_ms() - slot.1 > LIMIT_MS { let _ = kill(slot.0); let _ = wait(slot.0); killed += 1; slot.0 = 0; }
                }
                Err(_) => slot.0 = 0,
            }
        }
        sleep(20);
    }
    Line::new().s("sysfuzz: ").u(KIDS as u64).s(" children in ").u((uptime_ms() - t0) / 1000).s(" s: ").u(normal as u64).s(" finished, ")
        .u(faulted as u64).s(" ended by a fault or signal, ").u(killed as u64).s(" killed after ").u(LIMIT_MS / 1000).s(" s, ")
        .u(refused as u64).s(" not started").say();
    say("sysfuzz: done, the kernel is still up\n");
    0
}
