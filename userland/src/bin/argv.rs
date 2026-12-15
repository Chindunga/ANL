//! Arguments and environment (ABI 1.13). With arguments, prints them and its environment. Without, starts
//! itself with an argument block and checks the limits of `spawn` with `SPAWN_ARGS`. `argv exec` replaces
//! itself with `exec` and checks the pid is kept.
#![no_std]
#![no_main]
use aurora_userland::*;
use aurora_userland::sysabi::{self, Errno};
entry!(main);
fn main() -> i32 {
    let mut buf = [0u8; 4096];
    let block = args_into(&mut buf);
    let (args, env) = arg_block(block);
    // `argv exec`: replace this program with itself and check that the pid survives.
    let mut first = arg_block(block).0;
    match first.next() {
        Some("exec") => {
            let me = pid();
            Line::new().s("argv: exec from pid ").u(me).say();
            let missing = exec_with_args("no-such-program", b"x\0");
            Line::new().s("argv: exec of a missing program: ").s(missing.text()).say();
            let mut nb = [0u8; 32];
            let mut w = 0;
            for c in b"execd\0" { nb[w] = *c; w += 1; }
            let mut digits = [0u8; 20];
            let (mut v, mut d) = (me, 0);
            loop { digits[d] = b'0' + (v % 10) as u8; d += 1; v /= 10; if v == 0 { break; } }
            while d > 0 { d -= 1; nb[w] = digits[d]; w += 1; }
            nb[w] = 0; w += 1;
            let e = exec_with_args("argv", &nb[..w]);
            Line::new().s("argv: exec failed: ").s(e.text()).say();
            return 1;
        }
        Some("execd") => {
            let was: u64 = first.next().and_then(|v| v.parse().ok()).unwrap_or(0);
            say(if was == pid() { "argv: exec kept pid\n" } else { "argv: exec changed pid BAD\n" });
            return 7;
        }
        _ => {}
    }
    let mut n = 0;
    let mut l = Line::new();
    l.s("argv: ");
    for a in args { l.s(if n == 0 { "" } else { " | " }).s(a); n += 1; }
    if n > 0 {
        l.say();
        for e in env { Line::new().s("argv: environment ").s(e).say(); }
        return 0;
    }
    say("argv: no arguments; starting a child with some\n");
    match spawn_with_args("argv", b"child\0two words\0\0COLOUR=blue\0") {
        Ok(k) => { let c = wait(k).map(|(_, c)| c).unwrap_or(-1); Line::new().s("argv: child exited with code ").i(c).say(); }
        Err(e) => Line::new().s("argv: spawn with arguments failed: ").s(e.text()).say(),
    }
    let big = [b'x'; 4097];
    let too_big = matches!(spawn_with_args("argv", &big), Err(Errno::TooBig));
    let bad = syscall6(sysabi::SYS_SPAWN, b"argv".as_ptr() as u64, 4, sysabi::SPAWN_ARGS, 0, 16, 8) == Errno::Fault.ret();
    say(if too_big && bad { "argv: oversized and unreadable blocks refused\n" } else { "argv: block limits BAD\n" });
    0
}
