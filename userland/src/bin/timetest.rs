//! ABI versioning and the clock page (ABI 1.7): `abi` reports the kernel's version, `abi_query` names the version
//! and filter group of each call, and the clock reads without a system call from a read-only page that the kernel
//! updates each tick.
#![no_std]
#![no_main]
use aurora_userland::*;
use aurora_userland::sysabi::*;
entry!(main);
fn ok(what: &str, good: bool) { Line::new().s("timetest: ").s(what).s(if good { " ok" } else { " BAD" }).say(); }
fn tsc() -> u64 { unsafe { core::arch::x86_64::_rdtsc() } }
fn main() -> i32 {
    ok("abi reports the kernel's version", console_abi().is_some_and(|v| v.major == 1 && v.minor == ABI_MINOR));
    ok("abi_query names a call's version and group", abi_query(SYS_PIPE_CREATE) == Ok((7, ALLOW_IPC)) && abi_query(sysabi::SYS_SAY) == Ok((0, ALLOW_CONSOLE)));
    ok("abi_query of a call that does not exist is NoSys", abi_query(0x01) == Err(Errno::NoSys) && abi_query(0xff) == Err(Errno::NoSys));
    ok("has_call finds the calls this kernel has", has_call(SYS_RESTRICT) && has_call(SYS_CHAN_WAIT) && !has_call(0xfe));
    let a = syscall(SYS_GETID, ID_TIME_PAGE, 0);
    ok("every process has a clock page", a != 0 && !is_error(a));
    let magic = unsafe { core::ptr::read_volatile(a as *const u32) };
    let version = unsafe { core::ptr::read_volatile((a + 4) as *const u32) };
    ok("the page carries its magic and version", magic == timepage::MAGIC && version == timepage::VERSION);
    let Some((ms, unix)) = clock_page() else { ok("the page reads", false); return 1 };
    let sys = uptime_ms_syscall();
    ok("its milliseconds agree with the up call", sys.abs_diff(ms) <= 20);
    ok("its Unix seconds agree with the clock call", unix_time().abs_diff(unix) <= 1);
    // The system's time zone, once configd, its authority, has said it; the tests set none, so it is the default.
    ok("the machine's time zone is in it", zone_minutes() == Some(120));
    sleep(200);
    let later = clock_page().map_or(0, |c| c.0);
    ok("it advances while the process sleeps", later >= ms + 190 && later <= ms + 400);
    ok("it is outside every mapping: munmap refuses it", munmap(a as *mut u8, 4096).is_err());
    ok("mprotect cannot make it writable", mprotect(a as *mut u8, 4096, true).is_err());
    // Cost: reading the page against the up call.
    let t0 = tsc();
    let mut x = 0;
    for _ in 0..1000 { x ^= uptime_ms(); }
    let t1 = tsc();
    for _ in 0..1000 { x ^= uptime_ms_syscall(); }
    let t2 = tsc();
    let (page, call) = ((t1 - t0) / 1000, (t2 - t1) / 1000);
    Line::new().s("timetest: cycles per read: page ").u(page).s(", system call ").u(call).s(if x == 1 { " " } else { "" }).say();
    ok("reading the page is cheaper than the system call", page < call);
    let kid = match spawn("timekid") { Ok(p) => p, Err(e) => { Line::new().s("timetest: spawn BAD: ").s(e.text()).say(); return 1 } };
    let code = wait(kid).map(|r| r.1).unwrap_or(0);
    Line::new().s("timetest: timekid ended with code ").i(code).say();
    ok("writing the page ends the writer with a fault", code == -11);
    say("timetest: done\n");
    0
}
