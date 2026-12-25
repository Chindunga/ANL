//! Network connections for programs (ABI 1.16, `CALL_NET_*`): a TCP request to the host's web server, a UDP
//! exchange with its echo server, a refused connection, the owner and argument checks, the per-process
//! limit, listening sockets (a TCP connection and a UDP datagram from the host, through QEMU's forwarded
//! ports 8082 and 8083), and the system-call filter's network group. Run by the main QEMU test, which provides the host
//! servers on 10.0.2.2 (HTTP on 8080, UDP echo on 7777).
//!
//! `nettest v6`: IPv6 for programs. Addresses in both forms, the addresses that are refused, and names with only
//! AAAA records (the test points the resolver at the harness's DNS server first). QEMU's user network takes
//! the connection to `fec0::2` to the host over IPv6, which the test host may not have: the far end's answer is
//! reported, not judged.
//!
//! `nettest upload <bytes>`: a bulk TCP upload to the harness's sink on 10.0.2.2:7778, which checks every byte.
//! Here the guest's own TCP (smoltcp, Reno) is the sender: under `net impair` loss it has to retransmit and
//! cut its window. The upload waits for room with `net_wait` instead of a sleep loop.
//!
//! `netlimit limits`: the same program in a package whose manifest names the hosts it may reach (`hosts`): what the
//! list admits and refuses, for the program, a thread of it, a program it starts and one that replaces it.
//!
//! `nettest vpn`: what goes through the WireGuard tunnel of suite `vpn`, whose far end (`tools/wgpeer`) answers web,
//! echo and name questions inside it and connects back to this program.
//! `nettest perf` (roadmap §13): network numbers in `perf: <key> <value> <unit>` lines, against the main test's
//! host servers through QEMU's user network. `net.udp.rtt`: a 64-byte datagram to the echo server and its answer
//! back, the median of 40 (timed with the time-stamp counter). `net.http`: a whole small HTTP request (connect,
//! request, answer, close), the median of 9. `net.tcp.down`: a 1 MiB file read over one TCP connection, KB/s.
//! `net.tcp.up`: 1 MiB sent to the sink over one, in pieces of 16 KB, until the sink says it has them all.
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

fn v6() -> i32 {
    let t0 = uptime_ms();
    match net_open("tcp", "fec0::2", 8080) {
        Ok(c) => {
            ok("an IPv6 address opens a TCP connection", true);
            let st = wait_open(c, 15_000);
            Line::new().s("nettest: the IPv6 connection to [fec0::2]:8080 ended ").s(match st { NetState::Open => "open", NetState::Opening => "still opening", _ => "closed" })
                .s(" after ").u(uptime_ms() - t0).s(" ms").say();
            ok("the IPv6 connection does not stay opening", st != NetState::Opening);
            ok("closing the IPv6 connection works", net_close(c).is_ok());
        }
        Err(e) => { Line::new().s("nettest: IPv6 open failed: ").s(e.text()).say(); ok("an IPv6 address opens a TCP connection", false); }
    }
    match net_open("udp", "[fec0::2]", 7777) {
        Ok(c) => { ok("an IPv6 address in brackets opens a UDP connection", true); ok("a datagram goes out over IPv6", net_send(c, b"aurora6") == Ok(7)); let _ = net_close(c); }
        Err(_) => ok("an IPv6 address in brackets opens a UDP connection", false),
    }
    ok("the IPv6 loopback address is refused", net_open("tcp", "::1", 80).err() == Some(Errno::Inval));
    ok("the unspecified IPv6 address is refused", net_open("tcp", "::", 80).err() == Some(Errno::Inval));
    ok("an IPv6 multicast address is refused", net_open("udp", "ff02::1", 80).err() == Some(Errno::Inval));
    ok("the multicast DNS group is refused (it is the print service's)", net_open("udp", "224.0.0.251", 5353).err() == Some(Errno::Inval));
    ok("a name with only AAAA records opens over IPv6", net_open("tcp", "v6only.aurora.invalid", 8080).map(net_close).is_ok());
    ok("a name with both records opens over IPv4", net_open("udp", "both.aurora.invalid", 7777).map(net_close).is_ok());
    ok("a missing name is refused with NoEnt", net_open("tcp", "missing.aurora.invalid", 80).err() == Some(Errno::NoEnt));
    say("nettest: v6 done\n");
    0
}

/// `nettest wait`: `net_wait` (ABI 1.24) times out, wakes for a datagram, a writable socket, an opening TCP
/// connection, its answer and its end, and reports ids that are not open; bad arguments are refused.
/// The upload's byte `i`, as the harness's sink expects it.
fn pattern(i: usize) -> u8 { (i.wrapping_mul(7) ^ (i >> 8)) as u8 }

/// Uploads `total` bytes in pieces of up to `NET_CHUNK_MAX` bytes, or of `NET_PIECE` with `small`. Returns how long it
/// took in milliseconds, if the sink got every byte.
fn upload(total: usize, small: bool) -> Option<u64> {
    if total == 0 || total > 4 << 20 { Line::new().s("nettest: upload takes 1 byte to 4 MiB").say(); return None; }
    let c = match net_open("tcp", "10.0.2.2", 7778) { Ok(c) => c, Err(e) => { Line::new().s("nettest: upload: open failed: ").s(e.text()).say(); return None; } };
    if wait_open(c, 10_000) != NetState::Open { Line::new().s("nettest: upload: the sink did not answer").say(); let _ = net_close(c); return None; }
    let none = NetReady { conn: NetConn(0), read: false, write: false, gone: false };
    let mut ready = [none; 1];
    let mut head = [0u8; 32];
    let mut b = [0u8; 20];
    let n = dec_of(total, &mut b);
    head[..7].copy_from_slice(b"UPLOAD ");
    head[7..7 + n.len()].copy_from_slice(n);
    head[7 + n.len()] = b'\n';
    let head = &head[..8 + n.len()];
    let t0 = uptime_ms();
    let (mut sent, mut waits) = (0usize, 0u32);
    // Each send call's time as this program sees it (the kernel serving it, netd taking the bytes).
    let (mut calls, mut call_ms, mut call_max) = (0u64, 0u64, 0u64);
    let mut chunk = [0u8; NET_SEND_ROOM + NET_CHUNK_MAX];
    let most = if small { NET_PIECE } else { NET_CHUNK_MAX };
    let size = head.len() + total;
    while sent < size && uptime_ms() - t0 < 60_000 {
        let k = (size - sent).min(most);
        for (j, slot) in chunk[NET_SEND_ROOM..NET_SEND_ROOM + k].iter_mut().enumerate() {
            let at = sent + j;
            *slot = if at < head.len() { head[at] } else { pattern(at - head.len()) };
        }
        let c0 = uptime_ms();
        let r = net_send_placed(c, &mut chunk[..NET_SEND_ROOM + k], NET_SEND_ROOM);
        let d = uptime_ms() - c0;
        calls += 1; call_ms += d; call_max = call_max.max(d);
        match r {
            Ok(0) => { waits += 1; let _ = net_wait(&[c], false, true, 5000, &mut ready); }
            Ok(m) => sent += m,
            Err(e) => { Line::new().s("nettest: upload: send failed: ").s(e.text()).say(); break; }
        }
    }
    // The sink answers once it has every byte.
    let mut ans = [0u8; 128];
    let mut got = 0;
    while got < ans.len() && uptime_ms() - t0 < 70_000 && !ans[..got].contains(&b'\n') {
        match net_recv(c, &mut ans[got..]) {
            Ok((0, NetState::Open)) => { let _ = net_wait(&[c], true, false, 5000, &mut ready); }
            Ok((k, NetState::Open)) => got += k,
            Ok((k, _)) => { got += k; break; }
            Err(_) => break,
        }
    }
    let took = uptime_ms() - t0;
    let line = core::str::from_utf8(&ans[..got]).unwrap_or("").trim();
    Line::new().s("nettest: upload of ").u(total as u64).s(" bytes sent in ").u(took).s(" ms (").u(waits as u64).s(" wait(s) for room); the sink: ").s(if line.is_empty() { "no answer" } else { line }).say();
    Line::new().s("nettest: ").u(calls).s(" send call(s), average ").u(if calls == 0 { 0 } else { call_ms / calls }).s(" ms, longest ").u(call_max).s(" ms").say();
    let _ = net_close(c);
    if sent == size && line.starts_with("got ") && line.ends_with(" whole") { Some(took) } else { None }
}

fn tsc() -> u64 { unsafe { core::arch::x86_64::_rdtsc() } }

/// Fetches `path` from the host web server on one connection; returns the bytes received (headers and body)
/// once the server closes, or None.
/// Where a download's time went: calls and time-stamp ticks receiving and waiting.
#[derive(Default)]
struct Spent { recvs: u64, recv: u64, waits: u64, wait: u64, /** Sum up the body, and take turns with small buffers. */ check: bool, tail: u32, body: bool, sum: u32 }
impl Spent {
    /// Adds what comes after the answer's head to `sum` (times 31, plus the byte).
    fn add(&mut self, b: &[u8]) {
        for &x in b {
            if self.body { self.sum = self.sum.wrapping_mul(31).wrapping_add(x as u32); }
            else { self.tail = self.tail << 8 | x as u32; self.body = self.tail == u32::from_be_bytes(*b"\r\n\r\n"); }
        }
    }
}

fn http_get(path: &[u8], ready: &mut [NetReady; 1], sp: &mut Spent) -> Option<usize> { get_from("10.0.2.2", 8080, path, ready, sp) }

fn get_from(host: &str, port: u16, path: &[u8], ready: &mut [NetReady; 1], sp: &mut Spent) -> Option<usize> {
    let c = net_open("tcp", host, port).ok()?;
    if wait_open(c, 5000) != NetState::Open { let _ = net_close(c); return None; }
    let mut req = [0u8; 128];
    let parts: [&[u8]; 3] = [b"GET ", path, b" HTTP/1.0\r\nHost: 10.0.2.2\r\n\r\n"];
    let mut n = 0;
    for p in parts { req[n..n + p.len()].copy_from_slice(p); n += p.len(); }
    let mut sent = 0;
    let t0 = uptime_ms();
    while sent < n && uptime_ms() - t0 < 5000 {
        match net_send(c, &req[sent..n]) { Ok(0) => { let _ = net_wait(&[c], false, true, 1000, ready); } Ok(k) => sent += k, Err(_) => break }
    }
    let mut buf = [0u8; NET_CHUNK_MAX + 512];
    let mut got = 0usize;
    let mut done = false;
    while sent == n && uptime_ms() - t0 < 30_000 {
        let t = tsc();
        let most = if sp.check && sp.recvs % 2 == 1 { 3000 } else { buf.len() };
        let r = net_recv(c, &mut buf[..most]);
        sp.recvs += 1; sp.recv += tsc() - t;
        if sp.check { if let Ok((k, _)) = r { sp.add(&buf[..k]); } }
        match r {
            Ok((0, NetState::Open)) => { let t = tsc(); let _ = net_wait(&[c], true, false, 2000, ready); sp.waits += 1; sp.wait += tsc() - t; }
            Ok((k, NetState::Open)) => got += k,
            Ok((k, _)) => { got += k; done = true; break; }
            Err(_) => break,
        }
    }
    let _ = net_close(c);
    done.then_some(got)
}

/// Everything a program does on the network, against addresses that exist only inside the tunnel.
fn vpn() -> i32 {
    let none = NetReady { conn: NetConn(0), read: false, write: false, gone: false };
    let mut ready = [none; 1];
    let small = |host: &str, ready: &mut [NetReady; 1]| get_from(host, 80, b"/small", ready, &mut Spent::default()).is_some_and(|n| n > 20);
    ok("a web page inside the tunnel", small("10.9.0.1", &mut ready));
    ok("a name only the tunnel's resolver knows", small("inside.vpn.invalid", &mut ready));
    ok("IPv6 inside the tunnel", small("fd09::1", &mut ready));
    ok("another network behind the peer", small("198.51.100.7", &mut ready));
    ok("a name only the network's resolver knows is missing", net_open("tcp", "both.aurora.invalid", 80).err() == Some(Errno::NoEnt));
    let mut b = [0u8; 1400];
    // A datagram of about one packet, there and back.
    match net_open("udp", "10.9.0.1", 7777) {
        Ok(c) => {
            let data = [0x5au8; 1392];
            let back = net_send(c, &data) == Ok(data.len()) && net_wait(&[c], true, false, 5000, &mut ready).is_ok() && matches!(net_recv(c, &mut b), Ok((n, _)) if b[..n] == data);
            ok("a datagram comes back through the tunnel", back);
            let _ = net_close(c);
        }
        Err(e) => { Line::new().s("nettest: UDP in the tunnel: ").s(e.text()).say(); ok("a datagram comes back through the tunnel", false); }
    }
    let t0 = uptime_ms();
    let mut sp = Spent { check: true, ..Spent::default() };
    let got = get_from("10.9.0.1", 80, b"/big", &mut ready, &mut sp).unwrap_or(0) as u64;
    Line::new().s("nettest: the tunnel brought ").u(got).s(" bytes, sum ").u(sp.sum as u64).s(", at ").u(got / (uptime_ms() - t0).max(1)).s(" KB/s").say();
    // Listening: the peer connects to this machine's address in the tunnel when asked to.
    let (Ok(t), Ok(u)) = (net_listen("tcp", 8090), net_listen("udp", 8091)) else { ok("listening", false); return 1 };
    if let Ok(c) = net_open("udp", "10.9.0.1", 7777) { let _ = net_send(c, b"call"); let _ = net_close(c); }
    let (mut tcp, mut udp) = (false, false);
    let t0 = uptime_ms();
    while uptime_ms() - t0 < 10_000 && !(tcp && udp) {
        let mut two = [none; 2];
        let _ = net_wait(&[t, u], true, false, 1000, &mut two);
        if !tcp { if let Ok(Some((c, _))) = net_accept(t) {
            let _ = net_wait(&[c], true, false, 3000, &mut ready);
            tcp = matches!(net_recv(c, &mut b), Ok((n, _)) if b[..n] == *b"knock") && net_send(c, b"come in").is_ok();
            let _ = net_set(c, NetSet::Finish);
            sleep(100);
            let _ = net_close(c);
        } }
        if !udp { if let Ok((n, _, Some(_))) = net_recv_from(u, &mut b) { udp = b[..n] == *b"knock" && net_send(u, b"come in").is_ok(); } }
    }
    ok("a connection from inside the tunnel is accepted", tcp);
    ok("a datagram from inside the tunnel is answered", udp);
    let _ = (net_close(t), net_close(u));
    say("nettest: vpn done\n");
    0
}

fn perf() -> i32 {
    let none = NetReady { conn: NetConn(0), read: false, write: false, gone: false };
    let mut ready = [none; 1];
    // TSC ticks per microsecond, against the kernel's millisecond clock.
    let m0 = uptime_ms(); while uptime_ms() == m0 { core::hint::spin_loop(); }
    let (m1, c1) = (uptime_ms(), tsc());
    while uptime_ms() < m1 + 300 { core::hint::spin_loop(); }
    let per_us = ((tsc() - c1) / ((uptime_ms() - m1) * 1000)).max(1);
    let mut problems = 0;
    match net_open("udp", "10.0.2.2", 7777) {
        Ok(c) => {
            let mut v = [0u64; 40];
            let mut b = [0u8; 256];
            // Where the time goes: microseconds in and number of sends, receives and waits.
            let mut parts = [(0u64, 0u64); 3];
            let mut lost = 0;
            for x in v.iter_mut() {
                let c0 = tsc();
                let _ = net_send(c, &[0x61u8; 64]);
                let mut last = tsc();
                parts[0].0 += (last - c0) / per_us; parts[0].1 += 1;
                let t0 = uptime_ms();
                *x = u64::MAX;
                while uptime_ms() - t0 < 1000 {
                    let r = net_recv(c, &mut b);
                    let t = tsc(); parts[1].0 += (t - last) / per_us; parts[1].1 += 1; last = t;
                    match r {
                        Ok((0, _)) => {
                            let _ = net_wait(&[c], true, false, 1000, &mut ready);
                            let t = tsc(); parts[2].0 += (t - last) / per_us; parts[2].1 += 1; last = t;
                        }
                        Ok(_) => { *x = (tsc() - c0) / per_us; break; }
                        Err(_) => break,
                    }
                }
                if *x == u64::MAX { lost += 1; }
            }
            v.sort_unstable();
            Line::new().s("perf: net.udp.rtt ").u(v[20] * 1000).s(" ns").say();
            for ((us, n), what) in parts.iter().zip(["send", "receive", "wait"]) {
                Line::new().s("nettest: ").u(*n).s(" ").s(what).s(" calls took ").u(us / (*n).max(1)).s(" us each").say();
            }
            if lost > 4 { problems += 1; Line::new().s("perf: net.udp: ").u(lost).s(" of 40 echoes lost").say(); }
            let _ = net_close(c);
        }
        Err(e) => { problems += 1; Line::new().s("perf: net.udp: open failed: ").s(e.text()).say(); }
    }
    let mut v = [0u64; 9];
    for x in v.iter_mut() {
        let c0 = tsc();
        *x = if http_get(b"/hello.txt", &mut ready, &mut Spent::default()).is_some() { (tsc() - c0) / per_us } else { problems += 1; u64::MAX };
    }
    v.sort_unstable();
    Line::new().s("perf: net.http ").u(v[4] * 1000).s(" ns").say();
    let t0 = tsc();
    let mut sp = Spent::default();
    match http_get(b"/perf.bin", &mut ready, &mut sp) {
        Some(n) if n >= 1 << 20 => {
            let us = ((tsc() - t0) / per_us).max(1);
            Line::new().s("perf: net.tcp.down ").u(n as u64 * 1000 / us).s(" KB/s").say();
            Line::new().s("nettest: the download took ").u(us / 1000).s(" ms: ").u(sp.recvs).s(" receives ").u(sp.recv / per_us / 1000).s(" ms, ").u(sp.waits).s(" waits ").u(sp.wait / per_us / 1000).s(" ms").say();
        }
        got => { problems += 1; Line::new().s("perf: net.tcp.down: got ").u(got.unwrap_or(0) as u64).s(" bytes of 1 MiB").say(); }
    }
    // The same file again, untimed: every byte in its place, through large and small buffers by turns.
    let mut sp = Spent { check: true, ..Spent::default() };
    let got = http_get(b"/perf.bin", &mut ready, &mut sp).unwrap_or(0);
    Line::new().s("nettest: the download again: ").u(got as u64).s(" bytes, sum ").u(sp.sum as u64).say();
    // The other way: 1 MiB to the harness's sink, which checks it, then a quarter of that in small pieces.
    match upload(1 << 20, false) {
        Some(ms) => Line::new().s("perf: net.tcp.up ").u((1 << 20) / ms.max(1)).s(" KB/s").say(),
        None => { problems += 1; Line::new().s("perf: net.tcp.up: failed").say(); }
    }
    match upload(1 << 18, true) {
        Some(ms) => Line::new().s("nettest: uploading in 4 KB pieces: ").u((1 << 18) / ms.max(1)).s(" KB/s").say(),
        None => { problems += 1; Line::new().s("nettest: uploading in 4 KB pieces: failed").say(); }
    }
    Line::new().s("nettest: perf done, ").u(problems).s(" problems").say();
    if problems == 0 { 0 } else { 1 }
}

fn wait() -> i32 {
    let none = NetReady { conn: NetConn(0), read: false, write: false, gone: false };
    let mut out = [none; 8];
    match net_open("udp", "10.0.2.2", 7777) {
        Err(e) => { Line::new().s("nettest: open udp failed: ").s(e.text()).say(); ok("a wait on UDP works", false); }
        Ok(c) => {
            ok("looking (0 ms) with nothing to read answers 0 at once", net_wait(&[c], true, false, 0, &mut out) == Ok(0));
            let t0 = uptime_ms();
            let r = net_wait(&[c], true, false, 1500, &mut out);
            let took = uptime_ms() - t0;
            Line::new().s("nettest: wait with nothing to read took ").u(took).s(" ms").say();
            ok("a wait with nothing to read times out", r == Ok(0) && (1400..4000).contains(&took));
            ok("a UDP connection is writable at once", net_wait(&[c], false, true, 1000, &mut out) == Ok(1) && out[0].write && out[0].conn == c);
            let _ = net_send(c, b"wake");
            let t0 = uptime_ms();
            let r = net_wait(&[c], true, false, 5000, &mut out);
            let took = uptime_ms() - t0;
            Line::new().s("nettest: wait for the echo took ").u(took).s(" ms").say();
            ok("a wait wakes when a datagram arrives", r == Ok(1) && out[0].read && took < 2000);
            let mut b = [0u8; 64];
            ok("the datagram is there to receive", matches!(net_recv(c, &mut b), Ok((k, _)) if k > 0 && b[..k].ends_with(b"wake")));
            let _ = net_close(c);
            ok("a closed connection shows as gone", net_wait(&[c], true, false, 1000, &mut out) == Ok(1) && out[0].gone);
        }
    }
    match net_open("tcp", "10.0.2.2", 8080) {
        Err(e) => { Line::new().s("nettest: open tcp failed: ").s(e.text()).say(); ok("a wait on TCP works", false); }
        Ok(c) => {
            ok("a TCP connection becomes writable once open", net_wait(&[c], false, true, 5000, &mut out) == Ok(1) && out[0].write);
            let req = b"GET /hello.txt HTTP/1.0\r\nHost: 10.0.2.2\r\n\r\n";
            ok("the request is sent", net_send(c, req) == Ok(req.len()));
            let mut got = [0u8; 4096];
            let (mut n, mut waits, mut end) = (0, 0, false);
            while !end && waits < 20 {
                waits += 1;
                if net_wait(&[c], true, false, 5000, &mut out) != Ok(1) { break; }
                match net_recv(c, &mut got[n..]) { Ok((k, st)) => { n += k; end = matches!(st, NetState::Eof | NetState::Closed) || n == got.len(); } Err(_) => break }
            }
            let text = core::str::from_utf8(&got[..n]).unwrap_or("");
            Line::new().s("nettest: the answer took ").u(waits).s(" wait(s)").say();
            ok("waits carry a TCP answer to its end", end && text.contains("Hello from the host web server"));
            let _ = net_close(c);
        }
    }
    ok("more than 60 s is refused", net_wait(&[NetConn(1)], true, false, 60_001, &mut out) == Err(Errno::Inval));
    ok("waiting for neither is refused", net_wait(&[NetConn(1)], false, false, 10, &mut out) == Err(Errno::Inval));
    ok("an id never opened shows as gone", net_wait(&[NetConn(999_999)], true, true, 1000, &mut out) == Ok(1) && out[0].gone);
    say("nettest: wait done\n");
    0
}

fn dec_of(mut v: usize, b: &mut [u8; 20]) -> &[u8] {
    let mut at = b.len();
    loop { at -= 1; b[at] = b'0' + (v % 10) as u8; v /= 10; if v == 0 { break; } }
    &b[at..]
}

/// Options and the half-close (ABI 1.28). The sink answers `UPLOAD end` once it sees the end of what is sent, so an
/// answer shows that the end went out and that receiving went on after it.
fn options() -> i32 {
    match net_open("tcp", "10.0.2.2", 7778) {
        Err(e) => { Line::new().s("nettest: open tcp failed: ").s(e.text()).say(); ok("options on TCP work", false); }
        Ok(c) => {
            ok("the connection opens", wait_open(c, 10_000) == NetState::Open);
            ok("no delay, keep-alive and a time-out are taken", net_set(c, NetSet::NoDelay(true)).is_ok() && net_set(c, NetSet::KeepAlive(1)).is_ok() && net_set(c, NetSet::Timeout(3)).is_ok());
            ok("a time-out of 0 and one past the limit are refused", net_set(c, NetSet::Timeout(0)) == Err(Errno::Inval) && net_set(c, NetSet::Timeout(3601)) == Err(Errno::Inval));
            let sent = [&b"UPLOAD end\n"[..], &[pattern(0), pattern(1), pattern(2)], &[pattern(3), pattern(4)]].iter().all(|p| net_send(c, p) == Ok(p.len()));
            ok("small pieces are sent", sent);
            // Longer than the time-out with nothing to say: the far end answers the keep-alives, and the connection stays.
            // (The test asks `tasks io` meanwhile: 16 bytes sent.)
            sleep(8000);
            let mut b = [0u8; 128];
            ok("a quiet connection stays open past its time-out", net_recv(c, &mut b) == Ok((0, NetState::Open)));
            ok("finishing is taken", net_set(c, NetSet::Finish).is_ok());
            ok("nothing can be sent after it", net_send(c, b"more") == Err(Errno::Pipe));
            let none = NetReady { conn: c, read: false, write: false, gone: false };
            let (mut n, mut end) = (0, false);
            let t0 = uptime_ms();
            while !end && uptime_ms() - t0 < 10_000 {
                let _ = net_wait(&[c], true, false, 1000, &mut [none]);
                match net_recv(c, &mut b[n..]) { Ok((k, st)) => { n += k; end = st != NetState::Open; } Err(_) => break }
            }
            ok("the answer to the end arrives", b[..n].starts_with(b"got 5 in ") && b[..n].ends_with(b" whole\n"));
            let _ = net_close(c);
            ok("a closed connection takes no options", net_set(c, NetSet::NoDelay(true)) == Err(Errno::BadF));
        }
    }
    // No machine has this address: the time-out set here ends the attempt, not the 10 s.
    if let Ok(c) = net_open("tcp", "10.0.2.99", 9) {
        let t0 = uptime_ms();
        let set = net_set(c, NetSet::Timeout(1)).is_ok();
        while uptime_ms() - t0 < 9000 && matches!(net_recv(c, &mut [0; 8]), Ok((_, NetState::Opening))) { sleep(50); }
        let took = uptime_ms() - t0;
        Line::new().s("nettest: an attempt without an answer ended after ").u(took).s(" ms").say();
        ok("a shorter time-out ends an attempt", set && (900..8000).contains(&took));
        let _ = net_close(c);
    }
    if let Ok(c) = net_open("udp", "10.0.2.2", 7777) { ok("a UDP connection takes no options", net_set(c, NetSet::NoDelay(true)) == Err(Errno::Inval)); let _ = net_close(c); }
    say("nettest: options done\n");
    0
}

/// Whether a connection is refused by the package's list (`Acces`); any other outcome is the network's.
fn outside(proto: &str, host: &str, port: u16) -> bool {
    match net_open(proto, host, port) { Ok(c) => { let _ = net_close(c); false } Err(e) => e == Errno::Acces }
}

/// 0 not run, 1 good, 2 bad.
static FROM_THREAD: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
fn thread_try(_: u64) {
    let good = outside("udp", "10.0.2.3", 53) && !outside("tcp", "10.0.2.2", 8080);
    FROM_THREAD.store(if good { 1 } else { 2 }, core::sync::atomic::Ordering::SeqCst);
}

fn limits() -> i32 {
    ok("a listed host and port is reached", net_open("tcp", "10.0.2.2", 8080).map(|c| { let up = wait_open(c, 5000) == NetState::Open; let _ = net_close(c); up }) == Ok(true));
    ok("another port of it is refused", outside("tcp", "10.0.2.2", 7778) && outside("udp", "10.0.2.2", 7777));
    ok("another address is refused", outside("udp", "10.0.2.3", 53) && outside("tcp", "192.0.2.1", 8080));
    ok("a listed address written in another way is refused", outside("tcp", "010.0.2.2", 8080) && outside("tcp", "::ffff:10.0.2.2", 8080));
    ok("a name under a listed one passes the list", !outside("tcp", "a.hosts.test", 80));
    ok("the name itself and names like it are refused", outside("tcp", "hosts.test", 80) && outside("tcp", "badhosts.test", 80) && outside("tcp", "a.hosts.test.example", 80));
    ok("listening is refused", outside("tcp", "*", 8090) && outside("udp", "*", 8091));
    // The shell's `net` call would reach any host.
    let mut out = [0u8; 512];
    let n = call(b"\x73\0http\x0010.0.2.2\x008080\0/hello.txt", &mut out).min(out.len());
    ok("the shell's net call is refused", out[..n].windows(17).any(|w| w == b"outside the hosts"));
    if let Ok(p) = mem_grow(4) {
        let _ = thread(thread_try, 0, p, 4 * 4096);
        let t0 = uptime_ms();
        while FROM_THREAD.load(core::sync::atomic::Ordering::SeqCst) == 0 && uptime_ms() - t0 < 5000 { sleep(20); }
    }
    ok("a thread has the same limits and the same permission", FROM_THREAD.load(core::sync::atomic::Ordering::SeqCst) == 1);
    let child = spawn_with_args("escapekid", b"net\0").and_then(aurora_userland::wait);
    ok("a program it starts has the same limits", child.map(|c| c.1) == Ok(0));
    say("nettest: limits done\n");
    let _ = exec_with_args("escapekid", b"net\0exec\0");
    say("nettest: exec failed BAD\n");
    1
}

fn main() -> i32 {
    let mut ab = [0u8; 256];
    let block = args_into(&mut ab);
    let mut words = arg_block(block).0;
    match words.next() {
        Some("v6") => return v6(),
        Some("wait") => return wait(),
        Some("options") => return options(),
        Some("upload") => return if upload(words.next().and_then(|n| n.parse::<usize>().ok()).unwrap_or(65536), false).is_some() { 0 } else { 1 },
        Some("perf") => return perf(),
        Some("vpn") => return vpn(),
        Some("limits") => return limits(),
        _ => {}
    }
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
            // An answer buffer too small for what arrived: only what fits is taken, the rest comes later.
            let mut few = [NetReady { conn: c, read: false, write: false, gone: false }; 1];
            let _ = net_wait(&[c], true, false, 5000, &mut few);
            let mut id = [0u8; 20];
            let id = dec_of(c.0 as usize, &mut id);
            let mut ask = [0u8; 40];
            ask[0] = CALL_NET_RECV;
            ask[2..2 + id.len()].copy_from_slice(id);
            ask[3 + id.len()..7 + id.len()].copy_from_slice(b"4096");
            let mut small = [0u8; 200];
            let k = call(&ask[..7 + id.len()], &mut small);
            let at = small[..k].iter().position(|&b| b == 0).map_or(k, |z| z + 1);
            let nl = small[at..k].iter().position(|&b| b == b'\n').map_or(k, |e| at + e);
            let said = small[at..nl].split(|&b| b == b' ').nth(1).map_or(0, |w| w.iter().fold(0usize, |v, b| v * 10 + b.wrapping_sub(b'0') as usize));
            let there = k.saturating_sub(nl + 1);
            ok("a small answer buffer takes only what it holds", said > 0 && said == there);
            got[..there].copy_from_slice(&small[k - there..k]);
            n += there;
            let t0 = uptime_ms();
            while uptime_ms() - t0 < 5000 {
                match net_recv(c, &mut got[n..]) {
                    Ok((k, st)) => {
                        n += k; last = st;
                        if st == NetState::Eof || st == NetState::Closed || n == got.len() { break; }
                        if k == 0 { sleep(10); }
                    }
                    Err(_) => break,
                }
            }
            let text = core::str::from_utf8(&got[..n]).unwrap_or("");
            ok("the answer is an HTTP 200", text.starts_with("HTTP/1.") && text.contains(" 200") && text.contains("\r\n\r\n"));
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
    // Listening sockets (ABI 1.17): the test connects from the host through QEMU's forwarded ports.
    ok("a port below 1024 is the admin's", net_listen("tcp", 80).err() == Some(Errno::Acces));
    match (net_listen("tcp", 8090), net_listen("udp", 8091)) {
        (Ok(l), Ok(u)) => {
            ok("a second listener on the port is refused", net_listen("tcp", 8090).err() == Some(Errno::Exist));
            ok("a listener sends nothing", net_send(l, b"x").is_err());
            ok("nothing waits yet", matches!(net_accept(l), Ok(None)));
            ok("a UDP listener has no sender to answer yet", net_send(u, b"x").is_err());
            say("nettest: listening on tcp 8090 and udp 8091\n");
            let t0 = uptime_ms();
            let mut got = None;
            while got.is_none() && uptime_ms() - t0 < 30_000 {
                match net_accept(l) { Ok(Some(x)) => got = Some(x), Ok(None) => sleep(20), Err(_) => break }
            }
            match got {
                None => ok("a connection from the host is accepted", false),
                Some((c, peer)) => {
                    ok("a connection from the host is accepted", peer.addr == [10, 0, 2, 2] && peer.port != 0);
                    let mut line = [0u8; 64];
                    let mut n = 0;
                    let t0 = uptime_ms();
                    while !line[..n].contains(&b'\n') && n < line.len() && uptime_ms() - t0 < 5000 {
                        match net_recv(c, &mut line[n..]) { Ok((0, NetState::Open)) => sleep(10), Ok((k, NetState::Open)) => n += k, _ => break }
                    }
                    let word = line[..n].split(|&b| b == b'\n').next().unwrap_or(&[]);
                    ok("the host's line arrives", word == b"aurora");
                    let mut answer = [0u8; 80];
                    answer[..6].copy_from_slice(b"hello ");
                    answer[6..6 + word.len()].copy_from_slice(word);
                    let len = 6 + word.len();
                    answer[len] = b'\n';
                    ok("the answer is sent", net_send(c, &answer[..len + 1]) == Ok(len + 1));
                    let _ = net_close(c);
                }
            }
            let t0 = uptime_ms();
            let mut d = [0u8; 64];
            let mut from = None;
            let mut k = 0;
            while from.is_none() && uptime_ms() - t0 < 20_000 {
                match net_recv_from(u, &mut d) { Ok((n, _, Some(p))) if n > 0 => { from = Some(p); k = n; } Ok(_) => sleep(20), Err(_) => break }
            }
            ok("a datagram from anyone arrives with its sender", from.is_some_and(|p| p.addr == [10, 0, 2, 2]) && &d[..k] == b"ping");
            ok("the answer goes to the sender", net_send(u, b"pong") == Ok(4));
            let _ = net_close(l);
            let _ = net_close(u);
            ok("closing a listener frees the port", net_listen("tcp", 8090).map(net_close).is_ok());
        }
        _ => ok("listening sockets open", false),
    }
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
