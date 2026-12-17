//! IPC contract checks (roadmap 10.2, docs/IPC.md): the byte budget each account has for queued IPC data,
//! handle transfer that moves every handle or none, timeouts and a signal ending a wait, and what a process
//! sees when its peer ends at each stage: messages queued, a handle in flight, blocked in a wait, a connection
//! not yet accepted, a pipe with bytes in it, and a send to a peer that has gone.
//!
//! `ipctest trace`: waits 3 s (so the admin can start `ipc trace <pid>`), then sends one handle to itself.
#![no_std]
#![no_main]
use aurora_userland::*;
use aurora_userland::sysabi::*;
use core::sync::atomic::{AtomicU32, Ordering};
entry!(main);

static USR1: AtomicU32 = AtomicU32::new(0);
fn on_usr1(_: u64) { USR1.fetch_add(1, Ordering::SeqCst); }
fn ok(what: &str, good: bool) { Line::new().s("ipctest: ").s(what).s(if good { " ok" } else { " BAD" }).say(); }

/// A child at `stage`, with `p` as the parent's end; the child's end goes with it.
fn child(stage: &[u8]) -> Option<(u32, u32)> {
    let (p, k) = chan_create().ok()?;
    let pid = spawn_with_handle("ipckid", k).ok()?;
    chan_write(p, stage, &[]).ok()?;
    Some((p, pid))
}
fn code(pid: u32) -> i64 { wait(pid).map(|r| r.1).unwrap_or(-1) }
/// Reads one message, waiting up to `ms`.
fn next(h: u32, buf: &mut [u8], ms: u64) -> Result<usize, Errno> {
    loop {
        match chan_read(h, buf, &mut []) {
            Err(Errno::Again) => { chan_wait(&[h], ms)?; }
            r => return r.map(|x| x.0),
        }
    }
}

fn trace_mode() -> i32 {
    Line::new().s("ipctest: pid ").u(pid()).s(", sending a handle in 3 s").say();
    sleep(3000);
    let (Ok((a, b)), Ok((x, _y))) = (chan_create(), chan_create()) else { return 1 };
    let sent = chan_write(a, b"take this", &[x]).is_ok();
    let mut buf = [0u8; 16];
    let mut hs = [0u32; 4];
    let got = chan_read(b, &mut buf, &mut hs).is_ok_and(|r| r.1 == 1);
    ok("a traced handle transfer", sent && got);
    say("ipctest: trace done\n");
    0
}

fn main() -> i32 {
    let mut ab = [0u8; 64];
    if arg_block(args_into(&mut ab)).0.next() == Some("trace") { return trace_mode(); }
    let mut buf = [0u8; 4096];
    let mut hs = [0u32; 4];

    // ---- The byte budget: an account (uid 1000 and up) queues at most IPC_USER_BYTES; then Again.
    let mut chans = [(0u32, 0u32); 32];
    let mut made = 0;
    while made < chans.len() { match chan_create() { Ok(c) => { chans[made] = c; made += 1; } Err(_) => break } }
    let mut queued = 0usize;
    let mut refused = None;
    'fill: for &(a, b) in &chans[..made] {
        for end in [a, b] {
            for _ in 0..CHAN_DEPTH {
                match chan_write(end, &buf, &[]) { Ok(()) => queued += buf.len() + IPC_MSG_COST, Err(e) => { refused = Some((e, end)); break 'fill; } }
            }
        }
    }
    Line::new().s("ipctest: queued ").u(queued as u64).s(" bytes in ").u(made as u64).s(" channels before the budget refused").say();
    ok("the budget stops an account before its queues are full", refused.is_some_and(|r| r.0 == Errno::Again) && queued <= IPC_USER_BYTES && queued + 4096 + IPC_MSG_COST > IPC_USER_BYTES);
    // Reading one message pays its bytes back: the same write goes through.
    let (a0, b0) = chans[0];
    let room = next(b0, &mut buf, 1000).is_ok();
    ok("reading pays the bytes back", room && refused.is_some_and(|r| chan_write(r.1, &buf, &[]).is_ok() || chan_write(a0, &buf, &[]).is_ok()));
    // A small message still fits once something is read; a big one may not.
    for &(a, b) in &chans[..made] { let _ = handle_close(a); let _ = handle_close(b); }
    let (Ok((a, b)), Ok((x, y))) = (chan_create(), chan_create()) else { say("ipctest: create BAD\n"); return 1 };
    let mut back = 0;
    for _ in 0..CHAN_DEPTH { if chan_write(a, &buf, &[]).is_ok() { back += 1; } }
    ok("closing channels pays everything back", back == CHAN_DEPTH);
    while chan_read(b, &mut buf, &mut []).is_ok() {}

    // ---- Handle transfer moves every handle or none.
    // A write that fails keeps the handles with the sender.
    let (Ok((p, q)), Ok((u, v))) = (chan_create(), chan_create()) else { return 1 };
    let _ = handle_close(q);
    ok("a send to a closed peer fails with Pipe", chan_write(p, b"x", &[u]) == Err(Errno::Pipe));
    ok("and the handle stays with the sender", chan_write(u, b"still mine", &[]).is_ok() && next(v, &mut buf, 1000) == Ok(10));
    ok("a bad handle in the list fails the whole send", chan_write(a, b"x", &[x, 999]) == Err(Errno::BadF) && chan_write(x, b"x", &[]).is_ok());
    while chan_read(y, &mut buf, &mut []).is_ok() {}
    // A reader without room in its handle table gets NoMem and the message stays queued, handles and all.
    ok("a handle goes along with a message", chan_write(a, b"with a handle", &[x]).is_ok());
    let mut filler = [0u32; HANDLES_MAX];
    let mut nf = 0;
    while nf < filler.len() { match pipe() { Ok((r, w)) => { filler[nf] = r; nf += 1; if nf < filler.len() { filler[nf] = w; nf += 1; } else { let _ = handle_close(w); } } Err(_) => break } }
    ok("a reader with a full table gets NoMem", chan_read(b, &mut buf, &mut hs) == Err(Errno::NoMem));
    let _ = handle_close(filler[nf - 1]); nf -= 1;
    let got = chan_read(b, &mut buf, &mut hs);
    ok("the message waited with its handle", got.is_ok_and(|r| r.1 == 1 && &buf[..r.0] == b"with a handle") && chan_write(hs[0], b"x", &[]).is_ok());
    // x came back under a new number.
    let x = hs[0];
    for h in &filler[..nf] { let _ = handle_close(*h); }

    // ---- Timeouts and cancellation.
    let t0 = uptime_ms();
    ok("a wait ends with Again at its deadline", chan_wait(&[b], 200) == Err(Errno::Again) && uptime_ms() - t0 >= 190);
    let t0 = uptime_ms();
    let mut m = [0u8; 8];
    ok("a message wait ends with Again at its deadline", msg_recv_wait(&mut m, 200) == Err(Errno::Again) && uptime_ms() - t0 >= 190);
    let _ = on_signal(SIGUSR1, on_usr1);
    let me = pid() as u32;
    let mut l = Line::new();
    l.s("signal ").u(me as u64);
    if let Some((p, kid)) = child(l.bytes()) {
        let r = chan_wait(&[b], 10_000);
        ok("a handled signal ends a wait with Intr", r == Err(Errno::Intr) && USR1.load(Ordering::SeqCst) == 1);
        let _ = code(kid);
        let _ = handle_close(p);
    }

    // ---- The peer ends at each stage.
    // Messages queued: all are read, in order, then Pipe.
    if let Some((p, kid)) = child(b"queue") {
        let c = code(kid);
        let mut seen = [0usize; 3];
        for s in seen.iter_mut() { *s = next(p, &mut buf, 1000).unwrap_or(0); }
        ok("messages queued by a peer that ended are all read", c == 0 && seen == [2, 2, 2] && &buf[..2] == b"m3");
        ok("then the channel reads Pipe", next(p, &mut buf, 1000) == Err(Errno::Pipe));
        ok("a send to it fails with Pipe and keeps the handle", chan_write(p, b"x", &[x]) == Err(Errno::Pipe) && chan_write(x, b"x", &[]).is_ok());
        let _ = handle_close(p);
    }
    // A handle in flight to a peer that ends: the handle's channel closes, its other end sees Pipe.
    if let (Some((p, kid)), Ok((s1, s2))) = (child(b"hold"), chan_create()) {
        let sent = chan_write(p, b"for you", &[s2]);
        let _ = kill(kid);
        let c = code(kid);
        let w = chan_wait(&[s1], 5000);
        let r = chan_read(s1, &mut buf, &mut []);
        let good = sent.is_ok() && w == Ok(0) && r == Err(Errno::Pipe);
        if !good { Line::new().s("ipctest: hold: sent ").s(if sent.is_ok() { "ok" } else { "err" }).s(" code ").i(c).s(" wait ").s(if w.is_ok() { "ok" } else { "err" }).s(" read ").s(match r { Ok(_) => "data", Err(e) => e.text() }).say(); }
        ok("a handle queued to a peer that ended is closed with it", good);
        let _ = handle_close(p); let _ = handle_close(s1);
    }
    // Blocked in a wait when ended: the parent, also waiting, wakes and reads Pipe.
    if let Some((p, kid)) = child(b"wait") {
        let up = next(p, &mut buf, 5000).is_ok_and(|n| &buf[..n] == b"waiting");
        let _ = kill(kid);
        let woke = chan_wait(&[p], 5000) == Ok(0) && chan_read(p, &mut buf, &mut []) == Err(Errno::Pipe);
        ok("a peer ended in a wait closes its end", up && woke && code(kid) != 13);
        let _ = handle_close(p);
    }
    // A connection never accepted, from a connector that ended: accepted later, its bytes read, then Pipe.
    if let Ok(l) = sock_listen("ipctest.sock", false) {
        if let Some((p, kid)) = child(b"connect ipctest.sock") {
            let c = code(kid);
            let acc = sock_accept(l);
            let bytes = acc.ok().map(|(h, _, _)| { let n = stream_read(h, &mut buf).unwrap_or(0); let end = stream_read(h, &mut buf[8..]); (n, end, h) });
            ok("a connection whose connector ended is still accepted", c == 0 && bytes.is_some());
            let good = bytes.is_some_and(|(n, end, _)| n == 2 && &buf[..2] == b"hi" && end == Err(Errno::Pipe));
            if let (false, Some((n, end, _))) = (good, bytes) { Line::new().s("ipctest: connect: read ").u(n as u64).s(" then ").s(match end { Ok(k) => if k == 0 { "0 bytes" } else { "more bytes" }, Err(e) => e.text() }).say(); }
            ok("its bytes are read, then Pipe", good);
            if let Some((_, _, h)) = bytes { let _ = handle_close(h); }
            let _ = handle_close(p);
        }
        let _ = handle_close(l);
    }
    // A pipe writer that ends: every byte written is read, then Pipe.
    if let (Some((p, kid)), Ok((r, w))) = (child(b"pipe"), pipe()) {
        let sent = chan_write(p, b"write here", &[w]).is_ok();
        let c = code(kid);
        let mut total = 0;
        let end: Result<(), Errno> = loop {
            match stream_read(r, &mut buf) { Ok(n) => total += n, Err(Errno::Again) => { if chan_wait(&[r], 2000).is_err() { break Err(Errno::Again); } } Err(e) => break Err(e) }
        };
        ok("a pipe's bytes outlive its writer", sent && c == 0 && total == 1000 && end == Err(Errno::Pipe));
        let _ = handle_close(r); let _ = handle_close(p);
    }
    say("ipctest: done\n");
    0
}
