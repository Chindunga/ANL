//! Child for `sandboxapp`'s escape tests: started by a sandboxed app (or replacing one with `exec`), it checks
//! that it still has every limit the app had. Ends with 0 if so, else with the number of the first missing
//! limit. With the argument `exec` it also prints the result, as it replaced the app that would have.
#![no_std]
#![no_main]
use aurora_userland::*;
use aurora_userland::sysabi::*;
entry!(main);
fn check() -> i32 {
    let (n, on, locked) = veil();
    if !(on && locked && n >= 1) { return 1; }
    let (allow, _) = allowed();
    if allow & (ALLOW_DRIVER | ALLOW_SERVICE | ALLOW_SIGNAL) != 0 { return 2; }
    if mmap_file("/etc/aura/users", 4096, false).map(|_| ()) != Err(Errno::Acces) { return 3; }
    if unveil("/", UNVEIL_READ) != Err(Errno::Perm) { return 4; }
    if restrict(ALLOW_ALL, false).map(|a| a & ALLOW_DRIVER != 0).unwrap_or(false) || allowed().0 & ALLOW_DRIVER != 0 { return 5; }
    // It runs on the app's behalf, with exactly the app's declared permissions (sandboxapp declares files.read).
    if syscall(SYS_GETID, ID_DECLARED, 0) != 1 { return 6; }
    0
}
fn main() -> i32 {
    let mut ab = [0u8; 64];
    let block = args_into(&mut ab);
    let code = check();
    if arg_block(block).0.next() == Some("exec") {
        Line::new().s("escapekid: after exec the limits are ").s(if code == 0 { "kept ok" } else { "lost BAD" }).s(" (").i(code as i64).s(")").say();
    }
    code
}
