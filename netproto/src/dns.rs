//! DNS (RFC 1035) for a stub resolver: builds an A or AAAA (RFC 3596) query and reads the answer, with each
//! record's TTL.
//!
//! Only what a stub needs: one question, A or AAAA and CNAME records in the answer, the SOA in the authority section for
//! the negative-caching time of a name that does not exist (RFC 2308), and name compression. Everything read is
//! bounds-checked; a malformed packet is an error, never a panic.

use alloc::string::String;
use alloc::vec::Vec;

pub const PORT: u16 = 53;
const TYPE_A: u16 = 1;
const TYPE_AAAA: u16 = 28;
const TYPE_CNAME: u16 = 5;
const TYPE_SOA: u16 = 6;
const CLASS_IN: u16 = 1;
/// Longest name (RFC 1035 2.3.4) and label.
const NAME_MAX: usize = 253;
const LABEL_MAX: usize = 63;
/// Compression pointers followed per name, so a loop ends.
const JUMPS_MAX: usize = 16;
/// CNAME links followed from the asked name.
const CHAIN_MAX: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// The name cannot be asked (empty, too long, a bad label).
    BadName,
    /// The packet is cut short or malformed.
    Malformed,
    /// Not the answer to this query (another id, not a response, another question).
    NotOurs,
    /// The server answered with this error code (2 server failure, 4 not implemented, 5 refused ...).
    Server(u8),
    /// The answer was cut (TC); a stub over UDP cannot do better.
    Truncated,
}

/// Whether `packet` is a response cut short (TC set): ask again over TCP (RFC 7766).
pub fn truncated(packet: &[u8]) -> bool { packet.len() >= 4 && packet[2] & 0x80 != 0 && packet[2] & 0x02 != 0 }

/// What a lookup found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    /// The addresses, and how long they may be cached: the smallest TTL along the chain, in seconds.
    Addresses { addrs: Vec<[u8; 4]>, ttl: u32, canonical: String },
    /// The name does not exist (NXDOMAIN) or has no A record; cache that for `ttl` seconds (from the SOA, RFC 2308),
    /// or `None` when the server gave no SOA.
    Missing { nxdomain: bool, ttl: Option<u32> },
}

/// What an IPv6 lookup found: like [`Answer`], with AAAA records.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer6 {
    Addresses { addrs: Vec<[u8; 16]>, ttl: u32, canonical: String },
    Missing { nxdomain: bool, ttl: Option<u32> },
}

/// Builds a recursive A query for `name` with message id `id`.
pub fn query(id: u16, name: &str) -> Result<Vec<u8>, Error> { query_type(id, name, TYPE_A) }

/// Builds a recursive AAAA query.
pub fn query6(id: u16, name: &str) -> Result<Vec<u8>, Error> { query_type(id, name, TYPE_AAAA) }

fn query_type(id: u16, name: &str, ty: u16) -> Result<Vec<u8>, Error> {
    let mut q = Vec::with_capacity(18 + name.len());
    q.extend_from_slice(&id.to_be_bytes());
    q.extend_from_slice(&[0x01, 0x00]); // RD
    q.extend_from_slice(&[0, 1, 0, 0, 0, 0, 0, 0]); // one question
    put_name(&mut q, name)?;
    q.extend_from_slice(&ty.to_be_bytes());
    q.extend_from_slice(&CLASS_IN.to_be_bytes());
    Ok(q)
}

fn put_name(q: &mut Vec<u8>, name: &str) -> Result<(), Error> {
    let name = name.strip_suffix('.').unwrap_or(name);
    if name.is_empty() || name.len() > NAME_MAX { return Err(Error::BadName); }
    for label in name.split('.') {
        let ok = !label.is_empty() && label.len() <= LABEL_MAX && label.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
        if !ok { return Err(Error::BadName); }
        q.push(label.len() as u8);
        q.extend_from_slice(label.as_bytes());
    }
    q.push(0);
    Ok(())
}

struct Rd<'a> { p: &'a [u8], at: usize }
impl<'a> Rd<'a> {
    fn u8(&mut self) -> Result<u8, Error> { let v = *self.p.get(self.at).ok_or(Error::Malformed)?; self.at += 1; Ok(v) }
    fn u16(&mut self) -> Result<u16, Error> { Ok(u16::from_be_bytes([self.u8()?, self.u8()?])) }
    fn u32(&mut self) -> Result<u32, Error> { Ok(((self.u16()? as u32) << 16) | self.u16()? as u32) }
    fn skip(&mut self, n: usize) -> Result<(), Error> { if self.at + n > self.p.len() { return Err(Error::Malformed); } self.at += n; Ok(()) }
    /// A name at the cursor, compression pointers followed; lower case, without the final dot.
    fn name(&mut self) -> Result<String, Error> {
        let (mut out, mut at, mut jumps, mut end) = (String::new(), self.at, 0, None);
        loop {
            let len = *self.p.get(at).ok_or(Error::Malformed)? as usize;
            match len >> 6 {
                0 if len == 0 => { at += 1; break; }
                0 => {
                    let label = self.p.get(at + 1..at + 1 + len).ok_or(Error::Malformed)?;
                    if !out.is_empty() { out.push('.'); }
                    out.extend(label.iter().map(|b| b.to_ascii_lowercase() as char));
                    if out.len() > NAME_MAX { return Err(Error::Malformed); }
                    at += 1 + len;
                }
                3 => {
                    let lo = *self.p.get(at + 1).ok_or(Error::Malformed)? as usize;
                    if end.is_none() { end = Some(at + 2); }
                    jumps += 1;
                    if jumps > JUMPS_MAX { return Err(Error::Malformed); }
                    at = ((len & 0x3f) << 8) | lo;
                }
                _ => return Err(Error::Malformed),
            }
        }
        self.at = end.unwrap_or(at);
        Ok(out)
    }
}

/// Reads the server's answer to `query(id, name)`.
pub fn parse(packet: &[u8], id: u16, name: &str) -> Result<Answer, Error> {
    Ok(match parse_type(packet, id, name, TYPE_A, 4)? {
        Raw::Found(a, ttl, canonical) => Answer::Addresses { addrs: a.iter().map(|d| [d[0], d[1], d[2], d[3]]).collect(), ttl, canonical },
        Raw::Missing(nxdomain, ttl) => Answer::Missing { nxdomain, ttl },
    })
}

/// Reads the server's answer to `query6(id, name)`.
pub fn parse6(packet: &[u8], id: u16, name: &str) -> Result<Answer6, Error> {
    Ok(match parse_type(packet, id, name, TYPE_AAAA, 16)? {
        Raw::Found(a, ttl, canonical) => Answer6::Addresses { addrs: a.iter().map(|d| { let mut x = [0u8; 16]; x.copy_from_slice(d); x }).collect(), ttl, canonical },
        Raw::Missing(nxdomain, ttl) => Answer6::Missing { nxdomain, ttl },
    })
}

enum Raw<'a> { Found(Vec<&'a [u8]>, u32, String), Missing(bool, Option<u32>) }

fn parse_type<'a>(packet: &'a [u8], id: u16, name: &str, want_ty: u16, want_len: usize) -> Result<Raw<'a>, Error> {
    let want = String::from(name.strip_suffix('.').unwrap_or(name)).to_ascii_lowercase();
    let mut r = Rd { p: packet, at: 0 };
    let (rid, flags) = (r.u16()?, r.u16()?);
    let (qd, an, ns, _ar) = (r.u16()?, r.u16()?, r.u16()?, r.u16()?);
    if rid != id || flags & 0x8000 == 0 || qd != 1 { return Err(Error::NotOurs); }
    let (qname, qtype, qclass) = (r.name()?, r.u16()?, r.u16()?);
    if qname != want || qtype != want_ty || qclass != CLASS_IN { return Err(Error::NotOurs); }
    if flags & 0x0200 != 0 { return Err(Error::Truncated); }
    let rcode = (flags & 0x000f) as u8;
    if rcode != 0 && rcode != 3 { return Err(Error::Server(rcode)); }
    // (owner, type, ttl, data offset, data length)
    let mut records: Vec<(String, u16, u32, usize, usize)> = Vec::new();
    for _ in 0..an as usize + ns as usize {
        let owner = r.name()?;
        let (ty, class, ttl, len) = (r.u16()?, r.u16()?, r.u32()?, r.u16()? as usize);
        let at = r.at;
        r.skip(len)?;
        // A TTL with the top bit set is read as 0 (RFC 2181 8).
        if class == CLASS_IN { records.push((owner, ty, if ttl & 0x8000_0000 != 0 { 0 } else { ttl }, at, len)); }
    }
    let soa_ttl = || records.iter().find(|x| x.1 == TYPE_SOA).and_then(|&(_, _, ttl, at, len)| {
        // The SOA's MINIMUM is its last 4 bytes; the negative TTL is the smaller of it and the record's TTL.
        if len < 22 { return None; }
        let m = &packet[at + len - 4..at + len];
        Some(ttl.min(u32::from_be_bytes([m[0], m[1], m[2], m[3]])))
    });
    if rcode == 3 { return Ok(Raw::Missing(true, soa_ttl())); }
    let (mut cur, mut ttl, mut addrs) = (want, u32::MAX, Vec::new());
    for _ in 0..=CHAIN_MAX {
        for &(ref owner, ty, t, at, len) in records.iter() {
            if *owner == cur && ty == want_ty && len == want_len { addrs.push(&packet[at..at + len]); ttl = ttl.min(t); }
        }
        if !addrs.is_empty() { return Ok(Raw::Found(addrs, ttl, cur)); }
        let next = records.iter().find(|x| x.0 == cur && x.1 == TYPE_CNAME).map(|&(_, _, t, at, _)| (t, at));
        let Some((t, at)) = next else { break };
        let mut rd = Rd { p: packet, at };
        cur = rd.name()?;
        ttl = ttl.min(t);
    }
    Ok(Raw::Missing(false, soa_ttl()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    /// A response to `query(id, name)` with the given answer records (already encoded, compression allowed).
    fn response(id: u16, name: &str, rcode: u8, answers: &[Vec<u8>], authority: &[Vec<u8>]) -> Vec<u8> {
        let mut p = query(id, name).unwrap();
        p[2] = 0x81; p[3] = 0x80 | rcode;
        p[6..8].copy_from_slice(&(answers.len() as u16).to_be_bytes());
        p[8..10].copy_from_slice(&(authority.len() as u16).to_be_bytes());
        for a in answers.iter().chain(authority) { p.extend_from_slice(a); }
        p
    }
    /// A record owned by the question's name (pointer to offset 12).
    fn rr(ty: u16, ttl: u32, data: &[u8]) -> Vec<u8> { rr_at(&[0xc0, 12], ty, ttl, data) }
    fn rr_at(owner: &[u8], ty: u16, ttl: u32, data: &[u8]) -> Vec<u8> {
        let mut v = owner.to_vec();
        v.extend_from_slice(&ty.to_be_bytes());
        v.extend_from_slice(&CLASS_IN.to_be_bytes());
        v.extend_from_slice(&ttl.to_be_bytes());
        v.extend_from_slice(&(data.len() as u16).to_be_bytes());
        v.extend_from_slice(data);
        v
    }
    fn wire(name: &str) -> Vec<u8> { let mut v = Vec::new(); put_name(&mut v, name).unwrap(); v }

    #[test]
    fn builds_a_recursive_a_query() {
        let q = query(0x1234, "example.com").unwrap();
        assert_eq!(&q[..12], &[0x12, 0x34, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0]);
        assert_eq!(&q[12..], &[7, b'e', b'x', b'a', b'm', b'p', b'l', b'e', 3, b'c', b'o', b'm', 0, 0, 1, 0, 1]);
        assert_eq!(query(1, "example.com.").unwrap(), query(1, "example.com").unwrap());
        for bad in ["", "a..b", ".", "bad name", &"x".repeat(64), &["a"; 130].join(".")] { assert_eq!(query(1, bad), Err(Error::BadName), "{bad}"); }
    }

    #[test]
    fn reads_addresses_with_the_smallest_ttl() {
        let p = response(7, "Example.COM", 0, &[rr(TYPE_A, 300, &[93, 184, 216, 34]), rr(TYPE_A, 120, &[93, 184, 216, 35])], &[]);
        assert_eq!(parse(&p, 7, "example.com"), Ok(Answer::Addresses { addrs: vec![[93, 184, 216, 34], [93, 184, 216, 35]], ttl: 120, canonical: "example.com".into() }));
    }

    #[test]
    fn follows_a_cname_chain_and_keeps_its_ttl() {
        let target = wire("cdn.example.net");
        let cname = rr(TYPE_CNAME, 60, &target);
        // The A record's owner points into the CNAME's data: header 12 + question (17 + 4) + record header 12.
        let at = (12 + wire("www.example.com").len() + 4 + 12) as u16;
        let a = rr_at(&[0xc0 | (at >> 8) as u8, at as u8], TYPE_A, 3600, &[10, 0, 0, 1]);
        let p = response(9, "www.example.com", 0, &[cname, a], &[]);
        assert_eq!(parse(&p, 9, "www.example.com"), Ok(Answer::Addresses { addrs: vec![[10, 0, 0, 1]], ttl: 60, canonical: "cdn.example.net".into() }));
    }

    #[test]
    fn a_missing_name_is_cached_for_the_soa_minimum() {
        let mut soa = wire("example.com");
        soa.extend_from_slice(&wire("hostmaster.example.com"));
        for v in [1u32, 7200, 3600, 1209600, 30] { soa.extend_from_slice(&v.to_be_bytes()); }
        let p = response(3, "nope.example.com", 3, &[], &[rr_at(&wire("example.com"), TYPE_SOA, 900, &soa)]);
        assert_eq!(parse(&p, 3, "nope.example.com"), Ok(Answer::Missing { nxdomain: true, ttl: Some(30) }));
        let p = response(3, "nope.example.com", 3, &[], &[]);
        assert_eq!(parse(&p, 3, "nope.example.com"), Ok(Answer::Missing { nxdomain: true, ttl: None }));
        // A name with no A record (NOERROR, empty answer).
        let p = response(4, "mx-only.example.com", 0, &[], &[]);
        assert_eq!(parse(&p, 4, "mx-only.example.com"), Ok(Answer::Missing { nxdomain: false, ttl: None }));
    }

    #[test]
    fn refuses_answers_that_are_not_ours() {
        let p = response(5, "example.com", 0, &[rr(TYPE_A, 1, &[1, 2, 3, 4])], &[]);
        assert_eq!(parse(&p, 6, "example.com"), Err(Error::NotOurs));
        assert_eq!(parse(&p, 5, "example.org"), Err(Error::NotOurs));
        let q = query(5, "example.com").unwrap();
        assert_eq!(parse(&q, 5, "example.com"), Err(Error::NotOurs), "a query is not an answer");
        let mut refused = response(5, "example.com", 5, &[], &[]);
        assert_eq!(parse(&refused, 5, "example.com"), Err(Error::Server(5)));
        refused[2] |= 0x02;
        assert_eq!(parse(&refused, 5, "example.com"), Err(Error::Truncated));
        assert!(truncated(&refused));
        refused[2] &= !0x02;
        assert!(!truncated(&refused));
        assert!(!truncated(&[0, 1]));
    }

    #[test]
    fn malformed_packets_are_errors_not_panics() {
        let p = response(5, "example.com", 0, &[rr(TYPE_A, 1, &[1, 2, 3, 4])], &[]);
        for n in 0..p.len() { assert!(parse(&p[..n], 5, "example.com").is_err(), "cut at {n}"); }
        // A compression pointer loop.
        let mut lp = response(5, "example.com", 0, &[], &[]);
        lp[6..8].copy_from_slice(&1u16.to_be_bytes());
        let at = lp.len() as u16;
        lp.extend_from_slice(&rr_at(&[0xc0 | (at >> 8) as u8, at as u8], TYPE_A, 1, &[1, 2, 3, 4]));
        assert_eq!(parse(&lp, 5, "example.com"), Err(Error::Malformed));
        // Every byte flipped in turn: never a panic.
        for i in 0..p.len() { for v in [0u8, 0x3f, 0xc0, 0xff] { let mut q = p.clone(); q[i] = v; let _ = parse(&q, 5, "example.com"); } }
    }

    #[test]
    fn a_huge_ttl_is_read_as_zero() {
        let p = response(8, "example.com", 0, &[rr(TYPE_A, 0x8000_0001, &[1, 1, 1, 1])], &[]);
        assert!(matches!(parse(&p, 8, "example.com"), Ok(Answer::Addresses { ttl: 0, .. })));
    }

    #[test]
    fn reads_aaaa_records_and_skips_a_ones() {
        let mut p = query6(9, "v6.example").unwrap();
        p[2] = 0x81; p[3] = 0x80;
        p[6..8].copy_from_slice(&2u16.to_be_bytes());
        let six = [0xfe, 0xc0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2];
        p.extend_from_slice(&rr(TYPE_A, 60, &[10, 0, 2, 2]));
        p.extend_from_slice(&rr(TYPE_AAAA, 30, &six));
        assert_eq!(parse6(&p, 9, "v6.example"), Ok(Answer6::Addresses { addrs: vec![six], ttl: 30, canonical: "v6.example".into() }));
        // An A answer is not ours for an AAAA question, and the other way round.
        assert_eq!(parse(&p, 9, "v6.example"), Err(Error::NotOurs));
        // A record of the wrong length is skipped.
        let mut q = query6(9, "v6.example").unwrap();
        q[2] = 0x81; q[3] = 0x80; q[6..8].copy_from_slice(&1u16.to_be_bytes());
        q.extend_from_slice(&rr(TYPE_AAAA, 30, &[1, 2, 3, 4]));
        assert_eq!(parse6(&q, 9, "v6.example"), Ok(Answer6::Missing { nxdomain: false, ttl: None }));
        assert_eq!(&query6(1, "a.b").unwrap()[17..19], &TYPE_AAAA.to_be_bytes());
    }
}
