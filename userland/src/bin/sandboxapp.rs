//! A tool packaged with `sandbox=app`: reports the limits the kernel put on it before its first instruction.
#![no_std]
#![no_main]
use aurora_userland::*;
use aurora_userland::sysabi::*;
entry!(main);
fn ok(what: &str, good: bool) { Line::new().s("sandboxapp: ").s(what).s(if good { " ok" } else { " BAD" }).say(); }
fn main() -> i32 {
    let (n, on, locked) = veil();
    Line::new().s("sandboxapp: ").i(n as i64).s(" path(s), locked ").i(locked as i64).say();
    ok("it starts with locked path limits", on && locked && n == 5);
    ok("it starts without drivers, service reports or signals", allowed() == (ALLOW_ALL & !(ALLOW_DRIVER | ALLOW_SERVICE | ALLOW_SIGNAL), false));
    ok("signals to other processes are refused", kill(1) == Err(Errno::Perm));
    ok("a file outside its paths is refused by the kernel", mmap_file("/etc/aura/users", 4096, false).map(|_| ()) == Err(Errno::Acces));
    ok("its paths cannot be widened", unveil("/", UNVEIL_READ) == Err(Errno::Perm));
    say("sandboxapp: done\n");
    0
}
