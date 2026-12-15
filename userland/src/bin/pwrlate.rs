//! A power client that registers for sleep notices and never acknowledges them: the sleep goes ahead when
//! powerd's hook deadline passes.
#![no_std]
#![no_main]
use aurora_userland::*;
entry!(main);
fn main() -> i32 {
    if let Err(e) = power_hook(true) { Line::new().s("pwrlate: hook BAD: ").s(e.text()).say(); return 1; }
    say("pwrlate: registered for sleep notices (never acknowledges)\n");
    sleep(900_000);
    0
}
