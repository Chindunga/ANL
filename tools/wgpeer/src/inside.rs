//! What the peer offers inside the tunnel, at 10.9.0.1 and fd09::1, and for the web server at any address of the
//! networks behind it: `/small` and `/big` (1 MiB) over HTTP, a UDP echo on port 7777, and a name server on port 53
//! that knows `inside.vpn.invalid`. The datagram `call` to the echo port makes the peer connect back to its sender:
//! TCP port 8090 and UDP port 8091 get `knock` each, port 80 a web request, and what they answer is printed.
use smoltcp::iface::{Config, Interface, SocketHandle, SocketSet};
use smoltcp::phy::{self, DeviceCapabilities, Medium};
use smoltcp::socket::{tcp, udp};
use smoltcp::time::Instant;
use smoltcp::wire::{HardwareAddress, IpAddress, IpCidr, IpEndpoint, Ipv4Address, Ipv6Address};
use std::collections::VecDeque;

/// IP packets to the services and from them.
#[derive(Default)]
struct Queue { rx: VecDeque<Vec<u8>>, tx: VecDeque<Vec<u8>> }
struct Rx(Vec<u8>);
struct Tx<'a>(&'a mut VecDeque<Vec<u8>>);
impl phy::RxToken for Rx { fn consume<R, F: FnOnce(&[u8]) -> R>(self, f: F) -> R { f(&self.0) } }
impl phy::TxToken for Tx<'_> { fn consume<R, F: FnOnce(&mut [u8]) -> R>(self, len: usize, f: F) -> R { let mut b = vec![0; len]; let r = f(&mut b); self.0.push_back(b); r } }
impl phy::Device for Queue {
    type RxToken<'a> = Rx;
    type TxToken<'a> = Tx<'a>;
    fn receive(&mut self, _: Instant) -> Option<(Rx, Tx<'_>)> { let p = self.rx.pop_front()?; Some((Rx(p), Tx(&mut self.tx))) }
    fn transmit(&mut self, _: Instant) -> Option<Tx<'_>> { (self.tx.len() < 256).then_some(Tx(&mut self.tx)) }
    fn capabilities(&self) -> DeviceCapabilities { let mut c = DeviceCapabilities::default(); c.medium = Medium::Ip; c.max_transmission_unit = 1420; c }
}

struct Web { h: SocketHandle, req: Vec<u8>, out: Vec<u8>, sent: usize }

pub struct Services {
    dev: Queue,
    iface: Interface,
    set: SocketSet<'static>,
    web: Vec<Web>,
    echo: SocketHandle,
    names: SocketHandle,
    /// The connections back to the guest: each TCP socket with its port and what it still has to say; and the UDP one.
    calls: Vec<(SocketHandle, u16, &'static [u8])>,
    knock: SocketHandle,
}

/// The byte at `i` of `/big`: what `nettest` sums up.
pub fn big(i: usize) -> u8 { (i * 7 + i / 251) as u8 }
fn udp_socket(port: u16) -> udp::Socket<'static> {
    let mk = || udp::PacketBuffer::new(vec![udp::PacketMetadata::EMPTY; 16], vec![0; 32768]);
    let mut s = udp::Socket::new(mk(), mk());
    s.bind(port).unwrap();
    s
}
fn tcp_socket() -> tcp::Socket<'static> { tcp::Socket::new(tcp::SocketBuffer::new(vec![0; 65535]), tcp::SocketBuffer::new(vec![0; 262_144])) }

/// The answer to a DNS question for one name, IPv4 or IPv6; any other name does not exist.
fn dns(q: &[u8]) -> Option<(String, Vec<u8>)> {
    let (mut at, mut name) = (12, Vec::new());
    loop {
        let n = *q.get(at)? as usize;
        at += 1;
        if n == 0 { break; }
        name.push(String::from_utf8_lossy(q.get(at..at + n)?).to_lowercase());
        at += n;
    }
    let kind = u16::from_be_bytes(q.get(at..at + 2)?.try_into().ok()?);
    let name = name.join(".");
    let data: Option<Vec<u8>> = match (name.as_str(), kind) {
        ("inside.vpn.invalid", 1) => Some(vec![10, 9, 0, 1]),
        ("inside.vpn.invalid", 28) => Some(Ipv6Address::new(0xfd09, 0, 0, 0, 0, 0, 0, 1).octets().to_vec()),
        _ => None,
    };
    let mut r = q[..2].to_vec();
    r.extend_from_slice(&[0x81, if name == "inside.vpn.invalid" { 0x80 } else { 0x83 }, 0, 1, 0, data.is_some() as u8, 0, 0, 0, 0]);
    r.extend_from_slice(q.get(12..at + 4)?);
    if let Some(d) = data {
        r.extend_from_slice(&[0xc0, 12]);
        r.extend_from_slice(&kind.to_be_bytes());
        r.extend_from_slice(&[0, 1, 0, 0, 0, 60, 0, d.len() as u8]);
        r.extend_from_slice(&d);
    }
    Some((name, r))
}

impl Services {
    pub fn new() -> Services {
        let mut dev = Queue::default();
        let mut iface = Interface::new(Config::new(HardwareAddress::Ip), &mut dev, Instant::now());
        let (four, six) = (Ipv4Address::new(10, 9, 0, 1), Ipv6Address::new(0xfd09, 0, 0, 0, 0, 0, 0, 1));
        iface.update_ip_addrs(|a| { a.push(IpCidr::new(IpAddress::Ipv4(four), 24)).unwrap(); a.push(IpCidr::new(IpAddress::Ipv6(six), 64)).unwrap(); });
        // Every address behind the peer is answered here.
        iface.routes_mut().add_default_ipv4_route(four).unwrap();
        iface.routes_mut().add_default_ipv6_route(six).unwrap();
        iface.set_any_ip(true);
        let mut set = SocketSet::new(Vec::new());
        let web = (0..4).map(|_| Web { h: set.add(tcp_socket()), req: Vec::new(), out: Vec::new(), sent: 0 }).collect();
        let (echo, names, knock) = (set.add(udp_socket(7777)), set.add(udp_socket(53)), set.add(udp_socket(7778)));
        Services { dev, iface, set, web, echo, names, calls: Vec::new(), knock }
    }

    /// A packet out of the tunnel.
    pub fn take(&mut self, p: &[u8]) { self.dev.rx.push_back(p.to_vec()); }
    /// The next packet into the tunnel.
    pub fn next(&mut self) -> Option<Vec<u8>> { self.dev.tx.pop_front() }

    pub fn step(&mut self) {
        self.iface.poll(Instant::now(), &mut self.dev, &mut self.set);
        for w in &mut self.web {
            let s = self.set.get_mut::<tcp::Socket>(w.h);
            if !s.is_open() { s.listen(80).unwrap(); (w.req, w.out, w.sent) = (Vec::new(), Vec::new(), 0); }
            while w.out.is_empty() && s.can_recv() { s.recv(|b| { w.req.extend_from_slice(b); (b.len(), ()) }).unwrap(); }
            if w.out.is_empty() && w.req.windows(4).any(|x| x == b"\r\n\r\n") {
                let line = String::from_utf8_lossy(&w.req).lines().next().unwrap_or("").to_string();
                let body = match line.split(' ').nth(1) {
                    Some("/small") => b"Hello from inside the tunnel\n".to_vec(),
                    Some("/big") => (0..1 << 20).map(big).collect(),
                    _ => Vec::new(),
                };
                println!("wgpeer: web request {:?} to {}", line, s.local_endpoint().map(|e| e.addr.to_string()).unwrap_or_default());
                w.out = format!("HTTP/1.0 200 OK\r\nContent-Length: {}\r\n\r\n", body.len()).into_bytes();
                w.out.extend(body);
            }
            if w.sent < w.out.len() && s.can_send() { w.sent += s.send_slice(&w.out[w.sent..]).unwrap(); }
            if !w.out.is_empty() && w.sent == w.out.len() { s.close(); }
        }
        let mut from = None;
        let s = self.set.get_mut::<udp::Socket>(self.echo);
        while let Ok((d, m)) = s.recv() {
            let d = d.to_vec();
            if d == b"call" { from = Some(m.endpoint.addr); } else { let _ = s.send_slice(&d, m); }
        }
        if let Some(a) = from {
            println!("wgpeer: asked to call {a}");
            for (port, say) in [(8090, &b"knock"[..]), (80, b"GET /welcome.txt HTTP/1.0\r\n\r\n")] {
                let h = self.set.add(tcp_socket());
                self.set.get_mut::<tcp::Socket>(h).connect(self.iface.context(), IpEndpoint::new(a, port), 40_000 + port).unwrap();
                self.calls.push((h, port, say));
            }
            self.set.get_mut::<udp::Socket>(self.knock).send_slice(b"knock", IpEndpoint::new(a, 8091)).unwrap();
        }
        let s = self.set.get_mut::<udp::Socket>(self.names);
        while let Ok((d, m)) = s.recv() {
            let Some((name, r)) = dns(d) else { continue };
            println!("wgpeer: asked for the name {name}");
            let _ = s.send_slice(&r, m);
        }
        let s = self.set.get_mut::<udp::Socket>(self.knock);
        while let Ok((d, m)) = s.recv() { println!("wgpeer: the guest's UDP port {} answered {:?}", m.endpoint.port, String::from_utf8_lossy(d)); }
        let set = &mut self.set;
        self.calls.retain_mut(|(h, port, say)| {
            let s = set.get_mut::<tcp::Socket>(*h);
            if s.can_send() && !say.is_empty() { s.send_slice(say).unwrap(); *say = b""; }
            if s.can_recv() {
                let d = s.recv(|b| (b.len(), b.to_vec())).unwrap();
                println!("wgpeer: the guest's TCP port {port} answered {:?}", String::from_utf8_lossy(&d).lines().next().unwrap_or(""));
                s.close();
            }
            let open = s.is_open();
            if !open { set.remove(*h); }
            open
        });
        self.iface.poll(Instant::now(), &mut self.dev, &mut self.set);
    }
}
