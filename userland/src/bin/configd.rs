//! configd - the system configuration store (after macOS configd). Supervised by initd; owns the "config"
//! endpoint, and is itself a client of notifyd and logd: every change is posted as `config.<key>` and logged.
//!
//! Protocol: `get <key>` (answer `value <key> <value>` or `none <key>`), `set <key> <value>` (answer `ok set
//! <key>`), `keys` (answer `keys <k1> <k2> ...`). Keys are 1 to 24 letters, digits, dots or dashes; values up to
//! 64 printable characters; at most 32 keys. The store starts with the system's defaults and what was changed in
//! them, which is kept in `/etc/aura/settings`: a `<key> <value>` line each, written after every change. Changes are
//! also stashed with init (up to 16 keys): those are the newer ones for a restarted configd, and the only ones while
//! the file cannot be written, as before the first account is made.
//!
//! The file service lets initd's configd, and only it, use that file (the service account has no person behind it);
//! its own path limits allow that and nothing else.
//!
//! configd is the one authority for the system's settings (docs/DAEMONS.md): `hostname`, `locale`,
//! `timezone`, `discoverable` (whether others on the network may find the computer by its name), `network-time` (whether the
//! network sets the clock), `time-server` (which server says what time it is), `update-server` (the web address of the list
//! of updates, or `none`), `auto-update` (what of it is installed without anybody asking), `file-check` (how often all files of the
//! system disk are read through) and `program-memory` (what people's programs may have together: `auto`, or so many MiB). Their values are
//! checked (a host name of letters, digits and dashes; a locale the system has; a time zone `UTC`, `UTC+H`, `UTC-H[:MM]`
//! or a name such as `Europe/Berlin`; `on` or `off`; a name or address, with a port or not; a web address; `off`, `programs` or `all`; `off`, `weekly` or `monthly`; `auto` or a number), and the system applies them
//! from configd: when it is ready and after every change it writes `configd: apply <key> <value>`, which the kernel reads from initd's configd only. The
//! shell's `locale` and `config set` reach configd through the kernel (messages from pid 0, `set` only).
#![no_std]
#![no_main]
extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;
use aurora_userland::*;
use aurora_userland::svc::{self, Clients};
#[path = "../svcfile.rs"]
mod svcfile;
heap!(128 * 1024);
entry!(main);

fn key_ok(k: &str) -> bool { !k.is_empty() && k.len() <= 24 && k.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-') }

/// The settings the system applies, with their defaults.
const SYSTEM: [(&str, &str); 11] = [("hostname", "aurora"), ("locale", "en-GB"), ("keyboard", "us"), ("timezone", "UTC+2"), ("discoverable", "off"), ("network-time", "off"), ("time-server", "time.cloudflare.com"), ("update-server", "none"), ("auto-update", "off"), ("file-check", "monthly"), ("program-memory", "auto")];

/// Is `v` a value the system can apply for `k`? Other keys take any value.
fn value_ok(k: &str, v: &str) -> bool {
    match k {
        "hostname" => !v.is_empty() && v.len() <= 32 && !v.starts_with('-') && v.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'),
        "locale" => gfx::intl::find(v).is_some_and(|l| l.tag == v),
        "keyboard" => gfx::intl::layout::Chosen::parse(v).is_some_and(|c| c.text() == v),
        "timezone" => gfx::intl::zones::find(v).is_some(),
        "discoverable" | "network-time" => matches!(v, "on" | "off"),
        "time-server" => netproto::ntp::server(v).is_some(),
        "file-check" => matches!(v, "off" | "weekly" | "monthly"),
        "program-memory" => v == "auto" || (v.bytes().all(|b| b.is_ascii_digit()) && v.parse::<u64>().is_ok_and(|n| (48..=1 << 20).contains(&n))),
        "auto-update" => apppkg::updates::Auto::of(v).is_some(),
        "update-server" => v == "none" || netproto::http::Url::parse(v).is_some(),
        _ => true,
    }
}

const KEYS_MAX: usize = 32;
const VALUE_MAX: usize = 96;
const FILE: &str = "/etc/aura/settings";
/// A file longer than all keys and values together is not one configd wrote.
const FILE_MAX: usize = KEYS_MAX * (24 + VALUE_MAX + 2);
/// How long to wait for more changes before they are written, and after a failed write.
const GATHER_MS: u64 = 50;
const RETRY_MS: u64 = 5_000;

type Store = Vec<(String, String)>;

/// Takes a kept value; one the system cannot use is left out.
fn put(store: &mut Store, k: &str, v: &str) -> bool {
    if !key_ok(k) || v.is_empty() || v.len() > VALUE_MAX || !value_ok(k, v) { return false; }
    match store.iter().position(|(x, _)| x == k) {
        Some(i) => store[i].1 = String::from(v),
        None if store.len() < KEYS_MAX => store.push((String::from(k), String::from(v))),
        None => return false,
    }
    true
}

/// What the file keeps: every key that is not at its default.
fn text_of(store: &Store) -> String {
    let mut out = String::new();
    for (k, v) in store {
        if !SYSTEM.iter().any(|d| *d == (k.as_str(), v.as_str())) { out.push_str(k); out.push(' '); out.push_str(v); out.push('\n'); }
    }
    out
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
    let veiled = unveil(FILE, sysabi::UNVEIL_READ | sysabi::UNVEIL_WRITE).and_then(|_| unveil_lock()).is_ok();
    if !veiled { say("configd: no path limits\n"); }
    let mut reply = alloc::vec![0u8; 512 + FILE_MAX];
    let mut store: Store = Vec::new();
    for (k, v) in SYSTEM { store.push((String::from(k), String::from(v))); }
    // Changes made while the machine was last on, then those made before a restart of configd, saved with init.
    let mut kept = String::new();
    match svcfile::load_most(FILE, FILE_MAX, &mut reply) {
        Ok(t) => {
            kept = String::from_utf8_lossy(&t).into_owned();
            let n = kept.lines().filter(|l| l.split_once(' ').is_some_and(|(k, v)| put(&mut store, k, v))).count();
            Line::new().s("configd: ").u(n as u64).s(" setting(s) from ").s(FILE).say();
        }
        // Nothing was changed yet, or only the defaults are left.
        Err(e) if e.contains("no such") || e.contains("not found") => {}
        Err(e) => say_all(alloc::format!("configd: {} not read, going on with the defaults: {}\n", FILE, e).as_bytes()),
    }
    let restored = svc::restore(|k, v| { put(&mut store, k, v); });
    if restored > 0 { Line::new().s("configd: restored ").u(restored as u64).s(" changed key(s) saved before a restart").say(); }
    let mut clients = Clients::new();
    if !svc::ready() { say("configd: could not reach init\n"); return 1; }
    Line::new().s("configd[").u(pid()).s("]: ready, ").u(store.len() as u64).s(" keys; notifyd ").s(if notifyd.is_some() { "connected" } else { "unavailable" })
        .s(", logd ").s(if logd.is_some() { "connected" } else { "unavailable" }).say();
    // The system takes its settings from here, also after a restart of configd.
    for (k, _) in SYSTEM { if let Some((_, v)) = store.iter().find(|(x, _)| x == k) { apply(k, v); } }
    let mut b: svc::Buf = [0; 4 + sysabi::MSG_MAX];
    // When what changed is written, and whether the last try failed.
    let (mut due, mut failed) = (None::<u64>, false);
    loop {
        let text = text_of(&store);
        let mut wait = sysabi::MSG_FOREVER;
        if text != kept {
            let now = uptime_ms();
            let at = *due.get_or_insert(now + GATHER_MS);
            if now >= at {
                due = None;
                match svcfile::store(FILE, "w", text.as_bytes(), &mut reply) {
                    Ok(()) => { kept = text; failed = false; }
                    Err(e) => {
                        due = Some(now + RETRY_MS);
                        if !failed { say_all(alloc::format!("configd: {} not written, trying again: {}\n", FILE, e).as_bytes()); }
                        failed = true;
                    }
                }
                continue;
            }
            wait = at - now;
        }
        let Ok((from, n)) = msg_recv_wait(&mut b, wait) else { continue };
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
            ("set", k, Some(v)) if key_ok(k) && !v.is_empty() && v.len() <= VALUE_MAX => {
                if !put(&mut store, k, v) { svc::send(from, &["error", "set", "too many keys"]); continue; }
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
