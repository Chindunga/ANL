//! IPv6 address configuration without a DHCPv6 server (RFC 4861 neighbour discovery, RFC 4862 SLAAC), the
//! parts netd does itself because smoltcp 0.12 leaves them out: the link-local address from the adapter's MAC,
//! router solicitations, and router advertisements (prefixes to build addresses from, the router, the MTU and
//! RFC 8106 DNS servers). Also IPv6 addresses in words. `no_std` with `alloc`.
use alloc::vec::Vec;

/// The interface identifier from a MAC (modified EUI-64: `ff:fe` in the middle, the universal/local bit flipped).
pub fn eui64(mac: [u8; 6]) -> [u8; 8] { [mac[0] ^ 0x02, mac[1], mac[2], 0xff, 0xfe, mac[3], mac[4], mac[5]] }

/// A /64 prefix and an interface identifier as an address.
pub fn with_prefix(prefix: &[u8; 16], mac: [u8; 6]) -> [u8; 16] {
    let mut a = [0u8; 16];
    a[..8].copy_from_slice(&prefix[..8]);
    a[8..].copy_from_slice(&eui64(mac));
    a
}

/// The link-local address (`fe80::/64`) of an adapter.
pub fn link_local(mac: [u8; 6]) -> [u8; 16] {
    let mut p = [0u8; 16];
    p[0] = 0xfe; p[1] = 0x80;
    with_prefix(&p, mac)
}

pub fn is_link_local(a: &[u8; 16]) -> bool { a[0] == 0xfe && a[1] & 0xc0 == 0x80 }

const ALL_ROUTERS: [u8; 16] = [0xff, 0x02, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2];

fn csum(src: &[u8; 16], dst: &[u8; 16], next: u8, body: &[u8]) -> u16 {
    let mut s: u32 = 0;
    let mut add = |b: &[u8]| for c in b.chunks(2) { s += u16::from_be_bytes([c[0], *c.get(1).unwrap_or(&0)]) as u32; };
    add(src); add(dst);
    add(&(body.len() as u32).to_be_bytes());
    add(&[0, 0, 0, next]);
    add(body);
    while s >> 16 != 0 { s = (s & 0xffff) + (s >> 16); }
    !(s as u16)
}

/// The ICMPv6 checksum a message from `src` to `dst` should carry (its own checksum field set to zero).
pub fn icmp6_checksum(src: &[u8; 16], dst: &[u8; 16], msg: &[u8]) -> u16 { csum(src, dst, 58, msg) }

/// A whole Ethernet frame asking the routers on the link to advertise (RFC 4861 4.1), from `ll`, with the
/// adapter's MAC as the source link-layer option.
pub fn router_solicitation(mac: [u8; 6], ll: &[u8; 16]) -> Vec<u8> {
    let mut msg = alloc::vec![133u8, 0, 0, 0, 0, 0, 0, 0, 1, 1];
    msg.extend_from_slice(&mac);
    let c = csum(ll, &ALL_ROUTERS, 58, &msg);
    msg[2..4].copy_from_slice(&c.to_be_bytes());
    let mut f = alloc::vec![0x33, 0x33, 0, 0, 0, 2];
    f.extend_from_slice(&mac);
    f.extend_from_slice(&[0x86, 0xdd, 0x60, 0, 0, 0]);
    f.extend_from_slice(&(msg.len() as u16).to_be_bytes());
    f.extend_from_slice(&[58, 255]);
    f.extend_from_slice(ll);
    f.extend_from_slice(&ALL_ROUTERS);
    f.extend(msg);
    f
}

/// A whole Ethernet frame asking whether another machine on the link has `addr` (RFC 4862 5.4.2).
pub fn probe(mac: [u8; 6], addr: &[u8; 16]) -> Vec<u8> {
    let mut msg = alloc::vec![135u8, 0, 0, 0, 0, 0, 0, 0];
    msg.extend_from_slice(addr);
    let mut group = [0xff, 0x02, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0xff, 0, 0, 0];
    group[13..].copy_from_slice(&addr[13..]);
    let c = csum(&[0; 16], &group, 58, &msg);
    msg[2..4].copy_from_slice(&c.to_be_bytes());
    let mut f = alloc::vec![0x33, 0x33, 0xff, addr[13], addr[14], addr[15]];
    f.extend_from_slice(&mac);
    f.extend_from_slice(&[0x86, 0xdd, 0x60, 0, 0, 0, 0, 24, 58, 255]);
    f.extend_from_slice(&[0; 16]);
    f.extend_from_slice(&group);
    f.extend(msg);
    f
}

/// The address another machine says it has (a neighbour advertisement) or is about to take (a [`probe`] of its own).
/// Frames from `mac`, ours, come back from some access points and say nothing.
pub fn claimed(f: &[u8], mac: [u8; 6]) -> Option<[u8; 16]> {
    if f.len() < 14 + 40 + 24 || f[12..14] != [0x86, 0xdd] || f[6..12] == mac { return None; }
    let ip = &f[14..];
    if ip[0] >> 4 != 6 || ip[6] != 58 || ip[7] != 255 { return None; }
    let msg = ip.get(40..40 + be16(ip, 4)? as usize).filter(|m| m.len() >= 24)?;
    let mut src = [0u8; 16]; src.copy_from_slice(&ip[8..24]);
    let mut dst = [0u8; 16]; dst.copy_from_slice(&ip[24..40]);
    let kind = msg[0] == 136 || (msg[0] == 135 && src == [0; 16]);
    if !kind || msg[1] != 0 || csum(&src, &dst, 58, msg) != 0 { return None; }
    let mut t = [0u8; 16]; t.copy_from_slice(&msg[8..24]);
    Some(t)
}

/// Addresses are used only after [`probe`] went unanswered for a second.
pub const PROBE_MS: u64 = 1000;

/// The addresses being asked about, and those another machine turned out to have.
#[derive(Default)]
pub struct Checks { asking: Vec<([u8; 16], u64)>, passed: Vec<[u8; 16]>, taken: Vec<[u8; 16]> }

/// What became of an address.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Checked { Free([u8; 16]), Taken([u8; 16]) }

impl Checks {
    pub fn usable(&self, a: &[u8; 16]) -> bool { self.passed.contains(a) }
    /// How many addresses others had.
    pub fn taken(&self) -> usize { self.taken.len() }
    /// The addresses this machine wants to have now. Answers those to send a [`probe`] for.
    pub fn want(&mut self, all: &[[u8; 16]], now: u64) -> Vec<[u8; 16]> {
        self.asking.retain(|a| all.contains(&a.0));
        self.passed.retain(|a| all.contains(a));
        let new: Vec<_> = all.iter().filter(|a| !self.usable(a) && !self.taken.contains(a) && !self.asking.iter().any(|x| x.0 == **a)).copied().collect();
        self.asking.extend(new.iter().map(|a| (*a, now + PROBE_MS)));
        new
    }
    /// Another machine has `a`. An address already in use stays: anyone could say so to cut us off.
    pub fn claim(&mut self, a: &[u8; 16]) -> Option<Checked> {
        let i = self.asking.iter().position(|x| x.0 == *a)?;
        self.asking.remove(i);
        if self.taken.len() >= 16 { self.taken.remove(0); }
        self.taken.push(*a);
        Some(Checked::Taken(*a))
    }
    /// The next address whose second is over without an answer.
    pub fn free(&mut self, now: u64) -> Option<Checked> {
        let i = self.asking.iter().position(|x| x.1 <= now)?;
        let a = self.asking.remove(i).0;
        self.passed.push(a);
        Some(Checked::Free(a))
    }
}

/// A prefix from a router advertisement.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Prefix { pub prefix: [u8; 16], pub len: u8, pub on_link: bool, pub autonomous: bool, pub valid_s: u32, pub preferred_s: u32 }

/// What a router advertisement says.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Advert {
    /// The router (its link-local source address) and how long it is a default router (0: not one).
    pub router: [u8; 16], pub lifetime_s: u16,
    /// A DHCPv6 server gives out addresses, or only what goes with them (see `dhcp6`).
    pub managed: bool, pub other: bool,
    pub prefixes: Vec<Prefix>,
    pub mtu: Option<u32>,
    /// DNS servers (RFC 8106), each with how many seconds it may be used (0: no longer).
    pub dns: Vec<([u8; 16], u32)>,
    pub router_mac: Option<[u8; 6]>,
}

impl Advert {
    /// The prefixes to make addresses from: autonomous /64s that are not link-local or a group. One with a valid
    /// lifetime of 0 is being withdrawn.
    pub fn slaac(&self) -> impl Iterator<Item = &Prefix> { self.prefixes.iter().filter(|p| p.autonomous && p.len == 64 && p.preferred_s <= p.valid_s && !is_link_local(&p.prefix) && p.prefix[0] != 0xff) }
}

/// DNS servers from advertisements used at most.
pub const DNS_MAX: usize = 3;

/// Takes the DNS servers of an advertisement into `list` (server, when it ends in milliseconds): new ones are added,
/// known ones last longer or, at lifetime 0, go. True if the servers changed.
pub fn note_dns(list: &mut Vec<([u8; 16], u64)>, a: &Advert, now: u64) -> bool {
    let before: Vec<[u8; 16]> = list.iter().map(|d| d.0).collect();
    list.retain(|d| d.1 > now);
    for &(d, life) in &a.dns {
        // Not a group, `::`, `::1` or an IPv4 address in other clothes.
        if d[0] == 0xff || d[..10] == [0; 10] { continue; }
        let until = now + life as u64 * 1000;
        match list.iter().position(|x| x.0 == d) {
            Some(i) if life == 0 => { list.remove(i); }
            Some(i) => list[i].1 = until,
            None if life > 0 && list.len() < DNS_MAX => list.push((d, until)),
            None => {}
        }
    }
    !before.iter().eq(list.iter().map(|d| &d.0))
}

/// Temporary addresses (RFC 8981): connections this machine opens come from an address with a random end that
/// changes every day, so they cannot be put together by the adapter's MAC in the lasting address. An old one stays
/// for another day, for connections that still use it.
#[derive(Default)]
pub struct Temporary { /** Newest first: the address, when it stops being used for new connections, when it ends. */ list: Vec<([u8; 16], u64, u64)> }

/// How long a temporary address is used for new connections, and how long it lasts.
pub const TEMP_PREFERRED_MS: u64 = 24 * 3600 * 1000;
pub const TEMP_VALID_MS: u64 = 2 * TEMP_PREFERRED_MS;
/// How many a prefix has at most: the one in use and the one before it.
const TEMP_MAX: usize = 2;
/// Up to this much is taken from the first, so that machines started together do not change together.
const TEMP_SPREAD_MS: u64 = 600_000;

impl Temporary {
    /// The addresses, newest (the one to use) first.
    pub fn addrs(&self) -> impl Iterator<Item = [u8; 16]> + '_ { self.list.iter().map(|a| a.0) }

    /// Another machine has `a`: the next step makes another.
    pub fn drop(&mut self, a: &[u8; 16]) { self.list.retain(|x| x.0 != *a); }

    /// Brings the list up to date for the prefix of `lasting`, the address made from the router's (None: there is
    /// none). True if it changed. `random` fills 16 bytes; if it cannot, no address is made.
    pub fn step(&mut self, now: u64, lasting: Option<[u8; 16]>, mut random: impl FnMut() -> Option<[u8; 16]>) -> bool {
        let n = self.list.len();
        self.list.retain(|a| a.2 > now && lasting.is_some_and(|l| l[..8] == a.0[..8]));
        let changed = self.list.len() != n;
        let Some(l) = lasting else { return changed };
        if self.list.first().is_some_and(|a| a.1 > now) { return changed; }
        let Some(r) = random() else { return changed };
        let mut a = l;
        a[8..].copy_from_slice(&r[..8]);
        // Reserved ends (RFC 5453): the routers' anycast address, IANA's, and the anycast range. Try again next time.
        if a[8..] == [0; 8] || a[8..13] == [2, 0, 0x5e, 0xff, 0xfe] || (a[8..15] == [0xfd, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff] && a[15] >= 0x80) || a == l { return changed; }
        let spread = u32::from_be_bytes([r[8], r[9], r[10], r[11]]) as u64 % TEMP_SPREAD_MS;
        self.list.insert(0, (a, now + TEMP_PREFERRED_MS - spread, now + TEMP_VALID_MS));
        self.list.truncate(TEMP_MAX);
        true
    }
}

/// An IPv6 network this machine has addresses in: a prefix a router advertised.
struct Net6 { /** The address made from the adapter's MAC. */ lasting: [u8; 16], /** The router that said so last. */ from: [u8; 16], valid: u64, preferred: u64, temp: Temporary }

/// The IPv6 networks and routers of the link (RFC 4861 6.3.4, RFC 4862 5.5.3), from every router's advertisements.
#[derive(Default)]
pub struct Nets { list: Vec<Net6>, /** Default routers and when each stops being one, the one in use first. */ routers: Vec<([u8; 16], u64)>, /** /64s whose machines are on the link itself, and until when. */ on_link: Vec<([u8; 8], u64)> }

/// Networks at most, so that an interface with 8 addresses holds them all: each has a lasting address and up to
/// `TEMP_MAX` temporary ones, beside the link-local and the IPv4 address.
pub const NETS_MAX: usize = 2;
const ROUTERS_MAX: usize = 4;
/// An advertisement cannot end an address sooner than this (RFC 4862 5.5.3 e): anyone on the link can send one.
const VALID_LEFT_MS: u64 = 2 * 3600 * 1000;

impl Nets {
    /// Takes an advertisement in.
    pub fn note(&mut self, a: &Advert, mac: [u8; 6], now: u64) {
        let until = now + a.lifetime_s as u64 * 1000;
        match self.routers.iter().position(|r| r.0 == a.router) {
            Some(i) if a.lifetime_s == 0 => { self.routers.remove(i); }
            Some(i) => self.routers[i].1 = until,
            None if a.lifetime_s > 0 && self.routers.len() < ROUTERS_MAX => self.routers.push((a.router, until)),
            None => {}
        }
        for p in a.prefixes.iter().filter(|p| p.on_link && p.len == 64 && !is_link_local(&p.prefix) && p.prefix[0] != 0xff) {
            let mut net = [0u8; 8]; net.copy_from_slice(&p.prefix[..8]);
            self.on_link.retain(|n| n.0 != net);
            if p.valid_s > 0 && self.on_link.len() < 2 * NETS_MAX { self.on_link.push((net, now + p.valid_s as u64 * 1000)); }
        }
        for p in a.slaac() {
            let lasting = with_prefix(&p.prefix, mac);
            let (valid, preferred) = (now + p.valid_s as u64 * 1000, now + p.preferred_s as u64 * 1000);
            let room = self.list.len() < NETS_MAX;
            match self.list.iter_mut().find(|n| n.lasting == lasting) {
                Some(n) => {
                    if valid > now + VALID_LEFT_MS || valid > n.valid { n.valid = valid; } else { n.valid = n.valid.min(now + VALID_LEFT_MS); }
                    (n.preferred, n.from) = (preferred, a.router);
                }
                None if p.valid_s > 0 && room => self.list.push(Net6 { lasting, from: a.router, valid, preferred, temp: Temporary::default() }),
                None => {}
            }
        }
    }

    /// Ends what is over and brings the temporary addresses up to date (`temporary`: whether new ones may be
    /// made). The networks of the router in use come first, those not for new connections last. Answers the
    /// lasting addresses that ended.
    pub fn step(&mut self, now: u64, temporary: bool, mut random: impl FnMut() -> Option<[u8; 16]>) -> Vec<[u8; 16]> {
        self.routers.retain(|r| r.1 > now);
        self.on_link.retain(|n| n.1 > now);
        let ended = self.list.iter().filter(|n| n.valid <= now).map(|n| n.lasting).collect();
        self.list.retain(|n| n.valid > now);
        let router = self.router();
        self.list.sort_by_key(|n| (n.preferred <= now, Some(n.from) != router));
        for n in self.list.iter_mut() {
            let (lasting, new) = (n.lasting, temporary && n.preferred > now);
            n.temp.step(now, Some(lasting), || if new { random() } else { None });
        }
        ended
    }

    /// Whether the machines of `a`'s /64 are on the link itself, not behind the router.
    pub fn on_link(&self, a: &[u8; 16]) -> bool { self.on_link.iter().any(|n| n.0 == a[..8]) }
    /// The default router in use: the first that is still one, so it changes only when that one goes.
    pub fn router(&self) -> Option<[u8; 16]> { self.routers.first().map(|r| r.0) }
    pub fn routers(&self) -> impl Iterator<Item = [u8; 16]> + '_ { self.routers.iter().map(|r| r.0) }
    /// Every address, in the order new connections should take them.
    pub fn addrs(&self) -> impl Iterator<Item = [u8; 16]> + '_ { self.list.iter().flat_map(|n| n.temp.addrs().chain([n.lasting])) }
    pub fn lasting(&self) -> impl Iterator<Item = [u8; 16]> + '_ { self.list.iter().map(|n| n.lasting) }
    pub fn temporary(&self) -> impl Iterator<Item = [u8; 16]> + '_ { self.list.iter().flat_map(|n| n.temp.addrs()) }
    /// Another machine has temporary address `a`.
    pub fn drop(&mut self, a: &[u8; 16]) { for n in self.list.iter_mut() { n.temp.drop(a); } }
}

fn be16(b: &[u8], at: usize) -> Option<u16> { Some(u16::from_be_bytes([*b.get(at)?, *b.get(at + 1)?])) }
fn be32(b: &[u8], at: usize) -> Option<u32> { Some(u32::from_be_bytes([*b.get(at)?, *b.get(at + 1)?, *b.get(at + 2)?, *b.get(at + 3)?])) }

/// Reads a router advertisement from an Ethernet frame. Only advertisements that are valid by RFC 4861 6.1.2
/// are taken: hop limit 255, a link-local source, code 0, a correct checksum, no option of length zero.
pub fn parse_advert(f: &[u8]) -> Option<Advert> {
    if f.len() < 14 + 40 + 16 || f[12..14] != [0x86, 0xdd] { return None; }
    let ip = &f[14..];
    if ip[0] >> 4 != 6 || ip[6] != 58 || ip[7] != 255 { return None; }
    let plen = be16(ip, 4)? as usize;
    let msg = ip.get(40..40 + plen)?;
    if msg.len() < 16 || msg[0] != 134 || msg[1] != 0 { return None; }
    let mut src = [0u8; 16]; src.copy_from_slice(&ip[8..24]);
    let mut dst = [0u8; 16]; dst.copy_from_slice(&ip[24..40]);
    if !is_link_local(&src) || csum(&src, &dst, 58, msg) != 0 { return None; }
    let mut a = Advert { router: src, lifetime_s: be16(msg, 6)?, managed: msg[5] & 0x80 != 0, other: msg[5] & 0x40 != 0, ..Advert::default() };
    let mut o = 16;
    while o + 2 <= msg.len() {
        let (ty, len) = (msg[o], msg[o + 1] as usize * 8);
        if len == 0 || o + len > msg.len() { return None; }
        let opt = &msg[o..o + len];
        match ty {
            1 if len >= 8 => { let mut m = [0u8; 6]; m.copy_from_slice(&opt[2..8]); a.router_mac = Some(m); }
            3 if len == 32 && a.prefixes.len() < 8 => {
                let mut p = [0u8; 16]; p.copy_from_slice(&opt[16..32]);
                a.prefixes.push(Prefix { prefix: p, len: opt[2], on_link: opt[3] & 0x80 != 0, autonomous: opt[3] & 0x40 != 0, valid_s: be32(opt, 4)?, preferred_s: be32(opt, 8)? });
            }
            5 if len == 8 => a.mtu = be32(opt, 4),
            25 if len >= 24 => for d in opt[8..].chunks_exact(16).take(3) { let mut x = [0u8; 16]; x.copy_from_slice(d); if a.dns.len() < 8 { a.dns.push((x, be32(opt, 4)?)); } },
            _ => {}
        }
        o += len;
    }
    Some(a)
}

/// Parses an IPv6 address in words (RFC 4291 2.2: groups of hex, one `::`, a dotted IPv4 tail).
pub fn parse_ip6(s: &str) -> Option<[u8; 16]> {
    if s.is_empty() || s.len() > 45 { return None; }
    let (head, tail) = match s.find("::") { Some(i) => (&s[..i], Some(&s[i + 2..])), None => (s, None) };
    if tail.is_some_and(|t| t.contains("::")) { return None; }
    fn groups(part: &str, last: bool) -> Option<Vec<u16>> {
        let mut g = Vec::new();
        if part.is_empty() { return Some(g); }
        let pieces: Vec<&str> = part.split(':').collect();
        for (i, p) in pieces.iter().enumerate() {
            if last && i == pieces.len() - 1 && p.contains('.') {
                let mut o = [0u8; 4];
                let mut it = p.split('.');
                for b in o.iter_mut() { let t = it.next()?; if t.is_empty() || t.len() > 3 { return None; } *b = t.parse().ok()?; }
                if it.next().is_some() { return None; }
                g.push(u16::from_be_bytes([o[0], o[1]])); g.push(u16::from_be_bytes([o[2], o[3]]));
            } else {
                if p.is_empty() || p.len() > 4 { return None; }
                g.push(u16::from_str_radix(p, 16).ok()?);
            }
        }
        Some(g)
    }
    let h = groups(head, tail.is_none())?;
    let t = match tail { Some(t) => groups(t, true)?, None => Vec::new() };
    let n = h.len() + t.len();
    if (tail.is_none() && n != 8) || (tail.is_some() && n > 7) { return None; }
    let mut all = h;
    all.resize(8 - t.len(), 0);
    all.extend(t);
    let mut a = [0u8; 16];
    for (i, g) in all.iter().enumerate() { a[2 * i..2 * i + 2].copy_from_slice(&g.to_be_bytes()); }
    Some(a)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::filter::addr_str;

    const MAC: [u8; 6] = [0x52, 0x54, 0x00, 0x12, 0x34, 0x56];

    fn advert(opts: &[u8], hop: u8, src: [u8; 16]) -> Vec<u8> {
        let mut msg = alloc::vec![134u8, 0, 0, 0, 64, 0, 0x07, 0x08, 0, 0, 0, 0, 0, 0, 0, 0];
        msg.extend_from_slice(opts);
        let dst = [0xff, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1];
        let c = icmp6_checksum(&src, &dst, &msg);
        msg[2..4].copy_from_slice(&c.to_be_bytes());
        let mut f = alloc::vec![0x33, 0x33, 0, 0, 0, 1, 0x52, 0x55, 0x0a, 0, 2, 2, 0x86, 0xdd, 0x60, 0, 0, 0];
        f.extend_from_slice(&(msg.len() as u16).to_be_bytes());
        f.extend_from_slice(&[58, hop]);
        f.extend_from_slice(&src);
        f.extend_from_slice(&dst);
        f.extend(msg);
        f
    }
    fn slirp_opts() -> Vec<u8> {
        let mut o = alloc::vec![1u8, 1, 0x52, 0x55, 0x0a, 0, 2, 2];
        // Prefix fec0::/64, on-link and autonomous, valid 86400 s, preferred 14400 s.
        o.extend_from_slice(&[3, 4, 64, 0xc0, 0, 1, 0x51, 0x80, 0, 0, 0x38, 0x40, 0, 0, 0, 0]);
        o.extend_from_slice(&[0xfe, 0xc0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        o.extend_from_slice(&[5, 1, 0, 0, 0, 0, 0x05, 0xdc]);
        o.extend_from_slice(&[25, 3, 0, 0, 0, 0, 0x0e, 0x10]);
        o.extend_from_slice(&[0xfe, 0xc0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 3]);
        o
    }
    fn router_ll() -> [u8; 16] { parse_ip6("fe80::2").unwrap() }

    #[test]
    fn link_local_and_slaac_addresses() {
        assert_eq!(addr_str(&link_local(MAC)), "fe80::5054:ff:fe12:3456");
        let a = parse_advert(&advert(&slirp_opts(), 255, router_ll())).unwrap();
        assert_eq!(a.lifetime_s, 0x0708);
        assert_eq!(a.prefixes.len(), 1);
        assert_eq!(a.mtu, Some(1500));
        assert_eq!(a.dns, alloc::vec![(parse_ip6("fec0::3").unwrap(), 3600)]);
        assert_eq!(a.router_mac, Some([0x52, 0x55, 0x0a, 0, 2, 2]));
        let (addr, valid) = a.slaac().map(|p| (with_prefix(&p.prefix, MAC), p.valid_s)).next().unwrap();
        assert_eq!(addr_str(&addr), "fec0::5054:ff:fe12:3456");
        assert_eq!(valid, 86400);
    }

    #[test]
    fn invalid_adverts_are_ignored() {
        let good = advert(&slirp_opts(), 255, router_ll());
        assert!(parse_advert(&good).is_some());
        assert!(parse_advert(&advert(&slirp_opts(), 64, router_ll())).is_none(), "hop limit below 255: not from the link");
        assert!(parse_advert(&advert(&slirp_opts(), 255, parse_ip6("2001:db8::1").unwrap())).is_none(), "not link-local");
        let mut bad = good.clone();
        let n = bad.len(); bad[n - 1] ^= 1;
        assert!(parse_advert(&bad).is_none(), "checksum");
        let mut zero = slirp_opts(); zero[1] = 0;
        assert!(parse_advert(&advert(&zero, 255, router_ll())).is_none(), "an option of length zero");
        for k in 0..good.len() { let _ = parse_advert(&good[..k]); }
        let mut x: u32 = 3;
        for i in 14..good.len() { for _ in 0..16 { x ^= x << 13; x ^= x >> 17; x ^= x << 5; let mut g = good.clone(); g[i] = x as u8; let _ = parse_advert(&g); } }
    }

    #[test]
    fn prefixes_not_to_use() {
        // Not autonomous, not /64, link-local, multicast, preferred past valid: no address.
        for (len, flags, pfx, valid, pref) in [(64u8, 0x80u8, "2001:db8::", 100u32, 50u32), (48, 0xc0, "2001:db8::", 100, 50), (64, 0xc0, "fe80::", 100, 50),
                                               (64, 0xc0, "ff02::", 100, 50), (64, 0xc0, "2001:db8::", 100, 200)] {
            let mut o = alloc::vec![3u8, 4, len, flags];
            o.extend_from_slice(&valid.to_be_bytes()); o.extend_from_slice(&pref.to_be_bytes()); o.extend_from_slice(&[0; 4]);
            o.extend_from_slice(&parse_ip6(pfx).unwrap());
            let a = parse_advert(&advert(&o, 255, router_ll())).unwrap();
            assert!(a.slaac().next().is_none(), "{} /{} {:x}", pfx, len, flags);
        }
    }

    #[test]
    fn duplicate_addresses_are_noticed() {
        let a = parse_ip6("2001:db8::1:2:3").unwrap();
        let other = [2, 0, 0, 0, 0, 9];
        let p = probe(other, &a);
        assert_eq!(&p[..6], &[0x33, 0x33, 0xff, 2, 0, 3]);
        assert_eq!(claimed(&p, MAC), Some(a), "another machine about to take it");
        assert_eq!(claimed(&p, other), None, "our own frame come back");
        // An ordinary question (it has a source) is not a claim, a neighbour advertisement is.
        let with = |ty: u8, src: [u8; 16]| {
            let mut f = p.clone();
            f[54] = ty; f[22..38].copy_from_slice(&src);
            f[56..58].copy_from_slice(&[0, 0]);
            let mut dst = [0u8; 16]; dst.copy_from_slice(&f[38..54]);
            let c = icmp6_checksum(&src, &dst, &f[54..]);
            f[56..58].copy_from_slice(&c.to_be_bytes());
            f
        };
        assert_eq!(claimed(&with(135, router_ll()), MAC), None);
        let na = with(136, router_ll());
        assert_eq!(claimed(&na, MAC), Some(a));
        for k in 0..na.len() { assert_eq!(claimed(&na[..k], MAC), None); }
        for i in 14..na.len() { let mut g = na.clone(); g[i] ^= 0x40; if g[14..18] == na[14..18] { assert_ne!(claimed(&g, MAC), Some(a), "byte {i}"); } }

        let b = parse_ip6("2001:db8::9").unwrap();
        let mut c = Checks::default();
        assert_eq!(c.want(&[a, b], 0), [a, b]);
        assert!(c.want(&[a, b], 10).is_empty(), "asked once");
        assert!(!c.usable(&a) && c.free(PROBE_MS - 1).is_none());
        assert_eq!(c.claim(&a), Some(Checked::Taken(a)));
        assert_eq!((c.free(PROBE_MS), c.free(PROBE_MS)), (Some(Checked::Free(b)), None));
        assert!(c.usable(&b) && !c.usable(&a) && c.taken() == 1);
        assert_eq!(c.claim(&b), None, "in use already");
        assert!(c.want(&[a, b], 20).is_empty(), "not asked again");
        assert!(c.want(&[a], 20).is_empty() && !c.usable(&b));
        assert_eq!(c.want(&[b], 20), [b], "asked again after a time away");
    }

    #[test]
    fn dns_servers_come_and_go() {
        let ip = |s: &str| parse_ip6(s).unwrap();
        let ad = |d: &[(&str, u32)]| Advert { dns: d.iter().map(|x| (ip(x.0), x.1)).collect(), ..Advert::default() };
        let mut l = Vec::new();
        assert!(note_dns(&mut l, &ad(&[("2001:db8::53", 60), ("ff02::1", 60), ("::1", 60), ("::ffff:10.0.0.1", 60), ("fe80::1", 30)]), 1000));
        assert_eq!(l, [(ip("2001:db8::53"), 61_000), (ip("fe80::1"), 31_000)]);
        assert!(!note_dns(&mut l, &ad(&[("2001:db8::53", 100)]), 2000), "only its time changed");
        assert_eq!(l[0].1, 102_000);
        assert!(note_dns(&mut l, &ad(&[]), 31_000), "one ended");
        assert!(note_dns(&mut l, &ad(&[("2001:db8::53", 0)]), 32_000), "taken back");
        assert!(l.is_empty());
        note_dns(&mut l, &ad(&[("2001:db8::1", 9), ("2001:db8::2", 9), ("2001:db8::3", 9), ("2001:db8::4", 9)]), 0);
        assert_eq!(l.len(), DNS_MAX);
    }

    #[test]
    fn temporary_addresses_change_daily() {
        let lasting = parse_ip6("2001:db8::5054:ff:fe12:3456").unwrap();
        let mut n = 0u8;
        let mut rnd = || { n += 1; Some([n; 16]) };
        let mut t = Temporary::default();
        assert!(!t.step(0, None, &mut rnd));
        assert!(!t.step(0, Some(lasting), || None), "no random numbers, no address");
        assert!(t.step(0, Some(lasting), &mut rnd));
        let first = t.addrs().next().unwrap();
        assert_eq!(addr_str(&first), "2001:db8::101:101:101:101");
        assert!(!t.step(TEMP_PREFERRED_MS - TEMP_SPREAD_MS - 1, Some(lasting), &mut rnd));
        assert!(t.step(TEMP_PREFERRED_MS, Some(lasting), &mut rnd));
        assert_eq!(t.addrs().map(|a| a[8]).collect::<Vec<_>>(), [2, 1], "the old one stays for its connections");
        assert!(t.step(TEMP_VALID_MS, Some(lasting), &mut rnd));
        assert_eq!(t.addrs().map(|a| a[8]).collect::<Vec<_>>(), [3, 2]);
        let other = parse_ip6("2001:db8:1::1").unwrap();
        assert!(t.step(TEMP_VALID_MS, Some(other), &mut rnd));
        assert!(t.addrs().all(|a| a[..8] == other[..8]) && t.addrs().count() == 1, "another prefix, another address");
        assert!(t.step(TEMP_VALID_MS, None, &mut rnd) && t.addrs().count() == 0);
        for bad in [[0u8; 16], [2, 0, 0x5e, 0xff, 0xfe, 1, 2, 3, 0, 0, 0, 0, 0, 0, 0, 0], [0xfd, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x80, 0, 0, 0, 0, 0, 0, 0, 0]] {
            assert!(!Temporary::default().step(0, Some(lasting), || Some(bad)));
        }
    }

    #[test]
    fn two_routers_and_their_networks() {
        let (r1, r2) = ([0xfe, 0x80, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1], [0xfe, 0x80, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2]);
        let pfx = |n: u8| { let mut p = [0u8; 16]; p[..4].copy_from_slice(&[0x20, 0x01, 0x0d, 0xb8]); p[5] = n; p };
        let ad = |router, lifetime_s, n: u8, valid_s, preferred_s| Advert { router, lifetime_s, prefixes: alloc::vec![Prefix { prefix: pfx(n), len: 64, on_link: true, autonomous: true, valid_s, preferred_s }], ..Advert::default() };
        let mut seed = 7u8;
        let mut rnd = || { seed += 1; Some([seed; 16]) };
        let (l1, l2) = (with_prefix(&pfx(1), MAC), with_prefix(&pfx(2), MAC));
        let mut n = Nets::default();
        n.note(&ad(r1, 1800, 1, 86400, 14400), MAC, 0);
        n.note(&ad(r2, 1800, 2, 86400, 14400), MAC, 10);
        n.note(&ad(r2, 1800, 3, 86400, 14400), MAC, 10);
        assert!(n.step(20, true, &mut rnd).is_empty());
        // Both networks, a third has no room; the first router's come first, temporary before lasting.
        assert_eq!((n.router(), n.lasting().collect::<Vec<_>>()), (Some(r1), alloc::vec![l1, l2]));
        let all: Vec<_> = n.addrs().collect();
        assert_eq!((all.len(), all[1], all[3]), (4, l1, l2));
        assert!(all[0][..8] == l1[..8] && all[2][..8] == l2[..8]);
        // The first router leaves: the second takes over and its network goes first; the addresses stay.
        n.note(&Advert { router: r1, ..Advert::default() }, MAC, 1000);
        n.step(1000, true, &mut rnd);
        assert_eq!((n.router(), n.lasting().collect::<Vec<_>>(), n.addrs().count()), (Some(r2), alloc::vec![l2, l1], 4));
        // Back again, it waits its turn; the second runs out in silence.
        n.note(&ad(r1, 9000, 1, 86400, 14400), MAC, 2000);
        n.step(2000, true, &mut rnd);
        assert_eq!(n.router(), Some(r2));
        n.step(1_801_000, true, &mut rnd);
        assert_eq!(n.router(), Some(r1));
        // A network withdrawn: not for new connections at once, gone after two hours and not sooner.
        let t = 2_000_000;
        n.note(&ad(r1, 9000, 1, 0, 0), MAC, t);
        assert!(n.step(t, true, &mut rnd).is_empty());
        assert_eq!(n.lasting().collect::<Vec<_>>(), [l2, l1]);
        n.note(&ad(r1, 9000, 1, 0, 0), MAC, t + VALID_LEFT_MS - 1);
        assert!(n.step(t + VALID_LEFT_MS - 1, true, &mut rnd).is_empty());
        assert_eq!(n.step(t + VALID_LEFT_MS, true, &mut rnd), [l1]);
        // A change every day never holds more than an interface does.
        for day in 0..9u64 { n.note(&ad(r1, 9000, 1, u32::MAX, u32::MAX), MAC, day * TEMP_PREFERRED_MS); n.note(&ad(r2, 9000, 2, u32::MAX, u32::MAX), MAC, day * TEMP_PREFERRED_MS); n.step(day * TEMP_PREFERRED_MS, true, &mut rnd); assert!(n.addrs().count() <= 6); }
    }

    #[test]
    fn solicitation_is_well_formed() {
        let ll = link_local(MAC);
        let f = router_solicitation(MAC, &ll);
        assert_eq!(&f[..6], &[0x33, 0x33, 0, 0, 0, 2]);
        assert_eq!(f[14 + 7], 255);
        let msg = &f[14 + 40..];
        assert_eq!(msg[0], 133);
        assert_eq!(icmp6_checksum(&ll, &ALL_ROUTERS, msg), 0, "the checksum over the message, its own field included, is zero");
        assert_eq!(u16::from_be_bytes([f[18], f[19]]) as usize, msg.len());
    }

    #[test]
    fn ipv6_words_parse() {
        for (t, ok) in [("fec0::2", true), ("::", true), ("::1", true), ("fe80::5054:ff:fe12:3456", true), ("2001:db8:0:0:0:0:0:1", true),
                        ("::ffff:10.0.2.2", true), ("1:2:3:4:5:6:7:8", true), ("1:2:3:4:5:6:7:8:9", false), ("1::2::3", false), ("12345::", false),
                        ("g::", false), ("", false), (":", false), ("1:2:3:4:5:6:7", false), ("::1.2.3.256", false), ("10.0.2.2", false)] {
            assert_eq!(parse_ip6(t).is_some(), ok, "{}", t);
        }
        for t in ["fec0::2", "::", "::1", "fe80::5054:ff:fe12:3456", "2001:db8::1", "1:0:0:5::1"] { assert_eq!(addr_str(&parse_ip6(t).unwrap()), t); }
        assert_eq!(parse_ip6("::ffff:10.0.2.2"), Some(crate::filter::v4([10, 0, 2, 2])));
    }
}
