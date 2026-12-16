//! agents - controls the caller's per-user service manager, agentd (userland/src/bin/agentd.rs).
//!
//! `run agents` lists the units of `~/Library/LaunchAgents` and their state; `run agents status <unit>` shows
//! one unit's details (starts, health, limits, saved state, last exits); `run agents start|stop|restart <unit>`
//! controls one; `run agents log` shows agentd's own log; `run agents reload` reads the folder again;
//! `run agents quit` stops every unit and agentd. It reaches agentd through the private name
//! `agentd.<uid>`, so it only ever talks to the caller's own manager.
#![no_std]
#![no_main]
use aurora_userland::*;
use aurora_userland::sysabi::Errno;
entry!(main);

fn main() -> i32 {
    let mut ab = [0u8; 256];
    let block = args_into(&mut ab);
    let mut req = [0u8; 96];
    let mut n = 0;
    for (i, a) in arg_block(block).0.enumerate() {
        // `status <unit>` is agentd's `detail <unit>`; plain `status` lists every unit.
        let a = if i == 0 && a == "status" { "status" } else { a };
        if i > 0 && n < req.len() { req[n] = b' '; n += 1; }
        for &c in a.as_bytes() { if n < req.len() { req[n] = c; n += 1; } }
    }
    let text = core::str::from_utf8(&req[..n]).unwrap_or("");
    let mut line = [0u8; 100];
    let body: &str = match text.split_once(' ') {
        Some(("status", unit)) => { let s = b"detail "; line[..s.len()].copy_from_slice(s); let k = unit.len().min(line.len() - s.len() - 1); line[s.len()..s.len() + k].copy_from_slice(&unit.as_bytes()[..k]); core::str::from_utf8(&line[..s.len() + k]).unwrap_or("") }
        _ if text.is_empty() => "status",
        _ => text,
    };
    let mut name = [0u8; 32];
    let mut nl = Line::new();
    nl.s("agentd.").u(uid());
    let nb = nl.bytes();
    let k = nb.len().min(name.len());
    name[..k].copy_from_slice(&nb[..k]);
    let name = core::str::from_utf8(&name[..k]).unwrap_or("");
    let h = match sock_connect(name) {
        Ok(h) => h,
        Err(_) => { say("agents: agentd is not running (your shell starts it when you sign in)\n"); return 1; }
    };
    let mut out = [0u8; 128];
    let m = body.len().min(out.len() - 1);
    out[..m].copy_from_slice(&body.as_bytes()[..m]);
    out[m] = b'\n';
    if stream_write_all(h, &out[..m + 1], 2000).is_err() { say("agents: agentd did not take the request\n"); return 1; }
    let mut buf = [0u8; 1024];
    let t0 = uptime_ms();
    loop {
        match stream_read(h, &mut buf) {
            Ok(0) => break,
            Ok(k) => say_all(&buf[..k]),
            Err(Errno::Again) => { if uptime_ms() - t0 > 5000 { say("agents: no answer from agentd\n"); return 1; } let _ = chan_wait(&[h], 500); }
            Err(_) => break,
        }
    }
    let _ = handle_close(h);
    0
}
