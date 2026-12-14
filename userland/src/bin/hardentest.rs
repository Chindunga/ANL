//! User-program hardening: a random stack canary that stops a smashed stack, KCFI type checks that stop
//! an indirect call to a function of the wrong type, read-only relocated data (RELRO), and address-space
//! layout randomisation (16 children report where their regions landed; the test script measures it).
#![no_std]
#![no_main]
use aurora_userland::*;
use aurora_userland::sysabi::*;
entry!(main);
fn ok(what: &str, good: bool) { Line::new().s("hardentest: ").s(what).s(if good { " ok" } else { " BAD" }).say(); }
fn run(name: &str) -> i64 { match spawn(name) { Ok(p) => wait(p).map(|r| r.1).unwrap_or(0), Err(_) => 0 } }

fn main() -> i32 {
    let guard = unsafe { core::ptr::read_volatile(core::ptr::addr_of!(__stack_chk_guard)) };
    ok("the stack canary is not the build-time value", guard != 0x2f8a_61c4_d39e_b705 && guard != 0);
    let c = run("smashkid");
    Line::new().s("hardentest: smashed stack, child ended with ").i(c).say();
    ok("a smashed stack is caught before the function returns", c == EXIT_STACK_SMASH);
    let c = run("cfikid");
    Line::new().s("hardentest: wrongly typed indirect call, child ended with ").i(c).say();
    ok("an indirect call to a function of the wrong type is stopped", c == EXIT_CFI);
    let c = run("relrokid");
    Line::new().s("hardentest: write to relocated read-only data, child ended with ").i(c).say();
    ok("relocated data is read-only after loading", c == -11);
    for _ in 0..16 { run("aslrkid"); }
    say("hardentest: done\n");
    0
}
