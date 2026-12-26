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
//! - `switch`: a 64-byte message to another process (`perfbase pong`) and its answer back: two wake-ups and two
//!   switches between processes, the scheduler's part of every request to a server.
//! - `spawn`: starting a program that exits at once (`perfbase exit`) and reaping it, the median of 9.
//! - `fault`: first touch of an anonymous page (demand paging), per page.
//! - `zero`: clearing one already-mapped page (the cost of each frame the kernel zeroes).
//! - `fault.pooled`: the same for 128 pages, with the kernel's zeroed frames ready (after a pause).
//! - `mmap`: mapping and unmapping 1 MiB.
//! - `service`: one call to the system service (the session summary), the path every file call takes.
//! - `file.write`: 7000-byte appends to a file in the program's own folder, 32 of them (MB/s, through AuraFS).
//! - `file.read`: the same 224 KB read back through a file mapping, every page touched (MB/s, from the cache).
//! - `file.copy`: that 224 KB file copied four times (each copy read, written whole and committed to the disk;
//!   the service caps one write at 8 KiB, so a copy is the way to store a larger file in one go), KB/s.
//! - `file.read.cold` and `file.read.warm` (the main suite, `perfbase read`): a large file mapped and every page
//!   touched, right after `sync drop` emptied the block cache, then again (KB/s).
//! - `file.part.cold` (`perfbase part`): 4000 bytes from the middle of that file, after another `sync drop`: opened,
//!   read and closed.
//! - `file.sync`: `sync` after a 4000-byte save (every volume flushed to its disk), the median of 9.
//! - `reclaim`: giving back 8 MiB of touched anonymous memory (`munmap`), per page; `reclaim.mbps` the same as a
//!   rate. The program's used-memory count must drop by all of it, or it is a problem.
//! - `mixed.*` (roadmap §8.2): a small file read through the system service, 40 times with nothing else running
//!   (`mixed.read.idle`, the median) and 40 times while a second process (`perfbase writer`) saves 4000-byte
//!   files as fast as it can (`mixed.read.busy`, the median, and `mixed.read.worst`); `mixed.write` is what the
//!   writer stored meanwhile. Disk requests are served one at a time, so this shows how long a small read waits
//!   behind a stream of writes.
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

/// `perfbase pong`: answers every message with the same bytes until it gets "q" (or nothing for 10 s).
fn pong() -> i32 {
    let mut buf = [0u8; 132];
    loop {
        match msg_recv_wait(&mut buf, 10_000) {
            Ok((from, n)) => {
                if n == 1 && buf[4] == b'q' { return 0; }
                if msg_send(from, &buf[4..4 + n]).is_err() { return 1; }
            }
            Err(_) => return 1,
        }
    }
}

/// `switch` and `spawn`: the scheduler's cost of a round trip to another process, and of starting one.
fn switch(per_us: u64) -> u64 {
    let mut problems = 0;
    match spawn_with_args("perfbase", b"pong\0") {
        Ok(kid) => {
            let mut buf = [0u8; 132];
            let mut bad = false;
            // The first round trip waits for the child to start.
            if msg_send(kid, &[1u8; 64]).is_err() || msg_recv_wait(&mut buf, 5000).is_err() { bad = true; }
            if !bad {
                ns("switch", rounds(1_000, |n| for _ in 0..n {
                    if msg_send(kid, &[7u8; 64]).is_err() || msg_recv_wait(&mut buf, 1000).map(|x| x.1) != Ok(64) { bad = true; }
                }), per_us);
            }
            let _ = msg_send(kid, b"q");
            let _ = wait(kid);
            if bad { problems += 1; Line::new().s("perf: switch: the other process did not answer").say(); }
        }
        Err(_) => { problems += 1; Line::new().s("perf: switch: could not start perfbase pong").say(); }
    }
    let mut v = [0u64; 9];
    for x in v.iter_mut() {
        let c0 = tsc();
        let ok = spawn_with_args("perfbase", b"exit\0").ok().and_then(|k| wait(k).ok()).is_some_and(|r| r.1 == 0);
        *x = (tsc() - c0) * 1000;
        if !ok { problems += 1; Line::new().s("perf: spawn: a start failed").say(); break; }
    }
    v.sort_unstable();
    ns("spawn", v[4], per_us);
    problems
}

/// One call to the system service with text arguments; returns the reply length.
fn call_text(id: u8, args: &[&[u8]], req: &mut [u8], out: &mut [u8]) -> usize {
    let mut n = 0;
    req[n] = id; n += 1;
    for a in args { req[n] = 0; n += 1; req[n..n + a.len()].copy_from_slice(a); n += a.len(); }
    call(&req[..n], out).min(out.len())
}

static mut REQ: [u8; 8192] = [0; 8192];

/// The program's own folder (`~/Library/Application Support/perfbase`), made if missing; its length in `path`.
fn own_folder(req: &mut [u8], path: &mut [u8; 200]) -> usize {
    let mut r = [0u8; 1024];
    let n = call_text(0x12, &[], req, &mut r);
    let head = core::str::from_utf8(&r[..n]).unwrap_or("");
    let h = head.split('\n').nth(2).unwrap_or("/home").as_bytes();
    let mut home = [0u8; 64];
    let hl = h.len().min(64);
    home[..hl].copy_from_slice(&h[..hl]);
    let mut p = 0;
    for part in [&home[..hl], b"/Library", b"/Application Support", b"/perfbase"] {
        path[p..p + part.len()].copy_from_slice(part); p += part.len();
        let _ = call_text(0x15, &[&path[..p]], req, &mut r);
    }
    p
}

/// `perfbase writer [<folder> <ms>]`: saves 4000-byte files in the program's folder (or `folder`) for 2.5 s (or
/// `ms`); ends with the KB/s stored. With a folder it also prints how many saves worked and failed (the hot-swap
/// suite pulls the drive out from under it).
#[allow(static_mut_refs)]
fn writer(folder: Option<&str>, ms: u64) -> i32 {
    let req = unsafe { &mut REQ };
    let mut path = [0u8; 200];
    let p = match folder {
        Some(f) if f.len() < 180 => { path[..f.len()].copy_from_slice(f.as_bytes()); f.len() }
        _ => own_folder(req, &mut path),
    };
    let mut text = [0u8; 4000];
    for (i, x) in text.iter_mut().enumerate() { *x = b'a' + (i % 26) as u8; }
    let mut r = [0u8; 1024];
    let (t0, mut bytes, mut i) = (uptime_ms(), 0u64, 0u8);
    let (mut ok, mut failed) = (0u32, 0u32);
    let mut last = [0u8; 80];
    let mut last_n = 0;
    while uptime_ms() < t0 + ms {
        let mut f = path;
        let name = [b'/', b'w', b'0' + i % 4, b'.', b't', b'x', b't'];
        f[p..p + name.len()].copy_from_slice(&name);
        let n = call_text(0x16, &[&f[..p + name.len()], &text], req, &mut r);
        if r[..n].windows(5).any(|w| w == b"wrote") { ok += 1; bytes += text.len() as u64; }
        else {
            failed += 1;
            // The answer is a header (session lines), a NUL, then the output: its first line, printable ASCII only.
            last_n = 0;
            let body = r[..n].iter().position(|&c| c == 0).map_or(&r[..0], |i| &r[i + 1..n]);
            for &c in body.iter().take_while(|&&c| c != b'\n') { if (0x20..0x7f).contains(&c) && last_n < last.len() { last[last_n] = c; last_n += 1; } }
            if folder.is_some() && failed > 50 { break; }
        }
        i = i.wrapping_add(1);
    }
    if folder.is_some() {
        Line::new().s("perfbase writer: ").u(ok as u64).s(" saved, ").u(failed as u64).s(" failed")
            .s(if last_n > 0 { "; last error: " } else { "" }).s(core::str::from_utf8(&last[..last_n]).unwrap_or("")).say();
        return if ok > 0 { 0 } else { 1 };
    }
    for k in 0..4u8 {
        let mut f = path;
        let name = [b'/', b'w', b'0' + k, b'.', b't', b'x', b't'];
        f[p..p + name.len()].copy_from_slice(&name);
        let _ = call_text(0x18, &[&f[..p + name.len()]], req, &mut r);
    }
    (bytes / (uptime_ms() - t0).max(1)) as i32
}

/// Memory reclaim: 8 MiB touched (a program's limit leaves no room for more beside its other mappings), then given back. Problems found: 0 or 1.
fn reclaim(per_us: u64) -> u64 {
    const LEN: usize = 8 << 20;
    let Ok(p) = mmap_anon(LEN, true, false) else { Line::new().s("perf: reclaim: no memory").say(); return 1 };
    for off in (0..LEN).step_by(4096) { unsafe { core::ptr::write_volatile(p.add(off), 1) }; }
    let before = mem_stat(sysabi::STAT_USED);
    let c0 = tsc();
    let r = munmap(p, LEN);
    let t = tsc() - c0;
    let after = mem_stat(sysabi::STAT_USED);
    ns("reclaim", t * 1000 / (LEN as u64 / 4096), per_us);
    let us = (t / per_us).max(1);
    Line::new().s("perf: reclaim.mbps ").u(LEN as u64 / us).s(" MB/s").say();
    let freed = before.saturating_sub(after);
    if r.is_err() || freed < (LEN as u64 / 4096) * 9 / 10 {
        Line::new().s("perf: reclaim: only ").u(freed).s(" of ").u(LEN as u64 / 4096).s(" pages came back").say();
        return 1;
    }
    0
}

/// The mixed workload: small reads alone, then beside a writer. Problems found: 0 or 1.
#[allow(static_mut_refs)]
fn mixed(per_us: u64) -> u64 {
    let req = unsafe { &mut REQ };
    let mut path = [0u8; 200];
    let mut p = own_folder(req, &mut path);
    let name = b"/small.txt";
    path[p..p + name.len()].copy_from_slice(name); p += name.len();
    let mut r = [0u8; 512];
    let _ = call_text(0x16, &[&path[..p], b"a small file read while others write"], req, &mut r);
    let mut sample = |req: &mut [u8], v: &mut [u64; 40]| {
        for x in v.iter_mut() {
            let c0 = tsc();
            let _ = call_text(0x13, &[&path[..p]], req, &mut r);
            *x = (tsc() - c0) * 1000 / per_us;
            sleep(20);
        }
        v.sort_unstable();
    };
    let mut idle = [0u64; 40];
    sample(req, &mut idle);
    let Ok(kid) = spawn_with_args("perfbase", b"writer\0") else { Line::new().s("perf: mixed: could not start the writer").say(); return 1 };
    sleep(300);
    let mut busy = [0u64; 40];
    sample(req, &mut busy);
    let rate = wait(kid).map(|x| x.1).unwrap_or(-1);
    let _ = call_text(0x18, &[&path[..p]], req, &mut r);
    Line::new().s("perf: mixed.read.idle ").u(idle[20]).s(" ns").say();
    Line::new().s("perf: mixed.read.busy ").u(busy[20]).s(" ns").say();
    Line::new().s("perf: mixed.read.worst ").u(busy[39]).s(" ns").say();
    if rate < 0 { Line::new().s("perf: mixed: the writer failed").say(); return 1; }
    Line::new().s("perf: mixed.write ").u(rate as u64).s(" KB/s").say();
    0
}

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
    // Storage writes: four whole copies of the file, each written and committed (DUP), then removed.
    let mut copy = [0u8; 200];
    copy[..p].copy_from_slice(&path[..p]);
    copy[p..p + 2].copy_from_slice(b".c");
    let wrote = || [sysabi::STAT_DEV_WRITES, sysabi::STAT_DEV_WRITTEN, sysabi::STAT_DEV_FLUSHES].map(mem_stat);
    let (w0, c0) = (wrote(), tsc());
    let mut copied = 0u64;
    for _ in 0..4 {
        let n = call_text(0x1A, &[&path[..p], &copy[..p + 2]], req, &mut r);
        // The answer is the session header, a NUL, then output lines: a copy that worked prints nothing.
        let failed = r[..n].iter().position(|&c| c == 0).is_none_or(|i| r[i + 1..n].iter().any(|c| !c.is_ascii_whitespace()));
        let _ = call_text(0x18, &[&copy[..p + 2]], req, &mut r);
        if failed { bad = 1; Line::new().s("perf: file.copy: the copy failed").say(); break; }
        copied += len as u64;
    }
    // Removal time is included; it is small next to the write.
    let us = ((tsc() - c0) / per_us).max(1);
    if copied > 0 { Line::new().s("perf: file.copy ").u(copied * 1000 / us).s(" KB/s").say(); }
    // (Other programs may write too.)
    let w1 = wrote();
    Line::new().s("perfbase: the four copies took ").u(w1[0] - w0[0]).s(" write requests with ").u(w1[1] - w0[1]).s(" blocks, and ").u(w1[2] - w0[2]).s(" flushes").say();
    // fsync: a 4000-byte save, then `sync` (every volume flushed to its disk); the median of 9 syncs.
    let mut v = [0u64; 9];
    for x in v.iter_mut() {
        let _ = call_text(0x16, &[&copy[..p + 2], &chunk[..4000]], req, &mut r);
        let c0 = tsc();
        let _ = call_text(0x46, &[], req, &mut r);
        *x = (tsc() - c0) * 1000 / per_us;
    }
    let _ = call_text(0x18, &[&copy[..p + 2]], req, &mut r);
    v.sort_unstable();
    Line::new().s("perf: file.sync ").u(v[4]).s(" ns").say();
    // Removed again (DROP), so runs do not pile up.
    let _ = call_text(0x18, &[&path[..p]], req, &mut r);
    bad
}

fn main() -> i32 {
    let mut ab = [0u8; 256];
    let mut a = arg_block(args_into(&mut ab)).0;
    match a.next() {
        Some("writer") => {
            let folder = a.next();
            let ms = a.next().and_then(|m| m.parse().ok()).unwrap_or(2500);
            return writer(folder, ms);
        }
        Some("exit") => return 0,
        Some("pong") => return pong(),
        // `perfbase make <KiB>`, `perfbase read <bytes> <key>`, `perfbase part <offset> <key>`, `perfbase clean`: a file `cold.dat` in the program's own
        // folder (the only place it may write), written in 7000-byte appends (patterned, not zeros); then mapped
        // with every page touched, timing both and printing `perf: <key> N KB/s` (after `sync drop`, a read from
        // the disk itself: `file.read.cold`); then removed.
        Some(op @ ("make" | "read" | "part" | "clean")) => {
            let req = unsafe { &mut *core::ptr::addr_of_mut!(REQ) };
            let mut path = [0u8; 200];
            let mut p = own_folder(req, &mut path);
            path[p..p + 9].copy_from_slice(b"/cold.dat"); p += 9;
            let mut r = [0u8; 512];
            if op == "clean" { let _ = call_text(0x18, &[&path[..p]], req, &mut r); return 0; }
            let Some(n) = a.next().and_then(|n| n.parse::<usize>().ok()) else { Line::new().s("usage: perfbase make <KiB> | read <bytes> <key> | part <offset> <key> | clean").say(); return 2 };
            if op == "make" {
                // Pseudo-random bytes (xorshift): a patterned file would be stored compressed in a few blocks, and
                // a "cold" read would hardly touch the disk.
                let mut chunk = [0u8; 7000];
                let mut x = 0x9E37_79B9_7F4A_7C15u64;
                let _ = call_text(0x14, &[&path[..p]], req, &mut r);
                let mut left = n * 1024;
                while left > 0 {
                    for b in chunk.iter_mut() { x ^= x << 13; x ^= x >> 7; x ^= x << 17; *b = x as u8; }
                    let k = left.min(chunk.len());
                    let _ = call_text(0x17, &[&path[..p], &chunk[..k]], req, &mut r);
                    left -= k;
                }
                Line::new().s("perfbase make: ").u((n * 1024) as u64).s(" bytes written").say();
                return 0;
            }
            let key = a.next().unwrap_or("file.read.once");
            // `perfbase part <offset> <key>`: 4000 bytes from there: the file opened, read and closed.
            if op == "part" {
                let per_us = calibrate();
                let c0 = tsc();
                let mut got = call_text(sysabi::CALL_OPEN, &[&path[..p], b"r"], req, &mut r);
                let digits = |b: &[u8]| { let s = b.iter().position(u8::is_ascii_digit).unwrap_or(b.len()); (s, s + b[s..].iter().take_while(|c| c.is_ascii_digit()).count()) };
                // The answer's text begins after the first zero byte: `ok <file> <size>`.
                let text = r[..got].iter().position(|&c| c == 0).map_or(got, |z| z + 1);
                let (s, e) = digits(&r[text..got]);
                let mut id = [0u8; 12];
                let k = (e - s).min(12);
                id[..k].copy_from_slice(&r[text + s..text + s + k]);
                let mut off = [0u8; 12];
                let (mut v, mut at) = (n, 12);
                loop { at -= 1; off[at] = b'0' + (v % 10) as u8; v /= 10; if v == 0 { break; } }
                let mut part = [0u8; 4200];
                got = call_text(sysabi::CALL_FREAD, &[&id[..k], &off[at..], b"4000"], req, &mut part);
                let _ = call_text(sysabi::CALL_CLOSE, &[&id[..k]], req, &mut r);
                let us = ((tsc() - c0) / per_us).max(1);
                if got < 4000 { Line::new().s("perf: ").s(key).s(": the file was not read").say(); return 1; }
                Line::new().s("perf: ").s(key).s(" ").u(us).s(" us").say();
                return 0;
            }
            let Ok(path_s) = core::str::from_utf8(&path[..p]) else { return 1 };
            let per_us = calibrate();
            let (reads0, misses0) = (mem_stat(sysabi::STAT_BC_DEV_READS), mem_stat(sysabi::STAT_BC_MISSES));
            let c0 = tsc();
            let m = match mmap_file(path_s, n, false) { Ok(m) => m, Err(e) => { Line::new().s("perf: ").s(key).s(": mapping: ").s(e.text()).say(); return 1 } };
            let mut sum = 0u64;
            for off in (0..n).step_by(4096) { sum += unsafe { core::ptr::read_volatile(m.add(off)) } as u64; }
            let us = ((tsc() - c0) / per_us).max(1);
            let _ = munmap(m, n);
            core::hint::black_box(sum);
            Line::new().s("perf: ").s(key).s(" ").u(n as u64 * 1000 / us).s(" KB/s").say();
            Line::new().s("perfbase read: ").u(mem_stat(sysabi::STAT_BC_MISSES) - misses0).s(" block(s) not cached, ")
                .u(mem_stat(sysabi::STAT_BC_DEV_READS) - reads0).s(" disk request(s)").say();
            return 0;
        }
        _ => {}
    }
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
    problems += switch(per_us);

    // Demand paging: 8 MiB, one write per page.
    const LEN: usize = 8 << 20;
    match mmap_anon(LEN, true, false) {
        Ok(p) => {
            let c0 = tsc();
            for off in (0..LEN).step_by(4096) { unsafe { core::ptr::write_volatile(p.add(off), 1) }; }
            let t = (tsc() - c0) * 1000 / (LEN as u64 / 4096);
            ns("fault", t, per_us);
            // Zeroing a page that is already mapped (no fault): what the kernel pays per frame it hands out.
            let c0 = tsc();
            unsafe { core::ptr::write_bytes(p, 0, LEN) };
            ns("zero", (tsc() - c0) * 1000 / (LEN as u64 / 4096), per_us);
            let _ = munmap(p, LEN);
        }
        Err(_) => { problems += 1; Line::new().s("perf: fault: no memory").say(); }
    }
    // The same with frames ready: 128 pages (the kernel keeps up to 256 zeroed frames), after a pause that lets
    // it refill. The difference to `fault` is what refilling costs while a program faults.
    sleep(100);
    match mmap_anon(128 * 4096, true, false) {
        Ok(p) => {
            let c0 = tsc();
            for off in (0..128 * 4096).step_by(4096) { unsafe { core::ptr::write_volatile(p.add(off), 1) }; }
            ns("fault.pooled", (tsc() - c0) * 1000 / 128, per_us);
            let _ = munmap(p, 128 * 4096);
        }
        Err(_) => { problems += 1; Line::new().s("perf: fault.pooled: no memory").say(); }
    }
    ns("mmap", rounds(200, |n| for _ in 0..n {
        if let Ok(p) = mmap_anon(1 << 20, true, false) { let _ = munmap(p, 1 << 20); }
    }), per_us);

    // The system service: the session summary (0x12, what `iotest` asks first), the path every file call takes.
    let req = [0x12u8];
    let mut out = [0u8; 512];
    ns("service", rounds(200, |n| for _ in 0..n { core::hint::black_box(call(&req, &mut out)); }), per_us);

    problems += reclaim(per_us);
    problems += files(per_us);
    problems += mixed(per_us);

    Line::new().s("perfbase: done, ").u(problems).s(" problems").s(if problems == 0 { " ok" } else { "" }).say();
    if problems == 0 { 0 } else { 1 }
}
