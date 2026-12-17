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

/// A prefix from a router advertisement.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Prefix { pub prefix: [u8; 16], pub len: u8, pub on_link: bool, pub autonomous: bool, pub valid_s: u32, pub preferred_s: u32 }

/// What a router advertisement says.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Advert {
    /// The router (its link-local source address) and how long it is a default router (0: not one).
    pub router: [u8; 16], pub lifetime_s: u16,
    pub prefixes: Vec<Prefix>,
    pub mtu: Option<u32>,
    pub dns: Vec<[u8; 16]>,
    pub router_mac: Option<[u8; 6]>,
}

impl Advert {
    /// The address to make from the advertisement: the first autonomous /64 prefix with a valid lifetime that is
    /// not link-local, and its valid lifetime in seconds.
    pub fn slaac(&self, mac: [u8; 6]) -> Option<([u8; 16], u32)> {
        self.prefixes.iter().find(|p| p.autonomous && p.len == 64 && p.valid_s > 0 && p.preferred_s <= p.valid_s && !is_link_local(&p.prefix) && p.prefix[0] != 0xff)
            .map(|p| (with_prefix(&p.prefix, mac), p.valid_s))
    }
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
    let mut a = Advert { router: src, lifetime_s: be16(msg, 6)?, ..Advert::default() };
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
            25 if len >= 24 => for d in opt[8..].chunks_exact(16).take(3) { let mut x = [0u8; 16]; x.copy_from_slice(d); a.dns.push(x); },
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
        assert_eq!(a.dns, alloc::vec![parse_ip6("fec0::3").unwrap()]);
        assert_eq!(a.router_mac, Some([0x52, 0x55, 0x0a, 0, 2, 2]));
        let (addr, valid) = a.slaac(MAC).unwrap();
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
                                               (64, 0xc0, "ff02::", 100, 50), (64, 0xc0, "2001:db8::", 100, 200), (64, 0xc0, "2001:db8::", 0, 0)] {
            let mut o = alloc::vec![3u8, 4, len, flags];
            o.extend_from_slice(&valid.to_be_bytes()); o.extend_from_slice(&pref.to_be_bytes()); o.extend_from_slice(&[0; 4]);
            o.extend_from_slice(&parse_ip6(pfx).unwrap());
            let a = parse_advert(&advert(&o, 255, router_ll())).unwrap();
            assert!(a.slaac(MAC).is_none(), "{} /{} {:x}", pfx, len, flags);
        }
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
