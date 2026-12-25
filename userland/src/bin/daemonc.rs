//! daemonc - checks the daemon tree from a client's side: asks init for notifyd, configd and logd, watches a
//! configuration key, changes it, expects the notification, and finds the change in the system log.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;
use aurora_userland::*;
use aurora_userland::svc;
heap!(32 * 1024);
entry!(main);

/// Messages that arrived while waiting for another one.
static mut HELD: Vec<(u32, String)> = Vec::new();

/// The first message from `from` that starts with `prefix`, within `ms`.
fn wait_for(from: u32, prefix: &str, ms: u64) -> Option<String> {
    let held = unsafe { &mut *core::ptr::addr_of_mut!(HELD) };
    if let Some(i) = held.iter().position(|(p, t)| *p == from && t.starts_with(prefix)) { return Some(held.remove(i).1); }
    let mut b: svc::Buf = [0; 4 + sysabi::MSG_MAX];
    let t0 = uptime_ms();
    while uptime_ms() - t0 < ms {
        let Ok((p, n)) = msg_recv_wait(&mut b, 200) else { continue };
        let Some(t) = svc::text(&b[4..4 + n]) else { continue };
        if p == from && t.starts_with(prefix) { return Some(String::from(t)); }
        if held.len() < 32 { held.push((p, String::from(t))); }
    }
    None
}

fn check(what: &str, ok: bool) -> bool {
    Line::new().s("daemonc: ").s(what).s(if ok { " ok" } else { " BAD" }).say();
    ok
}

fn main() -> i32 {
    heap_init();
    let me = pid();
    let (Ok(nd), Ok(cd), Ok(ld)) = (svc::connect("notify", 5000), svc::connect("config", 5000), svc::connect("log", 5000)) else {
        say("daemonc: an endpoint was refused or not answered BAD\n"); return 1;
    };
    Line::new().s("daemonc[").u(me).s("]: notifyd pid ").u(nd as u64).s(", configd pid ").u(cd as u64).s(", logd pid ").u(ld as u64).say();
    let mut good = true;
    svc::send(nd, &["watch", "config.hostname"]);
    good &= check("watching config.hostname", wait_for(nd, "ok watch config.hostname", 3000).is_some());
    svc::send(cd, &["get", "hostname"]);
    good &= check("hostname starts as aurora", wait_for(cd, "value hostname", 3000).as_deref() == Some("value hostname aurora"));
    svc::send(cd, &["set", "hostname", "testbox"]);
    good &= check("configd took the change", wait_for(cd, "ok set hostname", 3000).is_some());
    let note = wait_for(nd, "note config.hostname", 3000);
    good &= check("notifyd told the watcher", note.as_deref().is_some_and(|n| n.ends_with(&alloc::format!(" {}", cd))));
    svc::send(cd, &["get", "hostname"]);
    good &= check("hostname reads back", wait_for(cd, "value hostname", 3000).as_deref() == Some("value hostname testbox"));
    svc::send(cd, &["set", "bad/key", "x"]);
    good &= check("a malformed request is refused", wait_for(cd, "error", 3000).is_some());
    svc::send(ld, &["log", "daemonc: checks done"]);
    let (mut seen_change, mut seen_mine) = (false, false);
    let mine = alloc::format!("set by pid {}", me);
    // While the machine starts others write lines too, and logd gives up on an asker that is slow to read.
    for _ in 0..5 {
        svc::send(ld, &["show", "32"]);
        while let Some(l) = wait_for(ld, "", 3000).filter(|l| !l.starts_with("end ")) {
            if l.contains("configd: hostname") && l.ends_with(&mine) { seen_change = true; }
            if l.ends_with("daemonc: checks done") { seen_mine = true; }
        }
        if seen_change && seen_mine { break; }
        sleep(200);
    }
    good &= check("logd has configd's change and this line", seen_change && seen_mine);
    say(if good { "daemonc: all checks passed\n" } else { "daemonc: some checks failed\n" });
    if good { 0 } else { 1 }
}
