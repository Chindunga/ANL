//! Synchronous reclaim: three `synchog`s hold 12 MiB each while running flat out on CPUs 1 to 3, and this program
//! then asks for 16 MiB at once (MAP_POPULATE). The request cannot wait for the background step, so the kernel
//! takes pages from the running programs on the spot (TLB shootdown) instead of ending anyone. Needs 4 CPUs.
#![no_std]
#![no_main]
use aurora_userland::*;
use aurora_userland::sysabi::*;
entry!(main);
const PAGES: usize = 4096;
fn ok(what: &str, good: bool) { Line::new().s("synctest: ").s(what).s(if good { " ok" } else { " BAD" }).say(); }
fn main() -> i32 {
    let (s0, k0, sd0) = (mem_stat(STAT_SYNC_RECLAIMED), mem_stat(STAT_OOM_KILLS), mem_stat(STAT_SHOOTDOWNS));
    let mut kids = [0u32; 3];
    let mut n = 0;
    for (k, kid) in kids.iter_mut().enumerate() {
        if let Ok(c) = spawn("synchog") { *kid = c; let _ = set_affinity(c, Some(k as u8 + 1)); n += 1; }
    }
    let mut buf = [0u8; 16];
    let mut ready = 0;
    while ready < n { match msg_recv_wait(&mut buf, 60000) { Ok((_, 5)) if &buf[4..9] == b"ready" => ready += 1, Ok(_) => {}, Err(_) => break } }
    ok("the running programs hold their memory", n == 3 && ready == 3);
    let in_use = mem_stat(STAT_USED);
    let t0 = uptime_ms();
    let got = mmap_anon(PAGES * 4096, true, true);
    let ms = uptime_ms() - t0;
    let mut intact = got.is_ok();
    if let Ok(p) = got {
        for pg in (0..PAGES).step_by(7) { unsafe { p.add(pg * 4096).write(pg as u8 | 1); } }
        for pg in (0..PAGES).step_by(7) { if unsafe { p.add(pg * 4096).read() } != pg as u8 | 1 { intact = false; } }
        let _ = munmap(p, PAGES * 4096);
    }
    let mut clean = 0;
    for kid in kids.iter().take(n) {
        let r = wait(*kid);
        if let Ok((_, 0)) = r { clean += 1; }
        let mut l = Line::new();
        l.s("synctest: wait for synchog pid ").u(*kid as u64).s(" at ").u(uptime_ms()).s(" ms: ");
        match r { Ok((p, c)) => { l.s("pid ").u(p as u64).s(" code ").i(c); } Err(e) => { l.s("error ").i(e as i64); } }
        l.say();
    }
    let (sync, kills, sd) = (mem_stat(STAT_SYNC_RECLAIMED) - s0, mem_stat(STAT_OOM_KILLS) - k0, mem_stat(STAT_SHOOTDOWNS) - sd0);
    Line::new().s("synctest: ").u(in_use).s(" pages in use before; 16 MiB granted in ").u(ms).s(" ms; ").u(sync).s(" pages taken synchronously from running programs, ").u(sd).s(" shootdowns, ").u(kills).s(" kills; ").u(clean).s(" of 3 synchogs intact").say();
    ok("the request was granted", got.is_ok() && intact);
    ok("pages were taken from the running programs", sync > 0);
    ok("nobody was ended", kills == 0);
    ok("the running programs' data is intact", clean == 3);
    say("synctest: done\n");
    0
}
