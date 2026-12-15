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

use alloc::vec::Vec;
use aurora_userland::*;
use initcore::aurora::{Init, Sys};
use initcore::platform::Pid;

heap!(256 * 1024);
entry!(main);

/// Unit files built into the image, as there is no unit directory on disk yet.
static UNITS: &[(&str, &str)] = &[
    ("setup.toml", include_str!("../../units/setup.toml")),
    ("echod.toml", include_str!("../../units/echod.toml")),
    ("echoc.toml", include_str!("../../units/echoc.toml")),
    // The daemon tree, after the macOS one: notifications, the system log, the configuration store.
    ("notifyd.toml", include_str!("../../units/notifyd.toml")),
    ("logd.toml", include_str!("../../units/logd.toml")),
    ("configd.toml", include_str!("../../units/configd.toml")),
];
/// Failure cases, on test images only (`--features test-units`).
#[cfg(feature = "test-units")]
static TEST_UNITS: &[(&str, &str)] = &[
    ("nosy.toml", include_str!("../../units/test/nosy.toml")),
    ("flaky.toml", include_str!("../../units/test/flaky.toml")),
    ("waiter.toml", include_str!("../../units/test/waiter.toml")),
    ("tick.toml", include_str!("../../units/test/tick.toml")),
    ("daemonc.toml", include_str!("../../units/test/daemonc.toml")),
];
#[cfg(not(feature = "test-units"))]
static TEST_UNITS: &[(&str, &str)] = &[];

struct Aurora;

impl Sys for Aurora {
    fn spawn(&mut self, program: &str) -> Result<Pid, &'static str> { spawn(program).map(|p| p as Pid).map_err(|e| e.text()) }
    fn kill(&mut self, pid: Pid) { let _ = kill(pid as u32); }
    fn now_ms(&self) -> u64 { uptime_ms() }
    fn wall_s(&self) -> Option<u64> { let t = unix_time(); if t > 1_000_000_000 && !sysabi::is_error(t) { Some(t) } else { None } }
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
    init.boot();
    while !init.finished() { init.step(); }
    say("initd: every unit stopped; exiting\n");
    0
}
