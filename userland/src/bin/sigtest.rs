//! Signals, process groups and sessions (ABI 1.5).
#![no_std]
#![no_main]
use aurora_userland::*;
use aurora_userland::sysabi::{self, Errno};
use core::sync::atomic::{AtomicU32, Ordering};
entry!(main);
static USR1: AtomicU32 = AtomicU32::new(0);
static CHLD: AtomicU32 = AtomicU32::new(0);
fn on_usr1(_: u64) { USR1.fetch_add(1, Ordering::SeqCst); }
fn on_chld(_: u64) { CHLD.fetch_add(1, Ordering::SeqCst); }
fn check(ok: bool, good: &str, bad: &str) { say(if ok { good } else { bad }); say("\n"); }
fn code(c: u32) -> i64 { wait(c).map(|(_, x)| x).unwrap_or(i64::MIN) }
fn main() -> i32 {
    let me = pid() as u32;
    Line::new().s("sigtest[").u(me as u64).s("]: group ").u(pgid()).s(", session ").u(sid()).say();
    // A handler runs as the kill call returns; ignored signals are dropped.
    let _ = on_signal(sysabi::SIGUSR1, on_usr1);
    let _ = send_signal(me, sysabi::SIGUSR1);
    check(USR1.load(Ordering::SeqCst) == 1, "sigtest: USR1 handler ran once", "sigtest: USR1 handler BAD");
    let _ = ignore_signal(sysabi::SIGUSR2);
    let _ = send_signal(me, sysabi::SIGUSR2);
    say("sigtest: USR2 ignored, still running\n");
    let _ = on_signal(sysabi::SIGCHLD, on_chld);
    // A handled TERM interrupts the child's blocked receive.
    if let Ok(k) = spawn("sigkid") {
        sleep(300);
        let _ = send_signal(k, sysabi::SIGTERM);
        let c = code(k);
        Line::new().s("sigtest: sigkid exited with code ").i(c).say();
    }
    // The default action of TERM ends a program with code -15.
    if let Ok(k) = spawn("spin") {
        let _ = send_signal(k, sysabi::SIGTERM);
        Line::new().s("sigtest: spin ended by TERM with code ").i(code(k)).say();
    }
    // Groups: a child moved into its own group is the only one a group signal reaches.
    if let (Ok(a), Ok(b)) = (spawn("spin"), spawn("spin")) {
        check(set_pgid(a, a).is_ok(), "sigtest: child moved to its own group", "sigtest: setpgid BAD");
        let _ = signal_group(a, sysabi::SIGTERM);
        let ca = code(a);
        let alive = matches!(try_wait(b), Err(Errno::Again));
        Line::new().s("sigtest: group signal ended ").s(if ca == -15 { "its group" } else { "WRONG" }).s(", other child ").s(if alive { "still running" } else { "GONE" }).say();
        let _ = kill(b); let _ = wait(b);
    }
    check(matches!(signal_group(65000, sysabi::SIGTERM), Err(Errno::Srch)), "sigtest: empty group refused", "sigtest: empty group BAD");
    check(matches!(new_session(), Err(Errno::Perm)), "sigtest: group leader cannot start a session", "sigtest: setsid BAD");
    check(matches!(set_pgid(1, 0), Err(Errno::Srch)), "sigtest: setpgid of a stranger refused", "sigtest: setpgid stranger BAD");
    check(matches!(send_signal(1, sysabi::SIGTERM), Err(Errno::Perm)), "sigtest: initd cannot be signalled", "sigtest: initd signal BAD");
    check(matches!(send_signal(me, 31), Err(Errno::Inval)), "sigtest: unknown signal refused", "sigtest: unknown signal BAD");
    check(matches!(on_signal(sysabi::SIGKILL, on_usr1), Err(Errno::Inval)), "sigtest: KILL cannot be handled", "sigtest: KILL handler BAD");
    check(syscall(sysabi::SYS_SIGRETURN, 0, 0) == Errno::Inval.ret(), "sigtest: sigreturn outside a handler refused", "sigtest: sigreturn BAD");
    sleep(100);
    Line::new().s("sigtest: SIGCHLD handler ran ").u(CHLD.load(Ordering::SeqCst) as u64).s(" times").say();
    say("sigtest: done\n");
    0
}
