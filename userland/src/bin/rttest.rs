//! Nice values and the real-time class (ABI 1.5). As a user: the permission rules and the CPU share of nice 5
//! against nice 19. As the admin: lowering nice, and a real-time spinner against a normal one on CPU 1, where
//! the real-time task gets most of the CPU but the 95% limit still leaves the other one some.
#![no_std]
#![no_main]
use aurora_userland::*;
use aurora_userland::sysabi::{self, Errno};
entry!(main);
/// Starts `rtspin` twice on the same second, changing the caller between the two with `between`, and returns their ticks.
fn race(between: fn() -> bool) -> Option<(i64, i64)> {
    while uptime_ms() % 1000 > 300 { sleep(20); }
    let a = spawn("rtspin").ok()?;
    if !between() { let _ = wait(a); return None; }
    let b = match spawn("rtspin") { Ok(b) => b, Err(_) => { let _ = wait(a); return None; } };
    let (_, ta) = wait(a).ok()?;
    let (_, tb) = wait(b).ok()?;
    Some((ta, tb))
}
fn main() -> i32 {
    let admin = uid() == 0;
    Line::new().s("rttest: running as ").s(if admin { "the admin" } else { "a user" }).s(", nice ").i(nice()).say();
    match set_nice(0, 5) { Ok(old) => { Line::new().s("rttest: nice raised to 5, was ").i(old).say(); } Err(e) => { Line::new().s("rttest: nice BAD: ").s(e.text()).say(); } }
    match set_nice(0, 20) { Err(Errno::Inval) => say("rttest: nice 20 refused\n"), _ => say("rttest: nice 20 BAD\n") }
    match set_nice(1, 19) { Err(Errno::Perm) => say("rttest: nice of initd refused\n"), _ => say("rttest: nice of initd BAD\n") }
    if set_affinity(0, Some(1)).is_err() { say("rttest: one CPU, share checks skipped\nrttest: done\n"); return 0; }
    let _ = set_affinity(0, None);
    if !admin {
        match set_nice(0, 0) { Err(Errno::Perm) => say("rttest: lowering nice needs the admin\n"), _ => say("rttest: lowering nice BAD\n") }
        match set_priority(0, sysabi::PRIO_REALTIME) { Err(Errno::Perm) => say("rttest: real-time needs the admin\n"), _ => say("rttest: real-time BAD\n") }
        match race(|| set_nice(0, 19).is_ok()) {
            Some((a, b)) => {
                Line::new().s("rttest: nice 5 ran ").i(a).s(" ticks, nice 19 ran ").i(b).s(" ticks").say();
                say(if a >= 3 * b.max(1) { "rttest: nice share ok\n" } else { "rttest: nice share BAD\n" });
            }
            None => say("rttest: nice race BAD\n"),
        }
    } else {
        match set_nice(0, -5) { Ok(5) => say("rttest: admin lowered nice to -5\n"), _ => say("rttest: admin nice BAD\n") }
        let _ = set_nice(0, 0);
        match race(|| set_priority(0, sysabi::PRIO_REALTIME).is_ok()) {
            Some((a, b)) => {
                Line::new().s("rttest: normal ran ").i(a).s(" ticks, real-time ran ").i(b).s(" ticks").say();
                say(if b >= 5 * a.max(1) { "rttest: real-time first ok\n" } else { "rttest: real-time first BAD\n" });
                say(if a > 0 { "rttest: real-time limit left the normal task CPU time\n" } else { "rttest: normal task starved BAD\n" });
            }
            None => say("rttest: real-time race BAD\n"),
        }
        let _ = set_priority(0, sysabi::PRIO_NORMAL);
    }
    // Timers and wake-ups: the scheduler only scans for expired timeouts when one is due, and a program woken by
    // the kernel on another CPU starts at once through a reschedule interrupt.
    let (p0, s0, r0, t0) = (mem_stat(sysabi::STAT_SCHED_PASSES), mem_stat(sysabi::STAT_TIMER_SCANS), mem_stat(sysabi::STAT_RESCHEDS), uptime_ms());
    for _ in 0..10 { if let Ok(c) = spawn("hello") { let _ = wait(c); } }
    let ms = uptime_ms() - t0;
    sleep(500);
    let (p1, s1, r1) = (mem_stat(sysabi::STAT_SCHED_PASSES) - p0, mem_stat(sysabi::STAT_TIMER_SCANS) - s0, mem_stat(sysabi::STAT_RESCHEDS) - r0);
    Line::new().s("rttest: 10 spawns in ").u(ms).s(" ms; ").u(p1).s(" scheduler passes, ").u(s1).s(" timer scans, ").u(r1).s(" reschedule interrupts").say();
    say(if s1 < p1 { "rttest: timer scan only when due ok\n" } else { "rttest: timer scan BAD\n" });
    say("rttest: done\n");
    0
}
