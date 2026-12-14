//! The network stack: smoltcp 0.12 (open source, BSD-0) on top of the e1000
//! driver. smoltcp does ARP, IPv4, the DHCP client, ICMP, UDP, DNS and TCP
//! (retransmission, congestion control, window scaling, several connections
//! at once). This file is the glue: a `phy::Device` for the e1000, a clock
//! from the PIT tick count, blocking helpers for the shell, and a small
//! HTTP/1.0 server that publishes `/public` read-only.
use super::nic::{ip_str, UserNic};
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::Ordering;
use smoltcp::iface::{Config, Interface, SocketHandle, SocketSet};
use smoltcp::phy::{self, ChecksumCapabilities, DeviceCapabilities, Medium};
use smoltcp::socket::{dhcpv4, dns, icmp, tcp, udp};
use smoltcp::time::{Duration, Instant};
use smoltcp::wire::{DhcpRepr, DnsQueryType, EthernetAddress, HardwareAddress, Icmpv4Packet, Icmpv4Repr, IpAddress, IpCidr, Ipv4Address};

fn ticks() -> u64 { crate::arch::idt::TICKS.load(Ordering::Relaxed) }
fn now() -> Instant { Instant::from_millis((ticks() * 10) as i64) }
fn v4(a: [u8; 4]) -> IpAddress { IpAddress::Ipv4(Ipv4Address::from(a)) }
fn oct(a: Ipv4Address) -> [u8; 4] { a.octets() }

// ---------------------------------------------------------------- firewall
/// What a rule matches.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Proto { Tcp, Udp, Icmp, Any }

/// One inbound rule. Without a port it covers ports below `EPHEMERAL` (and all of ICMP), so replies to this
/// machine's own connections, which arrive on its ephemeral ports, still pass.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Rule { pub allow: bool, pub proto: Proto, pub port: Option<u16> }

pub const EPHEMERAL: u16 = 49152;
const FW_RULES: usize = 32;

/// Inbound IPv4 filter, applied to every frame before smoltcp sees it. Rules are tried in order; the first that
/// matches decides; with none matching the frame passes. ARP and non-IPv4 frames always pass.
#[derive(Default)]
pub struct Firewall { pub rules: Vec<Rule>, pub passed: u64, pub dropped: u64, pub log: Vec<String>, logged_at: u64, quiet: u64 }

impl Firewall {
    /// (protocol, source, destination port) of an IPv4 frame, or None for frames the firewall does not judge.
    fn classify(f: &[u8]) -> Option<(Proto, [u8; 4], Option<u16>)> {
        if f.len() < 34 || f[12..14] != [0x08, 0x00] { return None; }
        let ip = &f[14..];
        let ihl = ((ip[0] & 0xF) as usize) * 4;
        if ip[0] >> 4 != 4 || ihl < 20 || ip.len() < ihl { return None; }
        let src = [ip[12], ip[13], ip[14], ip[15]];
        let first = u16::from_be_bytes([ip[6], ip[7]]) & 0x1FFF == 0;
        let port = |t: &[u8]| if first && t.len() >= 4 { Some(u16::from_be_bytes([t[2], t[3]])) } else { None };
        Some(match ip[9] {
            1 => (Proto::Icmp, src, None),
            6 => (Proto::Tcp, src, port(&ip[ihl..])),
            17 => (Proto::Udp, src, port(&ip[ihl..])),
            _ => (Proto::Any, src, None),
        })
    }

    /// Whether `rule` covers a packet.
    pub fn matches(rule: &Rule, proto: Proto, port: Option<u16>) -> bool {
        if rule.proto != Proto::Any && rule.proto != proto { return false; }
        match (rule.port, port) {
            (Some(p), Some(d)) => p == d,
            (Some(_), None) => false,
            (None, Some(d)) => d < EPHEMERAL,
            (None, None) => true,
        }
    }

    /// True if the frame may go to the stack.
    pub fn admit(&mut self, f: &[u8]) -> bool {
        let Some((proto, src, port)) = Self::classify(f) else { self.passed += 1; return true };
        let allow = self.rules.iter().find(|r| Self::matches(r, proto, port)).is_none_or(|r| r.allow);
        if allow { self.passed += 1; return true; }
        self.dropped += 1;
        // At most one log line a second; the rest are counted.
        let t = ticks();
        if t >= self.logged_at + 100 || self.logged_at == 0 {
            let more = if self.quiet > 0 { format!(" ({} more dropped since the last line)", self.quiet) } else { String::new() };
            self.log.push(format!("firewall: dropped {} from {}{}{}", name(proto), ip_str(&src), port.map(|p| format!(" to port {}", p)).unwrap_or_default(), more));
            self.logged_at = t;
            self.quiet = 0;
        } else { self.quiet += 1; }
        false
    }

    /// Adds a rule in front of the others (the newest decides). False if the list is full.
    pub fn add(&mut self, r: Rule) -> bool {
        self.rules.retain(|x| (x.proto, x.port) != (r.proto, r.port));
        if self.rules.len() >= FW_RULES { return false; }
        self.rules.insert(0, r);
        true
    }
}

pub fn name(p: Proto) -> &'static str { match p { Proto::Tcp => "tcp", Proto::Udp => "udp", Proto::Icmp => "icmp", Proto::Any => "any" } }
pub fn parse_proto(s: &str) -> Option<Proto> { match s { "tcp" => Some(Proto::Tcp), "udp" => Some(Proto::Udp), "icmp" => Some(Proto::Icmp), "any" => Some(Proto::Any), _ => None } }

// ---------------------------------------------------------------- phy glue
struct Phy<'a>(&'a mut UserNic, &'a mut Firewall);
struct Rx(Vec<u8>);
struct Tx<'a>(&'a mut UserNic);

impl phy::RxToken for Rx {
    fn consume<R, F: FnOnce(&[u8]) -> R>(self, f: F) -> R { f(&self.0) }
}
impl phy::TxToken for Tx<'_> {
    fn consume<R, F: FnOnce(&mut [u8]) -> R>(self, len: usize, f: F) -> R {
        let mut b = vec![0u8; len];
        let r = f(&mut b);
        self.0.send(&b);
        r
    }
}
impl phy::Device for Phy<'_> {
    type RxToken<'b> = Rx where Self: 'b;
    type TxToken<'b> = Tx<'b> where Self: 'b;
    fn receive(&mut self, _: Instant) -> Option<(Rx, Tx<'_>)> {
        loop {
            let p = self.0.recv()?;
            if self.1.admit(&p) { return Some((Rx(p), Tx(&mut *self.0))); }
        }
    }
    fn transmit(&mut self, _: Instant) -> Option<Tx<'_>> { Some(Tx(&mut *self.0)) }
    fn capabilities(&self) -> DeviceCapabilities {
        let mut c = DeviceCapabilities::default();
        c.medium = Medium::Ethernet;
        c.max_transmission_unit = 1514;
        c.max_burst_size = Some(1);
        c
    }
}

/// Answer from a DNS lookup.
pub struct Dns { pub addrs: Vec<[u8; 4]>, pub ms: u64, /// Seconds left in the cache, when the answer came from it.
    pub cached: Option<u64> }

/// Answers are kept this long (smoltcp does not pass the records' TTL on), for up to `DNS_CACHE` names.
/// A name that was not found is remembered for `DNS_NEGATIVE_S`.
pub const DNS_TTL_S: u64 = 60;
const DNS_NEGATIVE_S: u64 = 10;
const DNS_CACHE: usize = 32;
struct Cached { name: String, addrs: Vec<[u8; 4]>, until: u64 }

/// HTTP server connection slot.
struct Conn { h: SocketHandle, req: Vec<u8>, out: Vec<u8>, sent: usize, closing: bool, peer: String }
pub struct Server { pub port: u16, conns: Vec<Conn>, pub hits: u64, pub log: Vec<String> }
/// What the file callback returns for a request path: status, content type, body.
pub type Reply = (u16, &'static str, Vec<u8>);

pub struct Net {
    pub nic: UserNic,
    iface: Interface,
    sockets: SocketSet<'static>,
    dhcp: SocketHandle,
    dns: Option<SocketHandle>,
    pub ip: [u8; 4], pub prefix: u8, pub router: [u8; 4], pub dns_server: [u8; 4], pub server: [u8; 4],
    pub lease: Option<u32>,
    pub events: Vec<String>,
    pub serve: Option<Server>,
    pub firewall: Firewall,
    dns_cache: Vec<Cached>, dns_hits: u64, dns_misses: u64,
    next_port: u16,
}

impl Net {
    pub fn new(mut nic: UserNic) -> Net {
        let mut cfg = Config::new(HardwareAddress::Ethernet(EthernetAddress(nic.mac)));
        cfg.random_seed = aurora_crypto::rng::u64();
        let mut firewall = Firewall::default();
        let iface = Interface::new(cfg, &mut Phy(&mut nic, &mut firewall), now());
        let mut sockets = SocketSet::new(Vec::new());
        let dhcp = sockets.add(dhcpv4::Socket::new());
        Net { nic, iface, sockets, dhcp, dns: None, ip: [0; 4], prefix: 0, router: [0; 4], dns_server: [0; 4], server: [0; 4],
              lease: None, events: Vec::new(), serve: None, firewall, dns_cache: Vec::new(), dns_hits: 0, dns_misses: 0, next_port: 49152 + (ticks() as u16 & 0x3FFF) }
    }

    fn port(&mut self) -> u16 { self.next_port = if self.next_port >= 65000 { 49152 } else { self.next_port + 1 }; self.next_port }

    /// Runs smoltcp once: moves frames between the e1000 and the sockets and
    /// applies DHCP configuration changes.
    pub fn poll(&mut self) {
        let t = now();
        self.iface.poll(t, &mut Phy(&mut self.nic, &mut self.firewall), &mut self.sockets);
        let ev = match self.sockets.get_mut::<dhcpv4::Socket>(self.dhcp).poll() {
            None => None,
            Some(dhcpv4::Event::Deconfigured) => Some(None),
            Some(dhcpv4::Event::Configured(c)) => {
                let lease = c.packet.as_ref().and_then(|p| DhcpRepr::parse(p).ok()).and_then(|r| r.lease_duration);
                Some(Some((c.address, c.router, c.dns_servers.first().copied(), c.server.address, lease)))
            }
        };
        match ev {
            None => {}
            Some(None) => {
                self.iface.update_ip_addrs(|a| a.clear());
                self.iface.routes_mut().remove_default_ipv4_route();
                if self.ip != [0; 4] { self.events.push(String::from("dhcp: lease lost")); }
                self.ip = [0; 4];
            }
            Some(Some((addr, router, dns, server, lease))) => {
                self.iface.update_ip_addrs(|a| { a.clear(); let _ = a.push(IpCidr::Ipv4(addr)); });
                match router { Some(r) => { let _ = self.iface.routes_mut().add_default_ipv4_route(r); } None => { self.iface.routes_mut().remove_default_ipv4_route(); } }
                self.ip = oct(addr.address()); self.prefix = addr.prefix_len();
                self.router = router.map(oct).unwrap_or([0; 4]);
                self.dns_server = dns.map(oct).unwrap_or([0; 4]);
                self.server = oct(server); self.lease = lease;
                if let Some(d) = dns {
                    let servers = [IpAddress::Ipv4(d)];
                    match self.dns {
                        Some(h) => self.sockets.get_mut::<dns::Socket>(h).update_servers(&servers),
                        None => self.dns = Some(self.sockets.add(dns::Socket::new(&servers, vec![None, None, None, None]))),
                    }
                }
                self.events.push(format!("dhcp: lease {}/{} from {}, router {}, dns {}, {} (smoltcp dhcpv4)", ip_str(&self.ip), self.prefix, ip_str(&self.server),
                    ip_str(&self.router), ip_str(&self.dns_server), lease.map(|l| format!("{} h", l / 3600)).unwrap_or_else(|| String::from("no lease time"))));
            }
        }
    }

    /// Polls until `f` gives an answer or `ms` pass.
    fn until<T>(&mut self, ms: u64, mut f: impl FnMut(&mut Self) -> Option<T>) -> Option<T> {
        let end = ticks() + ms / 10 + 1;
        loop {
            self.poll();
            if let Some(v) = f(self) { return Some(v); }
            if ticks() > end { return None; }
            core::hint::spin_loop();
        }
    }

    fn remember(&mut self, name: &str, addrs: Vec<[u8; 4]>, secs: u64) {
        let key = name.to_ascii_lowercase();
        self.dns_cache.retain(|c| c.name != key);
        if self.dns_cache.len() >= DNS_CACHE { self.dns_cache.remove(0); }
        self.dns_cache.push(Cached { name: key, addrs, until: ticks() + secs * 100 });
    }

    /// Cached names: (name, addresses, seconds left), and the hit and miss counts.
    pub fn dns_cache(&self) -> (Vec<(String, Vec<[u8; 4]>, u64)>, u64, u64) {
        let t = ticks();
        (self.dns_cache.iter().filter(|c| c.until > t).map(|c| (c.name.clone(), c.addrs.clone(), (c.until - t) / 100)).collect(), self.dns_hits, self.dns_misses)
    }

    pub fn dns_flush(&mut self) { self.dns_cache.clear(); }

    /// Waits for the first DHCP lease.
    pub fn dhcp(&mut self, ms: u64) -> bool { self.until(ms, |n| if n.ip != [0; 4] { Some(()) } else { None }).is_some() }

    pub fn resolve(&mut self, name: &str) -> Result<Dns, String> {
        if let Some(ip) = parse_ip(name) { return Ok(Dns { addrs: vec![ip], ms: 0, cached: None }); }
        let key = name.to_ascii_lowercase();
        let now_t = ticks();
        self.dns_cache.retain(|c| c.until > now_t);
        if let Some(c) = self.dns_cache.iter().find(|c| c.name == key) {
            self.dns_hits += 1;
            if c.addrs.is_empty() { return Err(format!("{}: name not found (cached)", name)); }
            return Ok(Dns { addrs: c.addrs.clone(), ms: 0, cached: Some((c.until - now_t) / 100) });
        }
        let Some(h) = self.dns else { return Err(String::from("no DNS server (DHCP did not provide one)")) };
        self.dns_misses += 1;
        let t0 = ticks();
        let q = {
            let s = self.sockets.get_mut::<dns::Socket>(h);
            s.start_query(self.iface.context(), name, DnsQueryType::A).map_err(|e| format!("bad name {}: {:?}", name, e))?
        };
        let r = self.until(5000, |n| match n.sockets.get_mut::<dns::Socket>(h).get_query_result(q) {
            Err(dns::GetQueryResultError::Pending) => None,
            other => Some(other),
        });
        match r {
            None => { self.sockets.get_mut::<dns::Socket>(h).cancel_query(q); Err(format!("no DNS answer for {} within 5 s", name)) }
            Some(Err(_)) => { self.remember(name, Vec::new(), DNS_NEGATIVE_S); Err(format!("{}: name not found", name)) }
            Some(Ok(list)) => {
                let addrs: Vec<[u8; 4]> = list.iter().filter_map(|a| match a { IpAddress::Ipv4(v) => Some(oct(*v)) }).collect();
                if addrs.is_empty() { return Err(format!("{}: no IPv4 address", name)); }
                self.remember(name, addrs.clone(), DNS_TTL_S);
                Ok(Dns { addrs, ms: (ticks() - t0) * 10, cached: None })
            }
        }
    }

    /// Sends one datagram and waits up to `ms` for a reply from `dst:dport`.
    pub fn udp_ask(&mut self, dst: [u8; 4], dport: u16, data: &[u8], ms: u64) -> Result<Vec<u8>, String> {
        let mk = || udp::PacketBuffer::new(vec![udp::PacketMetadata::EMPTY; 8], vec![0u8; 8192]);
        let h = self.sockets.add(udp::Socket::new(mk(), mk()));
        let lp = self.port();
        let r = (|| {
            let s = self.sockets.get_mut::<udp::Socket>(h);
            s.bind(lp).map_err(|e| format!("bind: {:?}", e))?;
            s.send_slice(data, (v4(dst), dport)).map_err(|e| format!("send: {:?}", e))?;
            self.until(ms, |n| {
                let s = n.sockets.get_mut::<udp::Socket>(h);
                match s.recv() { Ok((b, m)) if m.endpoint.addr == v4(dst) && m.endpoint.port == dport => Some(b.to_vec()), _ => None }
            }).ok_or_else(|| format!("no UDP reply from {}:{} within {} ms", ip_str(&dst), dport, ms))
        })();
        self.sockets.remove(h);
        r
    }

    /// Opens a TCP connection, sends `req`, and reads until the peer closes.
    /// Returns (data, handshake ms, total ms).
    pub fn tcp_exchange(&mut self, dst: [u8; 4], dport: u16, req: &[u8], ms: u64) -> Result<(Vec<u8>, u64, u64), String> {
        let h = self.sockets.add(tcp::Socket::new(tcp::SocketBuffer::new(vec![0u8; 65535]), tcp::SocketBuffer::new(vec![0u8; 16384])));
        let lp = self.port();
        let t0 = ticks();
        let r = (|| {
            {
                let s = self.sockets.get_mut::<tcp::Socket>(h);
                s.set_timeout(Some(Duration::from_millis(ms)));
                s.connect(self.iface.context(), (v4(dst), dport), lp).map_err(|e| format!("connect: {:?}", e))?;
            }
            self.until(ms, |n| { let s = n.sockets.get_mut::<tcp::Socket>(h); if s.may_send() { Some(true) } else if !s.is_open() { Some(false) } else { None } })
                .filter(|ok| *ok).ok_or_else(|| format!("connection to {}:{} refused or timed out", ip_str(&dst), dport))?;
            let hs = (ticks() - t0) * 10;
            let mut sent = 0;
            let mut data = Vec::new();
            let done = self.until(ms, |n| {
                let s = n.sockets.get_mut::<tcp::Socket>(h);
                if sent < req.len() && s.can_send() { sent += s.send_slice(&req[sent..]).unwrap_or(0); }
                while s.can_recv() {
                    let mut buf = [0u8; 4096];
                    match s.recv_slice(&mut buf) { Ok(0) | Err(_) => break, Ok(k) => data.extend_from_slice(&buf[..k]) }
                }
                if !s.may_recv() && sent == req.len() { Some(()) } else if !s.is_open() { Some(()) } else { None }
            });
            if done.is_none() && data.is_empty() { return Err(format!("no answer from {}:{} within {} ms", ip_str(&dst), dport, ms)); }
            Ok((data, hs, (ticks() - t0) * 10))
        })();
        { let s = self.sockets.get_mut::<tcp::Socket>(h); s.close(); }
        // Let the FIN go out, then free the socket.
        let _ = self.until(200, |n| if n.sockets.get_mut::<tcp::Socket>(h).is_open() { None } else { Some(()) });
        self.sockets.get_mut::<tcp::Socket>(h).abort();
        self.poll();
        self.sockets.remove(h);
        r
    }

    /// One ICMP echo; returns the round-trip time in ms.
    pub fn ping(&mut self, dst: [u8; 4], seq: u16) -> Option<u64> {
        let mk = || icmp::PacketBuffer::new(vec![icmp::PacketMetadata::EMPTY; 4], vec![0u8; 1024]);
        let h = self.sockets.add(icmp::Socket::new(mk(), mk()));
        let ident = 0x4155;
        let caps = ChecksumCapabilities::default();
        let t0 = ticks();
        let ok = (|| {
            let s = self.sockets.get_mut::<icmp::Socket>(h);
            s.bind(icmp::Endpoint::Ident(ident)).ok()?;
            let payload = b"AuroraOS ping (smoltcp icmp)";
            let repr = Icmpv4Repr::EchoRequest { ident, seq_no: seq, data: payload };
            let mut buf = vec![0u8; repr.buffer_len()];
            repr.emit(&mut Icmpv4Packet::new_unchecked(&mut buf[..]), &caps);
            s.send_slice(&buf, v4(dst)).ok()?;
            self.until(1000, |n| {
                let s = n.sockets.get_mut::<icmp::Socket>(h);
                let (b, from) = s.recv().ok()?;
                if from != v4(dst) { return None; }
                let p = Icmpv4Packet::new_checked(b).ok()?;
                match Icmpv4Repr::parse(&p, &caps).ok()? { Icmpv4Repr::EchoReply { seq_no, .. } if seq_no == seq => Some(()), _ => None }
            })
        })();
        self.sockets.remove(h);
        ok.map(|_| (ticks() - t0) * 10)
    }

    // ------------------------------------------------------------ HTTP server
    pub fn start_server(&mut self, port: u16) -> Result<(), String> {
        if self.serve.is_some() { self.stop_server(); }
        let mut conns = Vec::new();
        for _ in 0..6 {
            let mut s = tcp::Socket::new(tcp::SocketBuffer::new(vec![0u8; 8192]), tcp::SocketBuffer::new(vec![0u8; 65535]));
            s.listen(port).map_err(|e| format!("listen: {:?}", e))?;
            conns.push(Conn { h: self.sockets.add(s), req: Vec::new(), out: Vec::new(), sent: 0, closing: false, peer: String::new() });
        }
        self.serve = Some(Server { port, conns, hits: 0, log: Vec::new() });
        Ok(())
    }

    pub fn stop_server(&mut self) {
        if let Some(s) = self.serve.take() {
            for c in s.conns { self.sockets.get_mut::<tcp::Socket>(c.h).abort(); self.sockets.remove(c.h); }
            self.poll();
        }
    }

    /// Advances every server connection. `fetch` maps a request path to a reply.
    pub fn serve_step(&mut self, fetch: &mut dyn FnMut(&str) -> Reply) {
        let Some(srv) = self.serve.as_mut() else { return };
        for c in srv.conns.iter_mut() {
            let s = self.sockets.get_mut::<tcp::Socket>(c.h);
            if s.state() == tcp::State::TimeWait { s.abort(); }
            if !s.is_open() {
                let _ = s.listen(srv.port);
                c.req.clear(); c.out.clear(); c.sent = 0; c.closing = false; c.peer.clear();
                continue;
            }
            if c.peer.is_empty() { if let Some(ep) = s.remote_endpoint() { c.peer = format!("{}", ep); } }
            while c.out.is_empty() && s.can_recv() {
                let mut buf = [0u8; 2048];
                match s.recv_slice(&mut buf) { Ok(0) | Err(_) => break, Ok(k) => c.req.extend_from_slice(&buf[..k]) }
            }
            if c.out.is_empty() && !c.closing {
                let complete = c.req.windows(4).any(|w| w == b"\r\n\r\n");
                if complete || c.req.len() > 8192 {
                    let text = String::from_utf8_lossy(&c.req).into_owned();
                    let line = text.lines().next().unwrap_or("");
                    let mut it = line.split(' ');
                    let (method, path) = (it.next().unwrap_or(""), it.next().unwrap_or("/"));
                    let (status, ctype, body) = if c.req.len() > 8192 { (431, "text/plain; charset=utf-8", b"request too large\n".to_vec()) }
                        else if method != "GET" && method != "HEAD" { (405, "text/plain; charset=utf-8", b"only GET and HEAD\n".to_vec()) }
                        else { fetch(path) };
                    let reason = match status { 200 => "OK", 403 => "Forbidden", 404 => "Not Found", 405 => "Method Not Allowed", 431 => "Request Header Fields Too Large", _ => "Error" };
                    c.out = format!("HTTP/1.0 {} {}\r\nServer: AuroraOS/0.9 (smoltcp)\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", status, reason, ctype, body.len()).into_bytes();
                    if method != "HEAD" { c.out.extend_from_slice(&body); }
                    srv.hits += 1;
                    srv.log.push(format!("http: {} {} {} -> {} ({} bytes)", c.peer, method, path, status, body.len()));
                } else if s.state() == tcp::State::CloseWait {
                    s.close(); c.closing = true; // peer went away without a request
                }
            }
            if !c.out.is_empty() && c.sent < c.out.len() && s.can_send() {
                c.sent += s.send_slice(&c.out[c.sent..]).unwrap_or(0);
                if c.sent == c.out.len() { s.close(); c.closing = true; }
            }
        }
    }
}

pub fn parse_ip(s: &str) -> Option<[u8; 4]> {
    let p: Vec<u8> = s.split('.').filter_map(|x| x.parse().ok()).collect();
    if p.len() == 4 && s.split('.').count() == 4 { Some([p[0], p[1], p[2], p[3]]) } else { None }
}
