//! Asynchronous requests to the system service (ABI 1.7 `call_async`): several in flight, answers by tag on a
//! channel, long answers cut with their full length, the limit of 8, bad handles, and answers to a closed channel
//! dropped without using up the limit.
#![no_std]
#![no_main]
use aurora_userland::*;
use aurora_userland::sysabi::*;
entry!(main);
fn ok(what: &str, good: bool) { Line::new().s("aiotest: ").s(what).s(if good { " ok" } else { " BAD" }).say(); }
fn req(id: u8, args: &[&[u8]], out: &mut [u8]) -> usize {
    let mut n = 0;
    out[n] = id; n += 1;
    for a in args { out[n] = 0; n += 1; out[n..n + a.len()].copy_from_slice(a); n += a.len(); }
    n
}
/// Reads answers until `want` have come or 10 s pass; returns a bit per tag seen and the last answer's lengths.
fn collect(b: u32, want: usize, buf: &mut [u8; 4096]) -> (u32, usize, (u32, usize)) {
    let (mut seen, mut got, mut last) = (0u32, 0usize, (0u32, 0usize));
    let t0 = uptime_ms();
    while got < want && uptime_ms() - t0 < 10_000 {
        match chan_read(b, buf, &mut []) {
            Ok((n, _)) if n >= 8 => {
                let tag = u32::from_le_bytes(buf[..4].try_into().unwrap());
                let full = u32::from_le_bytes(buf[4..8].try_into().unwrap());
                if tag < 32 { seen |= 1 << tag; }
                got += 1;
                last = (full, n - 8);
            }
            Ok(_) => got += 1,
            Err(Errno::Again) => { let _ = chan_wait(&[b], 1000); }
            Err(_) => break,
        }
    }
    (seen, got, last)
}
fn main() -> i32 {
    let mut q = [0u8; 8192];
    let mut buf = [0u8; 4096];
    let Ok((a, b)) = chan_create() else { return 1 };
    let n = req(0x12, &[], &mut q);
    let mut sent = 0;
    for tag in 1..=8u32 { if call_async(&q[..n], a, tag).is_ok() { sent += 1; } }
    ok("eight requests go out without waiting", sent == 8);
    ok("a ninth is refused with Again", call_async(&q[..n], a, 9) == Err(Errno::Again));
    // An ordinary call still works while the others are in flight.
    let mut r = [0u8; 1024];
    let m = call(&q[..n], &mut r);
    ok("a blocking call works meanwhile", m > 0 && core::str::from_utf8(&r[..m]).is_ok_and(|t| t.contains("/home/")));
    let (seen, got, last) = collect(b, 8, &mut buf);
    ok("all eight answers came, each tag once", got == 8 && seen == 0b1_1111_1110);
    ok("an answer carries the reply", last.0 as usize == last.1 && core::str::from_utf8(&buf[8..8 + last.1]).is_ok_and(|t| t.contains("/home/")));
    // A long answer: a 14 KB file read back.
    let mut home = [0u8; 64];
    let h = core::str::from_utf8(&r[..m]).unwrap_or("").split('\n').nth(2).unwrap_or("/home").as_bytes();
    let hl = h.len().min(64);
    home[..hl].copy_from_slice(&h[..hl]);
    let mut path = [0u8; 160];
    let mut p = 0;
    for part in [&home[..hl], b"/Library", b"/Application Support", b"/aiotest"] {
        path[p..p + part.len()].copy_from_slice(part); p += part.len();
        let k = req(0x15, &[&path[..p]], &mut q); let _ = call(&q[..k], &mut r);
    }
    for part in [b"/long.txt".as_slice()] { path[p..p + part.len()].copy_from_slice(part); p += part.len(); }
    let chunk = [b'x'; 7000];
    let k = req(0x14, &[&path[..p]], &mut q); let _ = call(&q[..k], &mut r);
    for _ in 0..2 { let k = req(0x17, &[&path[..p], &chunk], &mut q); let _ = call(&q[..k], &mut r); }
    let k = req(0x13, &[&path[..p]], &mut q);
    let sent = call_async(&q[..k], a, 20).is_ok();
    let (seen, _, last) = collect(b, 1, &mut buf);
    Line::new().s("aiotest: long answer: full ").u(last.0 as u64).s(" bytes, carried ").u(last.1 as u64).say();
    ok("a long answer is cut and says its full length", sent && seen == 1 << 20 && last.1 == AIO_REPLY_MAX && last.0 as usize > AIO_REPLY_MAX);
    // Withdrawn before or while they are served (ABI 1.26): each request is answered or withdrawn, never both.
    let mut withdrawn = 0u32;
    let mut busy = 0u32;
    for tag in 1..=8u32 { let _ = call_async(&q[..n], a, tag); }
    for tag in 1..=8u32 {
        match call_cancel(a, tag) { Ok(()) => withdrawn |= 1 << tag, Err(Errno::Again) => busy += 1, Err(_) => {} }
    }
    let (seen, got, _) = collect(b, 8 - withdrawn.count_ones() as usize, &mut buf);
    let extra = chan_wait(&[b], 300).is_ok();
    Line::new().s("aiotest: of 8 requests ").u(withdrawn.count_ones() as u64).s(" withdrawn, ").u(busy as u64).s(" being served, ").u(got as u64).s(" answered").say();
    ok("each request is either withdrawn or answered", withdrawn != 0 && seen | withdrawn == 0b1_1111_1110 && seen & withdrawn == 0 && !extra);
    // Bad handles.
    ok("an unknown handle is BadF", call_async(&q[..n], 999, 0) == Err(Errno::BadF));
    let Ok((pr, pw)) = pipe() else { return 1 };
    ok("a pipe is refused", call_async(&q[..n], pw, 0) == Err(Errno::Inval));
    let _ = handle_close(pr); let _ = handle_close(pw);
    // Answers to a closed channel are dropped, and the limit is free again.
    for tag in 0..8 { let _ = call_async(&q[..n], a, tag); }
    let _ = handle_close(a); let _ = handle_close(b);
    let Ok((a2, b2)) = chan_create() else { return 1 };
    // The kernel drops those answers as it serves them, between its other work: give it up to 3 s.
    let t0 = uptime_ms();
    let mut again = 0;
    while again < 8 && uptime_ms() - t0 < 3000 { if call_async(&q[..n], a2, again).is_ok() { again += 1; } else { sleep(20); } }
    let (_, got, _) = collect(b2, 8, &mut buf);
    ok("answers to a closed channel are dropped and the limit frees", again == 8 && got == 8);
    Line::new().s("aiotest: served ").u(mem_stat(STAT_IO_SERVED)).s(", deferred ").u(mem_stat(STAT_IO_DEFERRED)).s(", asynchronous answers ").u(mem_stat(STAT_AIO_DONE)).say();
    ok("the counters moved", mem_stat(STAT_AIO_DONE) >= 17 && mem_stat(STAT_IO_SERVED) >= 20);
    say("aiotest: done\n");
    0
}
