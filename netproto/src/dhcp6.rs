//! A DHCPv6 client (RFC 8415) for networks whose routers say so: an address of its own (`managed`) or only what goes
//! with one, the DNS servers (`other`). The messages and the timing, without a socket: [`Client::step`] answers what to
//! send to [`GROUP`] port [`SERVER_PORT`], [`Client::input`] takes what arrived on [`CLIENT_PORT`]. One address, no
//! prefix delegation, no authentication (anyone on the link can answer, as with router advertisements).
//! `no_std` with `alloc`.
use crate::ndp::is_link_local;
use alloc::vec::Vec;

/// Every DHCPv6 server and relay on the link (`ff02::1:2`).
pub const GROUP: [u8; 16] = [0xff, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 2];
pub const CLIENT_PORT: u16 = 546;
pub const SERVER_PORT: u16 = 547;

const SOLICIT: u8 = 1;
const ADVERTISE: u8 = 2;
const REQUEST: u8 = 3;
const RENEW: u8 = 5;
const REBIND: u8 = 6;
const REPLY: u8 = 7;
const RELEASE: u8 = 8;
const DECLINE: u8 = 9;
const INFORMATION: u8 = 11;

const O_CLIENT: u16 = 1;
const O_SERVER: u16 = 2;
const O_IA_NA: u16 = 3;
const O_ADDR: u16 = 5;
const O_WANTED: u16 = 6;
const O_PREFERENCE: u16 = 7;
const O_ELAPSED: u16 = 8;
const O_STATUS: u16 = 13;
const O_DNS: u16 = 23;
const O_REFRESH: u16 = 32;
const O_SOL_MAX: u16 = 82;
const O_INF_MAX: u16 = 83;

const NO_BINDING: u16 = 3;

/// The one address association this client has (any number that stays the same).
const IAID: [u8; 4] = [0, 0, 0, 1];
/// DNS servers taken from an answer at most.
pub const DNS_MAX: usize = 3;
/// A server cannot have the client ask again sooner than this.
const RENEW_MIN_S: u64 = 10;
/// How long DNS servers without an address are kept before asking again (RFC 8415 21.23), and the least of it.
const REFRESH_S: u64 = 86_400;
const REFRESH_MIN_S: u64 = 600;
/// Tries to tell the server that its address is another machine's.
const DECLINES: u32 = 4;
/// After that, the wait before asking for another one.
const DECLINED_MS: u64 = 10_000;

/// What the routers ask for.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Want { #[default] Nothing, /** Only DNS servers. */ Info, /** An address, and DNS servers. */ Address }

/// An address from a server. Times in milliseconds of the clock given to [`Client`]; `u64::MAX` is for ever.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Lease { pub addr: [u8; 16], /** Ask the server that gave it again. */ pub renew: u64, /** Ask any server. */ pub rebind: u64, pub preferred: u64, pub valid: u64 }

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Event {
    /// A new address.
    Bound(Lease),
    /// The same address for longer.
    Renewed(Lease),
    /// The address is over: its time ended, or the server took it back.
    Lost([u8; 16]),
    /// Other DNS servers than before ([`Client::dns`]).
    Dns,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
enum State { #[default] Idle, Soliciting, Requesting, Bound, Renewing, Rebinding, Asking, Informed, Declining }

/// An advertisement kept while others may still come.
struct Offer { server: Vec<u8>, preference: u8, addr: [u8; 16] }

pub struct Client {
    duid: [u8; 10],
    state: State,
    xid: [u8; 3],
    /// The exchange under way: messages sent, when it began, when the next goes out, and the wait after the last one.
    sent: u32, began: u64, next: u64, wait: u64,
    server: Vec<u8>,
    addr: [u8; 16],
    offer: Option<Offer>,
    lease: Option<Lease>,
    dns: Vec<[u8; 16]>,
    refresh: u64,
    sol_max: u64, inf_max: u64,
}

/// The options of `b`: code and content. None if one runs past the end.
fn options(mut b: &[u8]) -> Option<Vec<(u16, &[u8])>> {
    let mut v = Vec::new();
    while !b.is_empty() {
        let h = b.get(..4)?;
        let n = u16::from_be_bytes([h[2], h[3]]) as usize;
        v.push((u16::from_be_bytes([h[0], h[1]]), b.get(4..4 + n)?));
        b = &b[4 + n..];
    }
    Some(v)
}
fn find<'a>(o: &[(u16, &'a [u8])], code: u16) -> Option<&'a [u8]> { o.iter().find(|x| x.0 == code).map(|x| x.1) }
fn be32(b: &[u8]) -> u32 { u32::from_be_bytes([b[0], b[1], b[2], b[3]]) }
/// The status an answer or address carries (0, success, without one).
fn status(o: &[(u16, &[u8])]) -> u16 { find(o, O_STATUS).filter(|s| s.len() >= 2).map_or(0, |s| u16::from_be_bytes([s[0], s[1]])) }
fn put(m: &mut Vec<u8>, code: u16, data: &[u8]) {
    m.extend_from_slice(&code.to_be_bytes());
    m.extend_from_slice(&(data.len() as u16).to_be_bytes());
    m.extend_from_slice(data);
}
/// An address a machine may have, and one a DNS server may have: not a group, `::`, `::1` or IPv4 in other clothes.
fn global(a: &[u8; 16]) -> bool { a[0] != 0xff && a[..10] != [0; 10] }
fn until(now: u64, s: u32) -> u64 { if s == u32::MAX { u64::MAX } else { now + s as u64 * 1000 } }

/// What an answer says about the client's address.
enum Given { /** Nothing usable. */ Nothing, /** The server does not know it, or takes it back. */ Gone(u16), Lease(Lease) }

fn given(o: &[(u16, &[u8])], now: u64) -> Given {
    let Some(ia) = o.iter().filter(|x| x.0 == O_IA_NA && x.1.len() >= 12 && x.1[..4] == IAID).map(|x| x.1).next() else { return Given::Nothing };
    let (t1, t2) = (be32(&ia[4..]), be32(&ia[8..]));
    let Some(sub) = options(&ia[12..]) else { return Given::Nothing };
    if status(&sub) != 0 { return Given::Gone(status(&sub)); }
    if t1 > t2 && t2 > 0 { return Given::Nothing; }
    for (_, a) in sub.iter().filter(|x| x.0 == O_ADDR && x.1.len() >= 24) {
        let mut addr = [0u8; 16]; addr.copy_from_slice(&a[..16]);
        let (pref, valid) = (be32(&a[16..]), be32(&a[20..]));
        if !global(&addr) || is_link_local(&addr) || pref > valid || options(&a[24..]).is_none_or(|s| status(&s) != 0) { continue; }
        if valid == 0 { return Given::Gone(0); }
        // Without times of the server's: half and four fifths of the preferred time (RFC 8415 21.4).
        let part = |t: u32, k: u64| match (t, pref) {
            (u32::MAX, _) | (0, u32::MAX) => u64::MAX,
            (0, _) => now + (pref as u64 * k / 10).max(RENEW_MIN_S) * 1000,
            _ => now + (t as u64).max(RENEW_MIN_S) * 1000,
        };
        let renew = part(t1, 5);
        return Given::Lease(Lease { addr, renew, rebind: part(t2, 8).max(renew), preferred: until(now, pref), valid: until(now, valid) });
    }
    Given::Nothing
}

impl Client {
    /// Names itself by the adapter's MAC (a DUID-LL), so a server gives the same machine the same address.
    pub fn new(mac: [u8; 6]) -> Client {
        let mut duid = [0, 3, 0, 1, 0, 0, 0, 0, 0, 0];
        duid[4..].copy_from_slice(&mac);
        Client { duid, state: State::Idle, xid: [0; 3], sent: 0, began: 0, next: 0, wait: 0, server: Vec::new(), addr: [0; 16], offer: None, lease: None, dns: Vec::new(),
            refresh: 0, sol_max: 3_600_000, inf_max: 3_600_000 }
    }

    pub fn lease(&self) -> Option<&Lease> { self.lease.as_ref() }
    pub fn dns(&self) -> &[[u8; 16]] { &self.dns }
    /// Whether answers are expected (the socket is needed).
    pub fn active(&self) -> bool { self.state != State::Idle }

    fn begin(&mut self, s: State, now: u64, delay: u64) { self.state = s; self.sent = 0; self.began = now + delay; self.next = now + delay; self.offer = None; }

    /// First wait, longest wait and most messages of the exchange under way.
    fn pace(&self) -> (u64, u64, u32) {
        match self.state {
            State::Requesting => (1000, 30_000, 10),
            State::Renewing | State::Rebinding => (10_000, 600_000, 0),
            State::Asking => (1000, self.inf_max, 0),
            State::Declining => (1000, 0, DECLINES),
            _ => (1000, self.sol_max, 0),
        }
    }

    /// Moves on to `now`. Answers a message to send, and what changed. `random` gives 4 bytes.
    pub fn step(&mut self, want: Want, now: u64, mut random: impl FnMut() -> Option<[u8; 4]>) -> (Option<Vec<u8>>, Option<Event>) {
        // An address whose time is over, whatever else goes on.
        if let Some(l) = self.lease.filter(|l| now >= l.valid) { self.lease = None; self.begin(State::Idle, now, 0); return (None, Some(Event::Lost(l.addr))); }
        match self.state {
            State::Idle if want == Want::Nothing => return (None, None),
            State::Idle => {
                if now < self.next { return (None, None); }
                // Up to a second's wait, so that machines started together do not all ask at once.
                let Some(r) = random() else { return (None, None) };
                self.begin(if want == Want::Address { State::Soliciting } else { State::Asking }, now, r[3] as u64 * 4);
            }
            // The routers now offer addresses as well.
            State::Asking | State::Informed if want == Want::Address => self.begin(State::Soliciting, now, 0),
            State::Informed if now >= self.refresh => self.begin(State::Asking, now, 0),
            State::Bound => if let Some(l) = self.lease.filter(|l| now >= l.renew) { self.begin(if now >= l.rebind { State::Rebinding } else { State::Renewing }, now, 0); },
            State::Renewing if self.lease.is_some_and(|l| now >= l.rebind) => self.begin(State::Rebinding, now, 0),
            _ => {}
        }
        if matches!(self.state, State::Bound | State::Informed) || now < self.next { return (None, None); }
        // The first wait for offers is over: the best one is taken.
        if self.state == State::Soliciting { if let Some(o) = self.offer.take() { self.request(o, now); } }
        let (first, most, count) = self.pace();
        if count > 0 && self.sent >= count {
            let delay = if self.state == State::Declining { DECLINED_MS } else { 0 };
            self.begin(State::Idle, now, delay);
            return (None, None);
        }
        let Some(r) = random() else { return (None, None) };
        if self.sent == 0 { self.xid = [r[0], r[1], r[2]]; }
        // Each wait is twice the one before, give or take a tenth. The first of the questions to all is never shorter.
        let base = if self.sent == 0 { first } else { self.wait * 2 };
        let base = if most > 0 && base > most { most } else { base };
        let off = base / 10 * r[3] as u64 / 255;
        self.wait = if self.sent == 0 && self.state == State::Soliciting { base + off } else { base - base / 10 + 2 * off };
        self.next = now + self.wait;
        self.sent += 1;
        (Some(self.message(now)), None)
    }

    /// The machine leaves the network: the message that gives the address back, to be sent once the address is no longer
    /// in use. Its answer is not waited for. Without an address there is nothing to give back.
    pub fn release(&mut self, now: u64, r: [u8; 4]) -> Option<Vec<u8>> {
        self.lease.take()?;
        self.begin(State::Idle, now, DECLINED_MS);
        self.xid = [r[0], r[1], r[2]];
        Some(self.write(RELEASE, now))
    }

    fn request(&mut self, o: Offer, now: u64) {
        (self.server, self.addr) = (o.server, o.addr);
        self.begin(State::Requesting, now, 0);
    }

    fn message(&self, now: u64) -> Vec<u8> {
        let kind = match self.state { State::Requesting => REQUEST, State::Renewing => RENEW, State::Rebinding => REBIND, State::Asking => INFORMATION, State::Declining => DECLINE, _ => SOLICIT };
        self.write(kind, now)
    }

    fn write(&self, kind: u8, now: u64) -> Vec<u8> {
        let mut m = alloc::vec![kind, self.xid[0], self.xid[1], self.xid[2]];
        put(&mut m, O_CLIENT, &self.duid);
        if matches!(kind, REQUEST | RENEW | DECLINE | RELEASE) { put(&mut m, O_SERVER, &self.server); }
        put(&mut m, O_ELAPSED, &(((now - self.began.min(now)) / 10).min(0xffff) as u16).to_be_bytes());
        if kind != INFORMATION {
            let mut ia = Vec::from(IAID);
            ia.extend_from_slice(&[0; 8]);
            if kind != SOLICIT { let mut a = Vec::from(self.addr); a.extend_from_slice(&[0; 8]); put(&mut ia, O_ADDR, &a); }
            put(&mut m, O_IA_NA, &ia);
        }
        let asked: &[u16] = match kind { DECLINE | RELEASE => &[], INFORMATION => &[O_DNS, O_REFRESH, O_INF_MAX], _ => &[O_DNS, O_SOL_MAX] };
        if !asked.is_empty() { let v: Vec<u8> = asked.iter().flat_map(|c| c.to_be_bytes()).collect(); put(&mut m, O_WANTED, &v); }
        m
    }

    /// Takes a message that arrived. One that does not answer the exchange under way says nothing.
    pub fn input(&mut self, m: &[u8], now: u64) -> Vec<Event> {
        let mut out = Vec::new();
        let Some(o) = m.get(4..).and_then(options) else { return out };
        let kind = if self.state == State::Soliciting { ADVERTISE } else { REPLY };
        if self.sent == 0 || matches!(self.state, State::Idle | State::Bound | State::Informed) || m[0] != kind || m[1..4] != self.xid || find(&o, O_CLIENT) != Some(&self.duid[..]) { return out; }
        let Some(server) = find(&o, O_SERVER).filter(|s| (2..=130).contains(&s.len())) else { return out };
        // How long the questions to all may be apart (RFC 8415 21.24 and 21.25).
        let max = |code| find(&o, code).filter(|v| v.len() == 4).map(be32).filter(|s| (60..=86_400).contains(s)).map(|s| s as u64 * 1000);
        if let Some(v) = max(O_SOL_MAX) { self.sol_max = v; }
        if let Some(v) = max(O_INF_MAX) { self.inf_max = v; }
        match self.state {
            State::Soliciting => {
                let Given::Lease(l) = given(&o, now) else { return out };
                if status(&o) != 0 { return out; }
                let preference = find(&o, O_PREFERENCE).filter(|p| p.len() == 1).map_or(0, |p| p[0]);
                let offer = Offer { server: Vec::from(server), preference, addr: l.addr };
                // The first second collects offers; after it, or with the highest preference, one is taken at once.
                if preference == 255 || self.sent > 1 { self.request(offer, now); }
                else if self.offer.as_ref().is_none_or(|b| b.preference < preference) { self.offer = Some(offer); }
            }
            State::Requesting | State::Renewing | State::Rebinding => {
                if self.state != State::Rebinding && server != &self.server[..] { return out; }
                let (st, was) = (status(&o), self.lease);
                match given(&o, now) {
                    Given::Lease(l) if st == 0 => {
                        self.server = Vec::from(server);
                        self.addr = l.addr;
                        self.lease = Some(l);
                        self.state = State::Bound;
                        match was {
                            Some(w) if w.addr == l.addr => out.push(Event::Renewed(l)),
                            w => { if let Some(w) = w { out.push(Event::Lost(w.addr)); } out.push(Event::Bound(l)); }
                        }
                        self.note_dns(&o, &mut out);
                    }
                    // The server forgot the address: it is asked for again, and stays until it does not come back.
                    Given::Gone(NO_BINDING) if self.state != State::Requesting => { self.server = Vec::from(server); self.begin(State::Requesting, now, 0); }
                    Given::Gone(_) => {
                        if let Some(w) = self.lease.take() { out.push(Event::Lost(w.addr)); }
                        self.begin(State::Idle, now, 1000);
                    }
                    // Anything else (a passing failure of the server) is no answer: the question goes out again.
                    _ => {}
                }
            }
            State::Asking => {
                if status(&o) != 0 { return out; }
                let s = find(&o, O_REFRESH).filter(|v| v.len() == 4).map_or(REFRESH_S, |v| be32(v) as u64).clamp(REFRESH_MIN_S, u32::MAX as u64);
                self.refresh = now + s * 1000;
                self.state = State::Informed;
                self.note_dns(&o, &mut out);
            }
            State::Declining => self.begin(State::Idle, now, DECLINED_MS),
            State::Idle | State::Bound | State::Informed => {}
        }
        out
    }

    fn note_dns(&mut self, o: &[(u16, &[u8])], out: &mut Vec<Event>) {
        let mut v: Vec<[u8; 16]> = Vec::new();
        for c in find(o, O_DNS).unwrap_or(&[]).chunks_exact(16) {
            let mut a = [0u8; 16]; a.copy_from_slice(c);
            if global(&a) && !v.contains(&a) && v.len() < DNS_MAX { v.push(a); }
        }
        if v != self.dns { self.dns = v; out.push(Event::Dns); }
    }

    /// Another machine has the address of the lease (duplicate address detection): the server is told, and later asked
    /// for another one.
    pub fn taken(&mut self, a: &[u8; 16], now: u64) {
        if self.lease.is_some_and(|l| l.addr == *a) { self.lease = None; self.addr = *a; self.begin(State::Declining, now, 0); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ndp::parse_ip6;

    const MAC: [u8; 6] = [0x52, 0x54, 0, 0x12, 0x34, 0x56];
    const S1: &[u8] = &[0, 3, 0, 1, 2, 0, 0, 0, 0, 1];
    const S2: &[u8] = &[0, 3, 0, 1, 2, 0, 0, 0, 0, 2];
    fn ip(s: &str) -> [u8; 16] { parse_ip6(s).unwrap() }
    fn rnd() -> Option<[u8; 4]> { Some([1, 2, 3, 0]) }

    /// An answer of `server` to `q`: an address with T1, T2, preferred and valid seconds, a status inside it, and more.
    fn answer(kind: u8, q: &[u8], server: &[u8], addr: Option<(&str, [u32; 4])>, st: u16, more: &[(u16, &[u8])]) -> Vec<u8> {
        let mut m = alloc::vec![kind, q[1], q[2], q[3]];
        put(&mut m, O_CLIENT, find(&options(&q[4..]).unwrap(), O_CLIENT).unwrap());
        put(&mut m, O_SERVER, server);
        if addr.is_some() || st != 0 {
            let (a, t) = addr.unwrap_or(("::", [0; 4]));
            let mut ia = Vec::from(IAID);
            ia.extend(t[0].to_be_bytes()); ia.extend(t[1].to_be_bytes());
            if addr.is_some() { let mut x = Vec::from(ip(a)); x.extend(t[2].to_be_bytes()); x.extend(t[3].to_be_bytes()); put(&mut ia, O_ADDR, &x); }
            if st != 0 { put(&mut ia, O_STATUS, &st.to_be_bytes()); }
            put(&mut m, O_IA_NA, &ia);
        }
        for (c, d) in more { put(&mut m, *c, d); }
        m
    }
    fn sends(c: &mut Client, now: u64) -> Vec<u8> { c.step(Want::Address, now, rnd).0.expect("a message") }
    fn bound(t: [u32; 4]) -> Client {
        let mut c = Client::new(MAC);
        let q = sends(&mut c, 0);
        assert!(c.input(&answer(ADVERTISE, &q, S1, Some(("2001:db8::10", t)), 0, &[(O_PREFERENCE, &[255])]), 5).is_empty());
        let q = sends(&mut c, 6);
        let e = c.input(&answer(REPLY, &q, S1, Some(("2001:db8::10", t)), 0, &[(O_DNS, &ip("2001:db8::53"))]), 10);
        assert!(matches!(e[..], [Event::Bound(l), Event::Dns] if l.addr == ip("2001:db8::10")));
        c
    }

    #[test]
    fn nothing_is_asked_unless_a_router_says_so() {
        let mut c = Client::new(MAC);
        assert_eq!(c.step(Want::Nothing, 0, rnd), (None, None));
        assert!(!c.active());
    }

    #[test]
    fn the_best_offer_of_the_first_second_is_requested() {
        let mut c = Client::new(MAC);
        let q = sends(&mut c, 0);
        assert_eq!(q[0], SOLICIT);
        let o = options(&q[4..]).unwrap();
        assert_eq!(find(&o, O_CLIENT), Some(&[0, 3, 0, 1, 0x52, 0x54, 0, 0x12, 0x34, 0x56][..]));
        let t = [100, 160, 200, 300];
        c.input(&answer(ADVERTISE, &q, S1, Some(("2001:db8::1:1", t)), 0, &[]), 10);
        c.input(&answer(ADVERTISE, &q, S2, Some(("2001:db8::2:2", t)), 0, &[(O_PREFERENCE, &[7])]), 20);
        // One without an address to give does not count, whatever its preference.
        c.input(&answer(ADVERTISE, &q, S1, None, 2, &[(O_PREFERENCE, &[255])]), 30);
        assert_eq!(c.step(Want::Address, 500, rnd), (None, None));
        let q = sends(&mut c, 1200);
        let o = options(&q[4..]).unwrap();
        assert_eq!((q[0], find(&o, O_SERVER)), (REQUEST, Some(S2)));
        // Answers of another server, for another client or of another exchange are not taken.
        let good = answer(REPLY, &q, S2, Some(("2001:db8::2:2", t)), 0, &[]);
        let mut x = good.clone(); x[1] ^= 1;
        let mut y = good.clone(); y[8 + 9] ^= 1;
        for bad in [answer(REPLY, &q, S1, Some(("2001:db8::2:2", t)), 0, &[]), x, y, good[..good.len() - 1].to_vec()] { assert!(c.input(&bad, 1210).is_empty()); }
        assert!(matches!(c.input(&good, 1210)[..], [Event::Bound(Lease { renew: 101_210, rebind: 161_210, preferred: 201_210, valid: 301_210, .. })]));
        assert!(c.input(&good, 1211).is_empty());
    }

    #[test]
    fn a_silent_link_is_asked_ever_less_often() {
        let mut c = Client::new(MAC);
        let mut at = Vec::new();
        for now in (0..40_000_000).step_by(100) { if c.step(Want::Address, now, rnd).0.is_some() { at.push(now); } }
        assert!(at[1] >= 1000 && at[2] - at[1] >= 1700, "{:?}", &at[..4]);
        assert!(at.len() < 30 && at.windows(2).all(|w| w[1] - w[0] <= 3_960_100), "{:?}", at);
    }

    #[test]
    fn a_lease_is_renewed_then_rebound_then_lost() {
        let t = [100, 160, 200, 300];
        let mut c = bound(t);
        assert_eq!(c.step(Want::Address, 100_009, rnd), (None, None));
        let q = sends(&mut c, 100_010);
        assert_eq!((q[0], find(&options(&q[4..]).unwrap(), O_SERVER)), (RENEW, Some(S1)));
        assert!(matches!(c.input(&answer(REPLY, &q, S1, Some(("2001:db8::10", t)), 0, &[(O_DNS, &ip("2001:db8::53"))]), 100_020)[..], [Event::Renewed(l)] if l.valid == 400_020));
        // The server is silent: any other may answer from T2 on, and after the valid time the address goes.
        assert_eq!(sends(&mut c, 200_020)[0], RENEW);
        let q = sends(&mut c, 260_020);
        assert_eq!((q[0], find(&options(&q[4..]).unwrap(), O_SERVER)), (REBIND, None));
        assert_eq!(c.step(Want::Address, 400_020, rnd).1, Some(Event::Lost(ip("2001:db8::10"))));
        assert!(c.lease().is_none());
        assert_eq!(sends(&mut c, 400_020)[0], SOLICIT);
    }

    #[test]
    fn a_server_that_forgot_or_takes_back() {
        let t = [100, 160, 200, 300];
        let mut c = bound(t);
        let q = sends(&mut c, 100_010);
        assert!(c.input(&answer(REPLY, &q, S1, None, NO_BINDING, &[]), 100_020).is_empty());
        assert!(c.lease().is_some());
        let q = sends(&mut c, 100_030);
        assert_eq!(q[0], REQUEST);
        // Another address in its place.
        assert!(matches!(c.input(&answer(REPLY, &q, S1, Some(("2001:db8::11", t)), 0, &[]), 100_040)[..], [Event::Lost(_), Event::Bound(l), Event::Dns] if l.addr == ip("2001:db8::11")));
        let q = sends(&mut c, 200_050);
        assert_eq!(c.input(&answer(REPLY, &q, S1, Some(("2001:db8::11", [0, 0, 0, 0])), 0, &[]), 200_060), [Event::Lost(ip("2001:db8::11"))]);
    }

    #[test]
    fn an_address_of_another_machine_is_declined() {
        let mut c = bound([100, 160, 200, 300]);
        c.taken(&ip("2001:db8::99"), 20);
        assert!(c.lease().is_some());
        c.taken(&ip("2001:db8::10"), 20);
        assert!(c.lease().is_none());
        let q = sends(&mut c, 20);
        let o = options(&q[4..]).unwrap();
        assert_eq!((q[0], find(&o, O_SERVER)), (DECLINE, Some(S1)));
        assert_eq!(find(&o, O_IA_NA).unwrap()[16..32], ip("2001:db8::10"));
        c.input(&answer(REPLY, &q, S1, None, 0, &[]), 30);
        assert_eq!(c.step(Want::Address, 10_000, rnd), (None, None));
        assert_eq!(sends(&mut c, 10_030)[0], SOLICIT);
    }

    #[test]
    fn the_address_is_given_back() {
        let mut c = Client::new(MAC);
        assert_eq!(c.release(0, [1; 4]), None);
        let mut c = bound([100, 160, 200, 300]);
        let q = c.release(50, [7, 8, 9, 0]).unwrap();
        let o = options(&q[4..]).unwrap();
        assert_eq!((q[0], &q[1..4], find(&o, O_SERVER), find(&o, O_WANTED)), (RELEASE, &[7, 8, 9][..], Some(S1), None));
        assert_eq!(find(&o, O_IA_NA).unwrap()[16..32], ip("2001:db8::10"));
        assert!(c.lease().is_none() && c.release(51, [1; 4]).is_none());
        // Nothing is asked for at once, and the answer to the message changes nothing.
        assert_eq!(c.input(&answer(REPLY, &q, S1, None, 0, &[]), 60), []);
        assert_eq!(c.step(Want::Address, 9_000, rnd), (None, None));
        assert_eq!(sends(&mut c, 10_050)[0], SOLICIT);
    }

    #[test]
    fn dns_servers_alone() {
        let mut c = Client::new(MAC);
        let q = c.step(Want::Info, 0, rnd).0.unwrap();
        assert!(q[0] == INFORMATION && find(&options(&q[4..]).unwrap(), O_IA_NA).is_none());
        let mut d = Vec::from(ip("2001:db8::53")); d.extend(ip("ff02::1")); d.extend(ip("2001:db8::53")); d.extend(ip("2001:db8::54"));
        assert_eq!(c.input(&answer(REPLY, &q, S1, None, 0, &[(O_DNS, &d), (O_REFRESH, &1000u32.to_be_bytes())]), 5), [Event::Dns]);
        assert_eq!(c.dns(), [ip("2001:db8::53"), ip("2001:db8::54")]);
        assert_eq!(c.step(Want::Info, 1_000_004, rnd), (None, None));
        assert_eq!(c.step(Want::Info, 1_000_005, rnd).0.unwrap()[0], INFORMATION);
    }

    #[test]
    fn addresses_and_times_that_make_no_sense() {
        for (a, t) in [("fe80::1", [1, 2, 3, 4]), ("ff02::1", [1, 2, 3, 4]), ("::1", [1, 2, 3, 4]), ("2001:db8::1", [1, 2, 5, 4]), ("2001:db8::1", [3, 2, 3, 4])] {
            let mut c = Client::new(MAC);
            let q = sends(&mut c, 0);
            c.input(&answer(ADVERTISE, &q, S1, Some((a, t)), 0, &[(O_PREFERENCE, &[255])]), 5);
            assert_eq!(c.step(Want::Address, 6, rnd), (None, None), "{a} {t:?}");
        }
        // For ever, and a renewal every second, which is ten.
        let mut c = bound([u32::MAX; 4]);
        assert_eq!(c.step(Want::Address, u64::MAX / 2, rnd), (None, None));
        let c = bound([1, 1, 3000, 3000]);
        assert_eq!(c.lease().unwrap().renew, 10_010);
    }
}
