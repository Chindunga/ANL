//! Prints who and where it is, then exits.
#![no_std]
#![no_main]
use aurora_userland::*;
entry!(main);
fn main() -> i32 {
    let rsp: u64;
    let cs: u64;
    unsafe { core::arch::asm!("mov {}, rsp", out(reg) rsp); core::arch::asm!("mov {}, cs", out(reg) cs); }
    Line::new().s("hello from user mode: pid ").u(pid()).s(", ring ").u(cs & 3).s(", uptime ").u(uptime_ms()).s(" ms").say();
    Line::new().s("  code at ").hex(main as usize as u64).s(", stack at ").hex(rsp).say();
    if let Some(abi) = console_abi().filter(|v| v.supports(CONSOLE_ABI)) {
        Line::new().s("console ABI ").u(abi.major.into()).s(".").u(abi.minor.into()).say();
    } else {
        say("console ABI version unavailable or incompatible; using legacy output\n");
    }
    0
}
