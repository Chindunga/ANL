//! Writes one byte past the end of a mapping: the guard page stops the program.
#![no_std]
#![no_main]
use aurora_userland::*;
entry!(main);
fn main() -> i32 {
    let p = match mmap_anon(2 * 4096, true, true) { Ok(p) => p, Err(_) => return 1 };
    unsafe { p.add(2 * 4096 - 1).write(1); }
    say("guard: last byte of the mapping written\n");
    say("guard: writing one byte past the end\n");
    unsafe { core::ptr::write_volatile(p.add(2 * 4096), 1); }
    say("guard: NOT STOPPED\n");
    0
}
