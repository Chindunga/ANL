//! Child for `veiltest`: ends with code 0 if it inherited its parent's path limits (three paths, not locked,
//! a file outside them refused by the kernel), else with the number of the first check that failed. Then it
//! hides everything it may see, which must not reach the parent.
#![no_std]
#![no_main]
use aurora_userland::*;
use aurora_userland::sysabi::*;
entry!(main);
fn main() -> i32 {
    if veil() != (3, true, false) { return 1; }
    if mmap_file("/etc/aura/users", 4096, false).map(|_| ()) != Err(Errno::Acces) { return 2; }
    if unveil("/", 0).is_err() || veil() != (4, true, false) { return 3; }
    0
}
