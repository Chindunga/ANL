//! Child for `sigtest`: counts as fast as it can in a shared page, so the parent sees whether it runs.
#![no_std]
#![no_main]
use aurora_userland::*;
use core::sync::atomic::{AtomicU64, Ordering};
entry!(main);
fn main() -> i32 {
    let Ok(id) = shm_open("stopctr", 0, 0) else { say("stopkid: open failed\n"); return 1 };
    let Ok(p) = mmap_shm(id, 1, true, false) else { say("stopkid: map failed\n"); return 2 };
    let n = unsafe { &*(p as *const AtomicU64) };
    loop { n.fetch_add(1, Ordering::Relaxed); }
}
