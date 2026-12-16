//! Channels (ABI 1.6): 4 KiB messages, queue limits, timeouts, capability transfer to a child, one wait across a
//! channel and the message queue, and closing (by hand and when a process ends).
#![no_std]
#![no_main]
use aurora_userland::*;
use aurora_userland::sysabi::*;
entry!(main);
fn ok(what: &str, good: bool) { Line::new().s("chantest: ").s(what).s(if good { " ok" } else { " BAD" }).say(); }
fn main() -> i32 {
    let Ok((a, b)) = chan_create() else { say("chantest: create BAD\n"); return 1 };
    // Large messages arrive whole.
    let mut big = [0u8; 4096];
    for (i, x) in big.iter_mut().enumerate() { *x = (i * 7 + 3) as u8; }
    let sent = chan_write(a, &big, &[]).is_ok();
    let mut got = [0u8; 4096];
    let r = chan_read(b, &mut got, &mut []);
    ok("a 4096-byte message arrives whole", sent && r == Ok((4096, 0)) && got == big);
    ok("4097 bytes are refused", syscall6(SYS_CHAN_WRITE, a as u64, big.as_ptr() as u64, 4097, 0, 0, 0) == Errno::MsgSize.ret());
    let mut n = 0;
    while chan_write(a, b"x", &[]).is_ok() { n += 1; if n > 100 { break; } }
    ok("the queue holds 16 messages, then Again", n == CHAN_DEPTH && chan_write(a, b"x", &[]) == Err(Errno::Again));
    while chan_read(b, &mut got, &mut []).is_ok() {}
    ok("an empty channel reads Again", chan_read(b, &mut got, &mut []) == Err(Errno::Again));
    ok("a small buffer is refused and the message stays", chan_write(a, b"longer", &[]).is_ok() && chan_read(b, &mut got[..3], &mut []) == Err(Errno::MsgSize) && chan_read(b, &mut got, &mut []) == Ok((6, 0)));
    ok("polling an idle channel is Again", chan_wait(&[b], 0) == Err(Errno::Again));
    let t0 = uptime_ms();
    let r = chan_wait(&[b], 100);
    let waited = uptime_ms() - t0;
    ok("a wait times out after its deadline", r == Err(Errno::Again) && waited >= 90);
    ok("an unknown handle is BadF", chan_write(999, b"x", &[]) == Err(Errno::BadF) && chan_wait(&[999], 0) == Err(Errno::BadF));
    ok("an end cannot be sent through itself", chan_write(a, b"x", &[a]) == Err(Errno::Inval));
    // Capability transfer: the child gets k as its handle 0, then y through it.
    let Ok((p, k)) = chan_create() else { return 1 };
    let Ok((x, y)) = chan_create() else { return 1 };
    let child = match spawn_with_handle("chankid", k) { Ok(c) => c, Err(e) => { Line::new().s("chantest: spawn BAD: ").s(e.text()).say(); return 1 } };
    ok("the handle left this process with the child", chan_write(k, b"x", &[]) == Err(Errno::BadF));
    ok("a handle sent along with a message", chan_write(p, b"here is a channel", &[y]).is_ok());
    ok("the sent handle left this process", chan_read(y, &mut got, &mut []) == Err(Errno::BadF));
    let mut seen = (false, false);
    let mut hs = [0u32; 4];
    for _ in 0..4 {
        if seen.0 && seen.1 { break; }
        match chan_wait(&[p, x], 10_000) {
            Ok(0) => { if let Ok((n, _)) = chan_read(p, &mut got, &mut hs) { seen.0 |= &got[..n] == b"ack"; } }
            Ok(1) => { if let Ok((n, _)) = chan_read(x, &mut got, &mut hs) { seen.1 |= &got[..n] == b"pong through the passed end"; } }
            _ => break,
        }
    }
    ok("the child answered on its handle 0", seen.0);
    ok("the child answered through the handle it was sent", seen.1);
    let _ = msg_send(child, b"wake");
    let mail = chan_wait(&[p], 10_000) == Ok(0) && matches!(chan_read(p, &mut got, &mut hs), Ok((n, 0)) if &got[..n] == b"mailbox woke me");
    ok("one wait covers a channel and the message queue", mail);
    let _ = chan_write(p, b"last words", &[]);
    ok("closing an end", handle_close(p).is_ok());
    let code = wait(child).map(|r| r.1).unwrap_or(-1);
    Line::new().s("chantest: chankid ended with code ").i(code).say();
    ok("the child read what was left, then saw the end closed", code == 0);
    let closed = chan_wait(&[x], 5000) == Ok(0) && chan_read(x, &mut got, &mut hs) == Err(Errno::Pipe);
    ok("an ended process's handles are closed", closed);
    // Handle limit: 64 per process.
    let mut made = 0;
    let mut ends = [0u32; 64];
    while made < 32 { match chan_create() { Ok((u, v)) => { ends[made * 2] = u; ends[made * 2 + 1] = v; made += 1; } Err(_) => break } }
    ok("the handle table is limited", chan_create() == Err(Errno::NoMem));
    for h in ends.iter().take(made * 2) { let _ = handle_close(*h); }
    for h in [a, b, x] { let _ = handle_close(h); }
    ok("handles are reusable after closing", chan_create().is_ok());
    // A channel carrying its own other end, then closed, can never be read again: the kernel must collect it
    // rather than let 300 of them fill the system-wide table (256 channels).
    let mut kept: u64 = 0;
    for _ in 0..300 {
        let Ok((u, v)) = chan_create() else { break };
        if chan_write(u, b"self", &[v]).is_ok() { kept += 1; }
        let _ = handle_close(u);
    }
    Line::new().s("chantest: ").u(kept).s(" of 300 self-carrying channels made").say();
    ok("unreachable channels are collected", kept == 300);
    say("chantest: done\n");
    0
}
