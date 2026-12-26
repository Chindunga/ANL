//! agentd - the per-user service manager (after the per-user launchd on macOS). initd starts it at
//! sign-in, as that user, and again if it crashes. It runs the units in `~/Library/LaunchAgents` with the same supervisor core as
//! initd (dependencies, readiness, health checks, restart policies and loop detection, limits, crash
//! history, saved state), as the user's own processes: it can do nothing the user could not.
//!
//! One agentd per user: it listens on the private name `agentd.<uid>`, which only that user (and the admin)
//! can reach, and a second copy finds the name taken and ends. `agents` (userland/src/bin/agents.rs) sends it
//! one request line per connection and prints the answer: `status`, `detail <unit>`, `start|stop|restart
//! <unit>`, `log`, `reload` (stop every unit, read the folder again, start again) or `quit`.
#![no_std]
#![no_main]
extern crate alloc;

#[path = "../svcfile.rs"]
mod svcfile;

use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::vec::Vec;
use aurora_userland::*;
use aurora_userland::sysabi::Errno;
use initcore::aurora::{Init, Sys};
use initcore::platform::Pid;
use initcore::unit::Scope;

heap!(192 * 1024);
entry!(main);

const UNITS_MAX: usize = 16;
/// The times up to which jobs that catch up have run, in the person's home.
const TIMERS: &str = ".aura-timers";
/// Lines of agentd's own log kept for `agents log`.
const LOG_LINES: usize = 64;

/// The system calls, with agentd's log kept in memory instead of printed (it would land in the user's terminal).
/// `listener`: control requests come here, and end a wait for messages.
struct Agent { log: VecDeque<String>, timers: String, listener: u32 }

impl Agent {
    fn note(&mut self, line: String) {
        if self.log.len() >= LOG_LINES { self.log.pop_front(); }
        self.log.push_back(line);
    }
}

impl Sys for Agent {
    fn spawn(&mut self, program: &str) -> Result<Pid, &'static str> { spawn(program).map(|p| p as Pid).map_err(|e| e.text()) }
    fn kill(&mut self, pid: Pid) { let _ = kill(pid as u32); }
    fn now_ms(&self) -> u64 { uptime_ms() }
    fn wall_s(&self) -> Option<u64> { let t = unix_time(); if t > 1_000_000_000 && !sysabi::is_error(t) { Some(t) } else { None } }
    fn zone_s(&self) -> Option<i64> { zone_minutes().map(|m| m * 60) }
    fn send(&mut self, to: Pid, msg: &[u8]) -> bool { msg_send(to as u32, msg).is_ok() }
    fn reap(&mut self) -> Option<(Pid, i64)> { try_wait(0).ok().map(|(p, c)| (p as Pid, c)) }
    fn recv(&mut self, buf: &mut [u8], timeout_ms: u64) -> Option<(Pid, usize)> {
        let mut raw = [0u8; 4 + sysabi::MSG_MAX];
        // A message, or somebody at the listener (the main loop serves it after this step).
        if chan_wait(&[sysabi::WAIT_MAILBOX, self.listener], timeout_ms) != Ok(0) { return None; }
        let (from, n) = msg_recv(&mut raw).ok()?;
        let n = n.min(buf.len());
        buf[..n].copy_from_slice(&raw[4..4 + n]);
        Some((from as Pid, n))
    }
    fn log(&mut self, line: &str) {
        // Lines come from the shared core, which names itself initd.
        let l = match line.strip_prefix("initd") { Some(r) => alloc::format!("agentd{}", r), None => String::from(line) };
        self.note(l);
    }
    fn store_marks(&mut self, marks: &str) {
        let mut reply = alloc::vec![0u8; 512];
        if let Err(e) = svcfile::store(&self.timers, "w", marks.as_bytes(), &mut reply) { self.note(alloc::format!("agentd: {} not written: {}", self.timers, e)); }
    }
    // The Task Manager shows them to the person whose they are.
    fn report(&mut self, table: &str) { let _ = svc_report(table.as_bytes()); }
    fn detail(&mut self, text: &str) { let _ = svc_detail(text.as_bytes()); }
    fn spawn_full(&mut self, program: &str, args: &[String], stopped: bool) -> Result<Pid, &'static str> {
        let mut block: Vec<u8> = Vec::new();
        for a in args { block.extend_from_slice(a.as_bytes()); block.push(0); }
        block.push(0);
        let flags = sysabi::SPAWN_ARGS | if stopped { sysabi::SPAWN_STOPPED } else { 0 };
        let r = syscall6(sysabi::SYS_SPAWN, program.as_ptr() as u64, program.len() as u64, flags, 0, block.as_ptr() as u64, block.len() as u64);
        match Errno::from_ret(r) { Some(e) => Err(e.text()), None => Ok(r as Pid) }
    }
    fn limit(&mut self, pid: Pid, kind: u64, value: u64) -> Result<(), &'static str> { limit(pid as u32, kind, value).map(|_| ()).map_err(|e| e.text()) }
    fn resume(&mut self, pid: Pid) { let _ = send_signal(pid as u32, sysabi::SIGCONT); }
}

/// What a control request asks of the main loop besides its answer.
#[derive(PartialEq)]
enum After { Nothing, Reload, Quit }

/// Reads one request line from a control connection and answers it.
fn serve(init: &mut Init<Agent>, h: u32) -> After {
    let mut buf = [0u8; 128];
    let mut n = 0;
    let t0 = uptime_ms();
    while n < buf.len() && !buf[..n].contains(&b'\n') && uptime_ms() - t0 < 1000 {
        match stream_read(h, &mut buf[n..]) {
            Ok(0) | Err(Errno::Pipe) => break,
            Ok(k) => n += k,
            Err(Errno::Again) => { let _ = chan_wait(&[h], 200); }
            Err(_) => break,
        }
    }
    let req = core::str::from_utf8(&buf[..n]).unwrap_or("").trim();
    let (verb, arg) = req.split_once(' ').map_or((req, ""), |(v, a)| (v, a.trim()));
    let named = !arg.is_empty() && arg.len() <= 32 && arg.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.');
    let mut after = After::Nothing;
    let answer: String = match (verb, named) {
        ("status", false) => {
            let mut t = alloc::format!("agentd {} for uid {}: {} unit(s)\n", pid(), uid(), init.sup.len());
            t.push_str(&init.table());
            t
        }
        ("detail", true) => {
            let d = init.details();
            let head = alloc::format!("unit {}", arg);
            let mut lines = d.lines().skip_while(|l| *l != head).peekable();
            if lines.peek().is_none() { alloc::format!("agents: no unit named {}", arg) } else {
                let mut out = String::new();
                for (k, l) in lines.enumerate() { if k > 0 && l.starts_with("unit ") { break; } out.push_str(l); out.push('\n'); }
                out
            }
        }
        ("start" | "stop" | "restart", true) => {
            if init.sup.graph().index_of(arg).is_none() { alloc::format!("agents: no unit named {}", arg) } else {
                // From a pid no unit has, which the core takes as its manager's own request.
                init.message(u32::MAX as Pid, alloc::format!("{} {}", verb, arg).as_bytes());
                alloc::format!("asked agentd to {} {}", verb, arg)
            }
        }
        ("log", false) => init.plat.sys.log.iter().fold(String::new(), |mut a, l| { a.push_str(l); a.push('\n'); a }),
        ("reload", false) => { after = After::Reload; String::from("agentd: stopping every unit, then reading ~/Library/LaunchAgents again") }
        ("quit", false) => { after = After::Quit; String::from("agentd: stopping every unit, then ending") }
        _ => String::from("agents: use status | detail <unit> | start|stop|restart <unit> | log | reload | quit"),
    };
    let _ = stream_write_all(h, answer.as_bytes(), 2000);
    let _ = handle_close(h);
    after
}

fn main() -> i32 {
    heap_init();
    // Whose it is: every answer starts with the folder, the account, its home and whether it is an admin.
    let mut head = [0u8; 1024];
    let n = call(&[0xFF], &mut head).min(head.len());
    let home = String::from(core::str::from_utf8(&head[..n]).unwrap_or("").split('\n').nth(2).unwrap_or(""));
    if home.len() < 2 || !home.starts_with('/') { say("agentd: started for an account without a home folder; ending\n"); return 0; }
    let name = alloc::format!("agentd.{}", uid());
    // One per user: a second copy finds the name taken.
    let listener = match sock_listen(&name, false) { Ok(l) => l, Err(_) => return 0 };
    if notify_exits().is_err() { return 3; }
    let dir = alloc::format!("{}/Library/LaunchAgents", home);
    let mut kept: VecDeque<String> = VecDeque::new();
    loop {
        let timers = alloc::format!("{}/{}", home, TIMERS);
        let mut reply = alloc::vec![0u8; 512 + 4096];
        let marks = svcfile::load_most(&timers, 4096, &mut reply).unwrap_or_default();
        let mut sys = Agent { log: core::mem::take(&mut kept), timers, listener };
        let mut units = Vec::new();
        for (file, src) in svcfile::units(&dir, UNITS_MAX, &mut |l| sys.note(alloc::format!("agentd: {}", l))).unwrap_or_default() {
            match initcore::aurora::admit_scoped(&mut units, &src, Scope::User) {
                Ok(u) => sys.note(alloc::format!("agentd: {}/{}: loaded unit {}", dir, file, u)),
                Err(e) => sys.note(alloc::format!("agentd: {}/{}: skipped: {}", dir, file, e)),
            }
        }
        let mut init = match Init::new_scoped(units, sys, Scope::User) {
            Ok(i) => i,
            Err(problems) => {
                let mut s = Agent { log: VecDeque::new(), timers: String::new(), listener };
                for p in problems { s.note(alloc::format!("agentd: {}", p)); }
                Init::new_scoped(Vec::new(), s, Scope::User).ok().unwrap()
            }
        };
        init.restore_marks(&String::from_utf8_lossy(&marks));
        init.boot();
        let mut after = After::Nothing;
        loop {
            if init.finished() { break; }
            init.step();
            // A request ended the step's wait.
            while let Ok((h, _, _)) = sock_accept(listener) {
                let a = serve(&mut init, h);
                if a != After::Nothing && after == After::Nothing {
                    after = a;
                    init.message(0, b"shutdown");
                }
            }
            if after != After::Nothing && init.finished() { break; }
        }
        if after == After::Quit { break; }
        kept = core::mem::take(&mut init.plat.sys.log);
        kept.push_back(String::from("agentd: reloading"));
    }
    let _ = handle_close(listener);
    0
}
