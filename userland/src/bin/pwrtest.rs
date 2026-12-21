//! The power daemon from a client's side (ABI 1.10): status, an assertion held and released, the admin-only
//! requests refused to a user, then sleep notices: registers for them and acknowledges each one.
#![no_std]
#![no_main]
use aurora_userland::*;
use aurora_userland::sysabi::{self as s, Errno};
entry!(main);

fn contains(hay: &[u8], needle: &[u8]) -> bool { hay.windows(needle.len()).any(|w| w == needle) }

fn main() -> i32 {
    // `pwrtest display <s>`: hold PreventDisplaySleep for that long (the display must stay on), then release.
    let mut ab = [0u8; 256];
    let mut args = arg_block(args_into(&mut ab)).0;
    if args.next() == Some("display") {
        let secs: u64 = args.next().and_then(|v| v.parse().ok()).unwrap_or(10).min(600);
        let id = match power_assert(s::POWER_KIND_DISPLAY, 0, "pwrtest display") {
            Ok(id) => id,
            Err(e) => { Line::new().s("pwrtest: display assertion BAD: ").s(e.text()).say(); return 1; }
        };
        Line::new().s("pwrtest: holding PreventDisplaySleep for ").u(secs).s(" s").say();
        sleep(secs * 1000);
        let ok = power_release(id).is_ok();
        say(if ok { "pwrtest: released PreventDisplaySleep\n" } else { "pwrtest: display release BAD\n" });
        return 0;
    }
    let mut st = [0u8; 4096];
    match power_status(&mut st) {
        Ok(n) if contains(&st[..n], b"state ") => say("pwrtest: status from powerd ok\n"),
        Ok(_) => say("pwrtest: status BAD (no state line)\n"),
        Err(e) => { Line::new().s("pwrtest: no power daemon: ").s(e.text()).say(); return 1; }
    }
    let id = match power_assert(s::POWER_KIND_IDLE, 0, "pwrtest") {
        Ok(id) => { Line::new().s("pwrtest: assertion id ").u(id).s(" held").say(); id }
        Err(e) => { Line::new().s("pwrtest: assertion BAD: ").s(e.text()).say(); return 1; }
    };
    // The kernel reads the status after powerd publishes it: give that a moment.
    let t0 = uptime_ms();
    let mut seen = false;
    while !seen && uptime_ms() - t0 < 3000 {
        let n = power_status(&mut st).unwrap_or(0);
        seen = contains(&st[..n], b"'pwrtest'");
        if !seen { sleep(50); }
    }
    say(if seen { "pwrtest: assertion listed ok\n" } else { "pwrtest: assertion listed BAD\n" });
    if uid() != 0 {
        let set = power_call(s::POWER_SET, 5, 0, "sleep");
        let slp = power_call(s::POWER_SLEEP, 30, 0, "");
        say(if set == Err(Errno::Perm) && slp == Err(Errno::Perm) { "pwrtest: settings and sleep need the admin ok\n" } else { "pwrtest: admin check BAD\n" });
    }
    match power_call(s::POWER_RESULT, 999_999, 0, "") { Err(Errno::Inval) => say("pwrtest: unknown ticket refused ok\n"), _ => say("pwrtest: unknown ticket BAD\n") }
    match (power_release(id), power_release(id)) {
        (Ok(()), Err(Errno::NoEnt)) => say("pwrtest: assertion released ok\n"),
        _ => say("pwrtest: release BAD\n"),
    }
    if let Err(e) = power_hook(true) { Line::new().s("pwrtest: hook BAD: ").s(e.text()).say(); return 1; }
    say("pwrtest: registered for sleep notices\n");
    let mut b = [0u8; s::MSG_MAX + 4];
    let t0 = uptime_ms();
    while uptime_ms() - t0 < 900_000 {
        let Ok((0, n)) = msg_recv_wait(&mut b, 1000) else { continue };
        if n < 10 || b[4] != b'P' { continue; }
        let seq = u64::from_le_bytes(b[6..14].try_into().unwrap());
        match b[5] {
            1 => {
                // A real client would flush and quiesce here.
                let ok = power_ack(seq).is_ok();
                Line::new().s("pwrtest: sleep notice seq ").u(seq).s(if ok { ", acknowledged" } else { ", acknowledgement BAD" }).say();
            }
            2 => say("pwrtest: power-on notice\n"),
            3 | 4 => { say("pwrtest: awake notice\n"); return 0; }
            _ => {}
        }
    }
    0
}
