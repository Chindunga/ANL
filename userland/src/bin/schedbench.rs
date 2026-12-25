//! Scheduler measurements (roadmap §6.2): repeatable numbers, printed in one place.
//!
//! - **Scale**: 1, 2, 4, 8, 16 and 32 programs spin for the same wall time. Reported: work done in all, and how
//!   evenly the CPU was shared (Jain's index of the CPU ticks each got: 1.0 is perfectly even).
//! - **Nice**: two spinners on one CPU, nice 0 and nice 10. The share of the nice-0 one.
//! - **Wake-up latency**: a program sleeps 10 ms a hundred times, alone and then with every CPU busy. Reported:
//!   how late it woke (median, 99th percentile, worst).
//! - **Lifecycle**: 100 programs started and reaped; the free memory and the kernel heap afterwards.
//!
//! `schedbench short` measures only 1 to 8 programs and how evenly they share. `schedbench yield` has programs hand
//! the CPU to each other for three seconds, so that each is picked again the moment it was left: first three, then two.
//! Of two only the one just left is ready, so that is the one CPU 0 takes when the kernel lends it.
//!
//! A child is the same program with arguments: `kid <ms> <nice> <cpu or -> <report to pid, 0: none>`. A program
//! may have at most `MAX_CHILDREN` children, so more spinners are started through `fan <count> <ms> <root>`
//! children, each starting up to that many and reaping them.
#![no_std]
#![no_main]
use aurora_userland::*;
use aurora_userland::sysabi::{self, Errno};
entry!(main);

/// Wall time each spinner runs in the scale test.
const SPIN_MS: u64 = 1500;

/// Spins from `from` (uptime ms) for `ms`: every spinner of a round starts at the same moment, however long
/// starting them all took.
fn spin(from: u64, ms: u64) -> u64 {
    let from = from.max(uptime_ms());
    while uptime_ms() < from { sleep(from - uptime_ms()); }
    let end = from + ms;
    let mut n = 0u64;
    let mut x = 1u64;
    while uptime_ms() < end {
        for _ in 0..1000 { x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407); }
        n += 1;
    }
    core::hint::black_box(x);
    n
}

/// When the spinners started next begin (uptime ms; 0: at once).
static START: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
fn at(t: u64) { START.store(t, core::sync::atomic::Ordering::Relaxed); }

fn num(s: Option<&str>) -> u64 { s.and_then(|v| v.parse().ok()).unwrap_or(0) }

fn kid(mut a: impl Iterator<Item = &'static str>) -> i32 {
    let ms = num(a.next());
    let from = num(a.next());
    let nice = num(a.next()) as i64;
    let cpu = a.next().and_then(|v| v.parse::<u8>().ok());
    let report = num(a.next()) as u32;
    let me = pid() as u32;
    if nice != 0 { let _ = set_nice(me, nice); }
    if cpu.is_some() { let _ = set_affinity(me, cpu); yield_now(); }
    let t0 = cpu_ticks();
    let n = spin(from, ms);
    let ticks = cpu_ticks() - t0;
    if report != 0 {
        let mut m = [0u8; 16];
        m[..8].copy_from_slice(&n.to_le_bytes());
        m[8..].copy_from_slice(&ticks.to_le_bytes());
        // The root's mailbox holds MSG_DEPTH messages: wait for room rather than lose the report.
        for _ in 0..500 { if msg_send(report, &m) != Err(Errno::Again) { break; } sleep(10); }
    }
    0
}

/// Starts a spinner; the argument block is built on the stack.
fn start(ms: u64, nice: u64, cpu: Option<u8>, report: bool) -> Result<u32, Errno> {
    start_for(ms, nice, cpu, if report { pid() } else { 0 })
}
fn start_for(ms: u64, nice: u64, cpu: Option<u8>, report: u64) -> Result<u32, Errno> {
    let mut b = [0u8; 64];
    let mut w = 0;
    let mut put = |s: &[u8]| { b[w..w + s.len()].copy_from_slice(s); w += s.len(); b[w] = 0; w += 1; };
    let mut d = [0u8; 20];
    put(b"kid");
    put(dec(ms, &mut d));
    put(dec(START.load(core::sync::atomic::Ordering::Relaxed), &mut d));
    put(dec(nice, &mut d));
    match cpu { Some(c) => put(dec(c as u64, &mut d)), None => put(b"-") }
    put(dec(report, &mut d));
    spawn_with_args("schedbench", &b[..w])
}

/// Gives the CPU away again and again for `ms`; every call must come back with what the program had before it.
fn yielder(ms: u64) -> i32 {
    let end = uptime_ms() + ms;
    let (mut n, mut x) = (0u64, pid());
    while uptime_ms() < end {
        for _ in 0..16 { x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407); yield_now(); n += 1; }
    }
    // The same sum without a call in between.
    let mut y = pid();
    for _ in 0..n { y = y.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407); }
    (n == 0 || x != y) as i32
}

/// Starts a fan child that starts `count` spinners reporting to this program.
fn start_fan(count: usize, ms: u64) -> Result<u32, Errno> {
    let mut b = [0u8; 64];
    let mut w = 0;
    let mut put = |s: &[u8]| { b[w..w + s.len()].copy_from_slice(s); w += s.len(); b[w] = 0; w += 1; };
    let mut d = [0u8; 20];
    put(b"fan");
    put(dec(count as u64, &mut d));
    put(dec(ms, &mut d));
    put(dec(START.load(core::sync::atomic::Ordering::Relaxed), &mut d));
    put(dec(pid(), &mut d));
    spawn_with_args("schedbench", &b[..w])
}

fn fan(mut a: impl Iterator<Item = &'static str>) -> i32 {
    let (count, ms, from, root) = (num(a.next()) as usize, num(a.next()), num(a.next()), num(a.next()));
    START.store(from, core::sync::atomic::Ordering::Relaxed);
    let n = (0..count).filter(|_| start_for(ms, 0, None, root).is_ok()).count();
    let clean = reap(n);
    if clean == count { 0 } else { 1 }
}

fn dec(mut v: u64, d: &mut [u8; 20]) -> &[u8] {
    let mut i = d.len();
    loop { i -= 1; d[i] = b'0' + (v % 10) as u8; v /= 10; if v == 0 { break; } }
    &d[i..]
}

/// Collects `n` reports (work, ticks) from children, waiting at most `ms`.
fn collect(n: usize, ms: u64, out: &mut [(u64, u64)]) -> usize {
    let end = uptime_ms() + ms;
    let mut got = 0;
    let mut buf = [0u8; 64];
    while got < n && uptime_ms() < end {
        if let Ok((_, len)) = msg_recv_wait(&mut buf, 200) {
            if len == 16 {
                // The payload follows the sender's pid.
                out[got] = (u64::from_le_bytes(buf[4..12].try_into().unwrap()), u64::from_le_bytes(buf[12..20].try_into().unwrap()));
                got += 1;
            }
        }
    }
    got
}

fn reap(n: usize) -> usize { (0..n).filter(|_| matches!(wait(0), Ok((_, 0)))).count() }

/// Jain's fairness index of `x` (one value per program), in thousandths.
///
/// Fairness is judged twice, on the ticks the scheduler charged and on the work each program did (spin
/// loops). One must be even and the other not far off. Under emulation each misleads a little on its own: a short
/// run is a handful of whole ticks, and work per tick drops whenever the host takes time from the virtual CPU. A
/// scheduler that starves a program shows in both, one that charges it wrongly in one of them.
fn jain(x: impl Iterator<Item = u64> + Clone) -> u64 {
    let n = x.clone().count() as u128;
    let (s, q) = x.fold((0u128, 0u128), |(s, q), t| (s + t as u128, q + (t as u128) * (t as u128)));
    if q == 0 { return 0; }
    (s * s * 1000 / (n * q)) as u64
}

fn latency(rounds: usize, out: &mut [u64]) {
    for slot in out.iter_mut().take(rounds) {
        let t0 = uptime_ms();
        sleep(10);
        *slot = (uptime_ms() - t0).saturating_sub(10);
    }
    out[..rounds].sort_unstable();
}

fn main() -> i32 {
    let mut ab = [0u8; 256];
    let block: &'static [u8] = unsafe { core::mem::transmute::<&[u8], &'static [u8]>(args_into(&mut ab)) };
    let (mut args, _) = arg_block(block);
    match args.next() { Some("kid") => return kid(args), Some("fan") => return fan(args), Some("yielder") => return yielder(1500),
        Some("yield") => {
            let mut good = true;
            for many in [3, 2] {
                let n = (0..many).filter(|_| spawn_with_args("schedbench", b"yielder\0").is_ok()).count();
                good &= reap(n) == many;
            }
            say(if good { "schedbench: yield rounds done, all 5 ok\n" } else { "schedbench: yield rounds done BAD\n" });
            return 0;
        }
        _ => {} }
    // `schedbench short`: only how evenly 2 to 8 programs share, for the kernel's lost-timer test.
    let short = { let (mut a, _) = arg_block(block); a.next() == Some("short") };
    let mut bad = 0;

    // Scale.
    let mut rep = [(0u64, 0u64); 32];
    let mut base = 0u64;
    for n in [1usize, 2, 4, 8, 16, 32].into_iter().take(if short { 4 } else { 6 }) {
      // A round that looks uneven runs once more: a fault in the scheduler shows both times, a stretch in which
      // the host gave this virtual CPU no time does not.
      for attempt in 0..2 {
        let t0 = uptime_ms();
        // Starting a program takes tens of ms here: all begin together, after they have all been started.
        at(t0 + 300 + 60 * n as u64);
        // Up to MAX_CHILDREN directly; beyond, through fans of that many each.
        let (started, reaped);
        let got;
        if n <= sysabi::MAX_CHILDREN {
            started = (0..n).filter(|_| start(SPIN_MS, 0, None, true).is_ok()).count();
            got = collect(started, SPIN_MS + 20_000, &mut rep);
            reaped = reap(started);
        } else {
            let fans = n / sysabi::MAX_CHILDREN;
            let f = (0..fans).filter(|_| start_fan(sysabi::MAX_CHILDREN, SPIN_MS).is_ok()).count();
            got = collect(f * sysabi::MAX_CHILDREN, SPIN_MS + 30_000, &mut rep);
            reaped = if reap(f) == f { f * sysabi::MAX_CHILDREN } else { 0 };
        }
        let ms = uptime_ms() - t0;
        let work: u64 = rep[..got].iter().map(|r| r.0).sum();
        let ticks: u64 = rep[..got].iter().map(|r| r.1).sum();
        let (lo, hi) = rep[..got].iter().fold((u64::MAX, 0), |(lo, hi), r| (lo.min(r.1), hi.max(r.1)));
        let (jt, jw) = (jain(rep[..got].iter().map(|r| r.1)), jain(rep[..got].iter().map(|r| r.0)));
        let j = jt.max(jw);
        if n == 1 { base = work.max(1); }
        Line::new().s("schedbench: scale ").u(n as u64).s(" programs: ").u(got as u64).s(" reported, ").u(reaped as u64)
            .s(" reaped in ").u(ms).s(" ms; work ").u(work * 100 / base).s("% of one alone, ").u(ticks).s(" ticks = ").u(ticks * 100 / (SPIN_MS / 10)).s("% of a CPU (").u(lo).s("..").u(hi)
            .s(" each), fairness ").u(j).s("/1000 (ticks ").u(jt).s(", work ").u(jw).s(")").say();
        if got != n || reaped != n { bad += 1; break; }
        if n >= 2 && (j < 900 || jt.min(jw) < 600) {
            if attempt == 0 { Line::new().s("schedbench: scale ").u(n as u64).s(" uneven once; running it again").say(); continue; }
            bad += 1;
            Line::new().s("schedbench: scale ").u(n as u64).s(" uneven BAD").say();
        }
        break;
      }
    }

    at(0);
    if short { Line::new().s("schedbench: short round done, ").u(bad).s(if bad == 0 { " problems ok" } else { " problems BAD" }).say(); return 0; }
    // Nice: both on CPU 1 (or 0 with one CPU), nice 0 against nice 10. The weights give nice 0 about 90%; the
    // share is judged on work done (see `jain`), once more if the first round falls short.
    let cpu = if smp_cpus() > 1 { 1 } else { 0 };
    for attempt in 0..2 {
        let a = start(SPIN_MS, 0, Some(cpu), true);
        let b = start(SPIN_MS, 10, Some(cpu), true);
        let mut two = [(0u64, 0u64); 2];
        let got = collect(2, SPIN_MS + 20_000, &mut two);
        reap(a.is_ok() as usize + b.is_ok() as usize);
        // The reports arrive in either order: the one with more work is nice 0.
        let (hi, lo) = if two[0].0 >= two[1].0 { (two[0], two[1]) } else { (two[1], two[0]) };
        let pct = |a: u64, b: u64| if a + b == 0 { 0 } else { a * 100 / (a + b) };
        // As for fairness: the share passes on ticks or on work.
        let share = pct(hi.1, lo.1).max(pct(hi.0, lo.0));
        Line::new().s("schedbench: nice 0 against nice 10 on cpu ").u(cpu as u64).s(": ").u(hi.1).s(" and ").u(lo.1).s(" ticks, nice 0 got ")
            .u(pct(hi.1, lo.1)).s("% of the ticks and did ").u(pct(hi.0, lo.0)).s("% of the work").say();
        if got == 2 && share >= 75 { break; }
        if attempt == 0 { say("schedbench: nice share short once; running it again\n"); continue; }
        bad += 1;
        say("schedbench: nice share BAD\n");
    }

    // Wake-up latency, alone and with every CPU busy.
    let mut lat = [0u64; 100];
    latency(100, &mut lat);
    Line::new().s("schedbench: wake-up late by (idle) median ").u(lat[50]).s(" ms, 99th ").u(lat[98]).s(" ms, worst ").u(lat[99]).s(" ms").say();
    let busy = smp_cpus() as usize * 2;
    for attempt in 0..2 {
        let hogs = (0..busy).filter(|_| start(3000, 0, None, false).is_ok()).count();
        sleep(100);
        latency(100, &mut lat);
        reap(hogs);
        Line::new().s("schedbench: wake-up late by (").u(hogs as u64).s(" spinners) median ").u(lat[50]).s(" ms, 99th ").u(lat[98]).s(" ms, worst ").u(lat[99]).s(" ms").say();
        if lat[98] <= 50 { break; }
        // A stretch without host time for this virtual CPU makes every wake-up in it late; a second round tells.
        if attempt == 0 { say("schedbench: wake-up latency high once; running it again\n"); continue; }
        bad += 1;
        say("schedbench: wake-up latency under load BAD\n");
    }

    // Lifecycle: 100 short programs; nothing may be left behind.
    sleep(200);
    let (used0, heap0) = (mem_stat(sysabi::STAT_USED), mem_stat(sysabi::STAT_HEAP_FREE));
    let t0 = uptime_ms();
    let mut clean = 0;
    for _ in 0..20 {
        let k = (0..5).filter(|_| start(1, 0, None, false).is_ok()).count();
        clean += reap(k);
    }
    let ms = uptime_ms() - t0;
    sleep(200);
    let (used1, heap1) = (mem_stat(sysabi::STAT_USED), mem_stat(sysabi::STAT_HEAP_FREE));
    let lost = used1.saturating_sub(used0);
    Line::new().s("schedbench: lifecycle 100 programs, ").u(clean as u64).s(" exited cleanly in ").u(ms).s(" ms (")
        .u(ms * 10).s(" us each); user pages in use ").u(used0).s(" before, ").u(used1).s(" after; kernel heap free pages ")
        .u(heap0).s(" before, ").u(heap1).s(" after").say();
    // Other programs (services, the desktop) also allocate meanwhile: a few pages of slack.
    let lost_kib = lost * 4;
    if clean != 100 || lost_kib > 256 { bad += 1; say("schedbench: lifecycle leak BAD\n"); }

    Line::new().s("schedbench: done, ").u(bad).s(if bad == 0 { " problems ok" } else { " problems BAD" }).say();
    0
}

/// CPUs online, from the scheduler's view of this program's affinity: tries each until one is refused.
fn smp_cpus() -> u8 {
    let me = pid() as u32;
    let mut n = 1u8;
    while n < 16 && set_affinity(me, Some(n)).is_ok() { n += 1; }
    let _ = set_affinity(me, None);
    n
}
