//! Network connections for programs (ABI 1.16, `CALL_NET_*`): a TCP request to the host's web server, a UDP
//! exchange with its echo server, a refused connection, the owner and argument checks, the per-process
//! limit, and the system-call filter's network group. Run by the main QEMU test, which provides the host
//! servers on 10.0.2.2 (HTTP on 8080, UDP echo on 7777).
#![no_std]
#![no_main]
use aurora_userland::sysabi::*;
use aurora_userland::*;
entry!(main);

fn ok(what: &str, good: bool) { Line::new().s("nettest: ").s(what).s(if good { " ok" } else { " BAD" }).say(); }

/// Receives until the connection leaves `Opening` or `ms` pass.
fn wait_open(c: NetConn, ms: u64) -> NetState {
    let t0 = uptime_ms();
    let mut b = [0u8; 16];
    loop {
        match net_recv(c, &mut b[..0]) {
            Ok((_, NetState::Opening)) if uptime_ms() - t0 < ms => sleep(20),
            Ok((_, st)) => return st,
            Err(_) => return NetState::Closed,
        }
    }
}

fn main() -> i32 {
    // TCP: an HTTP request to the host web server, read to the end.
    match net_open("tcp", "10.0.2.2", 8080) {
        Err(e) => { Line::new().s("nettest: open tcp failed: ").s(e.text()).say(); ok("a TCP connection opens", false); }
        Ok(c) => {
            ok("a TCP connection opens", wait_open(c, 5000) == NetState::Open);
            let req = b"GET /hello.txt HTTP/1.0\r\nHost: 10.0.2.2\r\n\r\n";
            let mut sent = 0;
            let t0 = uptime_ms();
            while sent < req.len() && uptime_ms() - t0 < 5000 {
                match net_send(c, &req[sent..]) { Ok(0) => sleep(10), Ok(n) => sent += n, Err(_) => break }
            }
            ok("the request is sent", sent == req.len());
            let mut got = [0u8; 8192];
            let mut n = 0;
            let mut last = NetState::Open;
            let t0 = uptime_ms();
            while uptime_ms() - t0 < 5000 {
                match net_recv(c, &mut got[n..]) {
                    Ok((k, st)) => { n += k; last = st; if st == NetState::Eof || st == NetState::Closed || n == got.len() { break; } if k == 0 { sleep(10); } }
                    Err(_) => break,
                }
            }
            let text = core::str::from_utf8(&got[..n]).unwrap_or("");
            ok("the answer is an HTTP 200", text.starts_with("HTTP/1.") && text.contains(" 200"));
            ok("the body arrives", text.contains("Hello from the host web server"));
            ok("the end of the answer shows as eof", last == NetState::Eof);
            ok("closing works", net_close(c).is_ok());
            ok("a closed connection is gone", net_recv(c, &mut got).err() == Some(Errno::BadF));
        }
    }
    // UDP: one datagram to the echo server, its answer back.
    match net_open("udp", "10.0.2.2", 7777) {
        Err(e) => { Line::new().s("nettest: open udp failed: ").s(e.text()).say(); ok("a UDP exchange works", false); }
        Ok(c) => {
            ok("a datagram is sent", net_send(c, b"aurora") == Ok(6));
            let mut b = [0u8; 256];
            let t0 = uptime_ms();
            let mut answer = 0;
            while uptime_ms() - t0 < 3000 {
                match net_recv(c, &mut b) { Ok((0, _)) => sleep(20), Ok((k, _)) => { answer = k; break; } Err(_) => break }
            }
            ok("the echo comes back", core::str::from_utf8(&b[..answer]).unwrap_or("").contains("aurora"));
            let _ = net_close(c);
        }
    }
    // A port nobody listens on: the connection is refused.
    match net_open("tcp", "10.0.2.2", 1) {
        Ok(c) => { ok("a refused connection reports closed", wait_open(c, 5000) == NetState::Closed); let _ = net_close(c); }
        Err(_) => ok("a refused connection reports closed", false),
    }
    // Arguments and owners.
    ok("an unknown protocol is refused", net_open("sctp", "10.0.2.2", 80).err() == Some(Errno::Inval));
    ok("port 0 is refused", net_open("tcp", "10.0.2.2", 0).err() == Some(Errno::Inval));
    ok("a bad host name is refused", net_open("tcp", "no spaces allowed", 80).err() == Some(Errno::Inval));
    let mut b = [0u8; 16];
    ok("another connection id is not ours", net_recv(NetConn(424242), &mut b).err() == Some(Errno::BadF) && net_close(NetConn(424242)).err() == Some(Errno::BadF));
    // At most NET_OPEN_MAX connections per process.
    let mut open = [NetConn(0); NET_OPEN_MAX];
    let mut k = 0;
    while k < NET_OPEN_MAX { match net_open("udp", "10.0.2.2", 7777) { Ok(c) => { open[k] = c; k += 1; } Err(_) => break } }
    ok("a process may hold the most connections", k == NET_OPEN_MAX);
    ok("one more is refused with Again", net_open("udp", "10.0.2.2", 7777).err() == Some(Errno::Again));
    for c in &open[..k] { let _ = net_close(*c); }
    ok("closing makes room again", net_open("udp", "10.0.2.2", 7777).map(|c| net_close(c)).is_ok());
    // Leave one open: the kernel closes it when this process ends.
    let _ = net_open("udp", "10.0.2.2", 7777);
    // Without the network group in its filter, a program cannot open connections.
    let _ = restrict(ALLOW_ALL & !ALLOW_NET, false);
    ok("the filter's network group is required", net_open("tcp", "10.0.2.2", 8080).err() == Some(Errno::Perm));
    say("nettest: done\n");
    0
}
