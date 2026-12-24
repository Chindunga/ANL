//! Synchronous reclaim: three `synchog`s hold 12 MiB each while running flat out on CPUs 1 to 3, and this program
//! then asks for more than is left at once (MAP_POPULATE). The request cannot wait for the background step, so the kernel
//! takes pages from the running programs on the spot (TLB shootdown) instead of ending anyone. Needs 4 CPUs.
#![no_std]
#![no_main]
use aurora_userland::*;
use aurora_userland::sysabi::*;
entry!(main);
/// Pages each request goes over what is left.
const OVER: u64 = 1500;
/// Requests at most: a `synchog` that is off its CPU at that moment is quiet, and its pages serve the request alone.
const TRIES: usize = 5;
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
    let (mut pages, mut ms, mut tries, mut intact) = (0, 0, 0, true);
    while tries < TRIES && intact && mem_stat(STAT_SYNC_RECLAIMED) == s0 {
        tries += 1;
        pages = (mem_stat(STAT_BUDGET).saturating_sub(mem_stat(STAT_USED)) + OVER) as usize;
        let t0 = uptime_ms();
        let got = mmap_anon(pages * 4096, true, true);
        ms = uptime_ms() - t0;
        let Ok(p) = got else { intact = false; break };
        for pg in (0..pages).step_by(7) { unsafe { p.add(pg * 4096).write(pg as u8 | 1); } }
        for pg in (0..pages).step_by(7) { if unsafe { p.add(pg * 4096).read() } != pg as u8 | 1 { intact = false; } }
        let _ = munmap(p, pages * 4096);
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
    Line::new().s("synctest: ").u(in_use).s(" pages in use before; ").u(pages as u64).s(" pages granted in ").u(ms).s(" ms (request ").u(tries as u64).s("); ").u(sync).s(" pages taken synchronously from running programs, ").u(sd).s(" shootdowns, ").u(kills).s(" kills; ").u(clean).s(" of 3 synchogs intact").say();
    ok("the request was granted", tries > 0 && intact);
    ok("pages were taken from the running programs", sync > 0);
    ok("nobody was ended", kills == 0);
    ok("the running programs' data is intact", clean == 3);
    say("synctest: done\n");
    0
}
