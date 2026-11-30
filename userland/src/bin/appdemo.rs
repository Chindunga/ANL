//! Sample app package: makes shell calls and reports which ones the system allowed.
//! It asks for files.read and files.write; anything else is refused by the kernel.
#![no_std]
#![no_main]
use aurora_userland::*;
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

fn main() -> i32 {
    try_call("say", 0x49, &["hello"]);
    try_call("read", 0x13, &["/public/welcome.txt"]);
    try_call("write", 0x14, &["/tmp/appdemo.txt"]);
    try_call("network", 0x73, &[]);
    try_call("become", 0x32, &["admin", "0000"]);
    try_call("system folder", 0x16, &["/etc/hostname", "x"]);
    0
}
