//! initd - the unified init and service manager. The kernel starts it at boot
//! as the first process (pid 1), under the system account, in ring 3.
//!
//! Loads the unit files built into it (userland/units), checks them against
//! what the kernel can do, starts services in dependency order as its own
//! children, restarts them by policy, introduces clients to the services
//! whose endpoints they may use, and logs every state change to the console.
//! The supervisor itself is the `initd` crate; this file is only the system
//! calls it runs on (see initd/src/aurora.rs for the message protocol).
#![no_std]
#![no_main]
extern crate alloc;

#[path = "../svcfile.rs"]
mod svcfile;

use alloc::string::String;
use alloc::vec::Vec;
use aurora_userland::*;
use aurora_userland::sysabi::Errno;
use initcore::aurora::{Init, Sys};
use initcore::platform::Pid;

heap!(256 * 1024);
entry!(main);

/// Unit files built into the image. More are read from `UNIT_DIR` on disk at each start.
static UNITS: &[(&str, &str)] = &[
    ("setup.toml", include_str!("../../units/setup.toml")),
    ("echod.toml", include_str!("../../units/echod.toml")),
    ("echoc.toml", include_str!("../../units/echoc.toml")),
    // The daemon tree, after the macOS one: notifications, the system log, the configuration store.
    ("notifyd.toml", include_str!("../../units/notifyd.toml")),
    ("logd.toml", include_str!("../../units/logd.toml")),
    ("configd.toml", include_str!("../../units/configd.toml")),
    // Daemons that own a kernel port: the sole authority for their domain, supervised here like the rest.
    ("powerd.toml", include_str!("../../units/powerd.toml")),
    ("netd.toml", include_str!("../../units/netd.toml")),
    ("acpid.toml", include_str!("../../units/acpid.toml")),
    ("soundd.toml", include_str!("../../units/soundd.toml")),
    ("speechd.toml", include_str!("../../units/speechd.toml")),
    ("printd.toml", include_str!("../../units/printd.toml")),
    ("timed.toml", include_str!("../../units/timed.toml")),
    ("updaterd.toml", include_str!("../../units/updaterd.toml")),
    // The authority for restarting drivers started after boot (the kernel asks it).
    ("devd.toml", include_str!("../../units/devd.toml")),
];
/// Failure cases, on test images only (`--features test-units`).
#[cfg(feature = "test-units")]
static TEST_UNITS: &[(&str, &str)] = &[
    ("nosy.toml", include_str!("../../units/test/nosy.toml")),
    ("flaky.toml", include_str!("../../units/test/flaky.toml")),
    ("waiter.toml", include_str!("../../units/test/waiter.toml")),
    ("tick.toml", include_str!("../../units/test/tick.toml")),
    ("daemonc.toml", include_str!("../../units/test/daemonc.toml")),
    ("silent.toml", include_str!("../../units/test/silent.toml")),
    ("looper.toml", include_str!("../../units/test/looper.toml")),
    ("limited.toml", include_str!("../../units/test/limited.toml")),
    ("cpuhog.toml", include_str!("../../units/test/cpuhog.toml")),
    ("stasher.toml", include_str!("../../units/test/stasher.toml")),
];
#[cfg(not(feature = "test-units"))]
static TEST_UNITS: &[(&str, &str)] = &[];

/// The unit folder on disk; the kernel lets initd alone read it, and nothing else.
const UNIT_DIR: &str = "/Library/LaunchDaemons";
/// At most this many unit files are read from disk.
const DISK_UNITS_MAX: usize = 32;
/// The times up to which the jobs that catch up have run, for the next start of the machine: initd's own file.
const TIMERS: &str = "/etc/aura/timers";

struct Aurora;

impl Sys for Aurora {
    fn spawn(&mut self, program: &str) -> Result<Pid, &'static str> { spawn(program).map(|p| p as Pid).map_err(|e| e.text()) }
    fn kill(&mut self, pid: Pid) { let _ = kill(pid as u32); }
    fn now_ms(&self) -> u64 { uptime_ms() }
    fn wall_s(&self) -> Option<u64> { let t = unix_time(); if t > 1_000_000_000 && !sysabi::is_error(t) { Some(t) } else { None } }
    fn zone_s(&self) -> Option<i64> { zone_minutes().map(|m| m * 60) }
    fn send(&mut self, to: Pid, msg: &[u8]) -> bool { msg_send(to as u32, msg).is_ok() }
    fn reap(&mut self) -> Option<(Pid, i64)> { try_wait(0).ok().map(|(p, c)| (p as Pid, c)) }
    fn recv(&mut self, buf: &mut [u8], timeout_ms: u64) -> Option<(Pid, usize)> {
        // The kernel puts the sender's pid in the first 4 bytes.
        let mut raw = [0u8; 4 + sysabi::MSG_MAX];
        let (from, n) = msg_recv_wait(&mut raw, timeout_ms).ok()?;
        let n = n.min(buf.len());
        buf[..n].copy_from_slice(&raw[4..4 + n]);
        Some((from as Pid, n))
    }
    fn log(&mut self, line: &str) { say_all(line.as_bytes()); say("\n"); }
    fn report(&mut self, table: &str) { let _ = svc_report(table.as_bytes()); }
    fn detail(&mut self, text: &str) { let _ = svc_detail(text.as_bytes()); }
    fn store_marks(&mut self, marks: &str) {
        let mut reply = alloc::vec![0u8; 512];
        if let Err(e) = svcfile::store(TIMERS, "w", marks.as_bytes(), &mut reply) { self.log(&alloc::format!("initd: {} not written: {}", TIMERS, e)); }
    }
    fn keep(&mut self, state: &[u8]) { let _ = svc_keep(state); }
    fn spawn_full(&mut self, program: &str, args: &[String], stopped: bool) -> Result<Pid, &'static str> {
        // The argument block: each argument and a NUL, then an empty entry (no environment).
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

fn main() -> i32 {
    heap_init();
    let mut units = Vec::new();
    for (file, src) in UNITS.iter().chain(TEST_UNITS) {
        match initcore::unit::parse(src) {
            Ok(u) => units.push(u),
            Err(e) => { Line::new().s("initd: ").s(file).say(); say_all(alloc::format!("initd:   {}\n", e).as_bytes()); return 2; }
        }
    }
    // Units on disk: a bad one is left out with a note, so it cannot stop the built-in units from starting.
    match svcfile::units(UNIT_DIR, DISK_UNITS_MAX, &mut |l| say_all(alloc::format!("initd: {}\n", l).as_bytes())) {
        Ok(files) => for (file, src) in files {
            match initcore::aurora::admit(&mut units, &src) {
                Ok(name) => say_all(alloc::format!("initd: {}/{}: loaded unit {}\n", UNIT_DIR, file, name).as_bytes()),
                Err(e) => say_all(alloc::format!("initd: {}/{}: skipped: {}\n", UNIT_DIR, file, e).as_bytes()),
            }
        },
        Err(e) => say_all(alloc::format!("initd: {}: not read: {}\n", UNIT_DIR, e).as_bytes()),
    }
    let mut init = match Init::new(units, Aurora) {
        Ok(i) => i,
        Err(problems) => {
            for p in problems { say_all(alloc::format!("initd: {}\n", p).as_bytes()); }
            return 2;
        }
    };
    // Exits arrive as messages, so init sleeps in msg_recv instead of polling.
    if notify_exits().is_err() { say("initd: no exit notices from this kernel; polling\n"); }
    Line::new().s("initd[").u(pid()).s("]: supervising as uid ").u(uid()).say();
    // What the services saved with the initd before this one, if it ended or was reloaded.
    let mut kept = alloc::vec![0u8; sysabi::SVC_KEEP_MAX];
    let n = svc_kept(&mut kept).unwrap_or(0).min(kept.len());
    init.restore_saved(&kept[..n]);
    drop(kept);
    let mut reply = alloc::vec![0u8; 512 + 4096];
    if let Ok(marks) = svcfile::load_most(TIMERS, 4096, &mut reply) { init.restore_marks(&String::from_utf8_lossy(&marks)); }
    init.boot();
    while !init.finished() { init.step(); }
    say("initd: every unit stopped; exiting\n");
    0
}
