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
const UNIT_BYTES_MAX: usize = 16 * 1024;
/// Lines of agentd's own log kept for `agents log`.
const LOG_LINES: usize = 64;
/// Longest wait in the message loop, so control requests are answered quickly.
const STEP_MS: u64 = 200;

/// One file-service request (as initd makes them): the answer after `ok` and the bytes after its line.
fn file_call(id: u8, args: &[&str], reply: &mut Vec<u8>) -> Result<(String, Vec<u8>), String> {
    let mut req = alloc::vec![id];
    for (i, a) in args.iter().enumerate() { if i > 0 { req.push(0); } req.extend_from_slice(a.as_bytes()); }
    let n = call_result(&req, reply).map_err(|e| String::from(e.text()))?;
    let body = &reply[..n];
    let z = body.iter().position(|&b| b == 0).ok_or_else(|| String::from("no answer from the file service"))?;
    let rest = &body[z + 1..];
    let nl = rest.iter().position(|&b| b == b'\n').unwrap_or(rest.len());
    let line = String::from_utf8_lossy(&rest[..nl]);
    match line.strip_prefix("ok") {
        Some(ok) => Ok((String::from(ok.trim()), rest[(nl + 1).min(rest.len())..].to_vec())),
        None => Err(String::from(line.trim_start_matches(|c: char| c.is_ascii_digit() || c.is_control()).trim())),
    }
}

/// The `.toml` files of `dir`, sorted by name, as (name, text). A missing folder is no units.
fn read_units(dir: &str, log: &mut dyn FnMut(String)) -> Vec<(String, String)> {
    let mut reply = alloc::vec![0u8; 512 + sysabi::FILE_CHUNK_MAX];
    let mut names: Vec<String> = match file_call(sysabi::CALL_LIST, &["", dir], &mut reply) {
        Ok((_, rows)) => String::from_utf8_lossy(&rows).lines()
            .filter_map(|r| { let f: Vec<&str> = r.split('\t').collect(); (f.len() >= 5 && f[0] == "f").then(|| String::from(f[4])) })
            .filter(|n| n.ends_with(".toml")).collect(),
        Err(_) => return Vec::new(),
    };
    names.sort();
    names.truncate(UNITS_MAX);
    let mut out = Vec::new();
    for name in names {
        let path = alloc::format!("{}/{}", dir, name);
        let read = (|| {
            let (line, _) = file_call(sysabi::CALL_OPEN, &["", &path, "r"], &mut reply)?;
            let mut w = line.split(' ');
            let id = String::from(w.next().unwrap_or(""));
            let size: usize = w.next().and_then(|s| s.parse().ok()).unwrap_or(0);
            let mut text = Vec::new();
            let mut res = if size > UNIT_BYTES_MAX { Err(String::from("too long")) } else { Ok(()) };
            while res.is_ok() && text.len() < size {
                let (o, l) = (alloc::format!("{}", text.len()), alloc::format!("{}", (size - text.len()).min(sysabi::FILE_CHUNK_MAX)));
                match file_call(sysabi::CALL_FREAD, &["", &id, &o, &l], &mut reply) {
                    Ok((_, b)) if !b.is_empty() => text.extend_from_slice(&b),
                    Ok(_) => res = Err(String::from("file ended early")),
                    Err(e) => res = Err(e),
                }
            }
            let _ = file_call(sysabi::CALL_CLOSE, &["", &id], &mut reply);
            res?;
            String::from_utf8(text).map_err(|_| String::from("not UTF-8 text"))
        })();
        match read {
            Ok(t) => out.push((name, t)),
            Err(e) => log(alloc::format!("agentd: {}: skipped: {}", path, e)),
        }
    }
    out
}

/// The system calls, with agentd's log kept in memory instead of printed (it would land in the user's terminal).
struct Agent { log: VecDeque<String> }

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
    fn send(&mut self, to: Pid, msg: &[u8]) -> bool { msg_send(to as u32, msg).is_ok() }
    fn reap(&mut self) -> Option<(Pid, i64)> { try_wait(0).ok().map(|(p, c)| (p as Pid, c)) }
    fn recv(&mut self, buf: &mut [u8], timeout_ms: u64) -> Option<(Pid, usize)> {
        let mut raw = [0u8; 4 + sysabi::MSG_MAX];
        let (from, n) = msg_recv_wait(&mut raw, timeout_ms.min(STEP_MS)).ok()?;
        let n = n.min(buf.len());
        buf[..n].copy_from_slice(&raw[4..4 + n]);
        Some((from as Pid, n))
    }
    fn log(&mut self, line: &str) {
        // Lines come from the shared core, which names itself initd.
        let l = match line.strip_prefix("initd") { Some(r) => alloc::format!("agentd{}", r), None => String::from(line) };
        self.note(l);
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
        let mut sys = Agent { log: core::mem::take(&mut kept) };
        let mut units = Vec::new();
        for (file, src) in read_units(&dir, &mut |l| sys.note(l)) {
            match initcore::aurora::admit_scoped(&mut units, &src, Scope::User) {
                Ok(u) => sys.note(alloc::format!("agentd: {}/{}: loaded unit {}", dir, file, u)),
                Err(e) => sys.note(alloc::format!("agentd: {}/{}: skipped: {}", dir, file, e)),
            }
        }
        let mut init = match Init::new_scoped(units, sys, Scope::User) {
            Ok(i) => i,
            Err(problems) => {
                let mut s = Agent { log: VecDeque::new() };
                for p in problems { s.note(alloc::format!("agentd: {}", p)); }
                Init::new_scoped(Vec::new(), s, Scope::User).ok().unwrap()
            }
        };
        init.boot();
        let mut after = After::Nothing;
        loop {
            if init.finished() { break; }
            init.step();
            // A request ends the step's wait at most STEP_MS later.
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
