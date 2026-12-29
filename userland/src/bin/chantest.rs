//! Channels (ABI 1.6): 4 KiB messages, queue limits, timeouts, capability transfer to a child, one wait across a
//! channel and the message queue, and closing (by hand and when a process ends).
#![no_std]
#![no_main]
use aurora_userland::*;
use aurora_userland::sysabi::*;
entry!(main);
use core::sync::atomic::{AtomicU32, Ordering::SeqCst};
static WAITING: AtomicU32 = AtomicU32::new(0);
static WAIT_RESULT: AtomicU32 = AtomicU32::new(0);
fn wait_for_moved_handle(h: u64) {
    WAITING.store(1, SeqCst);
    let good = chan_wait(&[h as u32], 3000) == Err(Errno::BadF);
    WAIT_RESULT.store(if good { 1 } else { 2 }, SeqCst);
    futex_wake(&WAIT_RESULT, 1);
}
fn ok(what: &str, good: bool) { Line::new().s("chantest: ").s(what).s(if good { " ok" } else { " BAD" }).say(); }

fn report(child: u32) -> Option<u8> {
    let mut buf = [0u8; 16];
    let deadline = uptime_ms() + 10_000;
    loop {
        let left = deadline.saturating_sub(uptime_ms());
        if left == 0 { return None; }
        let (from, n) = msg_recv_wait(&mut buf, left).ok()?;
        if from == child && n == 2 && buf[4] == b'Q' && buf[5] <= 32 { return Some(buf[5]); }
    }
}

fn release_worker(pid: u32) -> bool {
    if pid == 0 { return false; }
    if msg_send(pid, b"R").is_err() { let _ = kill(pid); }
    wait(pid).is_ok_and(|(_, code)| code == 0)
}

fn account_quota() {
    if uid() < 1000 {
        say("chantest: account quota not applicable to system uid\n");
        return;
    }
    // Four children can hold up to 128 channels. The parent has no open
    // ends; a NoMem here is an account-wide limit, not its own handle limit.
    let mut children = [0u32; 4];
    let mut held = 0u32;
    let mut complete = true;
    for slot in &mut children {
        match spawn("chankid") {
            Ok(pid) => {
                *slot = pid;
                if msg_send(pid, b"Q").is_err() { complete = false; break; }
                match report(pid) { Some(n) => held += u32::from(n), None => { complete = false; break; } }
            }
            Err(_) => { complete = false; break; }
        }
    }
    let denied = match chan_create() {
        Err(Errno::NoMem) => true,
        Ok((a, b)) => { let _ = handle_close(a); let _ = handle_close(b); false }
        Err(_) => false,
    };
    Line::new().s("chantest: children held ").u(u64::from(held)).s(" channels together").say();
    ok("account-wide quota across children", complete && held > 32 && held <= 128 && denied);
    let freed = release_worker(children[0]);
    children[0] = 0;
    let available = match chan_create() {
        Ok((a, b)) => { let _ = handle_close(a); let _ = handle_close(b); true }
        Err(_) => false,
    };
    let mut cleaned = freed;
    for pid in children.into_iter().filter(|p| *p != 0) { cleaned &= release_worker(pid); }
    ok("releasing a child restores channel capacity", complete && cleaned && available);
}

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
    let reusable = chan_create();
    ok("handles are reusable after closing", reusable.is_ok());
    if let Ok((u, v)) = reusable { let _ = handle_close(u); let _ = handle_close(v); }
    // A message with two capabilities stays intact if the receiver has no table slots.
    let Ok((tx, rx)) = chan_create() else { return 1 };
    let Ok((l, r)) = chan_create() else { return 1 };
    if chan_write(tx, b"atomic", &[l, r]).is_err() { return 1; }
    let mut fill = [0u32; 62];
    for pair in fill.chunks_exact_mut(2) {
        let Ok((u, v)) = chan_create() else { return 1 };
        pair.copy_from_slice(&[u, v]);
    }
    ok("a full receiver does not consume a capability message", chan_read(rx, &mut got, &mut hs) == Err(Errno::NoMem));
    let _ = handle_close(fill[0]); let _ = handle_close(fill[1]);
    let received = chan_read(rx, &mut got, &mut hs) == Ok((6, 2)) && &got[..6] == b"atomic";
    let roundtrip = received && chan_write(hs[0], b"live", &[]).is_ok() && chan_read(hs[1], &mut got, &mut []) == Ok((4, 0)) && &got[..4] == b"live";
    ok("both capabilities arrive after slots are freed", roundtrip);
    if received { let _ = handle_close(hs[0]); let _ = handle_close(hs[1]); }
    for &h in &fill[2..] { let _ = handle_close(h); }
    let _ = handle_close(tx); let _ = handle_close(rx);
    // A thread waiting on an endpoint must be reawakened if another thread moves it.
    let Ok((tx, rx)) = chan_create() else { return 1 };
    let Ok((peer, victim)) = chan_create() else { return 1 };
    let Ok(stack) = mem_grow(4) else { return 1 };
    if thread(wait_for_moved_handle, victim as u64, stack, 4 * 4096).is_err() { return 1; }
    for _ in 0..100 { if WAITING.load(SeqCst) != 0 { break; } sleep(10); }
    sleep(50);
    let moved = chan_write(tx, b"moved", &[victim]).is_ok();
    if WAIT_RESULT.load(SeqCst) == 0 { let _ = futex_wait(&WAIT_RESULT, 0, 2000); }
    ok("moving an endpoint wakes its blocked waiter", moved && WAIT_RESULT.load(SeqCst) == 1);
    let _ = handle_close(tx); let _ = handle_close(rx); let _ = handle_close(peer);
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
    account_quota();
    say("chantest: done\n");
    0
}
