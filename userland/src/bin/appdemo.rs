//! Sample app package: makes shell calls and reports which ones the system allowed.
//! It asks for files.read and files.write; anything else is refused by the kernel.
//! `appdemo hold` locks a public file until it is ended; `appdemo wait` waits for that lock, so that a test can take
//! the permission away while the request waits.
#![no_std]
#![no_main]
use aurora_userland::*;
use aurora_userland::sysabi::*;
entry!(main);

/// Makes one call and reports `allowed` or the kernel's refusal text.
fn try_call(label: &str, id: u8, args: &[&str]) {
    let mut req = [0u8; 256];
    let mut n = 0;
    req[n] = id; n += 1;
    // an empty current folder (keeps the shell's), then each argument after a NUL
    for a in args { req[n] = 0; n += 1; for &b in a.as_bytes() { if n < 255 { req[n] = b; n += 1; } } }
    let mut reply = [0u8; 2048];
    let len = call(&req[..n], &mut reply).min(reply.len());
    let body = &reply[..len];
    let at = body.iter().position(|&b| b == 0).map_or(0, |i| i + 1);
    let text = core::str::from_utf8(&body[at..]).unwrap_or("?");
    let first = text.lines().next().unwrap_or("");
    let mut l = Line::new();
    l.s("appdemo ").s(label).s(": ");
    if first.contains("call:") { l.s("DENIED ").s(first.split("call:").nth(1).unwrap_or("").trim()); } else { l.s("allowed"); }
    l.say();
}

const SHARED: &str = "/public/welcome.txt";

/// Asks for the lock without a time limit and reports the answer: `ok`, or the errno it starts with.
fn wait_for_lock() -> i32 {
    let Ok((a, b)) = chan_create() else { return 1 };
    let mut req = [0u8; 64];
    let mut n = 1;
    req[0] = CALL_FLOCK;
    for x in [SHARED, "ex", "-1"] { n += 1; req[n..n + x.len()].copy_from_slice(x.as_bytes()); n += x.len(); }
    if call_async(&req[..n], a, 1).is_err() { return 2; }
    if chan_wait(&[b], 500).is_err() { say("appdemo lock: waiting\n"); }
    let mut ans = [0u8; 600];
    if chan_wait(&[b], 60_000).is_err() { say("appdemo lock: no answer\n"); return 3; }
    let Ok((n, _)) = chan_read(b, &mut ans, &mut []) else { return 4 };
    // Tag and length (8 bytes), a header up to a zero byte, then the status line; an error has a style byte first.
    let body = &ans[8.min(n)..n];
    let at = body.iter().position(|&c| c == 0).map_or(0, |i| i + 1);
    let line = core::str::from_utf8(&body[at..]).unwrap_or("?").trim_matches(|c: char| (c as u32) <= 0x20);
    Line::new().s("appdemo lock: answered ").s(line).say();
    0
}

fn main() -> i32 {
    let mut ab = [0u8; 256];
    match arg_block(args_into(&mut ab)).0.next() {
        Some("hold") => {
            Line::new().s("appdemo hold: ").s(if flock(SHARED, "ex", Some(0)).is_ok() { "locked" } else { "refused" }).say();
            sleep(60_000);
            return 0;
        }
        Some("wait") => return wait_for_lock(),
        _ => {}
    }
    try_call("say", 0x49, &["hello"]);
    try_call("read", 0x13, &["/public/welcome.txt"]);
    try_call("write", 0x14, &["/tmp/appdemo.txt"]);
    try_call("network", 0x73, &[]);
    try_call("become", 0x32, &["admin", "0000"]);
    try_call("system folder", 0x16, &["/etc/hostname", "x"]);
    0
}
