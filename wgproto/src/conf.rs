//! The tunnel's configuration file (wg-quick style), and which destinations go through the tunnel.
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use zeroize::Zeroize;

/// An address of either family: IPv6, with IPv4 addresses mapped (`::ffff:a.b.c.d`), as in `netproto::filter`.
pub type Addr = [u8; 16];
/// A network: an address and how many of its bits count (an IPv4 /8 is 104 bits of the mapped address).
pub type Net = (Addr, u8);

const MAPPED: [u8; 12] = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xff, 0xff];
/// An IPv4 address as an [`Addr`].
pub const fn v4(a: [u8; 4]) -> Addr { [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xff, 0xff, a[0], a[1], a[2], a[3]] }
/// Whether an address is an IPv4 one.
pub fn is_v4(a: &Addr) -> bool { a[..12] == MAPPED }

/// Whether `a` lies in `net`. `::/0` is every IPv6 address and no IPv4 one.
pub fn in_net(a: &Addr, net: &Net) -> bool {
    let mask = u128::MAX.checked_shl(128 - net.1.min(128) as u32).unwrap_or(0);
    is_v4(a) == is_v4(&net.0) && u128::from_be_bytes(*a) & mask == u128::from_be_bytes(net.0) & mask
}

/// What the tunnel needs to know of an IP packet: its length without what follows it (the padding), and between whom.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Packet { pub len: usize, pub src: Addr, pub dst: Addr }
/// Reads an IPv4 or IPv6 header; None for anything else, and for a packet that is not all there.
pub fn packet(p: &[u8]) -> Option<Packet> {
    let at = |i: usize, n: usize| p.get(i..i + n);
    let (len, src, dst) = match p.first()? >> 4 {
        4 => (u16::from_be_bytes(at(2, 2)?.try_into().ok()?) as usize, v4(at(12, 4)?.try_into().ok()?), v4(at(16, 4)?.try_into().ok()?)),
        6 => (40 + u16::from_be_bytes(at(4, 2)?.try_into().ok()?) as usize, at(8, 16)?.try_into().ok()?, at(24, 16)?.try_into().ok()?),
        _ => return None,
    };
    // An IPv6 header with IPv4 addresses in the mapped form would pass for an IPv4 packet.
    if p[0] >> 4 == 6 && (is_v4(&src) || is_v4(&dst)) { return None; }
    (len >= 20 && len <= p.len()).then_some(Packet { len, src, dst })
}

/// Networks nobody on the internet uses: a link may keep traffic to its own network from the tunnel only for these.
/// A hostile network could otherwise hand out public addresses as "local" ones and so see traffic to them.
fn private(n: &Net) -> bool {
    const PRIVATE: [Net; 6] = [(v4([10, 0, 0, 0]), 104), (v4([172, 16, 0, 0]), 108), (v4([192, 168, 0, 0]), 112), (v4([169, 254, 0, 0]), 112),
        ([0xfc, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0], 7), ([0xfe, 0x80, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0], 10)];
    PRIVATE.iter().any(|p| n.1 >= p.1 && in_net(&n.0, p))
}

/// Destinations that mean something on this link only: link-local and multicast addresses, and the broadcast one.
fn link_only(a: &Addr) -> bool {
    if is_v4(a) { a[12] >= 224 || a[12..14] == [169, 254] || a[12] == 0 || a[12] == 127 }
    else { a[0] == 0xff || (a[0] == 0xfe && a[1] & 0xc0 == 0x80) || a[..15] == [0; 15] }
}

/// Whether traffic to `dst` goes through a tunnel to the networks `allowed` on a machine whose link reaches the
/// networks `links` directly: the longest matching network decides, as in a routing table, so that `0.0.0.0/0`
/// leaves the printer next door reachable. Only private networks count for the link.
pub fn through(dst: &Addr, allowed: &[Net], links: &[Net]) -> bool {
    if link_only(dst) { return false; }
    let longest = |nets: &mut dyn Iterator<Item = &Net>| nets.filter(|n| in_net(dst, n)).map(|n| n.1).max();
    match (longest(&mut allowed.iter()), longest(&mut links.iter().filter(|n| private(n)))) {
        (None, _) => false,
        (Some(_), None) => true,
        (Some(a), Some(l)) => a > l,
    }
}

/// Where the peer is: an address, or a name to look up.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Host { Addr(Addr), Name(String) }

/// A wg-quick style configuration: `[Interface]` with `PrivateKey` and `Address` (IPv4 or IPv6, a list or several
/// lines), and optionally `DNS`, `MTU` and `ListenPort`; one `[Peer]` with `PublicKey`, `Endpoint` (an address or a
/// name, and a port), `AllowedIPs`, and optionally `PresharedKey` and `PersistentKeepalive`. Other keys (`Table`,
/// `PostUp`, ...) are refused, so nothing is silently ignored.
#[derive(Clone, PartialEq, Eq)]
pub struct WgConf {
    pub private: [u8; 32],
    /// This machine inside the tunnel, each with its network.
    pub addresses: Vec<Net>,
    /// The resolvers to ask while the tunnel is up; none: the network's own.
    pub dns: Vec<Addr>,
    /// The largest packet inside the tunnel, if the file says.
    pub mtu: Option<u16>,
    /// The local UDP port, if the file says.
    pub listen_port: Option<u16>,
    pub peer_public: [u8; 32],
    pub psk: [u8; 32],
    pub endpoint: (Host, u16),
    pub allowed: Vec<Net>,
    pub keepalive_s: u16,
}

impl Drop for WgConf { fn drop(&mut self) { self.private.zeroize(); self.psk.zeroize(); } }
/// Without the keys, so that a debug line cannot carry them.
impl core::fmt::Debug for WgConf {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("WgConf").field("addresses", &self.addresses).field("endpoint", &self.endpoint).field("allowed", &self.allowed).finish_non_exhaustive()
    }
}

/// The most of each list a file may hold.
pub const ADDRESSES_MAX: usize = 4;
pub const DNS_MAX: usize = 3;
pub const ALLOWED_MAX: usize = 64;
/// The least and most `MTU`: IPv6 needs 1280, and 1420 is what a 1500-byte network leaves of a packet.
pub const MTU_MIN: u16 = 1280;
pub const MTU_MAX: u16 = 1420;

/// An IPv4 or IPv6 address in the usual spelling.
pub fn addr(s: &str) -> Option<Addr> {
    if let Ok(a) = s.parse::<core::net::Ipv4Addr>() { return Some(v4(a.octets())); }
    // The mapped form is IPv4 to everything here: written that way it is more likely a mistake.
    s.parse::<core::net::Ipv6Addr>().ok().map(|a| a.octets()).filter(|a| !is_v4(a))
}
/// `address/length`; a bare address is that one address where `bare` allows it.
fn cidr(s: &str, bare: bool) -> Option<Net> {
    let (a, l) = match s.split_once('/') { Some((a, l)) => (addr(a)?, Some(l.parse::<u8>().ok()?)), None if bare => (addr(s)?, None), None => return None };
    let off = if is_v4(&a) { 96 } else { 0 };
    let l = l.unwrap_or(128 - off);
    (l <= 128 - off).then_some((a, l + off))
}
/// `host:port`, with an IPv6 address in brackets.
fn endpoint(s: &str) -> Option<(Host, u16)> {
    let (h, p) = s.rsplit_once(':')?;
    let p = p.parse::<u16>().ok().filter(|p| *p > 0)?;
    let h = match h.strip_prefix('[') {
        Some(x) => Host::Addr(x.strip_suffix(']').and_then(addr).filter(|a| !is_v4(a))?),
        None => match addr(h) {
            Some(a) if is_v4(&a) => Host::Addr(a),
            Some(_) => return None,
            // A name has a letter somewhere: 10.0.0 or 1.2.3.256 is a mistyped address.
            None => Host::Name((!h.is_empty() && h.len() <= 253 && h.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_')) && h.bytes().any(|b| b.is_ascii_alphabetic())).then(|| String::from(h))?),
        },
    };
    Some((h, p))
}

/// Parses a configuration; errors name the line, never a key's value.
pub fn parse_conf(text: &str) -> Result<WgConf, String> {
    use super::key_from_base64;
    let mut c = WgConf { private: [0; 32], addresses: Vec::new(), dns: Vec::new(), mtu: None, listen_port: None, peer_public: [0; 32], psk: [0; 32], endpoint: (Host::Name(String::new()), 0), allowed: Vec::new(), keepalive_s: 0 };
    let (mut private, mut public) = (false, false);
    let mut section = "";
    let mut peers = 0;
    for (i, raw) in text.lines().enumerate() {
        let line = raw.split('#').next().unwrap_or("").trim();
        if line.is_empty() { continue; }
        let n = i + 1;
        if line.starts_with('[') {
            section = match line { "[Interface]" => "interface", "[Peer]" => { peers += 1; "peer" } _ => return Err(format!("line {}: unknown section {}", n, line)) };
            if peers > 1 { return Err(format!("line {}: only one [Peer] is supported", n)); }
            continue;
        }
        let Some((k, v)) = line.split_once('=') else { return Err(format!("line {}: expected Key = value", n)) };
        let (k, v) = (k.trim(), v.trim());
        let bad = |what: &str| format!("line {}: {} is not {}", n, k, what);
        let many = |most: usize| format!("line {}: more than {} in {}", n, most, k);
        match (section, k) {
            ("interface", "PrivateKey") => { c.private = key_from_base64(v).ok_or_else(|| bad("a base64 key"))?; private = true; }
            ("interface", "Address") => for part in v.split(',') {
                if c.addresses.len() == ADDRESSES_MAX { return Err(many(ADDRESSES_MAX)); }
                c.addresses.push(cidr(part.trim(), false).filter(|a| !link_only(&a.0)).ok_or_else(|| bad("an address with a prefix length"))?);
            },
            ("interface", "DNS") => for part in v.split(',') {
                if c.dns.len() == DNS_MAX { return Err(many(DNS_MAX)); }
                c.dns.push(addr(part.trim()).filter(|a| !link_only(a)).ok_or_else(|| bad("a list of resolvers' addresses"))?);
            },
            ("interface", "MTU") => c.mtu = Some(v.parse().ok().filter(|m| (MTU_MIN..=MTU_MAX).contains(m)).ok_or_else(|| bad("a size from 1280 to 1420"))?),
            ("interface", "ListenPort") => c.listen_port = Some(v.parse().ok().filter(|p| *p > 0).ok_or_else(|| bad("a port"))?),
            ("peer", "PublicKey") => { c.peer_public = key_from_base64(v).ok_or_else(|| bad("a base64 key"))?; public = true; }
            ("peer", "PresharedKey") => c.psk = key_from_base64(v).ok_or_else(|| bad("a base64 key"))?,
            ("peer", "Endpoint") => c.endpoint = endpoint(v).ok_or_else(|| bad("an address or a name, and a port"))?,
            ("peer", "AllowedIPs") => for part in v.split(',') {
                if c.allowed.len() == ALLOWED_MAX { return Err(many(ALLOWED_MAX)); }
                c.allowed.push(cidr(part.trim(), true).ok_or_else(|| bad("a list of networks"))?);
            },
            ("peer", "PersistentKeepalive") => c.keepalive_s = if v == "off" { 0 } else { v.parse().ok().filter(|s| *s <= 3600).ok_or_else(|| bad("seconds (0 to 3600) or off"))? },
            ("", _) => return Err(format!("line {}: {} outside a section", n, k)),
            _ => return Err(format!("line {}: {} is not supported in this section", n, k)),
        }
    }
    let missing = |what: &str| Err(format!("missing {}", what));
    if !private { return missing("[Interface] PrivateKey"); }
    if c.addresses.is_empty() { return missing("[Interface] Address"); }
    if !public { return missing("[Peer] PublicKey"); }
    if c.endpoint.1 == 0 { return missing("[Peer] Endpoint"); }
    if c.allowed.is_empty() { return missing("[Peer] AllowedIPs"); }
    Ok(c)
}
