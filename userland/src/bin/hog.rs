//! Maps 16 MiB and touches every page, to push the system over its memory budget.
#![no_std]
#![no_main]
use aurora_userland::*;
entry!(main);
fn main() -> i32 {
    let me = pid();
    let p = match mmap_anon(4096 * 4096, true, false) { Ok(p) => p, Err(e) => { Line::new().s("hog: map failed: ").s(e.text()).say(); return 1; } };
    for i in 0..4096usize {
        unsafe { p.add(i * 4096).write(1); }
        if i % 512 == 0 { yield_now(); }
    }
    Line::new().s("hog[").u(me).s("]: touched all 4096 pages").say();
    sleep(2500);
    0
}
