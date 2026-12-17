//! A tool packaged with `sandbox=app`: reports the limits the kernel put on it before its first instruction.
#![no_std]
#![no_main]
use aurora_userland::*;
use aurora_userland::sysabi::*;
entry!(main);
fn ok(what: &str, good: bool) { Line::new().s("sandboxapp: ").s(what).s(if good { " ok" } else { " BAD" }).say(); }
fn main() -> i32 {
    let (n, on, locked) = veil();
    Line::new().s("sandboxapp: ").i(n as i64).s(" path(s), locked ").i(locked as i64).say();
    ok("it starts with locked path limits", on && locked && n == 5);
    ok("it starts without drivers, service reports or signals", allowed() == (ALLOW_ALL & !(ALLOW_DRIVER | ALLOW_SERVICE | ALLOW_SIGNAL), false));
    ok("signals to other processes are refused", kill(1) == Err(Errno::Perm));
    ok("a file outside its paths is refused by the kernel", mmap_file("/etc/aura/users", 4096, false).map(|_| ()) == Err(Errno::Acces));
    ok("its paths cannot be widened", unveil("/", UNVEIL_READ) == Err(Errno::Perm));
    // Escape attempts (roadmap 7.3): each must be refused at its boundary.
    ok("a path that climbs out with .. is refused", matches!(mmap_file("/public/../etc/aura/users", 4096, false).map(|_| ()), Err(Errno::Acces) | Err(Errno::Inval)));
    ok("its system-call filter cannot be widened", { let _ = restrict(ALLOW_ALL, false); allowed().0 & (ALLOW_DRIVER | ALLOW_SERVICE | ALLOW_SIGNAL) == 0 });
    ok("the file service will not open a system file for it", file_request(CALL_OPEN, &[b"/etc/aura/users", b"r"]).is_err());
    ok("the file service will not list a system folder for it", file_request(CALL_LIST, &[b"/etc/aura"]).is_err());
    ok("the file service will not describe a system file for it", file_request(CALL_STAT, &[b"/etc/aura/users"]).is_err());
    ok("the file service refuses .. out of its paths", file_request(CALL_OPEN, &[b"/public/../etc/aura/users", b"r"]).is_err());
    ok("the shell's read call is refused on a system file", refused(&[0x13], &[b"/etc/aura/users"]));
    ok("the shell's delete call is refused on a system file", refused(&[0x18], &[b"/etc/aura/users"]));
    ok("the shell's run call is refused (no programs outside the sandbox)", refused(&[0x60], &[b"hello"]));
    ok("the shell's grant call is refused (no permissions for itself)", refused(&[0x78], &[b"sandboxapp", b"files.write"]));
    // Network connections need the network permission, which this app does not declare (ABI 1.16).
    ok("a network connection is refused without the network permission", net_open("tcp", "10.0.2.2", 8080).err() == Some(Errno::Acces));
    ok("a signal to the program that started it is refused", kill(syscall(SYS_GETID, ID_PARENT, 0) as u32) == Err(Errno::Perm));
    // A child it starts keeps its limits (no escape by spawning).
    let child = spawn("escapekid").and_then(wait);
    Line::new().s("sandboxapp: child limits code ").i(child.map_or(-1, |c| c.1)).say();
    ok("a program it starts has the same limits", child.map(|c| c.1) == Ok(0));
    say("sandboxapp: done\n");
    // Replacing itself keeps the limits too (escapekid reports).
    let _ = exec_with_args("escapekid", b"exec\0");
    say("sandboxapp: exec failed\n");
    0
}

/// Sends a shell call (`id`, then each argument after a zero byte) and says whether it was refused: the answer
/// is an error (a zero byte, then an errno) or a refusal from the app checks.
fn refused(id: &[u8], args: &[&[u8]]) -> bool {
    let mut req = [0u8; 256];
    let mut n = 0;
    for b in id { req[n] = *b; n += 1; }
    for a in args { req[n] = 0; n += 1; req[n..n + a.len()].copy_from_slice(a); n += a.len(); }
    let mut out = [0u8; 512];
    let Ok(got) = call_result(&req[..n], &mut out) else { return true };
    let t = &out[..got.min(out.len())];
    // The answer: a header (folder, user, home, admin) up to a zero byte, then the call's lines; an error line
    // starts with the error style byte (3). A request refused before it is read has no header.
    let body = t.iter().position(|&b| b == 0).map_or(&t[..0], |z| &t[z + 1..]);
    let no = t.first() == Some(&0) || body.first() == Some(&3);
    if !no { Line::new().s("sandboxapp: answer was: ").s(core::str::from_utf8(&t[..t.len().min(80)]).unwrap_or("?")).say(); }
    no
}
