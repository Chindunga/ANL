//! Which hosts an app may connect to: the `hosts` key of its manifest. Without the key the `network` permission
//! reaches everything; with it, only what is listed.

use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::net::{IpAddr, Ipv4Addr, Ipv6Addr};

/// Most entries in one manifest.
pub const MAX_HOSTS: usize = 16;

/// One entry: `example.com`, `*.example.com` (every name below it, not itself), an address (`192.0.2.1`,
/// `[2001:db8::1]`), each with an optional `:port`; or `listen`, to take connections from others.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Dest { Name { name: String, below: bool, port: Option<u16> }, Addr { addr: IpAddr, port: Option<u16> }, Listen }

/// A destination as text: brackets go only around IPv6 addresses, and a name's final dot means nothing.
fn address(host: &str) -> Option<IpAddr> {
    match host.strip_prefix('[').and_then(|h| h.strip_suffix(']')) {
        Some(h) => h.parse::<Ipv6Addr>().ok().map(IpAddr::V6),
        None => host.parse::<Ipv4Addr>().ok().map(IpAddr::V4).or_else(|| host.parse::<Ipv6Addr>().ok().map(IpAddr::V6)),
    }
}

/// A host name: letters, digits and hyphens between dots. Its last label is not a number, so an address written
/// in a way the parser does not know is never taken for a name.
fn name_ok(n: &str) -> bool {
    !n.is_empty() && n.len() <= 253
        && n.split('.').all(|l| !l.is_empty() && l.len() <= 63 && !l.starts_with('-') && !l.ends_with('-') && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
        && !n.rsplit('.').next().is_some_and(|l| l.bytes().all(|b| b.is_ascii_digit()))
}

impl Dest {
    fn parse(w: &str) -> Option<Dest> {
        if w == "listen" { return Some(Dest::Listen); }
        // The port is after the last colon, unless that colon is inside brackets.
        let (host, port) = match w.rsplit_once(':') {
            Some((h, p)) if !p.contains(']') => (h, Some(p.parse::<u16>().ok().filter(|n| *n != 0 && !p.starts_with(['+', '0']))?)),
            _ => (w, None),
        };
        // An IPv6 address without brackets would be cut at its last colon.
        if host.contains(':') && !host.starts_with('[') { return None; }
        if let Some(addr) = address(host) { return Some(Dest::Addr { addr, port }); }
        let (name, below) = match host.strip_prefix("*.") { Some(n) => (n, true), None => (host, false) };
        // `*.com` would be nearly everything.
        if !name_ok(name) || (below && !name.contains('.')) { return None; }
        Some(Dest::Name { name: name.to_ascii_lowercase(), below, port })
    }

    fn admits(&self, host: &str, port: u16) -> bool {
        match self {
            Dest::Listen => false,
            Dest::Addr { addr, port: p } => p.is_none_or(|p| p == port) && address(host) == Some(*addr),
            Dest::Name { name, below, port: p } => {
                let h = host.strip_suffix('.').unwrap_or(host);
                if !p.is_none_or(|p| p == port) || address(h).is_some() { return false; }
                if !*below { return h.eq_ignore_ascii_case(name); }
                // At least one label, then a dot, then the name.
                h.len() > name.len() + 1 && h.is_char_boundary(h.len() - name.len()) && {
                    let (front, back) = h.split_at(h.len() - name.len());
                    front.len() > 1 && front.ends_with('.') && back.eq_ignore_ascii_case(name)
                }
            }
        }
    }

    pub fn text(&self) -> String {
        let with = |h: String, p: &Option<u16>| match p { Some(p) => alloc::format!("{}:{}", h, p), None => h };
        match self {
            Dest::Listen => String::from("listen"),
            Dest::Addr { addr: IpAddr::V6(a), port } => with(alloc::format!("[{}]", a), port),
            Dest::Addr { addr, port } => with(addr.to_string(), port),
            Dest::Name { name, below, port } => with(if *below { alloc::format!("*.{}", name) } else { name.clone() }, port),
        }
    }
}

/// The value of `hosts`. An empty list is refused: it would read like "no limit".
pub fn parse(v: &str) -> Option<Vec<Dest>> {
    let list: Option<Vec<Dest>> = v.split(',').map(|w| Dest::parse(w.trim())).collect();
    list.filter(|l| !l.is_empty() && l.len() <= MAX_HOSTS)
}

/// Whether a list lets a program connect to `host`, as it named it. `*` as the host is listening.
pub fn admits(list: &[Dest], host: &str, port: u16) -> bool {
    if host == "*" { return list.contains(&Dest::Listen); }
    list.iter().any(|d| d.admits(host, port))
}

pub fn text(list: &[Dest]) -> String { list.iter().map(Dest::text).collect::<Vec<_>>().join(", ") }

#[cfg(test)]
mod tests {
    use super::*;
    fn may(v: &str, host: &str, port: u16) -> bool { admits(&parse(v).unwrap(), host, port) }

    #[test]
    fn names_match_whole_labels_and_ports() {
        assert!(may("example.com", "example.com", 443) && may("example.com", "EXAMPLE.com.", 80));
        assert!(!may("example.com", "www.example.com", 443) && !may("example.com", "badexample.com", 443));
        assert!(may("example.com:443", "example.com", 443) && !may("example.com:443", "example.com", 80));
        assert!(may("*.example.com", "a.example.com", 1) && may("*.example.com", "a.b.Example.com", 1));
        for h in ["example.com", ".example.com", "badexample.com", "example.com.evil.net", "", "."] { assert!(!may("*.example.com", h, 1), "{}", h); }
        assert!(!may("*.example.com", "\u{e9}xample.com", 1));
    }

    #[test]
    fn addresses_match_only_addresses() {
        assert!(may("10.0.2.2:8080", "10.0.2.2", 8080) && !may("10.0.2.2:8080", "10.0.2.2", 80) && !may("10.0.2.2", "10.0.2.20", 80));
        // Other ways to write the same address are refused rather than guessed at.
        for h in ["010.0.2.2", "10.0.2.2.", "0x0a.0.2.2", "167772674", "::ffff:10.0.2.2"] { assert!(!may("10.0.2.2", h, 80), "{}", h); }
        assert!(may("[2001:db8::1]:443", "2001:DB8:0::1", 443) && may("[2001:db8::1]", "[2001:db8::1]", 9));
        assert!(!may("[2001:db8::1]", "2001:db8::2", 9));
    }

    #[test]
    fn listening_is_an_entry_of_its_own() {
        assert!(may("a.example, listen", "*", 80) && !may("a.example", "*", 80) && !may("*.a.example", "*", 80));
        assert!(!may("listen", "a.example", 80));
    }

    #[test]
    fn bad_entries_are_refused() {
        for v in ["", ",", "a.example,", "*", "*.com", "*.", "a..b", "-a.b", "a_b.c", "a.example:0", "a.example:", "a.example:+80", "a.example:65536", "a.example:080", "http://a.example", "2001:db8::1",
            "1.2.3", "a.b.1", "*.1.2.3.4", "a*.example.com", "[1.2.3.4]", "[::1"] { assert!(parse(v).is_none(), "{:?}", v); }
        let many: Vec<&str> = core::iter::repeat_n("a.example", MAX_HOSTS + 1).collect();
        assert!(parse(&many.join(",")).is_none() && parse(&many[1..].join(",")).is_some());
        let v = "example.com, *.Example.org:443, 10.0.2.2:8080, [2001:db8::1]:53, listen";
        assert_eq!(text(&parse(v).unwrap()), v.to_ascii_lowercase());
        assert_eq!(parse(&text(&parse(v).unwrap())), parse(v));
    }
}
