//! System-call tracing (ABI 1.14), like `strace`: `trace <pid>` follows a running process of yours until it ends,
//! `trace run <program> [args]` starts one and follows it, `trace test` checks the call's rules.
//! Each line: `trace: [tid] name(a0, a1, a2) = result`; `blocked` when the call waited (its result came later).
#![no_std]
#![no_main]
use aurora_userland::*;
use aurora_userland::sysabi::{self, Errno, TraceRecord};
entry!(main);

/// Longest a trace follows a process.
const FOLLOW_MS: u64 = 30_000;

fn show(r: &TraceRecord) {
    let mut l = Line::new();
    if r.nr == sysabi::TRACE_LOST { l.s("trace: ").u(r.a0).s(" calls lost (the ring was full)").say(); return; }
    l.s("trace: [").u(r.tid as u64).s("] ");
    match sysabi::call_name(r.nr as u64) { Some(n) => { l.s(n); } None => { l.s("call ").hex(r.nr as u64); } }
    l.s("(");
    for (i, a) in [r.a0, r.a1, r.a2].into_iter().enumerate() {
        if i > 0 { l.s(", "); }
        if a < 0x10000 { l.u(a); } else { l.hex(a); }
    }
    l.s(") = ");
    if r.ret == sysabi::TRACE_BLOCKED { l.s("blocked"); }
    else if let Some(e) = Errno::from_ret(r.ret).filter(|_| sysabi::is_error(r.ret)) { l.s("-").u(e as u64).s(" (").s(e.text()).s(")"); }
    else if r.ret < 0x10000 { l.u(r.ret); } else { l.hex(r.ret); }
    l.say();
}

/// Reads `pid`'s records until it ends (or `FOLLOW_MS`); returns (records, sleeps of `want_sleep` ms, says).
fn follow(pid: u32, print: bool, want_sleep: u64) -> (u64, u64, u64) {
    let mut buf = [0u8; sysabi::TRACE_RECORD * 32];
    let (mut n, mut sleeps, mut says) = (0, 0, 0);
    let until = uptime_ms() + FOLLOW_MS;
    loop {
        match trace_read(pid, &mut buf) {
            Ok(k) => {
                for c in buf[..k * sysabi::TRACE_RECORD].chunks(sysabi::TRACE_RECORD) {
                    let Some(r) = TraceRecord::from_bytes(c) else { continue };
                    n += 1;
                    if r.nr as u64 == sysabi::SYS_SLEEP && r.a0 == want_sleep { sleeps += 1; }
                    if r.nr as u64 == sysabi::SYS_SAY { says += 1; }
                    if print { show(&r); }
                }
                if k == 0 { sleep(50); }
            }
            Err(Errno::Srch) => break,
            Err(e) => { Line::new().s("trace: read failed: ").s(e.text()).say(); break; }
        }
        if uptime_ms() > until { let _ = trace_stop(pid); Line::new().s("trace: stopped after ").u(FOLLOW_MS / 1000).s(" s").say(); break; }
    }
    (n, sleeps, says)
}

fn number(s: &str) -> Option<u32> { if s.is_empty() { return None; } s.bytes().try_fold(0u32, |v, b| if b.is_ascii_digit() { v.checked_mul(10)?.checked_add((b - b'0') as u32) } else { None }) }

fn run(prog: &str, rest: &[&str]) -> i32 {
    let mut block = [0u8; 512];
    let mut w = 0;
    for a in rest { if w + a.len() + 1 > block.len() { break; } block[w..w + a.len()].copy_from_slice(a.as_bytes()); w += a.len(); block[w] = 0; w += 1; }
    let child = match if w == 0 { spawn(prog) } else { spawn_with_args(prog, &block[..w]) } { Ok(p) => p, Err(e) => { Line::new().s("trace: could not start ").s(prog).s(": ").s(e.text()).say(); return 1; } };
    if let Err(e) = trace_start(child) { Line::new().s("trace: could not trace pid ").u(child as u64).s(": ").s(e.text()).say(); return 1; }
    Line::new().s("trace: following ").s(prog).s(" (pid ").u(child as u64).s(")").say();
    let (n, _, _) = follow(child, true, 0);
    let code = wait(child).map_or(0, |(_, c)| c);
    Line::new().s("trace: ").s(prog).s(" ended with code ").i(code).s(" after ").u(n).s(" traced calls").say();
    0
}

fn test() -> i32 {
    let mut bad = 0;
    let mut ok = |what: &str, good: bool| { Line::new().s("trace: ").s(what).s(if good { "" } else { " BAD" }).say(); if !good { bad += 1; } };
    ok("tracing initd is refused", trace_start(1) == Err(Errno::Perm));
    ok("tracing itself is refused", trace_start(pid() as u32) == Err(Errno::Inval));
    ok("tracing a missing process is Srch", trace_start(999_999) == Err(Errno::Srch));
    ok("reading an untraced process is Srch", trace_read(999_999, &mut [0u8; 48]) == Err(Errno::Srch));
    let child = match spawn("ticker") { Ok(p) => p, Err(e) => { Line::new().s("trace: could not start ticker: ").s(e.text()).say(); return 1; } };
    ok("tracing a child starts", trace_start(child).is_ok());
    ok("a second trace of it is refused", trace_start(child) == Err(Errno::Exist));
    ok("a buffer smaller than a record is refused", trace_read(child, &mut [0u8; 47]) == Err(Errno::Inval));
    let (n, sleeps, says) = follow(child, false, 1000);
    let _ = wait(child);
    Line::new().s("trace: ticker made ").u(n).s(" traced calls: ").u(sleeps).s(" sleep(1000), ").u(says).s(" say").say();
    ok("its sleeps and lines were all seen", sleeps >= 4 && says >= 4);
    ok("the trace is gone once read to the end", trace_read(child, &mut [0u8; 48]) == Err(Errno::Srch));
    Line::new().s("trace: done, ").u(bad).s(" failed").say();
    bad as i32
}

fn main() -> i32 {
    let mut buf = [0u8; 1024];
    let block = args_into(&mut buf);
    let mut words = [""; 16];
    let mut k = 0;
    for a in arg_block(block).0 { if k < words.len() { words[k] = a; k += 1; } }
    match &words[..k] {
        ["test"] => test(),
        ["run", prog, rest @ ..] => run(prog, rest),
        [p] if number(p).is_some() => {
            let pid = number(p).unwrap();
            if let Err(e) = trace_start(pid) { Line::new().s("trace: could not trace pid ").u(pid as u64).s(": ").s(e.text()).say(); return 1; }
            let (n, _, _) = follow(pid, true, 0);
            Line::new().s("trace: pid ").u(pid as u64).s(" ended or was let go after ").u(n).s(" traced calls").say();
            0
        }
        _ => { Line::new().s("usage: trace <pid> | trace run <program> [args] | trace test").say(); 2 }
    }
}
