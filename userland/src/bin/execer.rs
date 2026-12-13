//! Starts programs from files (ABI 1.5 `spawn` with `SPAWN_PATH`): signed programs and packages run under their
//! own names; relative or dotted paths, missing files, the shell, initd and renamed copies are refused.
//! The QEMU test copies /bin/hello to /home/alice/hello and /home/alice/renamed first.
#![no_std]
#![no_main]
use aurora_userland::*;
use aurora_userland::sysabi::Errno;
entry!(main);
fn runs(path: &str) {
    match spawn_path(path) {
        Ok(c) => match wait(c) {
            Ok((p, code)) if p == c => { Line::new().s("execer: ").s(path).s(" ran, code ").i(code).say(); }
            _ => { Line::new().s("execer: ").s(path).s(" WRONG CHILD").say(); }
        },
        Err(e) => { Line::new().s("execer: ").s(path).s(" BAD: ").s(e.text()).say(); }
    }
}
fn refused(path: &str, want: Errno, why: &str) {
    match spawn_path(path) {
        Err(e) if e == want => { Line::new().s("execer: ").s(path).s(" refused (").s(why).s(")").say(); }
        Err(e) => { Line::new().s("execer: ").s(path).s(" refused with the wrong error BAD: ").s(e.text()).say(); }
        Ok(c) => { let _ = kill(c); let _ = wait(c); Line::new().s("execer: ").s(path).s(" ACCEPTED BAD").say(); }
    }
}
fn main() -> i32 {
    runs("/bin/hello");
    runs("/home/alice/hello");
    runs("/System/Library/Packages/hello-tool.aap");
    refused("bin/hello", Errno::Inval, "relative path");
    refused("/bin/../bin/hello", Errno::Inval, "dotted path");
    refused("/bin/nosuch", Errno::NoEnt, "no such file");
    refused("/bin/aush", Errno::Inval, "the shell");
    refused("/bin/initd", Errno::Inval, "initd");
    refused("/home/alice/renamed", Errno::Acces, "signature names another program");
    say("execer: done\n");
    0
}
