//! Performance baselines (roadmap §13): one repeatable line per measurement, in a form a script can compare
//! between runs (`perf: <key> <value> <unit>`).
//!
//! The clock is the time-stamp counter, calibrated against the kernel's millisecond clock over 300 ms. Each
//! measurement repeats its operation many times and reports the median of five rounds, so one interrupted round
//! does not move the number.
//!
//! - `syscall`: the cheapest system call (uptime, through the call path, not the time page).
//! - `yield`: giving up the CPU when nothing else wants it.
//! - `pipe.rtt`: 64 bytes written to a pipe and read back, one process.
//! - `pipe.mbps`: 16 KiB writes and reads through a pipe, 16 MiB in all.
//! - `msg.rtt`: a 64-byte message sent to oneself and received.
//! - `fault`: first touch of an anonymous page (demand paging), per page.
//! - `mmap`: mapping and unmapping 1 MiB.
//! - `service`: one call to the system service (the session summary), the path every file call takes.
//! - `file.write`: 7000-byte appends to a file in the program's own folder, 32 of them (MB/s, through AuraFS).
//! - `file.read`: the same 224 KB read back through a file mapping, every page touched (MB/s, from the cache).
#![no_std]
#![no_main]
use aurora_userland::*;
entry!(main);

/// Pipe buffers: static, as a program's stack is small.
const CHUNK: usize = 16384;
static mut SRC: [u8; CHUNK] = [0xA5; CHUNK];
static mut DST: [u8; CHUNK] = [0; CHUNK];

fn tsc() -> u64 { unsafe { core::arch::x86_64::_rdtsc() } }

/// TSC ticks per microsecond.
fn calibrate() -> u64 {
    let t0 = uptime_ms_syscall();
    while uptime_ms_syscall() == t0 { core::hint::spin_loop(); }
    let (m0, c0) = (uptime_ms_syscall(), tsc());
    while uptime_ms_syscall() < m0 + 300 { core::hint::spin_loop(); }
    let (m1, c1) = (uptime_ms_syscall(), tsc());
    ((c1 - c0) / ((m1 - m0) * 1000)).max(1)
}

/// Median over five rounds of `n` operations, in TSC ticks per operation (times 1000 for precision).
fn rounds(n: u64, mut f: impl FnMut(u64)) -> u64 {
    let mut v = [0u64; 5];
    for x in v.iter_mut() {
        let c0 = tsc();
        f(n);
        *x = (tsc() - c0) * 1000 / n;
    }
    v.sort_unstable();
    v[2]
}

/// Prints `perf: key value unit` with the value in nanoseconds (from ticks*1000 per op).
fn ns(key: &str, milli_ticks: u64, per_us: u64) {
    let v = milli_ticks / per_us; // nanoseconds
    Line::new().s("perf: ").s(key).s(" ").u(v).s(" ns").say();
}

/// One call to the system service with text arguments; returns the reply length.
fn call_text(id: u8, args: &[&[u8]], req: &mut [u8], out: &mut [u8]) -> usize {
    let mut n = 0;
    req[n] = id; n += 1;
    for a in args { req[n] = 0; n += 1; req[n..n + a.len()].copy_from_slice(a); n += a.len(); }
    call(&req[..n], out).min(out.len())
}

static mut REQ: [u8; 8192] = [0; 8192];

/// File write and read throughput in the program's own folder. Problems found: 0 or 1.
#[allow(static_mut_refs)]
fn files(per_us: u64) -> u64 {
    let req = unsafe { &mut REQ };
    let mut r = [0u8; 1024];
    let n = call_text(0x12, &[], req, &mut r);
    let head = core::str::from_utf8(&r[..n]).unwrap_or("");
    let h = head.split('\n').nth(2).unwrap_or("/home").as_bytes();
    let mut home = [0u8; 64];
    let hl = h.len().min(64);
    home[..hl].copy_from_slice(&h[..hl]);
    let mut path = [0u8; 200];
    let mut p = 0;
    for part in [&home[..hl], b"/Library", b"/Application Support", b"/perfbase"] {
        path[p..p + part.len()].copy_from_slice(part); p += part.len();
        let _ = call_text(0x15, &[&path[..p]], req, &mut r);
    }
    let file = b"/bench.dat";
    path[p..p + file.len()].copy_from_slice(file); p += file.len();
    let mut chunk = [0u8; 7000];
    for (i, x) in chunk.iter_mut().enumerate() { *x = b'a' + (i % 26) as u8; }
    let _ = call_text(0x14, &[&path[..p]], req, &mut r);
    const N: u64 = 32;
    let c0 = tsc();
    for _ in 0..N { let _ = call_text(0x17, &[&path[..p], &chunk], req, &mut r); }
    let us = ((tsc() - c0) / per_us).max(1);
    let len = (N * 7000) as usize;
    Line::new().s("perf: file.write ").u(N * 7000 * 1000 / us).s(" KB/s").say();
    let Ok(path_s) = core::str::from_utf8(&path[..p]) else { return 1 };
    let mut bad = 0;
    match mmap_file(path_s, len, false) {
        Ok(m) => {
            let c0 = tsc();
            let mut sum = 0u64;
            for off in (0..len).step_by(4096) { sum += unsafe { core::ptr::read_volatile(m.add(off)) } as u64; }
            let us = ((tsc() - c0) / per_us).max(1);
            Line::new().s("perf: file.read ").u(len as u64 * 1000 / us).s(" KB/s").say();
            if sum == 0 { bad = 1; Line::new().s("perf: file: read back zeros").say(); }
            let _ = munmap(m, len);
        }
        Err(e) => { bad = 1; Line::new().s("perf: file: mapping: ").s(e.text()).say(); }
    }
    // Removed again (DROP), so runs do not pile up.
    let _ = call_text(0x18, &[&path[..p]], req, &mut r);
    bad
}

fn main() -> i32 {
    let per_us = calibrate();
    Line::new().s("perf: tsc ").u(per_us).s(" MHz").say();
    let mut problems = 0;

    ns("syscall", rounds(20_000, |n| for _ in 0..n { core::hint::black_box(uptime_ms_syscall()); }), per_us);
    ns("yield", rounds(5_000, |n| for _ in 0..n { yield_now(); }), per_us);

    match pipe() {
        Ok((r, w)) => {
            let msg = [0x5Au8; 64];
            #[allow(static_mut_refs)]
            let (big, buf) = unsafe { (&SRC, &mut DST) };
            let mut bad = false;
            ns("pipe.rtt", rounds(5_000, |n| for _ in 0..n {
                if stream_write(w, &msg) != Ok(64) || stream_read(r, &mut buf[..64]) != Ok(64) { bad = true; }
            }), per_us);
            // Throughput: 16 KiB at a time through the pipe, 16 MiB in all.
            let mut moved = 0u64;
            let c0 = tsc();
            'outer: for _ in 0..1024 {
                let mut off = 0;
                while off < big.len() {
                    // Write what fits, then read exactly that much back.
                    let k = match stream_write(w, &big[off..]) { Ok(k) if k > 0 => k, _ => { bad = true; break 'outer } };
                    off += k;
                    let mut got = 0;
                    while got < k {
                        match stream_read(r, &mut buf[..k - got]) { Ok(n) if n > 0 => got += n, _ => { bad = true; break 'outer } }
                    }
                    moved += k as u64;
                }
            }
            let us = ((tsc() - c0) / per_us).max(1);
            Line::new().s("perf: pipe.mbps ").u(moved / us).s(" MB/s").say();
            if bad { problems += 1; Line::new().s("perf: pipe: a read or write came back short").say(); }
            let _ = handle_close(r);
            let _ = handle_close(w);
        }
        Err(_) => { problems += 1; Line::new().s("perf: pipe: could not make one").say(); }
    }

    let me = pid() as u32;
    let mut buf = [0u8; 128];
    let mut bad = false;
    ns("msg.rtt", rounds(2_000, |n| for _ in 0..n {
        if msg_send(me, &[7u8; 64]).is_err() || msg_recv_wait(&mut buf, 1000).map(|x| x.1) != Ok(64) { bad = true; }
    }), per_us);
    if bad { problems += 1; Line::new().s("perf: msg: a message was lost").say(); }

    // Demand paging: 8 MiB, one write per page.
    const LEN: usize = 8 << 20;
    match mmap_anon(LEN, true, false) {
        Ok(p) => {
            let c0 = tsc();
            for off in (0..LEN).step_by(4096) { unsafe { core::ptr::write_volatile(p.add(off), 1) }; }
            let t = (tsc() - c0) * 1000 / (LEN as u64 / 4096);
            ns("fault", t, per_us);
            let _ = munmap(p, LEN);
        }
        Err(_) => { problems += 1; Line::new().s("perf: fault: no memory").say(); }
    }
    ns("mmap", rounds(200, |n| for _ in 0..n {
        if let Ok(p) = mmap_anon(1 << 20, true, false) { let _ = munmap(p, 1 << 20); }
    }), per_us);

    // The system service: the session summary (0x12, what `iotest` asks first), the path every file call takes.
    let req = [0x12u8];
    let mut out = [0u8; 512];
    ns("service", rounds(200, |n| for _ in 0..n { core::hint::black_box(call(&req, &mut out)); }), per_us);

    problems += files(per_us);

    Line::new().s("perfbase: done, ").u(problems).s(" problems").s(if problems == 0 { " ok" } else { "" }).say();
    if problems == 0 { 0 } else { 1 }
}
