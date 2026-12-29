//! netd's TCP/IP stack: smoltcp with netd's features, sizes and sockets, against a hostile network. Checksums of
//! arriving frames are not looked at, so that changed frames get as far as good ones.
//! Input: steps, each an operation byte and its arguments (see `step`). Raw frames reach every parser; built TCP
//! segments follow the stack's own sequence numbers, so that connections open, carry data and break in odd places.
#![no_main]
use libfuzzer_sys::fuzz_target;
use smoltcp::iface::{Config, Interface, SocketHandle, SocketSet};
use smoltcp::phy::{Checksum, Device, DeviceCapabilities, Medium, RxToken, TxToken};
use smoltcp::socket::{dhcpv4, icmp, tcp, udp};
use smoltcp::time::{Duration, Instant};
use smoltcp::wire::{EthernetAddress, HardwareAddress, IpAddress, IpCidr, Ipv4Address, Ipv6Address};
use std::collections::VecDeque;

/// As in netd (`ipc::FRAME_MAX`, `BURST`).
const FRAME_MAX: usize = 1514;
const BURST: usize = 16;
const ME: [u8; 6] = [2, 0, 0, 0, 0, 1];
const PEER: [u8; 6] = [2, 0, 0, 0, 0, 2];
const MY4: [u8; 4] = [10, 0, 2, 15];
const PEER4: [u8; 4] = [10, 0, 2, 2];
const LISTEN: u16 = 80;
const REMOTE: u16 = 4000;
const LOCAL: u16 = 49_200;

#[derive(Default)]
struct Wire { rx: VecDeque<Vec<u8>>, sent: Vec<Vec<u8>> }
struct Rx(Vec<u8>);
struct Tx<'a>(&'a mut Vec<Vec<u8>>);
impl RxToken for Rx { fn consume<R, F: FnOnce(&[u8]) -> R>(self, f: F) -> R { f(&self.0) } }
impl TxToken for Tx<'_> {
    fn consume<R, F: FnOnce(&mut [u8]) -> R>(self, len: usize, f: F) -> R { let mut b = vec![0; len]; let r = f(&mut b); self.0.push(b); r }
}
impl Device for Wire {
    type RxToken<'a> = Rx;
    type TxToken<'a> = Tx<'a>;
    fn receive(&mut self, _: Instant) -> Option<(Rx, Tx<'_>)> { let f = self.rx.pop_front()?; Some((Rx(f), Tx(&mut self.sent))) }
    // The adapter's ring is full after a while, as netd's is.
    fn transmit(&mut self, _: Instant) -> Option<Tx<'_>> { (self.sent.len() < 64).then_some(Tx(&mut self.sent)) }
    fn capabilities(&self) -> DeviceCapabilities {
        let mut c = DeviceCapabilities::default();
        c.medium = Medium::Ethernet;
        c.max_transmission_unit = FRAME_MAX;
        c.max_burst_size = Some(BURST);
        for x in [&mut c.checksum.ipv4, &mut c.checksum.udp, &mut c.checksum.tcp, &mut c.checksum.icmpv4, &mut c.checksum.icmpv6] { *x = Checksum::Tx; }
        c
    }
}

struct Stack {
    wire: Wire, iface: Interface, set: SocketSet<'static>, now: i64,
    tcp: [SocketHandle; 2], udp: SocketHandle, dhcp: SocketHandle, ping: SocketHandle,
    /// What the peer would send next on each connection, and the stack's latest sequence number seen there.
    seq: [u32; 2], ack: [u32; 2],
}

/// An Ethernet frame with an IPv4 packet from the peer.
fn ipv4(proto: u8, body: &[u8]) -> Vec<u8> {
    let mut f = [&ME[..], &PEER, &[8, 0, 0x45, 0]].concat();
    f.extend(((20 + body.len()) as u16).to_be_bytes());
    f.extend([0, 1, 0, 0, 64, proto, 0, 0]);
    f.extend([PEER4, MY4].concat());
    f.extend(body);
    f
}

impl Stack {
    fn new() -> Stack {
        let mut wire = Wire::default();
        let mut cfg = Config::new(HardwareAddress::Ethernet(EthernetAddress(ME)));
        cfg.random_seed = 7;
        let mut iface = Interface::new(cfg, &mut wire, Instant::from_millis(0));
        let ll = Ipv6Address::new(0xfe80, 0, 0, 0, 0, 0xff, 0xfe00, 1);
        iface.update_ip_addrs(|a| {
            let _ = a.push(IpCidr::new(IpAddress::Ipv4(Ipv4Address::from(MY4)), 24));
            let _ = a.push(IpCidr::new(IpAddress::Ipv6(ll), 64));
        });
        let _ = iface.routes_mut().add_default_ipv4_route(Ipv4Address::from(PEER4));
        let mut set = SocketSet::new(Vec::new());
        let sock = || tcp::Socket::new(tcp::SocketBuffer::new(vec![0; 65535]), tcp::SocketBuffer::new(vec![0; 32768]));
        let mut l = sock();
        l.listen(LISTEN).unwrap();
        let mut c = sock();
        c.set_timeout(Some(Duration::from_millis(20_000)));
        c.connect(iface.context(), (IpAddress::Ipv4(Ipv4Address::from(PEER4)), REMOTE), LOCAL).unwrap();
        let mk = || udp::PacketBuffer::new(vec![udp::PacketMetadata::EMPTY; 16], vec![0; 32768]);
        let mut u = udp::Socket::new(mk(), mk());
        u.bind(5000).unwrap();
        let mk = || icmp::PacketBuffer::new(vec![icmp::PacketMetadata::EMPTY; 4], vec![0; 1024]);
        let mut p = icmp::Socket::new(mk(), mk());
        p.bind(icmp::Endpoint::Ident(7)).unwrap();
        let tcp = [set.add(l), set.add(c)];
        let (udp, dhcp, ping) = (set.add(u), set.add(dhcpv4::Socket::new()), set.add(p));
        let mut s = Stack { wire, iface, set, now: 0, tcp, udp, dhcp, ping, seq: [1000; 2], ack: [0; 2] };
        // The peer asks for our address, so that the stack knows its own.
        s.arrive([&[0xFF; 6][..], &PEER, &[8, 6, 0, 1, 8, 0, 6, 4, 0, 1], &PEER, &PEER4, &[0; 6], &MY4].concat());
        s
    }

    /// A frame comes in, past what netd looks at first.
    fn arrive(&mut self, mut f: Vec<u8>) {
        if !matches!(f.get(12..14), Some([8, 0] | [0x86, 0xDD])) || netproto::tcp::fit(&mut f[14..]) { self.wire.rx.push_back(f); }
        self.poll();
    }

    /// Lets the stack work once; how many frames it sent.
    fn poll(&mut self) -> usize {
        let t = Instant::from_millis(self.now);
        self.iface.poll(t, &mut self.wire, &mut self.set);
        let _ = self.iface.poll_delay(t, &self.set);
        let sent = std::mem::take(&mut self.wire.sent);
        for f in &sent {
            // What it sends is whole and fits the adapter, whatever came in.
            assert!((14..=FRAME_MAX).contains(&f.len()), "a frame of {} bytes", f.len());
            if f[12..14] == [8, 0] {
                let len = u16::from_be_bytes([f[16], f[17]]) as usize;
                assert!(len >= 20 && 14 + len <= f.len(), "an IPv4 length of {} in {}", len, f.len());
                if f[23] == 6 && f[20] & 0x1F == 0 && f[21] == 0 && f.len() >= 54 {
                    let k = usize::from(u16::from_be_bytes([f[34], f[35]]) != LISTEN);
                    self.ack[k] = u32::from_be_bytes([f[38], f[39], f[40], f[41]]);
                }
            }
        }
        sent.len()
    }

    /// One step of the input; None when it is used up.
    fn step(&mut self, b: &mut &[u8]) -> Option<()> {
        fn take<'a>(b: &mut &'a [u8], n: usize) -> &'a [u8] { let (x, rest) = b.split_at(n.min(b.len())); *b = rest; x }
        let (&op, rest) = b.split_first()?;
        *b = rest;
        let k = usize::from(op & 0x80 != 0);
        match op & 0x0F {
            // A frame as it is, after its length.
            0 | 1 => {
                let n = take(b, 2);
                if n.len() < 2 { return None; }
                let f = take(b, u16::from_le_bytes([n[0], n[1]]) as usize % (FRAME_MAX + 1));
                self.arrive(f.to_vec());
            }
            // A TCP segment for one of the connections: flags, how far off its numbers are, window, options, data.
            2..=6 => {
                let a = take(b, 6);
                if a.len() < 6 { return None; }
                let (flags, off, back) = (a[0], a[1] as i8, a[2] as i8);
                let opts = take(b, (a[4] as usize & 0x0F) * 4).to_vec();
                let data = vec![a[5]; if op & 0x40 != 0 { 1400 } else { a[5] as usize & 0x3F }];
                let (src, dst) = if k == 0 { (5555u16, LISTEN) } else { (REMOTE, LOCAL) };
                let seq = self.seq[k].wrapping_add(off as i32 as u32);
                let ack = self.ack[k].wrapping_add(1).wrapping_add(back as i32 as u32);
                let mut t = [src.to_be_bytes(), dst.to_be_bytes()].concat();
                t.extend([seq.to_be_bytes(), ack.to_be_bytes()].concat());
                let words = 5 + opts.len().div_ceil(4);
                t.extend([(words as u8) << 4, flags]);
                t.extend(u16::from_be_bytes([a[3], a[3]]).to_be_bytes());
                t.extend([0; 4]);
                t.extend(&opts);
                t.resize(words * 4, 0);
                t.extend(&data);
                // SYN and FIN take a number each. The peer goes on from what it sent, right or wrong.
                self.seq[k] = seq.wrapping_add(data.len() as u32 + u32::from(flags & 1 != 0) + u32::from(flags & 2 != 0));
                self.arrive(ipv4(6, &t));
            }
            // Time passes: a little, or up to half a minute.
            7 | 8 => { let n = *take(b, 1).first()? as i64; self.now += if op & 0x40 != 0 { n * 120 } else { n }; self.poll(); }
            // What programs do.
            9 => { let n = *take(b, 1).first()? as usize * 64; let _ = self.set.get_mut::<tcp::Socket>(self.tcp[k]).send_slice(&vec![b'x'; n]); self.poll(); }
            10 => { let n = *take(b, 1).first()? as usize * 256; let _ = self.set.get_mut::<tcp::Socket>(self.tcp[k]).recv(|d| (d.len().min(n), ())); self.poll(); }
            11 => { let s = self.set.get_mut::<tcp::Socket>(self.tcp[k]); if op & 0x40 != 0 { s.abort() } else { s.close() } self.poll(); }
            12 => {
                let n = *take(b, 1).first()?;
                let s = self.set.get_mut::<tcp::Socket>(self.tcp[k]);
                s.set_nagle_enabled(n & 1 == 0);
                s.set_keep_alive((n & 2 != 0).then(|| Duration::from_millis(1000)));
                if n & 4 != 0 { s.set_timeout(Some(Duration::from_millis(1 + n as u64 * 20))); }
                self.poll();
            }
            // Datagrams, long ones in fragments (netd sends up to 8 KiB).
            13 => {
                let n = *take(b, 1).first()? as usize * 32;
                let to = (IpAddress::Ipv4(Ipv4Address::from(PEER4)), 53);
                let s = self.set.get_mut::<udp::Socket>(self.udp);
                let _ = s.send_slice(&vec![0; n], to);
                while s.recv().is_ok() {}
                let p = self.set.get_mut::<icmp::Socket>(self.ping);
                while p.recv().is_ok() {}
                self.poll();
            }
            // A UDP datagram to one of our ports (the DHCP client's too), so that its body is all there is to find.
            14 => {
                let n = take(b, 2);
                if n.len() < 2 { return None; }
                let body = take(b, u16::from_le_bytes([n[0], n[1]]) as usize % 1400);
                let (src, dst) = if k == 0 { (53u16, 5000u16) } else { (67, 68) };
                let u = [&src.to_be_bytes()[..], &dst.to_be_bytes(), &((8 + body.len()) as u16).to_be_bytes(), &[0, 0], body].concat();
                self.arrive(ipv4(17, &u));
                if let Some(dhcpv4::Event::Configured(c)) = self.set.get_mut::<dhcpv4::Socket>(self.dhcp).poll() {
                    // As netd applies a lease.
                    if let Some(r) = c.router { let _ = self.iface.routes_mut().add_default_ipv4_route(r); }
                    self.iface.update_ip_addrs(|a| if let Some(x) = a.iter_mut().find(|x| matches!(x.address(), IpAddress::Ipv4(_))) { *x = IpCidr::Ipv4(c.address); });
                }
            }
            _ => {
                // A connection that ended listens again, as netd's listeners do.
                let s = self.set.get_mut::<tcp::Socket>(self.tcp[0]);
                if !s.is_open() { let _ = s.listen(LISTEN); }
                self.poll();
            }
        }
        Some(())
    }
}

fuzz_target!(|data: &[u8]| {
    let (mut s, mut b) = (Stack::new(), data);
    for _ in 0..512 { if s.step(&mut b).is_none() { break; } }
    // Whatever happened, the stack comes to rest: nothing arrives and no time passes, so it stops sending. It sends one packet
    // of a connection at a time, with at least the smallest segment in it, until all that waits is sent.
    let most = s.tcp.map(|t| s.set.get::<tcp::Socket>(t).send_queue().div_ceil(usize::from(netproto::tcp::MSS_MIN))).iter().sum::<usize>() + 100;
    assert!((0..most).any(|_| s.poll() == 0), "it never stops sending");
});
