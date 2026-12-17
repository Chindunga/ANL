//! A process with a system-call filter may not ask for admin rights: refused at once, with no prompt.
#![no_std]
#![no_main]
use aurora_userland::*;
use aurora_userland::sysabi::{self as s, Errno};
entry!(main);
fn main() -> i32 {
    let _ = restrict(s::ALLOW_ALL & !s::ALLOW_SIGNAL, false);
    let t0 = uptime_ms();
    let r = elevate("a filtered process");
    let good = r == Err(Errno::Perm) && uptime_ms() - t0 < 2000 && uid() != 0;
    Line::new().s("elevfiltkid: a filtered process is refused without a prompt").s(if good { " ok" } else { " BAD" }).say();
    0
}
