//! Finding printers: DNS-SD (RFC 6763) over multicast DNS (RFC 6762), as a one-shot querier.
//!
//! The question goes to 224.0.0.251:5353 from an ordinary port, so whoever answers sends the answer straight back
//! (RFC 6762 §6.7) and this machine neither joins the group nor listens to it. A [`Finder`] writes the questions,
//! takes the answers in any order and any number of packets, and asks again for what is still missing.
//!
//! Answers come from anyone on the network: every length is checked, names cannot loop, what is kept is bounded,
//! and text is cut down to printable ASCII. An answer says where a printer claims to be, not that it is one to
//! trust; a person picks from the list.
use crate::uri::PrinterUri;
use alloc::string::String;
use alloc::vec::Vec;

pub const GROUP: &str = "224.0.0.251";
pub const PORT: u16 = 5353;
/// Printers kept from one search, and host names.
pub const MAX_FOUND: usize = 16;
const MAX_RECORDS: usize = 256;
/// Questions stop here: a packet stays well inside one frame.
const MAX_QUERY: usize = 1200;

const A: u16 = 1;
const PTR: u16 = 12;
const TXT: u16 = 16;
const SRV: u16 = 33;

/// A DNS name as its labels (a service's name may hold spaces and dots inside a label).
#[derive(Clone, Debug)]
pub struct Name(Vec<Vec<u8>>);

impl PartialEq for Name {
    fn eq(&self, o: &Name) -> bool { self.0.len() == o.0.len() && self.0.iter().zip(&o.0).all(|(a, b)| a.eq_ignore_ascii_case(b)) }
}

impl Name {
    /// From a host name written with dots.
    fn of(s: &str) -> Name { Name(s.split('.').filter(|l| !l.is_empty()).map(|l| l.as_bytes().to_vec()).collect()) }
    fn write(&self, out: &mut Vec<u8>) {
        for l in &self.0 { let l = &l[..l.len().min(63)]; out.push(l.len() as u8); out.extend_from_slice(l); }
        out.push(0);
    }
    /// Reads the name at `at`; also where the bytes after it start. A pointer may only go back, so it ends.
    fn read(p: &[u8], at: usize) -> Option<(Name, usize)> {
        let (mut labels, mut i, mut after, mut total) = (Vec::new(), at, None, 0);
        let mut limit = at;
        loop {
            let n = *p.get(i)? as usize;
            match n >> 6 {
                0 if n == 0 => return Some((Name(labels), after.unwrap_or(i + 1))),
                0 => {
                    total += n + 1;
                    if total > 254 { return None; }
                    labels.push(p.get(i + 1..i + 1 + n)?.to_vec());
                    i += 1 + n;
                }
                3 => {
                    let to = (n & 0x3F) << 8 | *p.get(i + 1)? as usize;
                    if to >= limit { return None; }
                    after.get_or_insert(i + 2);
                    (i, limit) = (to, to);
                }
                _ => return None,
            }
        }
    }
    /// `host.local` as text, when it is a name a printer address may hold.
    fn host(&self) -> Option<String> {
        let mut s = String::new();
        for (k, l) in self.0.iter().enumerate() {
            if k > 0 { s.push('.'); }
            for c in l { if !(c.is_ascii_alphanumeric() || *c == b'-') { return None; } s.push(c.to_ascii_lowercase() as char); }
        }
        is_local(&s).then_some(s)
    }
}

/// Is this a name multicast DNS answers for?
pub fn is_local(host: &str) -> bool { host.len() > 6 && host.is_char_boundary(host.len() - 6) && host[host.len() - 6..].eq_ignore_ascii_case(".local") }

fn u16_at(p: &[u8], i: usize) -> Option<u16> { Some(u16::from_be_bytes([*p.get(i)?, *p.get(i + 1)?])) }

/// Printable ASCII, one space for anything else, at most `max` characters.
fn plain(b: &[u8], max: usize) -> String {
    let mut s = String::new();
    for c in String::from_utf8_lossy(b).chars() {
        let c = if (' '..='~').contains(&c) { c } else { ' ' };
        if s.len() >= max { break; }
        if c != ' ' || !(s.is_empty() || s.ends_with(' ')) { s.push(c); }
    }
    s.truncate(s.trim_end().len());
    s
}

/// A printer that answered, with all that is needed to print to it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    /// The name its owner gave it.
    pub name: String,
    /// Maker and model (the `ty` key), if it says.
    pub model: String,
    pub uri: PrinterUri,
}

/// `tls`: it was announced for IPP over TLS.
struct Service { name: Name, tls: bool, at: Option<(Name, u16)>, text: Option<(String, String)> }

/// One search, for printers or for one host.
pub struct Finder {
    id: u16,
    printers: bool,
    services: Vec<Service>,
    hosts: Vec<(Name, Option<[u8; 4]>)>,
}

impl Finder {
    /// A search for the printers that speak IPP, plain or over TLS. `id` marks the answers.
    pub fn printers(id: u16) -> Finder { Finder { id, printers: true, services: Vec::new(), hosts: Vec::new() } }
    /// A search for one host's address (`name.local`).
    pub fn host(id: u16, host: &str) -> Finder { Finder { id, printers: false, services: Vec::new(), hosts: alloc::vec![(Name::of(host), None)] } }

    /// The two services (RFC 6763, RFC 7472 and Bonjour Printing); a printer often announces both.
    fn service(tls: bool) -> Name { Name::of(if tls { "_ipps._tcp.local" } else { "_ipp._tcp.local" }) }

    /// The next packet to send: the search itself, and what the answers so far left out. None when nothing is
    /// missing.
    pub fn query(&self) -> Option<Vec<u8>> {
        let mut asks: Vec<(Name, u16)> = Vec::new();
        if self.printers { for tls in [false, true] { asks.push((Self::service(tls), PTR)); } }
        for s in &self.services {
            if s.at.is_none() { asks.push((s.name.clone(), SRV)); }
            if s.text.is_none() { asks.push((s.name.clone(), TXT)); }
        }
        for (h, a) in &self.hosts { if a.is_none() { asks.push((h.clone(), A)); } }
        if asks.is_empty() { return None; }
        let mut out = alloc::vec![0u8; 12];
        out[..2].copy_from_slice(&self.id.to_be_bytes());
        let mut n = 0u16;
        for (name, kind) in asks {
            if out.len() > MAX_QUERY - 260 { break; }
            name.write(&mut out);
            out.extend_from_slice(&kind.to_be_bytes());
            out.extend_from_slice(&1u16.to_be_bytes());
            n += 1;
        }
        out[4..6].copy_from_slice(&n.to_be_bytes());
        Some(out)
    }

    /// Reads one answer. False if it is not an answer to this search (nothing of it is kept).
    pub fn take(&mut self, p: &[u8]) -> bool {
        match records(p, self.id) { Some(v) => { self.learn(v); true } None => false }
    }

    fn learn(&mut self, records: Vec<(Name, Data)>) {
        // Names first, whatever their order in the packet: each kind is only kept if something asked for it.
        for (name, d) in &records {
            if let Data::Ptr(s) = d {
                let Some(tls) = [false, true].into_iter().find(|t| *name == Self::service(*t)) else { continue };
                // An instance is named within its service.
                if self.printers && s.0.len() == 4 && Name(s.0[1..].to_vec()) == *name && !self.services.iter().any(|x| x.name == *s) && self.services.len() < MAX_FOUND {
                    self.services.push(Service { name: s.clone(), tls, at: None, text: None });
                }
            }
        }
        for (name, d) in &records {
            let Some(s) = self.services.iter_mut().find(|s| s.name == *name) else { continue };
            match d {
                Data::Srv(port, host) => {
                    s.at = Some((host.clone(), *port));
                    if !self.hosts.iter().any(|h| h.0 == *host) && self.hosts.len() < MAX_FOUND { self.hosts.push((host.clone(), None)); }
                }
                Data::Txt(path, model) => s.text = Some((path.clone(), model.clone())),
                _ => {}
            }
        }
        for (name, d) in &records {
            if let (Data::A(ip), Some(h)) = (d, self.hosts.iter_mut().find(|h| h.0 == *name)) { h.1 = Some(*ip); }
        }
    }

    /// The address of a host asked for, or learned on the way.
    pub fn address(&self, host: &str) -> Option<[u8; 4]> { let n = Name::of(host); self.hosts.iter().find(|h| h.0 == n).and_then(|h| h.1) }
    /// Every host whose address is known.
    pub fn addresses(&self) -> Vec<(String, [u8; 4])> { self.hosts.iter().filter_map(|(h, a)| Some((h.host()?, (*a)?))).collect() }

    /// The printers whose place is known, by name. One that names no port (it does not speak IPP), or a host or
    /// path that cannot stand in an address, is left out.
    pub fn found(&self) -> Vec<Found> {
        let mut v: Vec<Found> = self.services.iter().filter_map(|s| {
            let (host, port) = s.at.as_ref()?;
            let (path, model) = s.text.clone().unwrap_or_default();
            let ip = self.hosts.iter().find(|h| h.0 == *host).and_then(|h| h.1);
            // The name survives a change of address; a name that cannot be written falls back to the address.
            let h = host.host().or_else(|| ip.map(|a| alloc::format!("{}.{}.{}.{}", a[0], a[1], a[2], a[3])))?;
            if *port == 0 { return None; }
            let uri = PrinterUri::parse(&alloc::format!("{}://{}:{}/{}", if s.tls { "ipps" } else { "ipp" }, h, port, path.trim_start_matches('/')))?;
            let name = plain(&s.name.0[0], 63);
            Some(Found { name: if name.is_empty() { String::from("a printer") } else { name }, model, uri })
        }).collect();
        v.sort_by(|a, b| (&a.name, a.uri.text()).cmp(&(&b.name, b.uri.text())));
        v
    }
}

enum Data { Ptr(Name), Srv(u16, Name), Txt(String, String), A([u8; 4]) }

/// The records of an answer that carries `id`; those that do not read or are of no use are left out.
fn records(p: &[u8], id: u16) -> Option<Vec<(Name, Data)>> {
    // An answer (QR), a standard query (opcode 0), not cut short, no error.
    if u16_at(p, 0)? != id || p.get(2)? & 0xFA != 0x80 || p.get(3)? & 0x0F != 0 { return None; }
    let count = |i| u16_at(p, i).map(usize::from);
    let (asked, total) = (count(4)?, count(6)? + count(8)? + count(10)?);
    let mut i = 12;
    for _ in 0..asked.min(MAX_RECORDS) { i = Name::read(p, i)?.1 + 4; }
    let mut out = Vec::new();
    for _ in 0..total.min(MAX_RECORDS) {
        // A record that is cut off ends the packet; those before it count.
        let Some((name, at)) = Name::read(p, i) else { break };
        let (Some(kind), Some(class), Some(len)) = (u16_at(p, at), u16_at(p, at + 2), u16_at(p, at + 8)) else { break };
        let (from, to) = (at + 10, at + 10 + len as usize);
        let Some(d) = p.get(from..to) else { break };
        i = to;
        // The class's top bit is "flush the cache"; a life of 0 says goodbye.
        if class & 0x7FFF != 1 || p[at + 4..at + 8] == [0; 4] { continue; }
        // A name inside a record may point back, but its own bytes stay inside the record.
        let named = |at: usize| Name::read(&p[..to], at).filter(|n| n.1 == to).map(|n| n.0);
        let data = match kind {
            PTR => named(from).map(Data::Ptr),
            SRV if d.len() > 6 => named(from + 6).map(|h| Data::Srv(u16::from_be_bytes([d[4], d[5]]), h)),
            TXT => Some(text(d)),
            A => <[u8; 4]>::try_from(d).ok().filter(usable).map(Data::A),
            _ => None,
        };
        if let Some(data) = data { out.push((name, data)); }
    }
    Some(out)
}

/// An address a printer can have: not this machine's own, not multicast or broadcast.
fn usable(a: &[u8; 4]) -> bool { a[0] != 0 && a[0] != 127 && a[0] < 224 }

/// The keys of a TXT record that matter: `rp` (the path of the queue) and `ty` (maker and model). The first of
/// a key counts (RFC 6763 §6.4).
fn text(d: &[u8]) -> Data {
    let (mut path, mut model, mut i) = (None, None, 0);
    while i < d.len() {
        let n = d[i] as usize;
        let Some(s) = d.get(i + 1..i + 1 + n) else { break };
        i += 1 + n;
        let Some(eq) = s.iter().position(|c| *c == b'=') else { continue };
        let (k, v) = (&s[..eq], &s[eq + 1..]);
        if k.eq_ignore_ascii_case(b"rp") { path.get_or_insert_with(|| String::from_utf8_lossy(v).into_owned()); }
        if k.eq_ignore_ascii_case(b"ty") { model.get_or_insert_with(|| plain(v, 60)); }
    }
    Data::Txt(path.unwrap_or_default(), model.unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rr(out: &mut Vec<u8>, name: &[u8], kind: u16, ttl: u32, data: &[u8]) {
        out.extend_from_slice(name);
        out.extend_from_slice(&kind.to_be_bytes());
        out.extend_from_slice(&0x8001u16.to_be_bytes());
        out.extend_from_slice(&ttl.to_be_bytes());
        out.extend_from_slice(&(data.len() as u16).to_be_bytes());
        out.extend_from_slice(data);
    }
    fn head(id: u16, n: u16) -> Vec<u8> {
        let mut b = alloc::vec![0u8; 12];
        b[..2].copy_from_slice(&id.to_be_bytes()); b[2] = 0x84; b[6..8].copy_from_slice(&n.to_be_bytes()); b
    }
    fn wire(labels: &[&str]) -> Vec<u8> { let mut o = Vec::new(); Name(labels.iter().map(|l| l.as_bytes().to_vec()).collect()).write(&mut o); o }
    const SVC: [&str; 3] = ["_ipp", "_tcp", "local"];
    fn txt(items: &[&str]) -> Vec<u8> { let mut o = Vec::new(); for i in items { o.push(i.len() as u8); o.extend_from_slice(i.as_bytes()); } o }
    fn srv(port: u16, host: &[&str]) -> Vec<u8> { let mut o = alloc::vec![0, 0, 0, 0]; o.extend_from_slice(&port.to_be_bytes()); o.extend(wire(host)); o }

    /// One packet with everything, names compressed the way responders write them.
    fn whole(id: u16) -> Vec<u8> {
        let mut b = head(id, 4);
        // The service's name is at 12; the instance is a label and a pointer to it.
        let mut inst = alloc::vec![15u8]; inst.extend_from_slice(b"Office 2. floor"); inst.extend_from_slice(&[0xC0, 12]);
        rr(&mut b, &wire(&SVC), PTR, 120, &inst);
        let at = (b.len() - inst.len()) as u16;
        let ptr = (0xC000 | at).to_be_bytes();
        rr(&mut b, &ptr, SRV, 120, &srv(631, &["Printer-7", "local"]));
        rr(&mut b, &ptr, TXT, 4500, &txt(&["txtvers=1", "rp=ipp/print", "ty=Aurora\u{7}  Laser", "RP=second"]));
        rr(&mut b, &wire(&["printer-7", "LOCAL"]), A, 120, &[192, 168, 1, 7]);
        b
    }

    #[test]
    fn the_first_question_is_the_one_rfc_6763_asks() {
        let q = Finder::printers(0x1234).query().unwrap();
        let mut want = alloc::vec![0x12, 0x34, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0];
        want.extend_from_slice(b"\x04_ipp\x04_tcp\x05local\x00\x00\x0c\x00\x01");
        want.extend_from_slice(b"\x05_ipps\x04_tcp\x05local\x00\x00\x0c\x00\x01");
        assert_eq!(q, want);
    }

    #[test]
    fn a_whole_answer_gives_the_printer() {
        let mut f = Finder::printers(7);
        assert!(f.take(&whole(7)));
        let v = f.found();
        assert_eq!(v.len(), 1);
        assert_eq!((v[0].name.as_str(), v[0].model.as_str(), v[0].uri.text().as_str()), ("Office 2. floor", "Aurora Laser", "ipp://printer-7.local/ipp/print"));
        assert_eq!(f.address("PRINTER-7.local"), Some([192, 168, 1, 7]));
        assert_eq!(f.addresses(), [(String::from("printer-7.local"), [192, 168, 1, 7])]);
        // Heard twice, listed once.
        assert!(f.take(&whole(7)));
        assert_eq!(f.found().len(), 1);
    }

    #[test]
    fn what_is_missing_is_asked_for() {
        let mut f = Finder::printers(7);
        let mut b = head(7, 1);
        rr(&mut b, &wire(&SVC), PTR, 120, &wire(&["Attic", "_ipp", "_tcp", "local"]));
        assert!(f.take(&b));
        assert!(f.found().is_empty());
        assert_eq!(u16_at(&f.query().unwrap(), 4), Some(4)); // the search (two services), SRV and TXT
        let mut b = head(7, 1);
        rr(&mut b, &wire(&["ATTIC", "_ipp", "_tcp", "local"]), SRV, 120, &srv(8631, &["my printer", "local"]));
        assert!(f.take(&b));
        // A host name that cannot stand in an address needs the number.
        assert!(f.found().is_empty());
        let mut b = head(7, 1);
        rr(&mut b, &wire(&["my printer", "local"]), A, 120, &[10, 0, 0, 9]);
        assert!(f.take(&b));
        assert_eq!(f.found()[0].uri.text(), "ipp://10.0.0.9:8631/");
    }

    #[test]
    fn a_printer_with_tls_is_told_apart() {
        const TLS: [&str; 3] = ["_ipps", "_tcp", "local"];
        let mut f = Finder::printers(7);
        let mut b = head(7, 6);
        // The same printer under both services, and an instance of one service listed under the other.
        for (svc, port) in [(SVC, 631), (TLS, 443)] {
            let me = ["Office", svc[0], svc[1], svc[2]];
            rr(&mut b, &wire(&svc), PTR, 120, &wire(&me));
            rr(&mut b, &wire(&me), SRV, 120, &srv(port, &["p", "local"]));
        }
        rr(&mut b, &wire(&SVC), PTR, 120, &wire(&["Sly", "_ipps", "_tcp", "local"]));
        rr(&mut b, &wire(&["Sly", "_ipps", "_tcp", "local"]), SRV, 120, &srv(1, &["p", "local"]));
        assert!(f.take(&b));
        let v: Vec<String> = f.found().iter().map(|p| p.uri.text()).collect();
        assert_eq!(v, ["ipp://p.local/", "ipps://p.local:443/"]);
        assert!(f.found().iter().all(|p| p.name == "Office"));
    }

    #[test]
    fn a_host_is_looked_up() {
        let mut f = Finder::host(9, "printer-7.local");
        assert!(f.query().is_some());
        let mut b = head(9, 2);
        rr(&mut b, &wire(&["other", "local"]), A, 120, &[10, 0, 0, 1]);
        rr(&mut b, &wire(&["Printer-7", "local"]), A, 120, &[10, 0, 0, 2]);
        assert!(f.take(&b));
        assert_eq!(f.address("printer-7.local"), Some([10, 0, 0, 2]));
        assert_eq!(f.address("other.local"), None);
        assert!(f.query().is_none());
        assert!(is_local("a.local") && is_local("A.LOCAL") && !is_local(".local") && !is_local("local") && !is_local("a.localx") && !is_local("é.loca"));
    }

    #[test]
    fn answers_that_are_not_ours_or_not_sane_are_refused() {
        let mut f = Finder::printers(7);
        assert!(!f.take(&whole(8)), "another search's id");
        let mut q = whole(7); q[2] = 0; assert!(!f.take(&q), "a question");
        let mut q = whole(7); q[3] = 3; assert!(!f.take(&q), "an error");
        // Goodbye, a port of 0, this machine's own address, a path that is not one.
        let mut b = head(7, 1); rr(&mut b, &wire(&SVC), PTR, 0, &wire(&["Gone", "_ipp", "_tcp", "local"])); f.take(&b);
        assert!(f.services.is_empty());
        for (port, path) in [(0, "rp=ipp/print"), (631, "rp=a b"), (631, "rp=x?y")] {
            let mut f = Finder::printers(7);
            let me = ["P", "_ipp", "_tcp", "local"];
            let mut b = head(7, 4);
            rr(&mut b, &wire(&SVC), PTR, 9, &wire(&me));
            rr(&mut b, &wire(&me), SRV, 9, &srv(port, &["p", "local"]));
            rr(&mut b, &wire(&me), TXT, 9, &txt(&[path]));
            rr(&mut b, &wire(&["p", "local"]), A, 9, &[127, 0, 0, 1]);
            assert!(f.take(&b));
            assert_eq!(f.address("p.local"), None);
            assert!(f.found().is_empty(), "{port} {path}");
        }
        // Another kind of service is not a printer.
        let mut b = head(7, 1); rr(&mut b, &wire(&["_http", "_tcp", "local"]), PTR, 9, &wire(&["Web", "_http", "_tcp", "local"])); f.take(&b);
        assert!(f.services.is_empty());
    }

    #[test]
    fn hostile_packets_end_and_stay_bounded() {
        // Names that point at themselves, forward, or at each other.
        for tail in [&[0xC0u8, 12][..], &[0xC0, 14, 0xC0, 12], &[1, b'a', 0xC0, 12], &[0x80, 0]] {
            let mut b = head(7, 1); b.extend_from_slice(tail); b.extend_from_slice(&[0; 10]);
            let mut f = Finder::printers(7); f.take(&b);
            assert!(f.services.is_empty());
        }
        // Every cut and every changed byte of a good answer.
        let good = whole(7);
        for n in 0..good.len() { Finder::printers(7).take(&good[..n]); }
        for i in 0..good.len() { for v in [0, 1, 0x3F, 0x40, 0xC0, 0xFF] { let mut b = good.clone(); b[i] = v; let mut f = Finder::printers(7); f.take(&b); f.found(); f.query(); } }
        // More printers than are kept; the questions still fit one frame.
        let mut f = Finder::printers(7);
        for k in 0..100 {
            let name = alloc::format!("{:0>60}", k);
            let mut b = head(7, 1); rr(&mut b, &wire(&SVC), PTR, 9, &wire(&[&name, "_ipp", "_tcp", "local"])); f.take(&b);
        }
        assert_eq!(f.services.len(), MAX_FOUND);
        assert!(f.query().unwrap().len() <= MAX_QUERY);
    }
}
