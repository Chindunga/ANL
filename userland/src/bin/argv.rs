//! Arguments and environment (ABI 1.13). With arguments, prints them and its environment. Without, starts
//! itself with an argument block and checks the limits of `spawn` with `SPAWN_ARGS`.
#![no_std]
#![no_main]
use aurora_userland::*;
use aurora_userland::sysabi::{self, Errno};
entry!(main);
fn main() -> i32 {
    let mut buf = [0u8; 4096];
    let block = args_into(&mut buf);
    let (args, env) = arg_block(block);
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
