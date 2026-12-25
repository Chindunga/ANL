//! This machine's name on the local network: multicast DNS (RFC 6762), for `netd`.
//!
//! A [`Host`] makes sure that nobody else on the link has `name.local`, says that this machine has it, and answers who
//! asks for its addresses. When another machine has the name, or takes it, this one goes on as `name-2`. It is a state
//! machine without a clock or a socket: the caller says what came and when, and sends what [`Host::next`] hands out.
//!
//! [`question`] and [`addresses`] are the other side: who has a name, asked from an ordinary port, so that the answer
//! comes straight back.
//!
//! Anyone on the link can send these packets: lengths are checked, names cannot loop, what is kept is bounded, and an
//! answer is at most [`GAP_MS`] apart from the one before it when it goes to everyone.
use crate::filter::{as_v4, classify, v4, Addr, Proto};
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// The groups everyone who answers listens to, of either family.
pub const GROUP: [u8; 4] = [224, 0, 0, 251];
pub const GROUP6: Addr = [0xff, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xfb];
pub const PORT: u16 = 5353;

const A: u16 = 1;
const AAAA: u16 = 28;
const NSEC: u16 = 47;
const ANY: u16 = 255;
const IN: u16 = 1;
/// In a question: an answer to the one who asks is enough. In a record: forget what you had under this name.
const TOP_BIT: u16 = 0x8000;
/// How long others may keep the addresses, in seconds; and at most when an ordinary resolver asks (RFC 6762 §6.7).
const TTL: u32 = 120;
const TTL_PLAIN: u32 = 10;
/// Questions and records read from one packet.
const MAX_ENTRIES: usize = 64;
/// Addresses given for the name.
pub const MAX_ADDRS: usize = 6;
/// Between the questions whether the name is free, of which there are three, and between two announcements.
const PROBE_MS: u64 = 250;
const PROBES: u8 = 3;
const ANNOUNCE_MS: u64 = 1000;
/// The same answer goes to everyone once in this time.
pub const GAP_MS: u64 = 1000;
/// After so many names that others had, one is tried every [`SLOW_MS`].
const MANY: u32 = 15;
const SLOW_MS: u64 = 5000;
/// Packets waiting to be sent.
const MAX_OUT: usize = 8;

/// A DNS name as its labels (a service's name may hold spaces and dots inside a label). Case does not matter.
#[derive(Clone, Debug)]
pub struct Name(pub Vec<Vec<u8>>);

impl PartialEq for Name {
    fn eq(&self, o: &Name) -> bool { self.0.len() == o.0.len() && self.0.iter().zip(&o.0).all(|(a, b)| a.eq_ignore_ascii_case(b)) }
}

impl Name {
    /// From a host name written with dots.
    pub fn of(s: &str) -> Name { Name(s.split('.').filter(|l| !l.is_empty()).map(|l| l.as_bytes().to_vec()).collect()) }
    pub fn write(&self, out: &mut Vec<u8>) {
        for l in &self.0 { let l = &l[..l.len().min(63)]; out.push(l.len() as u8); out.extend_from_slice(l); }
        out.push(0);
    }
    /// Reads the name at `at`; also where the bytes after it start. A pointer may only go back, so it ends.
    pub fn read(p: &[u8], at: usize) -> Option<(Name, usize)> {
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
}

/// Is this a name multicast DNS answers for?
pub fn is_local(host: &str) -> bool { host.len() > 6 && host.is_char_boundary(host.len() - 6) && host[host.len() - 6..].eq_ignore_ascii_case(".local") }

fn be16(p: &[u8], i: usize) -> Option<u16> { Some(u16::from_be_bytes([*p.get(i)?, *p.get(i + 1)?])) }

struct Question { name: Name, kind: u16, class: u16 }
struct Record<'a> { name: Name, kind: u16, class: u16, ttl: u32, data: &'a [u8] }
struct Message<'a> { id: u16, answer: bool, questions: Vec<Question>, answers: Vec<Record<'a>>, authority: Vec<Record<'a>>, more: Vec<Record<'a>> }

/// A question or an answer; the first [`MAX_ENTRIES`] of each kind it holds. None for one that does not read.
fn read(p: &[u8]) -> Option<Message<'_>> {
    let (id, flags) = (be16(p, 0)?, be16(p, 2)?);
    // An ordinary query (opcode 0) without an error; anything else is ignored (RFC 6762 §18).
    if flags & 0x780F != 0 { return None; }
    let count = |i| be16(p, i).map(usize::from);
    let (asked, counts) = (count(4)?, [count(6)?, count(8)?, count(10)?]);
    let mut i = 12;
    let mut questions = Vec::new();
    for _ in 0..asked.min(MAX_ENTRIES) {
        let (name, at) = Name::read(p, i)?;
        questions.push(Question { name, kind: be16(p, at)?, class: be16(p, at + 2)? });
        i = at + 4;
    }
    let mut parts = [Vec::new(), Vec::new(), Vec::new()];
    // Past a part that was not read to its end nothing is known.
    if asked <= MAX_ENTRIES {
        for (n, out) in counts.into_iter().zip(&mut parts) {
            for _ in 0..n.min(MAX_ENTRIES) {
                let (name, at) = Name::read(p, i)?;
                let ttl = u32::from(be16(p, at + 4)?) << 16 | u32::from(be16(p, at + 6)?);
                let (from, len) = (at + 10, usize::from(be16(p, at + 8)?));
                out.push(Record { name, kind: be16(p, at)?, class: be16(p, at + 2)?, ttl, data: p.get(from..from + len)? });
                i = from + len;
            }
            if n > MAX_ENTRIES { break; }
        }
    }
    let [answers, authority, more] = parts;
    Some(Message { id, answer: flags & 0x8000 != 0, questions, answers, authority, more })
}

/// Who has `name` (`x.local`), asked from an ordinary port. For the addresses of both kinds: a machine with one kind only
/// answers too, where it might keep silent about the other.
pub fn question(id: u16, name: &str) -> Vec<u8> {
    let mut b = head(id, 0, [2, 0, 0, 0]);
    for kind in [A, AAAA] {
        Name::of(name).write(&mut b);
        b.extend_from_slice(&kind.to_be_bytes());
        b.extend_from_slice(&IN.to_be_bytes());
    }
    b
}

/// The IPv4 addresses in the answer to such a question, or with `six` the IPv6 ones, and for how many seconds they are
/// good; None if `p` is not one, or if it leaves open whether there is an IPv4 address. No address in it: the name has
/// none of the kind.
pub fn addresses(p: &[u8], id: u16, name: &str, six: bool) -> Option<(Vec<Addr>, u32)> {
    let m = read(p).filter(|m| m.answer && m.id == id)?;
    let (name, kind) = (Name::of(name), if six { AAAA } else { A });
    let about = || m.answers.iter().chain(&m.more).filter(|r| r.name == name && r.class & !TOP_BIT == IN && r.ttl > 0);
    let ttl = about().map(|r| r.ttl).min()?;
    let mut v: Vec<Addr> = Vec::new();
    for a in about().filter(|r| r.kind == kind).filter_map(|r| address(r.data)).filter(usable) { if v.len() < 8 && !v.contains(&a) { v.push(a); } }
    // Somebody has the name: without an IPv6 address there, that is the end of it, as an IPv4 one will do. The other way
    // round the rest may come in a packet of its own.
    if v.is_empty() && !six && !about().any(|r| r.kind == NSEC) { return None; }
    Some((v, ttl.min(TTL)))
}

/// The packet in an Ethernet frame to port 5353, and who sent it: its MAC, address and port. None for any other frame, one
/// whose checksums are wrong, a fragment, and one that this machine (`mac`) sent and an access point sent back.
pub fn heard(f: &[u8], mac: [u8; 6]) -> Option<([u8; 6], Addr, u16, &[u8])> {
    let p = classify(f).filter(|p| p.proto == Proto::Udp && !p.later_fragment && p.dport == Some(PORT))?;
    if f[6..12] == mac { return None; }
    let ip = &f[14..];
    let (head, len) = match as_v4(&p.src) {
        Some(_) => {
            let head = usize::from(ip[0] & 15) * 4;
            // A first fragment holds only a part.
            if be16(ip, 6)? & 0x2000 != 0 || !sum_ok(sum(0, ip.get(..head)?)) { return None; }
            (head, usize::from(be16(ip, 2)?).checked_sub(head)?)
        }
        // UDP right after the header: nobody puts options before these packets.
        None if ip[6] == 17 => (40, usize::from(be16(ip, 4)?)),
        None => return None,
    };
    let udp = ip.get(head..)?.get(..len)?;
    if usize::from(be16(udp, 4)?) != len || len < 8 { return None; }
    // Without a checksum only over IPv4.
    let bare = be16(udp, 6)? == 0;
    if bare && as_v4(&p.src).is_none() || !bare && !sum_ok(sum(pseudo(&p.src, &p.dst, len), udp)) { return None; }
    Some((f[6..12].try_into().ok()?, p.src, p.sport?, &udp[8..]))
}

/// The Ethernet frame for `packet`, sent from port 5353 of `src` to the group of its family, or to one machine. Its hop
/// limit of 255 shows that it comes from this link (RFC 6762 §11).
pub fn frame(mac: [u8; 6], src: Addr, to: Option<([u8; 6], Addr, u16)>, packet: &[u8]) -> Vec<u8> {
    let four = as_v4(&src);
    let (to_mac, dst, port) = to.unwrap_or(match four { Some(_) => ([0x01, 0, 0x5e, 0, 0, 0xfb], v4(GROUP), PORT), None => ([0x33, 0x33, 0, 0, 0, 0xfb], GROUP6, PORT) });
    let len = 8 + packet.len();
    let mut f = Vec::with_capacity(14 + 40 + len);
    f.extend_from_slice(&to_mac);
    f.extend_from_slice(&mac);
    match four {
        Some(s) => {
            f.extend_from_slice(&[0x08, 0x00]);
            let mut h = [0x45, 0, 0, 0, 0, 0, 0x40, 0, 255, 17, 0, 0, s[0], s[1], s[2], s[3], dst[12], dst[13], dst[14], dst[15]];
            h[2..4].copy_from_slice(&((20 + len) as u16).to_be_bytes());
            let c = !fold(sum(0, &h));
            h[10..12].copy_from_slice(&c.to_be_bytes());
            f.extend_from_slice(&h);
        }
        None => {
            f.extend_from_slice(&[0x86, 0xdd, 0x60, 0, 0, 0]);
            f.extend_from_slice(&(len as u16).to_be_bytes());
            f.extend_from_slice(&[17, 255]);
            f.extend_from_slice(&src);
            f.extend_from_slice(&dst);
        }
    }
    let at = f.len();
    for v in [PORT, port, len as u16, 0] { f.extend_from_slice(&v.to_be_bytes()); }
    f.extend_from_slice(packet);
    // 0 would say that there is no checksum.
    let c = match !fold(sum(pseudo(&src, &dst, len), &f[at..])) { 0 => 0xFFFF, c => c };
    f[at + 6..at + 8].copy_from_slice(&c.to_be_bytes());
    f
}

/// The Internet checksum (RFC 1071), before it is folded to 16 bits.
fn sum(start: u32, b: &[u8]) -> u32 { b.chunks(2).fold(start, |s, c| s + (u32::from(c[0]) << 8 | u32::from(c.get(1).copied().unwrap_or(0)))) }
fn fold(mut s: u32) -> u16 { while s >> 16 != 0 { s = (s & 0xFFFF) + (s >> 16); } s as u16 }
fn sum_ok(s: u32) -> bool { fold(s) == 0xFFFF }
fn pseudo(src: &Addr, dst: &Addr, len: usize) -> u32 {
    let part = |a: &Addr| match as_v4(a) { Some(a) => sum(0, &a), None => sum(0, a) };
    part(src) + part(dst) + 17 + len as u32
}

fn address(d: &[u8]) -> Option<Addr> { match d.len() { 4 => Some(v4([d[0], d[1], d[2], d[3]])), 16 => d.try_into().ok(), _ => None } }

/// An address another machine can have: not this machine's own, not multicast or broadcast.
fn usable(a: &Addr) -> bool {
    match as_v4(a) { Some(a) => a[0] != 0 && a[0] != 127 && a[0] < 224, None => a[0] != 0xff && a[..15] != [0; 15] && a[..12] != [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xff, 0xff] }
}

fn head(id: u16, flags: u16, counts: [u16; 4]) -> Vec<u8> {
    let mut b = Vec::with_capacity(256);
    for v in [id, flags].into_iter().chain(counts) { b.extend_from_slice(&v.to_be_bytes()); }
    b
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum State {
    /// Without a name or without an address.
    Off,
    /// Asking whether somebody has the name.
    Probing,
    /// Saying that this machine has it.
    Announcing,
    Settled,
}

/// A packet to send; to everyone (`GROUP`, `PORT`) or to the one who asked.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Out { pub to: Option<(Addr, u16)>, pub packet: Vec<u8> }

/// What the caller may tell a person.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Event {
    /// This machine is found by that name now.
    Named(String),
    /// Another machine has that name.
    Taken(String),
}

pub struct Host {
    /// The name asked for, and which one of it this is: `name`, `name-2`, `name-3`.
    asked: String,
    nth: u32,
    addrs: Vec<Addr>,
    state: State,
    step: u8,
    at: u64,
    rng: u64,
    /// Names others had since one was free.
    lost: u32,
    /// When everyone last heard the addresses.
    said: Option<u64>,
    out: VecDeque<Out>,
    events: VecDeque<Event>,
}

impl Host {
    pub fn new(seed: u64) -> Host {
        Host { asked: String::new(), nth: 1, addrs: Vec::new(), state: State::Off, step: 0, at: 0, rng: seed | 1, lost: 0, said: None, out: VecDeque::new(), events: VecDeque::new() }
    }

    pub fn state(&self) -> State { self.state }
    /// What was given to [`Host::set`].
    pub fn asked(&self) -> String { self.asked.clone() }
    pub fn addrs(&self) -> &[Addr] { &self.addrs }
    /// `name.local`, as it is now or is being tried.
    pub fn name(&self) -> String { if self.asked.is_empty() { String::new() } else if self.nth == 1 { format!("{}.local", self.asked) } else { format!("{}-{}.local", self.asked, self.nth) } }
    /// Whether others can find this machine by its name.
    pub fn known(&self) -> bool { matches!(self.state, State::Announcing | State::Settled) }

    /// The name to have (letters, digits and dashes; empty for none), and the machine's addresses on this link.
    pub fn set(&mut self, name: &str, addrs: &[Addr], now: u64) {
        let name = if name.len() <= 32 && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') { name } else { "" };
        let addrs = &addrs[..addrs.len().min(MAX_ADDRS)];
        if name == self.asked && addrs == self.addrs { return; }
        let renamed = !name.eq_ignore_ascii_case(&self.asked);
        if self.known() && (renamed || addrs.is_empty()) && !self.addrs.is_empty() { let bye = self.records(0, 0, &[], true); self.send(None, bye); }
        self.asked = String::from(name);
        self.addrs = addrs.to_vec();
        if renamed { (self.nth, self.lost) = (1, 0); }
        if self.asked.is_empty() || self.addrs.is_empty() { self.state = State::Off; }
        // The name stays this machine's when it gets another address: only that is said.
        else if self.known() && !renamed { (self.state, self.step, self.at, self.said) = (State::Announcing, 0, now, None); }
        else { self.probe(now); }
    }

    /// Another link: the name may be somebody's there.
    pub fn moved(&mut self, now: u64) { (self.nth, self.lost) = (1, 0); self.out.clear(); if self.state != State::Off { self.probe(now); } }

    /// A little later than now, so that machines switched on together do not all ask at once.
    fn probe(&mut self, now: u64) {
        self.rng ^= self.rng << 13; self.rng ^= self.rng >> 7; self.rng ^= self.rng << 17;
        let wait = if self.lost >= MANY { SLOW_MS } else { self.rng % PROBE_MS };
        (self.state, self.step, self.at, self.said) = (State::Probing, 0, now + wait, None);
    }

    fn send(&mut self, to: Option<(Addr, u16)>, packet: Vec<u8>) { if self.out.len() < MAX_OUT { self.out.push_back(Out { to, packet }); } }

    /// When [`Host::next`] has something to do again.
    pub fn wake(&self) -> Option<u64> { if !self.out.is_empty() { Some(0) } else { matches!(self.state, State::Probing | State::Announcing).then_some(self.at) } }

    pub fn event(&mut self) -> Option<Event> { self.events.pop_front() }
    fn tell(&mut self, e: Event) { if self.events.len() < 4 { self.events.push_back(e); } }

    /// The next packet to send.
    pub fn next(&mut self, now: u64) -> Option<Out> {
        if let Some(o) = self.out.pop_front() { return Some(o); }
        if now < self.at { return None; }
        match self.state {
            State::Probing if self.step < PROBES => {
                (self.step, self.at) = (self.step + 1, now + PROBE_MS);
                // The question for everything under the name, with what this machine would say (RFC 6762 §8.2).
                let mut b = head(0, 0, [1, 0, self.addrs.len() as u16, 0]);
                Name::of(&self.name()).write(&mut b);
                b.extend_from_slice(&ANY.to_be_bytes());
                b.extend_from_slice(&(IN | TOP_BIT).to_be_bytes());
                for a in &self.addrs { self.address_record(&mut b, a, TTL, false); }
                Some(Out { to: None, packet: b })
            }
            State::Probing => {
                (self.state, self.step) = (State::Announcing, 0);
                self.lost = 0;
                self.tell(Event::Named(self.name()));
                self.next(now)
            }
            State::Announcing => {
                self.step += 1;
                self.at = now + ANNOUNCE_MS;
                if self.step == 2 { self.state = State::Settled; }
                self.said = Some(now);
                Some(Out { to: None, packet: self.records(0, TTL, &[], true) })
            }
            State::Off | State::Settled => None,
        }
    }

    /// Without another record in front a name is written out; this machine's packets are far from too long.
    fn address_record(&self, b: &mut Vec<u8>, a: &Addr, ttl: u32, flush: bool) {
        Name::of(&self.name()).write(b);
        let four = as_v4(a);
        let data: &[u8] = four.as_ref().map_or(&a[..], |f| &f[..]);
        b.extend_from_slice(&if four.is_some() { A } else { AAAA }.to_be_bytes());
        b.extend_from_slice(&(IN | if flush { TOP_BIT } else { 0 }).to_be_bytes());
        b.extend_from_slice(&ttl.to_be_bytes());
        b.extend_from_slice(&(data.len() as u16).to_be_bytes());
        b.extend_from_slice(data);
    }

    /// An answer with every address, after the questions if they are to be repeated, and with a word on the kind of address
    /// there is none of.
    fn records(&self, id: u16, ttl: u32, asked: &[(u16, u16)], flush: bool) -> Vec<u8> {
        let kinds = [A, AAAA].map(|k| self.addrs.iter().any(|a| as_v4(a).is_some() == (k == A)));
        let lacks = kinds != [true, true] && ttl > 0;
        let mut b = head(id, 0x8400, [asked.len() as u16, self.addrs.len() as u16, 0, lacks as u16]);
        let name = Name::of(&self.name());
        for (kind, class) in asked {
            name.write(&mut b);
            b.extend_from_slice(&kind.to_be_bytes());
            b.extend_from_slice(&class.to_be_bytes());
        }
        for a in &self.addrs { self.address_record(&mut b, a, ttl, flush); }
        if lacks {
            // NSEC (RFC 6762 §6.1): the kinds that exist, as a bitmap.
            name.write(&mut b);
            b.extend_from_slice(&NSEC.to_be_bytes());
            b.extend_from_slice(&(IN | if flush { TOP_BIT } else { 0 }).to_be_bytes());
            b.extend_from_slice(&ttl.to_be_bytes());
            let mut d = Vec::new();
            name.write(&mut d);
            if kinds[0] { d.extend_from_slice(&[0, 1, 0x40]); } else { d.extend_from_slice(&[0, 4, 0, 0, 0, 0x08]); }
            b.extend_from_slice(&(d.len() as u16).to_be_bytes());
            b.extend_from_slice(&d);
        }
        b
    }

    /// Whether a record says of this machine's name what this machine would.
    fn ours(&self, r: &Record) -> bool { address(r.data).is_some_and(|a| self.addrs.contains(&a) && r.kind == if as_v4(&a).is_some() { A } else { AAAA }) }

    /// A packet to the group or to this machine's port 5353, from `from` on this link.
    pub fn take(&mut self, p: &[u8], from: Addr, port: u16, now: u64) {
        if self.state == State::Off { return; }
        let Some(m) = read(p) else { return };
        let name = Name::of(&self.name());
        let about = |r: &&Record| r.name == name && r.class & !TOP_BIT == IN;
        if m.answer {
            // An answer comes from the port itself (RFC 6762 §6). A goodbye takes nothing away.
            if port != PORT { return; }
            let theirs = m.answers.iter().chain(&m.more).filter(about).any(|r| r.ttl > 0 && !self.ours(r) && (self.state == State::Probing && r.kind != NSEC || matches!(r.kind, A | AAAA)));
            if !theirs { return; }
            if self.state == State::Probing {
                self.tell(Event::Taken(self.name()));
                self.lost += 1;
                self.nth = if self.nth >= 9999 { 2 } else { self.nth + 1 };
            }
            // One that this machine had already is asked for again, and only given up if it is answered for.
            self.probe(now);
            return;
        }
        let mut asked: Vec<(u16, u16)> = m.questions.iter().filter(|q| q.name == name && matches!(q.kind, A | AAAA | ANY) && matches!(q.class & !TOP_BIT, IN | 255)).map(|q| (q.kind, q.class)).collect();
        if asked.is_empty() { return; }
        let claims: Vec<&Record> = m.authority.iter().filter(about).collect();
        if self.state == State::Probing {
            // Two that want the name at the same time: the one whose records are later in order has it (RFC 6762 §8.2).
            if !claims.is_empty() && claims.iter().any(|r| !self.ours(r)) {
                let mut theirs: Vec<(u16, u16, Vec<u8>)> = claims.iter().map(|r| (r.class & !TOP_BIT, r.kind, r.data.to_vec())).collect();
                let mut mine: Vec<(u16, u16, Vec<u8>)> = self.addrs.iter().map(|a| match as_v4(a) { Some(f) => (IN, A, f.to_vec()), None => (IN, AAAA, a.to_vec()) }).collect();
                theirs.sort();
                mine.sort();
                if theirs > mine { (self.step, self.at) = (0, now + 1000); }
            }
            return;
        }
        // Who knows all of it already is not told again, nor is everyone twice in a second; but one who is about to take
        // the name is told at once.
        let known = |a: &Addr| m.answers.iter().filter(about).any(|r| r.ttl >= TTL / 2 && address(r.data) == Some(*a));
        if claims.is_empty() && self.addrs.iter().all(known) { return; }
        if port != PORT {
            asked.truncate(3);
            for q in &mut asked { q.1 &= !TOP_BIT; }
            let reply = self.records(m.id, TTL_PLAIN, &asked, false);
            self.send(Some((from, port)), reply);
            return;
        }
        let recent = |ms: u64| self.said.is_some_and(|t| now < t + ms);
        if asked.iter().all(|q| q.1 & TOP_BIT != 0) && claims.is_empty() && recent(u64::from(TTL) * 250) {
            let reply = self.records(0, TTL, &[], true);
            self.send(Some((from, port)), reply);
        } else if !recent(if claims.is_empty() { GAP_MS } else { PROBE_MS }) {
            self.said = Some(now);
            let reply = self.records(0, TTL, &[], true);
            self.send(None, reply);
        }
    }

    /// This machine leaves: others forget its name now, not when its time is over.
    pub fn leave(&mut self) -> Option<Out> {
        let bye = self.known().then(|| Out { to: None, packet: self.records(0, 0, &[], true) });
        self.state = State::Off;
        self.out.clear();
        bye
    }
}

#[cfg(test)]
mod tests;
