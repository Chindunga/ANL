//! Pipes and local sockets (ABI 1.7): partial writes and reads, the 64 KiB limit, waiting for room, the closed
//! ends, a pipe to a child, named listeners with a backlog, accepting with the peer's pid and uid, and the name
//! going away with the listener.
#![no_std]
#![no_main]
use aurora_userland::*;
use aurora_userland::sysabi::*;
entry!(main);
fn ok(what: &str, good: bool) { Line::new().s("socktest: ").s(what).s(if good { " ok" } else { " BAD" }).say(); }
fn main() -> i32 {
    let me = pid() as u32;
    let Ok((r, w)) = pipe() else { say("socktest: pipe BAD\n"); return 1 };
    let big = [7u8; 10000];
    ok("a pipe write takes at most 4096 bytes a call", stream_write(w, &big) == Ok(4096));
    let mut got = [0u8; 8192];
    ok("a read takes what fits", stream_read(r, &mut got[..100]) == Ok(100));
    ok("then the rest", stream_read(r, &mut got) == Ok(3996));
    ok("an empty pipe reads Again", stream_read(r, &mut got) == Err(Errno::Again));
    ok("the read end cannot write", stream_write(r, b"x") == Err(Errno::BadF));
    ok("the write end cannot read", stream_read(w, &mut got) == Err(Errno::BadF));
    ok("handles cannot go through a pipe", chan_write(w, b"x", &[r]) == Err(Errno::Inval));
    let mut total = 0;
    loop { match stream_write(w, &big) { Ok(n) => total += n, Err(_) => break } if total > 200_000 { break; } }
    ok("a pipe holds 64 KiB, then Again", total == 65536 && stream_write(w, b"x") == Err(Errno::Again));
    ok("a full pipe's write end is not ready", chan_wait(&[w], 0) == Err(Errno::Again));
    ok("a pipe with bytes is ready to read", chan_wait(&[r], 0) == Ok(0));
    let _ = stream_read(r, &mut got);
    ok("reading makes room for the writer", chan_wait(&[w], 0) == Ok(0) && stream_write(w, &big) == Ok(4096));
    ok("closing the write end", handle_close(w).is_ok());
    let mut left = 0;
    let end = loop { match stream_read(r, &mut got) { Ok(n) => left += n, Err(e) => break e } };
    ok("the reader gets what was left, then Pipe", left == 65536 && end == Errno::Pipe);
    let _ = handle_close(r);
    let Ok((r2, w2)) = pipe() else { return 1 };
    let _ = handle_close(r2);
    ok("writing with the reader gone is Pipe", stream_write(w2, b"x") == Err(Errno::Pipe));
    let _ = handle_close(w2);

    // Local sockets.
    let Ok(l) = sock_listen("socktest.svc", false) else { say("socktest: listen BAD\n"); return 1 };
    ok("a name is taken once", sock_listen("socktest.svc", true) == Err(Errno::Exist));
    ok("an unknown name is NoEnt", sock_connect("socktest.none") == Err(Errno::NoEnt));
    ok("a 65-byte name is refused", sock_listen(core::str::from_utf8(&[b'n'; 65]).unwrap(), false) == Err(Errno::Inval));
    ok("no connection yet", sock_accept(l) == Err(Errno::Again) && chan_wait(&[l], 0) == Err(Errno::Again));
    let Ok(c) = sock_connect("socktest.svc") else { say("socktest: connect BAD\n"); return 1 };
    ok("a connection makes the listener ready", chan_wait(&[l], 0) == Ok(0));
    let acc = sock_accept(l);
    ok("accept names the connector", matches!(acc, Ok((_, p, u)) if p == me && u as u64 == uid()));
    let Ok((s, _, _)) = acc else { return 1 };
    let two = stream_write_all(c, b"to the server", 1000).is_ok() && stream_read(s, &mut got) == Ok(13) && &got[..13] == b"to the server"
        && stream_write_all(s, b"and back", 1000).is_ok() && stream_read(c, &mut got) == Ok(8) && &got[..8] == b"and back";
    ok("a connection carries bytes both ways", two);
    let _ = handle_close(c);
    ok("the server sees the client close", stream_read(s, &mut got) == Err(Errno::Pipe));
    let _ = handle_close(s);
    let mut cs = [0u32; 8];
    let mut made = 0;
    while made < 8 { match sock_connect("socktest.svc") { Ok(h) => { cs[made] = h; made += 1; } Err(_) => break } }
    ok("the backlog holds 8, then Again", made == 8 && sock_connect("socktest.svc") == Err(Errno::Again));
    ok("closing the listener", handle_close(l).is_ok());
    ok("connections never accepted see Pipe", cs.iter().all(|&h| stream_read(h, &mut got) == Err(Errno::Pipe)));
    for h in cs { let _ = handle_close(h); }
    ok("the name went with the listener", sock_connect("socktest.svc") == Err(Errno::NoEnt));

    // A pipe to a child and a socket served for it.
    let Ok(l) = sock_listen("socktest.svc", false) else { say("socktest: listen again BAD\n"); return 1 };
    let Ok((r, w)) = pipe() else { return 1 };
    let child = match spawn_with_handle("sockkid", w) { Ok(p) => p, Err(e) => { Line::new().s("socktest: spawn BAD: ").s(e.text()).say(); return 1 } };
    let mut stream = [0u8; 20020];
    let mut n = 0;
    while n < stream.len() {
        match stream_read(r, &mut stream[n..]) {
            Ok(k) => n += k,
            Err(Errno::Again) => { if chan_wait(&[r], 10_000).is_err() { break; } }
            Err(_) => break,
        }
    }
    let pattern = stream[20..].iter().enumerate().all(|(i, &x)| x == (i % 251) as u8);
    ok("the child's bytes came through the pipe in order", n == 20020 && &stream[..20] == b"hello through a pipe" && pattern);
    let served = chan_wait(&[l], 10_000) == Ok(0) && match sock_accept(l) {
        Ok((s, p, _)) if p == child => {
            let mut m = [0u8; 8];
            let mut k = 0;
            while k < 4 { match stream_read(s, &mut m[k..]) { Ok(x) => k += x, Err(Errno::Again) => { if chan_wait(&[s], 10_000).is_err() { break; } } Err(_) => break } }
            let good = &m[..4] == b"ping" && stream_write_all(s, b"pong", 1000).is_ok();
            let _ = handle_close(s);
            good
        }
        _ => false,
    };
    ok("the child connected by name and was answered", served);
    let code = wait(child).map(|r| r.1).unwrap_or(-1);
    Line::new().s("socktest: sockkid ended with code ").i(code).say();
    ok("the child saw the server close", code == 0);
    ok("the pipe reads Pipe once the child has ended", chan_wait(&[r], 5000) == Ok(0) && stream_read(r, &mut got) == Err(Errno::Pipe));
    let _ = handle_close(r);
    let _ = handle_close(l);
    say("socktest: done\n");
    0
}
