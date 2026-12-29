//! The IPv4 and IPv6 firewall the kernel puts in front of `netd`: rules, policies and connection tracking.
//!
//! Every received frame goes through [`Firewall::admit`] before the stack sees it, and every frame `netd` sends
//! through [`Firewall::release`] before it reaches the adapter. Both directions are judged the same way:
//!
//! 1. Frames the firewall does not judge (ARP, IPv6 neighbour discovery and multicast listener messages, anything
//!    that is neither IPv4 nor IPv6) pass.
//! 2. The rules of the frame's direction are tried newest first; the first that matches decides. A rule without a
//!    port does not cover TCP or UDP frames of a tracked connection, so `deny in tcp` stops new connections from
//!    outside without cutting the replies to this machine's own; ICMP rules cover every ICMP frame.
//! 3. With no rule matching, frames of a tracked connection pass (replies, and ICMP errors about the connection).
//! 4. Otherwise inbound frames to a port a service of this machine listens on pass, and the direction's policy
//!    decides the rest: by default inbound frames are dropped and outbound ones pass.
//!
//! A connection is tracked from its first frame that passes: an outbound frame of any kind (so connections that
//! were open before a restart are picked up again), or an inbound TCP SYN, UDP datagram or ICMP echo request.
//! Entries end after a time without frames: TCP 30 s until the far end answers, then 30 minutes, 10 s after a FIN
//! or RST; UDP 60 s, 180 s once answered; ICMP echo 30 s. At most [`FLOWS_MAX`] are kept; the one nearest its end
//! makes room for a new one.
//!
//! `no_std` with `alloc`; times are milliseconds from any clock that only goes forward.
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// What a rule matches.
#[derive(Clone, Copy, PartialEq, Eq, Debug, PartialOrd, Ord)]
pub enum Proto { Tcp, Udp, Icmp, Any }

/// One rule. `net` limits it to frames from (inbound) or to (outbound) a network: an
/// address and how many of its bits count. IPv4 networks are mapped, so `10.0.0.0/8` has 104 bits.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Rule { pub allow: bool, pub proto: Proto, pub port: Option<u16>, pub out: bool, pub net: Option<(Addr, u8)> }

/// Rules kept at most.
pub const FW_RULES: usize = 32;
/// Connections tracked at most.
pub const FLOWS_MAX: usize = 2048;
/// Services this machine listens on, at most.
pub const SERVICES_MAX: usize = 64;

const TCP_OPENING_MS: u64 = 30_000;
const TCP_OPEN_MS: u64 = 30 * 60_000;
const TCP_CLOSING_MS: u64 = 10_000;
const UDP_MS: u64 = 60_000;
const UDP_ANSWERED_MS: u64 = 180_000;
const ICMP_MS: u64 = 30_000;
const SWEEP_MS: u64 = 1_000;
const LOG_GAP_MS: u64 = 1_000;

const TCP_FIN: u8 = 0x01;
const TCP_SYN: u8 = 0x02;
const TCP_RST: u8 = 0x04;
const TCP_ACK: u8 = 0x10;

const BROADCAST: Addr = v4([255; 4]);
/// Multicast DNS (RFC 6762): a one-shot question goes to the group, the answers come from each who has one.
const MDNS: Addr = v4([224, 0, 0, 251]);
/// Addresses that stand for many machines: the answer comes from another address than the question went to.
fn is_group(a: &Addr) -> bool { GROUPS.contains(a) }
/// Where one question goes to many, each of whom may answer from an address of its own.
const GROUPS: [Addr; 3] = [BROADCAST, MDNS, crate::dhcp6::GROUP];

/// A tracked connection, seen from this machine: protocol, local port (the echo id for ICMP), far address and port.
#[derive(Clone, Copy, PartialEq, Eq, Debug, PartialOrd, Ord)]
pub struct Key { pub proto: Proto, pub lport: u16, pub raddr: Addr, pub rport: u16 }

/// How far a tracked connection has got.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Stage { Opening, Open, Closing }

/// A tracked connection.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Flow {
    /// True if the first frame came from outside.
    pub inbound: bool,
    pub stage: Stage,
    /// Frames each way.
    pub frames_in: u64, pub frames_out: u64,
    /// When the entry ends without another frame.
    pub until: u64,
}

/// A frame as the firewall sees it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Pkt {
    pub proto: Proto,
    pub src: Addr, pub dst: Addr,
    /// Ports (TCP and UDP, first fragment only); for an ICMP echo or echo reply the id is both.
    pub sport: Option<u16>, pub dport: Option<u16>,
    pub tcp_flags: u8,
    /// ICMP type.
    pub icmp: Option<u8>,
    /// For an ICMP error: the frame it is about (its addresses and ports as that frame had them).
    pub about: Option<(Proto, Addr, Addr, u16, u16)>,
    /// A fragment other than the first (no transport header).
    pub later_fragment: bool,
}

/// The firewall: rules, policies, the services that listen, tracked connections and counters.
pub struct Firewall {
    pub rules: Vec<Rule>,
    /// What happens to frames no rule and no tracked connection decides: true drops inbound / blocks outbound.
    pub deny_in: bool, pub deny_out: bool,
    /// (protocol, port) of services this machine listens on: inbound frames to them pass under `deny_in`.
    pub services: Vec<(Proto, u16)>,
    flows: BTreeMap<Key, Flow>,
    /// Received frames passed and dropped; sent frames passed and blocked; frames passed because of tracking.
    pub passed: u64, pub dropped: u64, pub sent: u64, pub blocked: u64, pub tracked: u64,
    /// Connections tracked since start, and those dropped to make room.
    pub flows_seen: u64, pub flows_evicted: u64,
    /// Log lines waiting to be taken (at most one a second; the rest are counted).
    pub log: Vec<String>,
    logged_at: Option<u64>, quiet: u64, swept_at: u64,
    /// The rules or policies changed and should be saved.
    pub dirty: bool,
}

impl Default for Firewall {
    fn default() -> Self {
        Firewall { rules: Vec::new(), deny_in: true, deny_out: false, services: Vec::new(), flows: BTreeMap::new(), passed: 0, dropped: 0, sent: 0, blocked: 0,
            tracked: 0, flows_seen: 0, flows_evicted: 0, log: Vec::new(), logged_at: None, quiet: 0, swept_at: 0, dirty: false }
    }
}

pub fn ip_str(a: &[u8; 4]) -> String { format!("{}.{}.{}.{}", a[0], a[1], a[2], a[3]) }

/// An address of either family: IPv6, with IPv4 addresses mapped (`::ffff:a.b.c.d`).
pub type Addr = [u8; 16];
/// An IPv4 address as an [`Addr`].
pub const fn v4(a: [u8; 4]) -> Addr { [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xff, 0xff, a[0], a[1], a[2], a[3]] }
/// The IPv4 address inside a mapped [`Addr`].
pub fn as_v4(a: &Addr) -> Option<[u8; 4]> { (a[..12] == [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xff, 0xff]).then(|| [a[12], a[13], a[14], a[15]]) }
/// An address in words: dotted for IPv4, RFC 5952 for IPv6 (the longest run of zero groups as `::`).
pub fn addr_str(a: &Addr) -> String {
    if let Some(x) = as_v4(a) { return ip_str(&x); }
    let g: Vec<u16> = a.chunks(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
    let (mut best, mut run) = ((0usize, 0usize), (0usize, 0usize));
    for (i, &v) in g.iter().enumerate() {
        if v == 0 { if run.1 == 0 { run.0 = i; } run.1 += 1; if run.1 > best.1 { best = run; } } else { run.1 = 0; }
    }
    let part = |r: &[u16]| r.iter().map(|v| format!("{:x}", v)).collect::<Vec<_>>().join(":");
    if best.1 >= 2 { format!("{}::{}", part(&g[..best.0]), part(&g[best.0 + best.1..])) } else { part(&g) }
}
/// Address and port in words: `a.b.c.d:p`, or `[v6]:p`.
pub fn endpoint_str(a: &Addr, port: u16) -> String { if as_v4(a).is_some() { format!("{}:{}", addr_str(a), port) } else { format!("[{}]:{}", addr_str(a), port) } }

/// Whether `a` is in the network `n`/`len`. `::/0` is every IPv6 address and no IPv4 one.
fn in_net(a: &Addr, (n, len): (Addr, u8)) -> bool {
    let mask = u128::MAX.checked_shl(128 - len.min(128) as u32).unwrap_or(0);
    as_v4(a).is_some() == as_v4(&n).is_some() && u128::from_be_bytes(*a) & mask == u128::from_be_bytes(n) & mask
}

pub(crate) fn be16(b: &[u8], at: usize) -> Option<u16> { Some(u16::from_be_bytes([*b.get(at)?, *b.get(at + 1)?])) }

/// Protocol, addresses and ports of an IPv4 header and what follows it, as far as `ip` holds them.
pub(crate) fn ipv4(ip: &[u8]) -> Option<(Proto, Addr, Addr, usize, bool)> {
    if ip.len() < 20 || ip[0] >> 4 != 4 { return None; }
    let ihl = ((ip[0] & 0xF) as usize) * 4;
    if ihl < 20 || ip.len() < ihl { return None; }
    let first = be16(ip, 6)? & 0x1FFF == 0;
    let proto = match ip[9] { 1 => Proto::Icmp, 6 => Proto::Tcp, 17 => Proto::Udp, _ => Proto::Any };
    Some((proto, v4([ip[12], ip[13], ip[14], ip[15]]), v4([ip[16], ip[17], ip[18], ip[19]]), ihl, first))
}

/// The same for an IPv6 header: extension headers (hop-by-hop, routing, destination options, fragment; eight at
/// most) are skipped. `first` is false for a fragment other than the first, and for a header chain the frame
/// does not hold (no transport header to judge by).
pub(crate) fn ipv6(ip: &[u8]) -> Option<(Proto, Addr, Addr, usize, bool)> {
    if ip.len() < 40 || ip[0] >> 4 != 6 { return None; }
    let mut src = [0u8; 16]; src.copy_from_slice(&ip[8..24]);
    let mut dst = [0u8; 16]; dst.copy_from_slice(&ip[24..40]);
    let (mut nh, mut off, mut first) = (ip[6], 40usize, true);
    for _ in 0..8 {
        match nh {
            0 | 43 | 60 => { if ip.len() < off + 2 { first = false; break; } nh = ip[off]; off += (ip[off + 1] as usize + 1) * 8; }
            44 => {
                if ip.len() < off + 8 { first = false; break; }
                if be16(ip, off + 2)? >> 3 != 0 { first = false; }
                nh = ip[off]; off += 8;
            }
            _ => break,
        }
    }
    if matches!(nh, 0 | 43 | 60 | 44) || off > ip.len() { first = false; off = ip.len(); }
    let proto = match nh { 58 => Proto::Icmp, 6 => Proto::Tcp, 17 => Proto::Udp, _ => Proto::Any };
    Some((proto, src, dst, off, first))
}

/// Parses an Ethernet frame; None for frames the firewall does not judge: ARP, IPv6 neighbour discovery and
/// multicast listener messages (the link needs them, like ARP), anything short or neither IPv4 nor IPv6.
/// ICMPv6 types are given the ICMP numbers of their IPv4 kin: echo request 8, reply 0, errors 3, 11, 12.
pub fn classify(f: &[u8]) -> Option<Pkt> {
    if f.len() < 34 { return None; }
    let v6 = match f[12..14] { [0x08, 0x00] => false, [0x86, 0xdd] => true, _ => return None };
    let ip = &f[14..];
    let (proto, src, dst, ihl, first) = if v6 { ipv6(ip)? } else { ipv4(ip)? };
    let t = &ip[ihl..];
    let mut p = Pkt { proto, src, dst, sport: None, dport: None, tcp_flags: 0, icmp: None, about: None, later_fragment: !first };
    if !first { return Some(p); }
    match proto {
        Proto::Tcp | Proto::Udp => {
            p.sport = be16(t, 0); p.dport = be16(t, 2);
            if proto == Proto::Tcp { p.tcp_flags = t.get(13).copied().unwrap_or(0); }
        }
        Proto::Icmp => {
            let ty = t.first().copied();
            let ty = if v6 {
                match ty? {
                    130..=137 | 143 => return None,
                    128 => Some(8), 129 => Some(0), 1 | 2 => Some(3), 3 => Some(11), 4 => Some(12),
                    // Other ICMPv6 messages are judged as ICMP without a kind.
                    _ => Some(255),
                }
            } else { ty };
            p.icmp = ty;
            match ty {
                Some(0 | 8) => { p.sport = be16(t, 4); p.dport = p.sport; }
                // Destination unreachable, time exceeded, parameter problem: the header of the frame they are about.
                Some(3 | 11 | 12) => if let Some(inner) = t.get(8..) {
                    if let Some((ip2, s2, d2, ihl2, first2)) = if v6 { ipv6(inner) } else { ipv4(inner) } {
                        let u = &inner[ihl2..];
                        let echo = if v6 { [128u8, 129] } else { [8, 0] };
                        let ports = match ip2 {
                            Proto::Tcp | Proto::Udp if first2 => be16(u, 0).zip(be16(u, 2)),
                            Proto::Icmp if first2 && u.first().is_some_and(|t| echo.contains(t)) => be16(u, 4).map(|id| (id, id)),
                            _ => None,
                        };
                        if let Some((a, b)) = ports { p.about = Some((ip2, s2, d2, a, b)); }
                    }
                },
                _ => {}
            }
        }
        Proto::Any => {}
    }
    Some(p)
}

/// The tracking key of a frame in its direction, if it has one.
fn key_of(p: &Pkt, out: bool) -> Option<Key> {
    let (sp, dp) = (p.sport?, p.dport?);
    match p.proto {
        Proto::Tcp | Proto::Udp => Some(if out { Key { proto: p.proto, lport: sp, raddr: p.dst, rport: dp } } else { Key { proto: p.proto, lport: dp, raddr: p.src, rport: sp } }),
        Proto::Icmp if matches!(p.icmp, Some(0 | 8)) => Some(Key { proto: Proto::Icmp, lport: sp, raddr: if out { p.dst } else { p.src }, rport: 0 }),
        _ => None,
    }
}

/// The key of the connection an ICMP error is about. Received errors are about frames this machine sent; errors
/// it sends are about frames it received.
fn about_key(p: &Pkt, out: bool) -> Option<Key> {
    let (proto, s, d, a, b) = p.about?;
    Some(match (proto, out) {
        (Proto::Icmp, false) => Key { proto, lport: a, raddr: d, rport: 0 },
        (Proto::Icmp, true) => Key { proto, lport: a, raddr: s, rport: 0 },
        (_, false) => Key { proto, lport: a, raddr: d, rport: b },
        (_, true) => Key { proto, lport: b, raddr: s, rport: a },
    })
}

pub fn name(p: Proto) -> &'static str { match p { Proto::Tcp => "tcp", Proto::Udp => "udp", Proto::Icmp => "icmp", Proto::Any => "any" } }
pub fn parse_proto(s: &str) -> Option<Proto> { match s { "tcp" => Some(Proto::Tcp), "udp" => Some(Proto::Udp), "icmp" => Some(Proto::Icmp), "any" => Some(Proto::Any), _ => None } }

impl Firewall {
    /// Whether `rule` covers a frame of its direction: `addr` is the far end (source in, destination out), `port`
    /// the port on the near side for inbound frames and on the far side for outbound ones, `tracked` whether the
    /// frame belongs to a tracked connection.
    pub fn matches(rule: &Rule, proto: Proto, port: Option<u16>, addr: Addr, tracked: bool) -> bool {
        if rule.proto != Proto::Any && rule.proto != proto { return false; }
        if rule.net.is_some_and(|n| !in_net(&addr, n)) { return false; }
        match (rule.port, port) {
            (Some(p), Some(d)) => p == d,
            (Some(_), None) => false,
            (None, _) => proto == Proto::Icmp || proto == Proto::Any || !tracked,
        }
    }

    fn lookup(&self, k: &Key, out: bool) -> Option<Key> {
        if self.flows.contains_key(k) { return Some(*k); }
        // A reply to a broadcast (a DHCP offer), to the mDNS group or to the DHCPv6 servers' comes from the one who answered, from the
        // port that was asked.
        if out { return None; }
        GROUPS.iter().map(|g| Key { raddr: *g, ..*k }).find(|b| self.flows.contains_key(b))
    }

    /// Whether a frame belongs to a tracked connection: the key it was found under, or None for a later fragment
    /// or an ICMP error that relates to one.
    fn tracked_key(&self, p: &Pkt, out: bool) -> (bool, Option<Key>) {
        if let Some(k) = key_of(p, out) { let f = self.lookup(&k, out); return (f.is_some(), f); }
        if let Some(k) = about_key(p, out) { return (self.lookup(&k, out).is_some(), None); }
        if p.later_fragment {
            let far = if out { p.dst } else { p.src };
            return (self.flows.keys().any(|k| k.proto == p.proto && k.raddr == far), None);
        }
        (false, None)
    }

    /// The decision on a frame, and whether a rule made it.
    fn decide(&self, p: &Pkt, out: bool, tracked: bool) -> (bool, bool) {
        let addr = if out { p.dst } else { p.src };
        let port = p.dport.filter(|_| matches!(p.proto, Proto::Tcp | Proto::Udp));
        if let Some(r) = self.rules.iter().filter(|r| r.out == out).find(|r| Self::matches(r, p.proto, port, addr, tracked)) { return (r.allow, true); }
        if tracked { return (true, false); }
        if out { return (!self.deny_out, false); }
        if !self.deny_in { return (true, false); }
        (port.is_some_and(|d| self.services.iter().any(|&(sp, sport)| sport == d && (sp == p.proto || sp == Proto::Any))), false)
    }

    /// Notes a frame that passed: refreshes its connection, or starts tracking one.
    fn track(&mut self, p: &Pkt, out: bool, found: Option<Key>, now: u64) {
        let fin = p.tcp_flags & (TCP_FIN | TCP_RST) != 0;
        if let Some(k) = found {
            let Some(f) = self.flows.get_mut(&k) else { return };
            if out { f.frames_out += 1 } else { f.frames_in += 1 }
            let answered = f.frames_in > 0 && f.frames_out > 0;
            if p.proto == Proto::Tcp {
                if fin { f.stage = Stage::Closing; } else if f.stage == Stage::Opening && answered { f.stage = Stage::Open; }
            } else if answered { f.stage = Stage::Open; }
            f.until = now + match (p.proto, f.stage) {
                (Proto::Tcp, Stage::Opening) => TCP_OPENING_MS,
                (Proto::Tcp, Stage::Open) => TCP_OPEN_MS,
                (Proto::Tcp, Stage::Closing) => TCP_CLOSING_MS,
                (Proto::Udp, Stage::Opening) => UDP_MS,
                (Proto::Udp, _) => UDP_ANSWERED_MS,
                _ => ICMP_MS,
            };
            // A question to many that was answered: track the one who answered from now on.
            if is_group(&k.raddr) && !out {
                let f = *f;
                let real = Key { raddr: p.src, ..k };
                if !self.flows.contains_key(&real) { self.flows_seen += 1; }
                self.insert(real, Flow { until: f.until, ..f }, now);
            }
            return;
        }
        let Some(k) = key_of(p, out) else { return };
        let starts = if out { p.tcp_flags & TCP_RST == 0 } else {
            match p.proto { Proto::Tcp => p.tcp_flags & (TCP_SYN | TCP_ACK | TCP_RST | TCP_FIN) == TCP_SYN, Proto::Udp => true, _ => p.icmp == Some(8) }
        };
        if !starts { return; }
        let (stage, ms) = match p.proto {
            Proto::Tcp if p.tcp_flags & TCP_SYN != 0 => (Stage::Opening, TCP_OPENING_MS),
            // Picked up in the middle (open before a restart): trusted as open.
            Proto::Tcp => (Stage::Open, TCP_OPEN_MS),
            Proto::Udp => (Stage::Opening, UDP_MS),
            _ => (Stage::Opening, ICMP_MS),
        };
        let raddr = if out && k.raddr == BROADCAST { BROADCAST } else { k.raddr };
        self.insert(Key { raddr, ..k }, Flow { inbound: !out, stage, frames_in: (!out) as u64, frames_out: out as u64, until: now + ms }, now);
        self.flows_seen += 1;
    }

    fn insert(&mut self, k: Key, f: Flow, now: u64) {
        if !self.flows.contains_key(&k) && self.flows.len() >= FLOWS_MAX {
            self.sweep(now, true);
            if self.flows.len() >= FLOWS_MAX {
                if let Some(old) = self.flows.iter().min_by_key(|(_, f)| f.until).map(|(k, _)| *k) { self.flows.remove(&old); self.flows_evicted += 1; }
            }
        }
        self.flows.insert(k, f);
    }

    fn sweep(&mut self, now: u64, force: bool) {
        if !force && now < self.swept_at + SWEEP_MS { return; }
        self.swept_at = now;
        self.flows.retain(|_, f| f.until > now);
    }

    fn judge(&mut self, f: &[u8], out: bool, now: u64) -> Option<(bool, Pkt)> {
        self.sweep(now, false);
        let p = classify(f)?;
        let (tracked, found) = self.tracked_key(&p, out);
        let (ok, by_rule) = self.decide(&p, out, tracked);
        if ok {
            if tracked && !by_rule { self.tracked += 1; }
            if p.about.is_none() { self.track(&p, out, found, now); }
        }
        Some((ok, p))
    }

    /// True if the received frame may go to the stack.
    pub fn admit(&mut self, f: &[u8], now: u64) -> bool {
        let Some((ok, p)) = self.judge(f, false, now) else { self.passed += 1; return true };
        if ok { self.passed += 1; return true; }
        self.dropped += 1;
        self.note(format!("dropped {} from {}{}", name(p.proto), addr_str(&p.src), p.dport.filter(|_| p.proto != Proto::Icmp).map(|n| format!(" to port {}", n)).unwrap_or_default()), now);
        false
    }

    /// True if a frame `netd` sends may go to the adapter.
    pub fn release(&mut self, f: &[u8], now: u64) -> bool {
        let Some((ok, p)) = self.judge(f, true, now) else { self.sent += 1; return true };
        if ok { self.sent += 1; return true; }
        self.blocked += 1;
        self.note(format!("blocked {} to {}{}", name(p.proto), addr_str(&p.dst), p.dport.filter(|_| p.proto != Proto::Icmp).map(|n| format!(" port {}", n)).unwrap_or_default()), now);
        false
    }

    fn note(&mut self, what: String, now: u64) {
        if self.logged_at.is_none_or(|t| now >= t + LOG_GAP_MS) {
            let more = if self.quiet > 0 { format!(" ({} more since the last line)", self.quiet) } else { String::new() };
            self.log.push(format!("firewall: {}{}", what, more));
            self.logged_at = Some(now);
            self.quiet = 0;
        } else { self.quiet += 1; }
    }

    /// Adds a rule in front of the others (the newest decides), replacing one with the same match. False if the
    /// list is full.
    pub fn add(&mut self, r: Rule) -> bool {
        self.rules.retain(|x| (x.proto, x.port, x.out, x.net) != (r.proto, r.port, r.out, r.net));
        if self.rules.len() >= FW_RULES { return false; }
        self.rules.insert(0, r);
        self.dirty = true;
        true
    }

    /// Removes every rule and returns the policies to their defaults.
    pub fn reset(&mut self) {
        self.rules.clear();
        self.deny_in = true;
        self.deny_out = false;
        self.dirty = true;
    }

    /// Sets a direction's policy.
    pub fn set_policy(&mut self, out: bool, deny: bool) {
        if out { self.deny_out = deny } else { self.deny_in = deny }
        self.dirty = true;
    }

    /// Says a service listens on (or stopped listening on) a port.
    pub fn listen(&mut self, proto: Proto, port: u16, on: bool) -> bool {
        self.services.retain(|&s| s != (proto, port));
        if on {
            if self.services.len() >= SERVICES_MAX { return false; }
            self.services.push((proto, port));
        }
        true
    }

    /// Tracked connections, soonest to end last.
    pub fn flows(&self) -> impl Iterator<Item = (&Key, &Flow)> { self.flows.iter() }
    pub fn flow_count(&self) -> usize { self.flows.len() }
    /// Forgets every tracked connection.
    pub fn forget(&mut self) { self.flows.clear(); }

    /// A tracked connection in words: `tcp 10.0.2.15:49152 -> 10.0.2.2:80 open (out), 12 in / 10 out, 1795 s left`.
    pub fn flow_words(k: &Key, f: &Flow, now: u64) -> String {
        let (l, r) = if k.proto == Proto::Icmp { (format!("id {}", k.lport), addr_str(&k.raddr)) } else { (format!("port {}", k.lport), endpoint_str(&k.raddr, k.rport)) };
        let stage = match f.stage { Stage::Opening => "opening", Stage::Open => "open", Stage::Closing => "closing" };
        format!("{} {} {} {} ({}), {} in / {} out, {} s left", name(k.proto), l, if f.inbound { "<-" } else { "->" }, r, stage, f.frames_in, f.frames_out, f.until.saturating_sub(now) / 1000)
    }

    /// The rules and policies as saved: policies first, then one rule a line, oldest first.
    pub fn save_text(&self) -> String {
        let mut s = String::from("# AuroraOS firewall rules (net firewall); the last line is checked first\n");
        s.push_str(&format!("policy in {}\npolicy out {}\n", if self.deny_in { "deny" } else { "allow" }, if self.deny_out { "deny" } else { "allow" }));
        for r in self.rules.iter().rev() { s.push_str(&rule_words(r)); s.push('\n'); }
        s
    }

    /// Loads saved rules and policies; returns how many rules were taken (lines that do not parse are skipped).
    pub fn load_text(&mut self, text: &str) -> usize {
        let mut n = 0;
        for l in text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
            let w: Vec<&str> = l.split_whitespace().collect();
            if let Ok((out, deny)) = parse_policy(&w) { self.set_policy(out, deny); continue; }
            if let Ok(r) = parse_rule(&w) { if self.add(r) { n += 1; } }
        }
        self.dirty = false;
        n
    }
}

/// A rule in the words `net firewall` takes: `allow|deny [in|out] tcp|udp|icmp|any [port] [from|to addr[/len]]`.
pub fn rule_words(r: &Rule) -> String {
    let mut s = format!("{} {} {}", if r.allow { "allow" } else { "deny" }, if r.out { "out" } else { "in" }, name(r.proto));
    if let Some(p) = r.port { s.push_str(&format!(" {}", p)); }
    if let Some((a, l)) = r.net { s.push_str(&format!(" {} {}/{}", if r.out { "to" } else { "from" }, addr_str(&a), if as_v4(&a).is_some() { l.saturating_sub(96) } else { l })); }
    s
}

/// Parses `policy in|out allow|deny`: (outbound, deny).
pub fn parse_policy(w: &[&str]) -> Result<(bool, bool), &'static str> {
    match w {
        ["policy", dir @ ("in" | "out"), verb @ ("allow" | "deny")] => Ok((*dir == "out", *verb == "deny")),
        ["policy", ..] => Err("usage: net firewall policy in|out allow|deny"),
        _ => Err("not a policy"),
    }
}

/// Parses the words after `net firewall`, as `rule_words` writes them.
pub fn parse_rule(w: &[&str]) -> Result<Rule, &'static str> {
    let (allow, mut w) = match w.split_first() { Some((&"allow", r)) => (true, r), Some((&"deny", r)) => (false, r), _ => return Err("a rule starts with allow or deny") };
    let mut out = false;
    match w.first() { Some(&"in") => w = &w[1..], Some(&"out") => { out = true; w = &w[1..]; } _ => {} }
    let Some(proto) = w.first().and_then(|p| parse_proto(p)) else { return Err("the protocol is tcp, udp, icmp or any") };
    w = &w[1..];
    let mut port = None;
    if let Some(p) = w.first().filter(|p| p.bytes().all(|c| c.is_ascii_digit())) {
        match p.parse::<u16>() { Ok(p) if p != 0 && proto != Proto::Icmp => port = Some(p), _ => return Err("the port is 1 to 65535 (not for icmp)") }
        w = &w[1..];
    }
    let mut net = None;
    if let [dir, addr] = w {
        if (*dir == "from" && out) || (*dir == "to" && !out) || (*dir != "from" && *dir != "to") { return Err("inbound rules take from, outbound rules take to"); }
        net = Some(parse_net(addr).ok_or("the address is a.b.c.d or an IPv6 one, with /len for a network")?);
        w = &[];
    }
    if !w.is_empty() { return Err("usage: net firewall allow|deny [in|out] tcp|udp|icmp|any [port] [from|to address[/len]]"); }
    Ok(Rule { allow, proto, port, out, net })
}

/// An address of either family in words.
pub fn parse_addr(s: &str) -> Option<Addr> {
    if s.contains(':') { return crate::ndp::parse_ip6(s); }
    let mut o = [0u8; 4];
    let mut parts = s.split('.');
    for b in o.iter_mut() { *b = parts.next()?.parse().ok()?; }
    parts.next().is_none().then_some(v4(o))
}

/// An address with an optional port: `a.b.c.d`, `a.b.c.d:p`, an IPv6 address alone, or `[v6]:p`.
pub fn parse_endpoint(s: &str) -> Option<(Addr, Option<u16>)> {
    let port = |p: &str| p.parse::<u16>().ok().filter(|p| *p != 0);
    if let Some(r) = s.strip_prefix('[') {
        let (a, rest) = r.split_once(']')?;
        let a = crate::ndp::parse_ip6(a)?;
        return if rest.is_empty() { Some((a, None)) } else { Some((a, Some(port(rest.strip_prefix(':')?)?))) };
    }
    match s.split_once(':') {
        Some((a, p)) if !p.contains(':') && a.contains('.') => Some((parse_addr(a)?, Some(port(p)?))),
        _ => Some((parse_addr(s)?, None)),
    }
}

fn parse_net(s: &str) -> Option<(Addr, u8)> {
    let (a, len) = match s.split_once('/') { Some((a, l)) => (a, Some(l.parse::<u8>().ok()?)), None => (s, None) };
    let (a, dotted) = (parse_addr(a)?, !a.contains(':'));
    let len = match len { None => 128, Some(l) if dotted => l.checked_add(96)?, Some(l) => l };
    // `::ffff:0:0/96` and inside it is IPv4; a shorter prefix would be neither family.
    (len <= 128 && (len >= 96 || as_v4(&a).is_none())).then_some((a, len))
}

#[cfg(test)]
mod tests;
