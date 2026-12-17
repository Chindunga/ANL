//! logd - the system log daemon (after macOS logd/syslogd). Supervised by initd; owns the "log" endpoint.
//!
//! Protocol: `log <text>` (no answer) stores the line with the time and the sender's pid, which the kernel
//! stamps, and copies it to the kernel log; `show [n]` answers with up to n (default 16) of the newest lines as
//! `line <ms> <pid> <text>` messages, then `end <lines kept> <lines dropped>`. Keeps the newest 128 lines.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use aurora_userland::*;
use aurora_userland::svc::{self, Clients};
heap!(64 * 1024);
entry!(main);

const KEEP: usize = 128;

fn main() -> i32 {
    heap_init();
    let init = parent() as u32;
    let mut clients = Clients::new();
    let mut lines: VecDeque<(u64, u32, String)> = VecDeque::new();
    let mut dropped = 0u64;
    if !svc::ready() { say("logd: could not reach init\n"); return 1; }
    Line::new().s("logd[").u(pid()).s("]: ready").say();
    let mut b: svc::Buf = [0; 4 + sysabi::MSG_MAX];
    loop {
        let Ok((from, n)) = msg_recv_wait(&mut b, sysabi::MSG_FOREVER) else { continue };
        let msg = &b[4..4 + n];
        if from == init && svc::answer_ping(msg) { continue; }
        if from == init { if let Some(c) = clients.from_init(msg, &["log"]) { Line::new().s("logd: init admitted pid ").u(c as u64).say(); } continue; }
        if from == 0 || !clients.contains(from) { continue; }
        let Some(t) = svc::text(msg) else { continue };
        if let Some(text) = t.strip_prefix("log ") {
            let now = uptime_ms();
            Line::new().s("logd: [").u(now).s(" ms] pid ").u(from as u64).s(": ").s(text).say();
            if lines.len() >= KEEP { lines.pop_front(); dropped += 1; }
            lines.push_back((now, from, String::from(text)));
        } else if t == "show" || t.starts_with("show ") {
            let want = t[4..].trim().parse::<usize>().unwrap_or(16).min(KEEP);
            for (ms, p, l) in lines.iter().skip(lines.len().saturating_sub(want)) {
                svc::send(from, &["line", &format!("{}", ms), &format!("{}", p), l]);
            }
            svc::send(from, &["end", &format!("{}", lines.len()), &format!("{}", dropped)]);
        }
    }
}
