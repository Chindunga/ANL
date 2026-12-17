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
/// Stop and continue (STOP, TSTP, CONT) and blocked signals (ABI 1.13).
fn stop_and_masks(me: u32) {
    use core::sync::atomic::AtomicU64;
    let Ok(id) = shm_open("stopctr", 1, sysabi::SHM_CREATE) else { say("sigtest: shm BAD\n"); return };
    let Ok(p) = mmap_shm(id, 1, true, false) else { say("sigtest: map BAD\n"); return };
    let n = unsafe { &*(p as *const AtomicU64) };
    if let Ok(k) = spawn("stopkid") {
        let moving = |ms: u64| { let a = n.load(Ordering::Relaxed); sleep(ms); n.load(Ordering::Relaxed) != a };
        let ran = moving(300);
        let _ = send_signal(k, sysabi::SIGSTOP);
        sleep(100);
        let held = !moving(400);
        let _ = send_signal(k, sysabi::SIGCONT);
        let again = moving(300);
        Line::new().s("sigtest: stopkid ").s(if ran && held && again { "ran, stopped on STOP, ran again on CONT" } else { "STOP/CONT BAD" }).say();
        // ABI 1.13: the stop and the continue were each reported once to the parent.
        let first = wait_changes(k, sysabi::WNOHANG);
        let _ = send_signal(k, sysabi::SIGSTOP);
        let stopped = wait_changes(k, 0);
        let none = wait_changes(k, sysabi::WNOHANG);
        let _ = send_signal(k, sysabi::SIGCONT);
        let cont = wait_changes(k, 0);
        let plain = try_wait(k);
        check(first == Ok((k, ChildEvent::Continued)) && stopped == Ok((k, ChildEvent::Stopped(sysabi::SIGSTOP))) && matches!(none, Err(Errno::Again))
            && cont == Ok((k, ChildEvent::Continued)) && matches!(plain, Err(Errno::Again)),
            "sigtest: wait reported the stop and the continue once each", "sigtest: wait stop reports BAD");
        let _ = send_signal(k, sysabi::SIGTSTP);
        sleep(100);
        let held = !moving(400);
        check(held && matches!(try_wait(k), Err(Errno::Again)), "sigtest: TSTP stopped it by default", "sigtest: TSTP BAD");
        // A stopped process still ends on KILL.
        let _ = send_signal(k, sysabi::SIGKILL);
        Line::new().s("sigtest: stopped stopkid ended by KILL with code ").i(code(k)).say();
    }
    check(matches!(on_signal(sysabi::SIGSTOP, on_usr1), Err(Errno::Inval)) && matches!(ignore_signal(sysabi::SIGSTOP), Err(Errno::Inval)),
        "sigtest: STOP cannot be handled or ignored", "sigtest: STOP handler BAD");
    // Masks: a blocked handled signal waits for the unblock; a blocked default action too.
    let before = USR1.load(Ordering::SeqCst);
    let _ = sig_mask(sysabi::SIG_BLOCK, 1 << sysabi::SIGUSR1);
    let _ = send_signal(me, sysabi::SIGUSR1);
    let held = USR1.load(Ordering::SeqCst) == before;
    let _ = sig_mask(sysabi::SIG_UNBLOCK, 1 << sysabi::SIGUSR1);
    check(held && USR1.load(Ordering::SeqCst) == before + 1, "sigtest: blocked USR1 ran once it was unblocked", "sigtest: USR1 mask BAD");
    let _ = sig_mask(sysabi::SIG_BLOCK, 1 << sysabi::SIGTERM);
    let _ = send_signal(me, sysabi::SIGTERM);
    say("sigtest: blocked TERM did not end it\n");
    let _ = ignore_signal(sysabi::SIGTERM);
    let _ = sig_mask(sysabi::SIG_UNBLOCK, 1 << sysabi::SIGTERM);
    let _ = default_signal(sysabi::SIGTERM);
    say("sigtest: pending TERM dropped when ignored\n");
    let _ = sig_mask(sysabi::SIG_SETMASK, (1 << sysabi::SIGKILL) | (1 << sysabi::SIGSTOP) | (1 << sysabi::SIGUSR2));
    let m = sig_mask(sysabi::SIG_SETMASK, 0).unwrap_or(0);
    check(m == 1 << sysabi::SIGUSR2, "sigtest: KILL and STOP cannot be blocked", "sigtest: mask BAD");
    check(matches!(sig_mask(7, 0), Err(Errno::Inval)) && matches!(sig_mask(sysabi::SIG_BLOCK, 1 << 31), Err(Errno::Inval)), "sigtest: bad sigmask refused", "sigtest: sigmask BAD");
}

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
    stop_and_masks(me);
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
