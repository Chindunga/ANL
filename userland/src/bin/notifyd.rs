//! notifyd - named notifications for system services (after macOS notifyd). Supervised by initd; owns the
//! "notify" endpoint and serves only the clients init introduced to it.
//!
//! Protocol (text messages): `watch <name>` and `unwatch <name>` (answer `ok <verb> <name>`), `post <name>
//! [state]` (every watcher gets `note <name> <state> <poster pid>`; answer `ok post <name> <watchers told>`),
//! `get <name>` (answer `state <name> <value>`). Names are 1 to 48 printable characters without spaces; at most
//! 64 names and 16 watchers each. A watcher that cannot be reached is dropped.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;
use aurora_userland::*;
use aurora_userland::svc::{self, Clients};
heap!(64 * 1024);
entry!(main);

struct Name { name: String, state: u64, watchers: Vec<u32> }

fn valid(n: &str) -> bool { !n.is_empty() && n.len() <= 48 && n.bytes().all(|b| b.is_ascii_graphic()) }

fn main() -> i32 {
    heap_init();
    let init = parent() as u32;
    let mut clients = Clients::new();
    let mut names: Vec<Name> = Vec::new();
    let (mut posts, mut notes) = (0u64, 0u64);
    if !svc::ready() { say("notifyd: could not reach init\n"); return 1; }
    Line::new().s("notifyd[").u(pid()).s("]: ready").say();
    let mut b: svc::Buf = [0; 4 + sysabi::MSG_MAX];
    loop {
        let Ok((from, n)) = msg_recv_wait(&mut b, sysabi::MSG_FOREVER) else { continue };
        let msg = &b[4..4 + n];
        if from == init && svc::answer_ping(msg) { continue; }
        if from == init { if let Some(c) = clients.from_init(msg, &["notify"]) { Line::new().s("notifyd: init admitted pid ").u(c as u64).say(); } continue; }
        if from == 0 || !clients.contains(from) { continue; }
        let Some(t) = svc::text(msg) else { continue };
        let mut w = t.split(' ');
        let (verb, name) = (w.next().unwrap_or(""), w.next().unwrap_or(""));
        if !valid(name) { svc::send(from, &["error", verb, "bad name"]); continue; }
        let i = names.iter().position(|x| x.name == name);
        match verb {
            "watch" => {
                let i = match i { Some(i) => i, None if names.len() < 64 => { names.push(Name { name: String::from(name), state: 0, watchers: Vec::new() }); names.len() - 1 } None => { svc::send(from, &["error", verb, "too many names"]); continue; } };
                let ws = &mut names[i].watchers;
                if !ws.contains(&from) { if ws.len() >= 16 { svc::send(from, &["error", verb, "too many watchers"]); continue; } ws.push(from); }
                svc::send(from, &["ok", "watch", name]);
            }
            "unwatch" => { if let Some(i) = i { names[i].watchers.retain(|&p| p != from); } svc::send(from, &["ok", "unwatch", name]); }
            "post" => {
                let state = w.next().and_then(|v| v.parse::<u64>().ok());
                let i = match i { Some(i) => i, None if names.len() < 64 => { names.push(Name { name: String::from(name), state: 0, watchers: Vec::new() }); names.len() - 1 } None => { svc::send(from, &["error", verb, "too many names"]); continue; } };
                if let Some(v) = state { names[i].state = v; }
                let v = names[i].state;
                let vt = alloc::format!("{}", v);
                let pt = alloc::format!("{}", from);
                let mut told = 0u64;
                let mut gone = Vec::new();
                for &wpid in &names[i].watchers {
                    if wpid == from { continue; }
                    if svc::send(wpid, &["note", name, &vt, &pt]) { told += 1; } else { gone.push(wpid); }
                }
                names[i].watchers.retain(|p| !gone.contains(p));
                posts += 1; notes += told;
                svc::send(from, &["ok", "post", name, &alloc::format!("{}", told)]);
                Line::new().s("notifyd: pid ").u(from as u64).s(" posted ").s(name).s(", ").u(told).s(" watcher(s) told (").u(posts).s(" posts, ").u(notes).s(" notes)").say();
            }
            "get" => { let v = i.map_or(0, |i| names[i].state); svc::send(from, &["state", name, &alloc::format!("{}", v)]); }
            _ => { svc::send(from, &["error", verb, "unknown request"]); }
        }
    }
}
