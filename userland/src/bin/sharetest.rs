//! Per-user CPU shares (ABI 1.13). As a user: the weight reads 1024 and only the admin may change it. As the admin:
//! three spinners of the admin race one of user 1000 on CPU 1, first with equal weights (the lone spinner should get
//! about as much as the three together), then with user 1000 at a weight of 128 (it should get much less).
//! `sharetest spin` is the child: it becomes user 1000, then spins like `rtspin`.
#![no_std]
#![no_main]
use aurora_userland::*;
use aurora_userland::sysabi::Errno;
entry!(main);
fn spin() -> i32 {
    if setuid(1000).is_err() { return -1; }
    let _ = set_affinity(0, Some(1));
    let start = (uptime_ms() / 1000 + 1) * 1000;
    sleep(start.saturating_sub(uptime_ms()));
    let t0 = cpu_ticks();
    while uptime_ms() < start + 1500 { core::hint::spin_loop(); }
    (cpu_ticks() - t0) as i32
}
/// Three admin spinners and one of user 1000 on the same second; returns (average admin ticks, user ticks).
fn race() -> Option<(i64, i64)> {
    while uptime_ms() % 1000 > 300 { sleep(20); }
    let mut kids = [0u32; 3];
    for k in kids.iter_mut() { *k = spawn("rtspin").ok()?; }
    let u = spawn_with_args("sharetest", b"spin\0").ok()?;
    let mut sum = 0;
    for k in kids { sum += wait(k).ok()?.1; }
    let user = wait(u).ok()?.1;
    Some((sum / 3, user))
}
fn main() -> i32 {
    let mut buf = [0u8; 64];
    if arg_block(args_into(&mut buf)).0.next() == Some("spin") { return spin(); }
    let admin = uid() == 0;
    match cpu_shares(uid() as u32, 0) { Ok(w) => { Line::new().s("sharetest: own weight ").u(w).say(); } Err(e) => { Line::new().s("sharetest: read BAD: ").s(e.text()).say(); } }
    if !admin {
        match cpu_shares(1000, 2048) { Err(Errno::Perm) => say("sharetest: setting a weight needs the admin\n"), _ => say("sharetest: set BAD\n") }
        say("sharetest: done\n");
        return 0;
    }
    match cpu_shares(1000, 8) { Err(Errno::Inval) => say("sharetest: weight 8 refused\n"), _ => say("sharetest: weight range BAD\n") }
    if set_affinity(0, Some(1)).is_err() { say("sharetest: one CPU, races skipped\nsharetest: done\n"); return 0; }
    let _ = set_affinity(0, None);
    match race() {
        Some((a, u)) => {
            Line::new().s("sharetest: equal weights: admin spinners ran ").i(a).s(" ticks each, the user's one ").i(u).say();
            say(if u >= 2 * a.max(1) { "sharetest: fair share ok\n" } else { "sharetest: fair share BAD\n" });
        }
        None => say("sharetest: race BAD\n"),
    }
    let _ = cpu_shares(1000, 128);
    match race() {
        Some((a, u)) => {
            Line::new().s("sharetest: user weight 128: admin spinners ran ").i(a).s(" ticks each, the user's one ").i(u).say();
            say(if 2 * u <= a { "sharetest: low weight ok\n" } else { "sharetest: low weight BAD\n" });
        }
        None => say("sharetest: race BAD\n"),
    }
    match cpu_shares(1000, 1024) { Ok(128) => say("sharetest: weight restored\n"), _ => say("sharetest: restore BAD\n") }
    say("sharetest: done\n");
    0
}
