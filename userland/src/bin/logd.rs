//! logd - the system log daemon (after macOS logd/syslogd). Supervised by initd; owns the "log" endpoint.
//!
//! Protocol: `log <text>` (no answer) stores the line with the time and the sender's pid, which the kernel
//! stamps, and copies it to the kernel log; `show [n]` answers with up to n (default 16) of the newest lines as
//! `line <ms> <pid> <text>` messages, then `end <lines kept> <lines dropped>`. Keeps the newest 128 lines.
//!
//! logd also owns the services log, `/var/log/services.log` (docs/DAEMONS.md): the kernel hands it the service
//! lines it collects (initd's state changes and every service's output, each with its local time), in messages
//! from pid 0 of up to `MSG_MAX` bytes, `+` before a part with more to follow and `.` before the last. logd
//! appends them to the file and beyond 64 KiB moves it to `services.log.1`. The file service lets initd's logd,
//! and only it, use those two files (the service account has no person behind it); its own path limits allow
//! them and nothing else. Lines it could not write wait (up to 32 KiB) and are tried again every few seconds.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use aurora_userland::*;
use aurora_userland::svc::{self, Clients};
#[path = "../svcfile.rs"]
mod svcfile;
use svcfile::{load, store};
heap!(320 * 1024);
entry!(main);

const KEEP: usize = 128;
const FILE: &str = "/var/log/services.log";
const OLD: &str = "/var/log/services.log.1";
/// The file moves to services.log.1 beyond this.
const FILE_MAX: usize = 64 * 1024;
/// Lines wait this long for more before they are written (a burst is written once).
const FLUSH_MS: u64 = 250;
/// After a failed write (before setup there is no administrator, so no file service for logd), wait this long.
const RETRY_MS: u64 = 5_000;
/// Lines kept for a later write.
const HELD_MAX: usize = 32 * 1024;

/// The services log, kept by logd.
struct LogFile { size: usize, pending: Vec<u8>, part: Vec<u8>, reply: Vec<u8>, written: u64, moved: u64, failed: bool }

impl LogFile {
    fn new() -> LogFile {
        let mut reply = alloc::vec![0u8; 512 + sysabi::FILE_CHUNK_MAX];
        let size = load(FILE, &mut reply).map(|d| d.len()).unwrap_or(0);
        LogFile { size, pending: Vec::new(), part: Vec::new(), reply, written: 0, moved: 0, failed: false }
    }
    /// A message from the kernel: part of a line, or its last part.
    fn take(&mut self, msg: &[u8]) {
        let Some((&flag, body)) = msg.split_first() else { return };
        if self.part.len() + body.len() <= 4 * sysabi::MSG_MAX { self.part.extend_from_slice(body); }
        if flag == b'.' {
            self.pending.extend(self.part.iter().filter(|&&b| b >= 0x20 || b == b'\t'));
            self.pending.push(b'\n');
            self.part.clear();
            // While writes fail, the oldest lines go first.
            if self.pending.len() > 2 * HELD_MAX { let at = self.pending[HELD_MAX..].iter().position(|&b| b == b'\n').map_or(self.pending.len(), |i| HELD_MAX + i + 1); self.pending.drain(..at); }
        }
    }
    fn flush(&mut self) {
        if self.pending.is_empty() { return; }
        let data = core::mem::take(&mut self.pending);
        let r = if self.size + data.len() > FILE_MAX {
            // The full log becomes services.log.1 (replacing the older one); this burst starts the new one.
            // One that is damaged cannot be kept.
            let kept = match load(FILE, &mut self.reply) {
                Ok(old) => store(OLD, "w", &old, &mut self.reply),
                Err(e) => { Line::new().s("logd: ").s(FILE).s(" could not be read: ").s(&e).s("; a new one is begun").say(); Ok(()) }
            };
            kept.and_then(|_| store(FILE, "w", &data, &mut self.reply))
                .map(|_| { self.moved += 1; self.size = data.len(); })
        } else {
            store(FILE, "a", &data, &mut self.reply).map(|_| self.size += data.len())
        };
        match r {
            Ok(()) => { self.written += data.iter().filter(|&&b| b == b'\n').count() as u64; self.failed = false; }
            // Said once, not for every burst (the line would come back here). The lines wait for the next try.
            Err(e) => {
                if !self.failed { Line::new().s("logd: could not write ").s(FILE).s(": ").s(&e).s("; trying again").say(); }
                self.failed = true;
                let mut keep = data;
                keep.extend_from_slice(&self.pending);
                if keep.len() > HELD_MAX { let cut = keep.len() - HELD_MAX; let at = keep[cut..].iter().position(|&b| b == b'\n').map_or(keep.len(), |i| cut + i + 1); keep.drain(..at); }
                self.pending = keep;
            }
        }
    }
}

fn main() -> i32 {
    heap_init();
    let init = parent() as u32;
    let mut clients = Clients::new();
    let mut lines: VecDeque<(u64, u32, String)> = VecDeque::new();
    let mut dropped = 0u64;
    // Only the two log files: whatever else this account could reach, logd cannot.
    let veiled = unveil(FILE, sysabi::UNVEIL_READ | sysabi::UNVEIL_WRITE).and_then(|_| unveil(OLD, sysabi::UNVEIL_READ | sysabi::UNVEIL_WRITE)).and_then(|_| unveil_lock()).is_ok();
    let mut file = LogFile::new();
    if !svc::ready() { say("logd: could not reach init\n"); return 1; }
    Line::new().s("logd[").u(pid()).s("]: ready; keeps ").s(FILE).s(" (").u(file.size as u64).s(" bytes").s(if veiled { ", path-limited to its two files)" } else { ")" }).say();
    let mut b: svc::Buf = [0; 4 + sysabi::MSG_MAX];
    loop {
        let wait = if file.pending.is_empty() { sysabi::MSG_FOREVER } else if file.failed { RETRY_MS } else { FLUSH_MS };
        let Ok((from, n)) = msg_recv_wait(&mut b, wait) else { file.flush(); continue };
        let msg = &b[4..4 + n];
        // The kernel's service lines, for the services log.
        if from == 0 { file.take(msg); if file.pending.len() >= 8192 && !file.failed { file.flush(); } continue; }
        if from == init && svc::answer_ping(msg) { continue; }
        if from == init { if let Some(c) = clients.from_init(msg, &["log"]) { Line::new().s("logd: init admitted pid ").u(c as u64).say(); } continue; }
        if !clients.contains(from) { continue; }
        let Some(t) = svc::text(msg) else { continue };
        if let Some(text) = t.strip_prefix("log ") {
            let now = uptime_ms();
            Line::new().s("logd: [").u(now).s(" ms] pid ").u(from as u64).s(": ").s(text).say();
            if lines.len() >= KEEP { lines.pop_front(); dropped += 1; }
            lines.push_back((now, from, String::from(text)));
        } else if t == "show" || t.starts_with("show ") {
            let want = t[4..].trim().parse::<usize>().unwrap_or(16).min(KEEP);
            // The asker's mailbox holds a few messages: wait for room while it reads, but at most a second for the
            // whole answer, so one that does not read cannot hold logd up.
            let until = uptime_ms() + 1000;
            let put = |parts: &[&str]| { while !svc::send(from, parts) && uptime_ms() < until { sleep(5); } };
            for (ms, p, l) in lines.iter().skip(lines.len().saturating_sub(want)) {
                put(&["line", &format!("{}", ms), &format!("{}", p), l]);
            }
            put(&["end", &format!("{}", lines.len()), &format!("{}", dropped)]);
        } else if t == "file" {
            // The services log as logd keeps it: its size, the lines written since logd started, and how often
            // the file was moved to services.log.1.
            file.flush();
            svc::send(from, &["file", FILE, &format!("{}", file.size), &format!("{}", file.written), &format!("{}", file.moved)]);
        }
    }
}
