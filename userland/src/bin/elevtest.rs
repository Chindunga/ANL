//! Credentials at runtime (ABI 1.9): `setuid` without admin rights, then three requests for admin rights by
//! `elevkid` (the test refuses the first, types a wrong PIN for the second, allows the third) and one by
//! `elevfiltkid`, which has a system-call filter and must be refused without a prompt.
#![no_std]
#![no_main]
use aurora_userland::*;
use aurora_userland::sysabi::Errno;
entry!(main);
fn ok(what: &str, good: bool) { Line::new().s("elevtest: ").s(what).s(if good { " ok" } else { " BAD" }).say(); }

fn run(name: &str) -> i64 {
    match spawn(name) { Ok(pid) => wait(pid).map_or(-1, |(_, code)| code), Err(_) => -1 }
}

fn main() -> i32 {
    let (r, e, s) = ids();
    ok("a program starts with real, effective and saved ids of its user", r == e && e == s && e != 0);
    ok("without admin rights the effective id cannot become the admin's", set_effective_uid(0) == Err(Errno::Perm));
    ok("nor another user's", set_effective_uid(e + 1) == Err(Errno::Perm) && setuid(e + 1) == Err(Errno::Perm));
    ok("switching to an id already held is allowed", set_effective_uid(e) == Ok(()) && setuid(e) == Ok(()) && ids() == (r, e, s));
    ok("a bad mode is refused", syscall(sysabi::SYS_SETUID, 7, e as u64) == Errno::Inval.ret());
    say("elevtest: round refuse\n");
    ok("a refused kid ends normally", run("elevkid") == 0);
    say("elevtest: round wrong\n");
    ok("a kid with wrong PINs ends normally", run("elevkid") == 0);
    say("elevtest: round allow\n");
    ok("an allowed kid ends normally", run("elevkid") == 0);
    ok("a filtered kid ends normally", run("elevfiltkid") == 0);
    ok("this process still has its own ids", ids() == (r, e, s));
    say("elevtest: done\n");
    0
}
