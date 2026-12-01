//! Starts system programs as children, waits for them, and exercises scheduling controls.
#![no_std]
#![no_main]
use aurora_userland::*;
use aurora_userland::sysabi::Errno;
entry!(main);
/// Reports a collected child: whether it was the one expected, and its exit code.
fn report(what: &str, expected: u32, r: Result<(u32, i64), Errno>) {
    match r {
        Ok((p, c)) => { Line::new().s("spawner: ").s(what).s(if p == expected { " collected, code " } else { " WRONG CHILD, code " }).i(c).say(); }
        Err(e) => { Line::new().s("spawner: ").s(what).s(" failed: ").s(e.text()).say(); }
    }
}
fn main() -> i32 {
    let me = pid();
    match spawn("hello") { Ok(c) => report("hello", c, wait(c)), Err(e) => { Line::new().s("spawner: spawn failed: ").s(e.text()).say(); } }
    match spawn("crash") { Ok(c) => report("crash", c, wait(c)), Err(e) => { Line::new().s("spawner: spawn failed: ").s(e.text()).say(); } }
    match spawn("nosuch") { Err(Errno::Srch) => say("spawner: unknown program refused\n"), _ => say("spawner: unknown program ACCEPTED\n") }
    match spawn("aush") { Err(Errno::Inval) => say("spawner: shell refused\n"), _ => say("spawner: shell ACCEPTED\n") }
    match wait(0) { Err(Errno::Srch) => say("spawner: no children\n"), _ => say("spawner: no children BAD\n") }
    // Scheduling controls on a running child.
    if let Ok(c) = spawn("spin") {
        Line::new().s("spawner[").u(me).s("]: started child ").u(c as u64).s(", my parent is ").u(parent()).say();
        match set_priority(c, 0) { Ok(old) => { Line::new().s("spawner: priority low, was ").u(old).say(); } Err(e) => { Line::new().s("spawner: priority failed: ").s(e.text()).say(); } }
        match set_priority(c, 2) { Err(Errno::Perm) => say("spawner: high priority needs the admin\n"), Ok(_) => say("spawner: high priority granted to the admin\n"), _ => say("spawner: priority BAD\n") }
        match try_wait(c) { Err(Errno::Again) => say("spawner: child still running\n"), _ => say("spawner: try_wait BAD\n") }
        match kill(c) { Ok(()) => report("spin killed", c, wait(c)), Err(e) => { Line::new().s("spawner: kill failed: ").s(e.text()).say(); } }
    }
    // The CPU limit stops a runaway child.
    if let Ok(c) = spawn("burn") { report("burn", c, wait(c)); }
    // At most eight children.
    let mut kids = [0u32; 8];
    let mut n = 0;
    for k in kids.iter_mut() { if let Ok(c) = spawn("spin") { *k = c; n += 1; } }
    match spawn("spin") { Err(Errno::Again) => say("spawner: ninth child refused\n"), _ => say("spawner: ninth child ACCEPTED\n") }
    for &k in &kids[..n] { let _ = kill(k); let _ = wait(k); }
    match set_affinity(0, Some(0)) { Err(Errno::Perm) => say("spawner: CPU 0 is reserved\n"), Ok(()) => say("spawner: CPU 0 pin granted to the admin\n"), _ => say("spawner: affinity BAD\n") }
    match set_affinity(0, Some(1)) { Ok(()) => say("spawner: pinned to CPU 1\n"), Err(e) => { Line::new().s("spawner: pin failed: ").s(e.text()).say(); } }
    Line::new().s("spawner: CPU now ").u(cpu()).say();
    say("spawner: done\n");
    0
}
