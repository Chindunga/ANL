//! The far end of the QEMU `vpn` test: a WireGuard responder (boringtun, an implementation independent of the
//! guest's) on a UDP port of the host. Inside the tunnel it is 10.9.0.1: it answers ICMP echo requests, and once
//! the guest's handshake is done it pings the guest (10.9.0.2) until it answers. Web, echo and name services inside
//! the tunnel are in `inside.rs`. A ping to 198.51.100.99 makes the peer start a handshake of its own. Prints one line per event.
//!
//! `aurora-wgpeer <listen addr:port> <seconds>`; the keys are the test's fixed ones (never use them elsewhere).
mod inside;
use boringtun::noise::{Tunn, TunnResult};
use std::net::{SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

/// Test keys: the guest's private key is all 0x11 bytes, this peer's all 0x22.
const GUEST_PRIVATE: [u8; 32] = [0x11; 32];
const PEER_PRIVATE: [u8; 32] = [0x22; 32];
const ME: [u8; 4] = [10, 9, 0, 1];
const GUEST: [u8; 4] = [10, 9, 0, 2];

fn checksum(b: &[u8]) -> u16 {
    let mut s: u32 = b.chunks(2).map(|w| u16::from_be_bytes([w[0], *w.get(1).unwrap_or(&0)]) as u32).sum();
    while s >> 16 != 0 { s = (s & 0xffff) + (s >> 16); }
    !(s as u16)
}
/// An ICMP echo (request when `reply` is false) from `src` to `dst`.
fn echo(src: [u8; 4], dst: [u8; 4], reply: bool, ident: u16, seq: u16, data: &[u8]) -> Vec<u8> {
    let mut icmp = vec![if reply { 0 } else { 8 }, 0, 0, 0];
    icmp.extend_from_slice(&ident.to_be_bytes());
    icmp.extend_from_slice(&seq.to_be_bytes());
    icmp.extend_from_slice(data);
    let c = checksum(&icmp);
    icmp[2..4].copy_from_slice(&c.to_be_bytes());
    let len = 20 + icmp.len();
    let mut p = vec![0x45, 0, (len >> 8) as u8, len as u8, 0, 0, 0x40, 0, 64, 1, 0, 0];
    p.extend_from_slice(&src);
    p.extend_from_slice(&dst);
    let c = checksum(&p);
    p[10..12].copy_from_slice(&c.to_be_bytes());
    p.extend_from_slice(&icmp);
    p
}

/// Addresses that answer pings: the peer's own and the network behind it.
fn here(a: &[u8]) -> bool { a == ME || a[..3] == [198, 51, 100] }

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let listen: SocketAddr = args.get(1).map(String::as_str).unwrap_or("127.0.0.1:51820").parse().expect("listen address");
    let secs: u64 = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(120);
    let sock = UdpSocket::bind(listen).expect("bind");
    sock.set_read_timeout(Some(Duration::from_millis(5))).unwrap();
    let guest_public = x25519_dalek::PublicKey::from(&x25519_dalek::StaticSecret::from(GUEST_PRIVATE));
    let mut tun = Tunn::new(x25519_dalek::StaticSecret::from(PEER_PRIVATE), guest_public, None, None, 1, None);
    println!("wgpeer: listening on {listen} for {secs} s");
    let end = Instant::now() + Duration::from_secs(secs);
    let mut services = inside::Services::new();
    let (mut peer, mut buf, mut out) = (None::<SocketAddr>, vec![0u8; 65536], vec![0u8; 65536]);
    let (mut timers, mut again) = (Instant::now(), false);
    let (mut established, mut answered, mut next_ping, mut seq) = (false, false, Instant::now(), 0u16);
    while Instant::now() < end {
        match sock.recv_from(&mut buf) {
            Ok((n, from)) => {
                if peer != Some(from) { println!("wgpeer: datagram from {from}"); peer = Some(from); }
                let mut input = buf[..n].to_vec();
                loop {
                    match tun.decapsulate(Some(from.ip()), &input, &mut out) {
                        TunnResult::WriteToNetwork(d) => {
                            if d.first() == Some(&2) { println!("wgpeer: handshake response sent"); }
                            sock.send_to(d, from).unwrap();
                            input.clear();
                        }
                        TunnResult::WriteToTunnelV4(p, src) => {
                            let p = p.to_vec();
                            if !established { established = true; println!("wgpeer: session up with {from}"); }
                            if p.len() >= 28 && p[9] == 1 {
                                let (ihl, kind) = ((p[0] & 15) as usize * 4, p[20]);
                                let (ident, sq) = (u16::from_be_bytes([p[ihl + 4], p[ihl + 5]]), u16::from_be_bytes([p[ihl + 6], p[ihl + 7]]));
                                if kind == 8 && here(&p[16..20]) {
                                    println!("wgpeer: echo request from {src} inside the tunnel, answered");
                                    again |= p[19] == 99;
                                    let r = echo([p[16], p[17], p[18], p[19]], [p[12], p[13], p[14], p[15]], true, ident, sq, &p[ihl + 8..]);
                                    if let TunnResult::WriteToNetwork(d) = tun.encapsulate(&r, &mut out) { sock.send_to(d, from).unwrap(); }
                                } else if kind == 0 && src.octets() == GUEST {
                                    if !answered { println!("wgpeer: echo reply from {src} inside the tunnel (seq {sq})"); }
                                    answered = true;
                                }
                            } else { services.take(&p); }
                            break;
                        }
                        TunnResult::Done => break,
                        TunnResult::Err(e) => { println!("wgpeer: refused a datagram: {e:?}"); break; }
                        TunnResult::WriteToTunnelV6(p, _) => { services.take(p); break; }
                    }
                }
            }
            Err(_) => {}
        }
        if let Some(to) = peer {
            if Instant::now() >= timers {
                timers = Instant::now() + Duration::from_millis(100);
                if let TunnResult::WriteToNetwork(d) = tun.update_timers(&mut out) { sock.send_to(d, to).unwrap(); }
            }
            if std::mem::take(&mut again) {
                if let TunnResult::WriteToNetwork(d) = tun.format_handshake_initiation(&mut out, true) { println!("wgpeer: starts a handshake"); sock.send_to(d, to).unwrap(); }
            }
            services.step();
            while let Some(p) = services.next() { if let TunnResult::WriteToNetwork(d) = tun.encapsulate(&p, &mut out) { let _ = sock.send_to(d, to); } }
            // Ping the guest once a session is up, every second until it answers.
            if established && !answered && Instant::now() >= next_ping && seq < 20 {
                seq += 1;
                next_ping = Instant::now() + Duration::from_secs(1);
                let r = echo(ME, GUEST, false, 0x7770, seq, b"wgpeer ping");
                if let TunnResult::WriteToNetwork(d) = tun.encapsulate(&r, &mut out) { sock.send_to(d, to).unwrap(); }
            }
        }
    }
    println!("wgpeer: done (session {}, guest answered {})", established, answered);
}
