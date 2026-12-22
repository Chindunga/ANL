//! configd - the system configuration store (after macOS configd). Supervised by initd; owns the "config"
//! endpoint, and is itself a client of notifyd and logd: every change is posted as `config.<key>` and logged.
//!
//! Protocol: `get <key>` (answer `value <key> <value>` or `none <key>`), `set <key> <value>` (answer `ok set
//! <key>`), `keys` (answer `keys <k1> <k2> ...`). Keys are 1 to 24 letters, digits, dots or dashes; values up to
//! 64 printable characters; at most 32 keys. The store starts with the system's defaults and lives in memory;
//! every change is also stashed with init (up to 16 keys), so a restarted configd gets the changes back.
//!
//! configd is the one authority for the system's settings (docs/DAEMONS.md): `hostname`, `locale` and
//! `timezone`. Their values are checked (a host name of letters, digits and dashes; a locale the system has; a
//! time zone `UTC`, `UTC+H` or `UTC-H[:MM]`), and the system applies them from configd: when it is ready and after
//! every change it writes `configd: apply <key> <value>`, which the kernel reads from initd's configd only. The
//! shell's `locale` and `config set` reach configd through the kernel (messages from pid 0, `set` only).
#![no_std]
#![no_main]
extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;
use aurora_userland::*;
use aurora_userland::svc::{self, Clients};
heap!(64 * 1024);
entry!(main);

fn key_ok(k: &str) -> bool { !k.is_empty() && k.len() <= 24 && k.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-') }

/// The settings the system applies, with their defaults.
const SYSTEM: [(&str, &str); 3] = [("hostname", "aurora"), ("locale", "en-GB"), ("timezone", "UTC+2")];

/// Is `v` a value the system can apply for `k`? Other keys take any value.
fn value_ok(k: &str, v: &str) -> bool {
    match k {
        "hostname" => !v.is_empty() && v.len() <= 32 && !v.starts_with('-') && v.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'),
        "locale" => gfx::intl::find(v).is_some_and(|l| l.tag == v),
        "timezone" => gfx::intl::tz_minutes(v).is_some(),
        _ => true,
    }
}

fn apply(k: &str, v: &str) {
    if SYSTEM.iter().any(|(s, _)| *s == k) { Line::new().s("configd: apply ").s(k).s(" ").s(v).say(); }
}

fn main() -> i32 {
    heap_init();
    let init = parent() as u32;
    // Its own dependencies first: init starts it after notifyd (requires) and logd (wants).
    let notifyd = svc::connect("notify", 5000).ok();
    let logd = svc::connect("log", 5000).ok();
    let mut store: Vec<(String, String)> = Vec::new();
    for (k, v) in SYSTEM { store.push((String::from(k), String::from(v))); }
    // Changes made before a restart, saved with init.
    let restored = svc::restore(|k, v| {
        if !key_ok(k) || !value_ok(k, v) { return; }
        match store.iter().position(|(x, _)| x == k) {
            Some(i) => store[i].1 = String::from(v),
            None if store.len() < 32 => store.push((String::from(k), String::from(v))),
            None => {}
        }
    });
    if restored > 0 { Line::new().s("configd: restored ").u(restored as u64).s(" changed key(s) saved before a restart").say(); }
    let mut clients = Clients::new();
    if !svc::ready() { say("configd: could not reach init\n"); return 1; }
    Line::new().s("configd[").u(pid()).s("]: ready, ").u(store.len() as u64).s(" keys; notifyd ").s(if notifyd.is_some() { "connected" } else { "unavailable" })
        .s(", logd ").s(if logd.is_some() { "connected" } else { "unavailable" }).say();
    // The system takes its settings from here, also after a restart of configd.
    for (k, _) in SYSTEM { if let Some((_, v)) = store.iter().find(|(x, _)| x == k) { apply(k, v); } }
    let mut b: svc::Buf = [0; 4 + sysabi::MSG_MAX];
    loop {
        let Ok((from, n)) = msg_recv_wait(&mut b, sysabi::MSG_FOREVER) else { continue };
        let msg = &b[4..4 + n];
        if from == init && svc::answer_ping(msg) { continue; }
        if from == init { if let Some(c) = clients.from_init(msg, &["config"]) { Line::new().s("configd: init admitted pid ").u(c as u64).say(); } continue; }
        // Answers from notifyd (ok post ...) need nothing. The kernel (pid 0) relays the shell's changes: `set` only,
        // and it gets no answer (a message to pid 0 carries no data).
        if Some(from) == notifyd || (from != 0 && !clients.contains(from)) { continue; }
        let Some(t) = svc::text(msg) else { continue };
        let mut w = t.splitn(3, ' ');
        let req = (w.next().unwrap_or(""), w.next().unwrap_or(""), w.next());
        if from == 0 && req.0 != "set" { continue; }
        match req {
            ("get", k, None) if key_ok(k) => match store.iter().find(|(x, _)| x == k) {
                Some((_, v)) => { svc::send(from, &["value", k, v]); }
                None => { svc::send(from, &["none", k]); }
            },
            ("set", k, Some(v)) if key_ok(k) && !value_ok(k, v) => {
                if from != 0 { svc::send(from, &["error", "set", "not a value the system can use"]); }
                Line::new().s("configd: refused ").s(k).s(" from pid ").u(from as u64).s(": not a value the system can use").say();
            }
            ("set", k, Some(v)) if key_ok(k) && !v.is_empty() && v.len() <= 64 => {
                match store.iter().position(|(x, _)| x == k) {
                    Some(i) => store[i].1 = String::from(v),
                    None if store.len() < 32 => store.push((String::from(k), String::from(v))),
                    None => { svc::send(from, &["error", "set", "too many keys"]); continue; }
                }
                if !svc::stash(k, v) { say("configd: could not save the change with init\n"); }
                let note = alloc::format!("config.{}", k);
                if let Some(nd) = notifyd { svc::send(nd, &["post", &note]); }
                if let Some(ld) = logd { svc::send(ld, &["log", "configd:", k, "set by pid", &alloc::format!("{}", from)]); }
                apply(k, v);
                if from != 0 { svc::send(from, &["ok", "set", k]); }
            }
            ("keys", "", None) => {
                let ks: Vec<&str> = store.iter().map(|(k, _)| k.as_str()).collect();
                let mut parts = alloc::vec!["keys"];
                parts.extend(ks);
                svc::send(from, &parts);
            }
            _ if from == 0 => {}
            _ => { svc::send(from, &["error", "request", "unknown or malformed"]); }
        }
    }
}
