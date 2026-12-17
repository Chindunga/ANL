//! WireGuard, the initiator side, for AuroraOS netd: the Noise_IKpsk2 handshake, transport data messages with a
//! replay window, and the protocol's timers (retry, rekey, expiry, keepalive). `no_std` with `alloc`; the caller
//! supplies the clock, the wall-clock timestamp and random bytes, and moves datagrams over UDP.
//!
//! Follows the WireGuard paper (Donenfeld, NDSS 2017, section 5) and the reference implementations. Host tests talk
//! to an independent implementation (boringtun). Not here: answering handshakes (netd always initiates), cookie
//! replies (a responder under load sends them; this side ignores them and retries), roaming.
#![no_std]
extern crate alloc;

use alloc::vec::Vec;
use blake2::digest::{Digest, FixedOutput, Update};
use blake2::{Blake2s256, Blake2sMac};
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{ChaCha20Poly1305, Nonce};
use x25519_dalek::{PublicKey, StaticSecret};
use zeroize::Zeroize;

const CONSTRUCTION: &[u8] = b"Noise_IKpsk2_25519_ChaChaPoly_BLAKE2s";
const IDENTIFIER: &[u8] = b"WireGuard v1 zx2c4 Jason@zx2c4.com";
const LABEL_MAC1: &[u8] = b"mac1----";

pub const MSG_INIT: u8 = 1;
pub const MSG_RESPONSE: u8 = 2;
pub const MSG_COOKIE: u8 = 3;
pub const MSG_DATA: u8 = 4;
pub const INIT_LEN: usize = 148;
pub const RESPONSE_LEN: usize = 92;
pub const COOKIE_LEN: usize = 64;
/// Header of a data message (type, reserved, receiver, counter) and its tag.
pub const DATA_HEADER: usize = 16;
pub const TAG: usize = 16;

/// Timers, in milliseconds (the paper's constants).
pub const REKEY_AFTER_MS: u64 = 120_000;
pub const REJECT_AFTER_MS: u64 = 180_000;
pub const REKEY_TIMEOUT_MS: u64 = 5_000;
pub const REKEY_ATTEMPT_MS: u64 = 90_000;
pub const KEEPALIVE_MS: u64 = 10_000;
pub const REKEY_AFTER_MESSAGES: u64 = 1 << 60;
pub const REJECT_AFTER_MESSAGES: u64 = u64::MAX - (1 << 13);
/// Counters a receiver remembers behind the newest (RFC 6479 style bitmap).
const WINDOW: u64 = 2048;

fn hash(parts: &[&[u8]]) -> [u8; 32] {
    let mut h = Blake2s256::new();
    for p in parts { Digest::update(&mut h, p); }
    h.finalize().into()
}
fn mac(key: &[u8], data: &[u8]) -> [u8; 16] {
    let mut m = <Blake2sMac<blake2::digest::consts::U16> as blake2::digest::KeyInit>::new_from_slice(key).expect("key length");
    Update::update(&mut m, data);
    m.finalize_fixed().into()
}
/// HMAC-BLAKE2s-256 (RFC 2104 with a 64-byte block).
fn hmac(key: &[u8; 32], data: &[&[u8]]) -> [u8; 32] {
    let mut k = [0u8; 64];
    k[..32].copy_from_slice(key);
    let mut ipad = [0x36u8; 64];
    let mut opad = [0x5cu8; 64];
    for i in 0..64 { ipad[i] ^= k[i]; opad[i] ^= k[i]; }
    let mut h = Blake2s256::new();
    Digest::update(&mut h, ipad);
    for d in data { Digest::update(&mut h, d); }
    let inner: [u8; 32] = h.finalize().into();
    k.zeroize();
    hash(&[&opad, &inner])
}
/// KDF_n of the paper: up to three 32-byte outputs.
fn kdf<const N: usize>(key: &[u8; 32], input: &[u8]) -> [[u8; 32]; N] {
    let t0 = hmac(key, &[input]);
    let mut out = [[0u8; 32]; N];
    let mut prev: [u8; 32] = [0; 32];
    for i in 0..N {
        let n = [i as u8 + 1];
        prev = if i == 0 { hmac(&t0, &[&n]) } else { hmac(&t0, &[&prev, &n]) };
        out[i] = prev;
    }
    out
}
fn nonce(counter: u64) -> Nonce {
    let mut n = [0u8; 12];
    n[4..].copy_from_slice(&counter.to_le_bytes());
    n.into()
}
fn seal(key: &[u8; 32], counter: u64, plain: &[u8], aad: &[u8]) -> Vec<u8> {
    ChaCha20Poly1305::new(key.into()).encrypt(&nonce(counter), Payload { msg: plain, aad }).expect("seal")
}
fn open(key: &[u8; 32], counter: u64, sealed: &[u8], aad: &[u8]) -> Option<Vec<u8>> {
    ChaCha20Poly1305::new(key.into()).decrypt(&nonce(counter), Payload { msg: sealed, aad }).ok()
}

/// A WireGuard key (private or public), from or to base64 as `wg` writes them.
pub fn key_from_base64(s: &str) -> Option<[u8; 32]> {
    let s = s.trim().as_bytes();
    if s.len() != 44 || s[43] != b'=' { return None; }
    let val = |c: u8| -> Option<u32> { Some(match c { b'A'..=b'Z' => c - b'A', b'a'..=b'z' => c - b'a' + 26, b'0'..=b'9' => c - b'0' + 52, b'+' => 62, b'/' => 63, _ => return None } as u32) };
    let mut out = [0u8; 32];
    let mut o = 0;
    for chunk in s[..40].chunks(4) {
        let v = chunk.iter().try_fold(0u32, |a, &c| Some(a << 6 | val(c)?))?;
        out[o..o + 3].copy_from_slice(&v.to_be_bytes()[1..]);
        o += 3;
    }
    let v = (val(s[40])? << 18) | (val(s[41])? << 12) | (val(s[42])? << 6);
    if v & 0xff != 0 { return None; }
    out[30] = (v >> 16) as u8;
    out[31] = (v >> 8) as u8;
    Some(out)
}
pub fn key_to_base64(k: &[u8; 32]) -> alloc::string::String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = alloc::string::String::with_capacity(44);
    for c in k.chunks(3) {
        let v = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 { if i <= c.len() { s.push(A[(v >> (18 - 6 * i) & 63) as usize] as char); } else { s.push('='); } }
    }
    s
}
/// The public key of a private key.
pub fn public_key(private: &[u8; 32]) -> [u8; 32] { PublicKey::from(&StaticSecret::from(*private)).to_bytes() }

/// What the tunnel is set up with.
#[derive(Clone)]
pub struct Config {
    pub private: [u8; 32],
    pub peer_public: [u8; 32],
    /// Pre-shared key; all zero when none.
    pub psk: [u8; 32],
    /// Persistent keepalive interval (0: off), for NAT mappings.
    pub keepalive_s: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// Too short, an unknown type or a field out of place.
    Malformed,
    /// Not for a handshake or session of ours.
    Unknown,
    /// Failed authentication (a forged or damaged message).
    Auth,
    /// A counter seen already or too old.
    Replay,
    /// The session is past its time or message limit.
    Expired,
}

/// What a datagram from the peer gave.
#[derive(Debug, PartialEq, Eq)]
pub enum Received {
    /// An IP packet from inside the tunnel (padding included; the IP header gives its length).
    Packet(Vec<u8>),
    /// A keepalive, or a handshake step that needs no data delivered.
    Nothing,
}

struct Handshake { sender: u32, eph: StaticSecret, hash: [u8; 32], chain: [u8; 32], started: u64, first: u64 }

struct Session { sender: u32, receiver: u32, send: [u8; 32], recv: [u8; 32], counter: u64, window: [u64; (WINDOW / 64) as usize], top: u64, seen_any: bool, born: u64 }
impl Drop for Session { fn drop(&mut self) { self.send.zeroize(); self.recv.zeroize(); } }
impl Session {
    /// Replay check and update (after authentication).
    fn accept(&mut self, n: u64) -> bool {
        if n >= REJECT_AFTER_MESSAGES { return false; }
        let words = self.window.len() as u64;
        if !self.seen_any || n > self.top {
            let shift = if self.seen_any { n - self.top } else { WINDOW };
            if shift >= WINDOW { self.window = [0; (WINDOW / 64) as usize]; }
            else { for k in 1..=shift { let b = (self.top + k) % WINDOW; self.window[(b / 64 % words) as usize] &= !(1 << (b % 64)); } }
            self.top = n;
            self.seen_any = true;
        } else if self.top - n >= WINDOW { return false; }
        let b = n % WINDOW;
        let (w, bit) = ((b / 64) as usize, 1u64 << (b % 64));
        if self.window[w] & bit != 0 { return false; }
        self.window[w] |= bit;
        true
    }
    fn fresh(&self, now: u64) -> bool { now.saturating_sub(self.born) < REJECT_AFTER_MS && self.counter < REJECT_AFTER_MESSAGES }
}

/// One tunnel to one peer, as the initiator.
pub struct Tunnel {
    cfg: Config,
    peer: PublicKey,
    mac1_key: [u8; 32],
    /// Hash and chaining key after the peer's static key (the same for every handshake).
    pre_hash: [u8; 32],
    pre_chain: [u8; 32],
    hs: Option<Handshake>,
    current: Option<Session>,
    previous: Option<Session>,
    /// A packet waiting for the handshake.
    pending: Option<Vec<u8>>,
    last_sent: u64,
    last_received: u64,
    /// The newest TAI64N timestamp sent (must grow at the responder).
    last_stamp: [u8; 12],
    next_index: u32,
    pub handshakes: u64,
}

/// Bytes a caller supplies for each handshake: an ephemeral private key and a fresh sender index.
pub struct Fresh { pub ephemeral: [u8; 32], pub index: u32 }

impl Tunnel {
    pub fn new(cfg: Config, seed_index: u32) -> Tunnel {
        let peer = PublicKey::from(cfg.peer_public);
        let chain = hash(&[CONSTRUCTION]);
        let pre_hash = hash(&[&hash(&[&chain, IDENTIFIER]), &cfg.peer_public]);
        let mac1_key = hash(&[LABEL_MAC1, &cfg.peer_public]);
        Tunnel { cfg, peer, mac1_key, pre_hash, pre_chain: chain, hs: None, current: None, previous: None, pending: None,
                 last_sent: 0, last_received: 0, last_stamp: [0; 12], next_index: seed_index, handshakes: 0 }
    }

    pub fn established(&self) -> bool { self.current.is_some() }

    /// A handshake initiation (148 bytes). `tai64n` is the wall clock (seconds since 1970, nanoseconds); it is
    /// raised past the previous one if the clock stood still or went back.
    pub fn initiate(&mut self, now: u64, tai64n: (u64, u32), fresh: Fresh) -> Vec<u8> {
        let first = self.hs.as_ref().map_or(now, |h| h.first);
        let eph = StaticSecret::from(fresh.ephemeral);
        let eph_pub = PublicKey::from(&eph);
        let mut h = self.pre_hash;
        let mut c = self.pre_chain;
        let mut msg = Vec::with_capacity(INIT_LEN);
        msg.extend_from_slice(&[MSG_INIT, 0, 0, 0]);
        let index = fresh.index ^ self.next_index;
        self.next_index = self.next_index.wrapping_mul(0x9E37_79B9).wrapping_add(1);
        msg.extend_from_slice(&index.to_le_bytes());
        // e
        c = kdf::<1>(&c, eph_pub.as_bytes())[0];
        msg.extend_from_slice(eph_pub.as_bytes());
        h = hash(&[&h, eph_pub.as_bytes()]);
        // es
        let [c1, k] = kdf::<2>(&c, eph.diffie_hellman(&self.peer).as_bytes());
        c = c1;
        let mine = PublicKey::from(&StaticSecret::from(self.cfg.private));
        let st = seal(&k, 0, mine.as_bytes(), &h);
        h = hash(&[&h, &st]);
        msg.extend_from_slice(&st);
        // ss
        let me = StaticSecret::from(self.cfg.private);
        let [c2, k] = kdf::<2>(&c, me.diffie_hellman(&self.peer).as_bytes());
        c = c2;
        let mut stamp = [0u8; 12];
        stamp[..8].copy_from_slice(&(tai64n.0 + (1u64 << 62)).to_be_bytes());
        stamp[8..].copy_from_slice(&tai64n.1.to_be_bytes());
        if stamp <= self.last_stamp {
            // Never repeat a timestamp: one nanosecond past the last.
            stamp = self.last_stamp;
            let ns = u32::from_be_bytes([stamp[8], stamp[9], stamp[10], stamp[11]]).wrapping_add(1);
            stamp[8..].copy_from_slice(&ns.to_be_bytes());
            if ns == 0 { let s = u64::from_be_bytes(stamp[..8].try_into().unwrap()) + 1; stamp[..8].copy_from_slice(&s.to_be_bytes()); }
        }
        self.last_stamp = stamp;
        let ts = seal(&k, 0, &stamp, &h);
        h = hash(&[&h, &ts]);
        msg.extend_from_slice(&ts);
        let m1 = mac(&self.mac1_key, &msg);
        msg.extend_from_slice(&m1);
        msg.extend_from_slice(&[0; 16]); // mac2: no cookie
        self.hs = Some(Handshake { sender: index, eph, hash: h, chain: c, started: now, first });
        self.handshakes += 1;
        self.last_sent = now;
        msg
    }

    fn take_response(&mut self, d: &[u8], now: u64) -> Result<(), Error> {
        if d.len() != RESPONSE_LEN { return Err(Error::Malformed); }
        let receiver = u32::from_le_bytes(d[8..12].try_into().unwrap());
        let hs = self.hs.as_ref().ok_or(Error::Unknown)?;
        if receiver != hs.sender { return Err(Error::Unknown); }
        let my_mac1 = mac(&hash(&[LABEL_MAC1, PublicKey::from(&StaticSecret::from(self.cfg.private)).as_bytes()]), &d[..60]);
        if !ct_eq(&my_mac1, &d[60..76]) { return Err(Error::Auth); }
        let sender = u32::from_le_bytes(d[4..8].try_into().unwrap());
        let eph_r = PublicKey::from(<[u8; 32]>::try_from(&d[12..44]).unwrap());
        let mut c = kdf::<1>(&hs.chain, eph_r.as_bytes())[0];
        let mut h = hash(&[&hs.hash, eph_r.as_bytes()]);
        c = kdf::<1>(&c, hs.eph.diffie_hellman(&eph_r).as_bytes())[0];
        c = kdf::<1>(&c, StaticSecret::from(self.cfg.private).diffie_hellman(&eph_r).as_bytes())[0];
        let [c3, t, k] = kdf::<3>(&c, &self.cfg.psk);
        c = c3;
        h = hash(&[&h, &t]);
        open(&k, 0, &d[44..60], &h).ok_or(Error::Auth)?;
        let [send, recv] = kdf::<2>(&c, &[]);
        let s = Session { sender: hs.sender, receiver: sender, send, recv, counter: 0, window: [0; (WINDOW / 64) as usize], top: 0, seen_any: false, born: now };
        self.previous = self.current.replace(s);
        self.hs = None;
        self.last_received = now;
        Ok(())
    }

    /// A data message carrying `packet` (an IP packet, or empty for a keepalive), or None without a session.
    fn seal_data(&mut self, packet: &[u8], now: u64) -> Option<Vec<u8>> {
        let s = self.current.as_mut().filter(|s| s.fresh(now))?;
        let n = s.counter;
        s.counter += 1;
        let mut plain = Vec::with_capacity(packet.len() + 15);
        plain.extend_from_slice(packet);
        plain.resize(packet.len().div_ceil(16) * 16, 0);
        let mut out = Vec::with_capacity(DATA_HEADER + plain.len() + TAG);
        out.extend_from_slice(&[MSG_DATA, 0, 0, 0]);
        out.extend_from_slice(&s.receiver.to_le_bytes());
        out.extend_from_slice(&n.to_le_bytes());
        out.extend_from_slice(&seal(&s.send, n, &plain, &[]));
        self.last_sent = now;
        Some(out)
    }

    /// An IP packet to send through the tunnel: the datagrams to send now. Without a session the packet waits
    /// (only the newest) and a handshake starts.
    pub fn send(&mut self, packet: &[u8], now: u64, tai64n: (u64, u32), fresh: impl FnOnce() -> Fresh) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        let rekey = self.current.as_ref().is_some_and(|s| now.saturating_sub(s.born) >= REKEY_AFTER_MS || s.counter >= REKEY_AFTER_MESSAGES);
        match self.seal_data(packet, now) {
            Some(d) => out.push(d),
            None => self.pending = Some(packet.to_vec()),
        }
        if (rekey || out.is_empty()) && self.hs.is_none() { out.push(self.initiate(now, tai64n, fresh())); }
        out
    }

    /// A datagram from the peer: the packet it carried, and the datagrams to send in answer (the waiting packet,
    /// or a keepalive that confirms a new session to the responder).
    pub fn receive(&mut self, d: &[u8], now: u64) -> Result<(Received, Vec<Vec<u8>>), Error> {
        if d.len() < 4 || d[1..4] != [0, 0, 0] { return Err(Error::Malformed); }
        match d[0] {
            MSG_RESPONSE => {
                self.take_response(d, now)?;
                let first = match self.pending.take() { Some(p) => p, None => Vec::new() };
                Ok((Received::Nothing, self.seal_data(&first, now).into_iter().collect()))
            }
            MSG_COOKIE => if d.len() == COOKIE_LEN { Ok((Received::Nothing, Vec::new())) } else { Err(Error::Malformed) },
            MSG_DATA => {
                if d.len() < DATA_HEADER + TAG { return Err(Error::Malformed); }
                let receiver = u32::from_le_bytes(d[4..8].try_into().unwrap());
                let n = u64::from_le_bytes(d[8..16].try_into().unwrap());
                let s = [self.current.as_mut(), self.previous.as_mut()].into_iter().flatten().find(|s| s.sender == receiver).ok_or(Error::Unknown)?;
                if !s.fresh(now) { return Err(Error::Expired); }
                let plain = open(&s.recv, n, &d[DATA_HEADER..], &[]).ok_or(Error::Auth)?;
                if !s.accept(n) { return Err(Error::Replay); }
                self.last_received = now;
                Ok((if plain.is_empty() { Received::Nothing } else { Received::Packet(plain) }, Vec::new()))
            }
            _ => Err(Error::Malformed),
        }
    }

    /// Timers, called every few hundred ms: handshake retries and giving up, session expiry, keepalives.
    pub fn tick(&mut self, now: u64, tai64n: (u64, u32), fresh: impl FnOnce() -> Fresh) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        if let Some(h) = &self.hs {
            if now.saturating_sub(h.first) >= REKEY_ATTEMPT_MS { self.hs = None; self.pending = None; }
            else if now.saturating_sub(h.started) >= REKEY_TIMEOUT_MS { out.push(self.initiate(now, tai64n, fresh())); return out; }
        }
        if self.current.as_ref().is_some_and(|s| !s.fresh(now)) { self.current = None; }
        if self.previous.as_ref().is_some_and(|s| !s.fresh(now)) { self.previous = None; }
        if self.current.is_some() {
            // Passive keepalive: data came in and nothing went out for KEEPALIVE_MS.
            let passive = self.last_received > self.last_sent && now.saturating_sub(self.last_sent) >= KEEPALIVE_MS;
            let persistent = self.cfg.keepalive_s > 0 && now.saturating_sub(self.last_sent) >= self.cfg.keepalive_s as u64 * 1000;
            if passive || persistent { out.extend(self.seal_data(&[], now)); }
        } else if self.cfg.keepalive_s > 0 && self.hs.is_none() {
            out.push(self.initiate(now, tai64n, fresh()));
        }
        out
    }

    /// (sessions' age in ms, packets sent on the current one) for status lines.
    pub fn status(&self, now: u64) -> Option<(u64, u64)> { self.current.as_ref().map(|s| (now.saturating_sub(s.born), s.counter)) }
}

fn ct_eq(a: &[u8], b: &[u8]) -> bool { a.len() == b.len() && a.iter().zip(b).fold(0u8, |d, (x, y)| d | (x ^ y)) == 0 }

#[cfg(test)]
mod tests;

/// A wg-quick style configuration: `[Interface]` with `PrivateKey` and `Address`, one `[Peer]` with `PublicKey`,
/// `Endpoint` (an IPv4 address and port), `AllowedIPs` (IPv4 networks), and optionally `PresharedKey` and
/// `PersistentKeepalive`. Other keys (`DNS`, `MTU`, `ListenPort`, ...) are refused, so nothing is silently ignored.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WgConf {
    pub private: [u8; 32],
    pub address: ([u8; 4], u8),
    pub peer_public: [u8; 32],
    pub psk: [u8; 32],
    pub endpoint: ([u8; 4], u16),
    pub allowed: Vec<([u8; 4], u8)>,
    pub keepalive_s: u16,
}

fn ipv4(s: &str) -> Option<[u8; 4]> {
    let mut o = [0u8; 4];
    let mut it = s.split('.');
    for b in o.iter_mut() { let p = it.next()?; if p.is_empty() || p.len() > 3 { return None; } *b = p.parse().ok()?; }
    it.next().is_none().then_some(o)
}
fn cidr(s: &str) -> Option<([u8; 4], u8)> {
    let (a, l) = s.split_once('/')?;
    let l: u8 = l.parse().ok()?;
    (l <= 32).then_some((ipv4(a)?, l))
}

/// Parses a configuration; errors name the line, never a key's value.
pub fn parse_conf(text: &str) -> Result<WgConf, alloc::string::String> {
    use alloc::format;
    let (mut private, mut address, mut public, mut psk, mut endpoint, mut allowed, mut keepalive) = (None, None, None, [0u8; 32], None, Vec::new(), 0u16);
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
        match (section, k) {
            ("interface", "PrivateKey") => private = Some(key_from_base64(v).ok_or_else(|| bad("a base64 key"))?),
            ("interface", "Address") => address = Some(cidr(v).ok_or_else(|| bad("an IPv4 address with a prefix length"))?),
            ("peer", "PublicKey") => public = Some(key_from_base64(v).ok_or_else(|| bad("a base64 key"))?),
            ("peer", "PresharedKey") => psk = key_from_base64(v).ok_or_else(|| bad("a base64 key"))?,
            ("peer", "Endpoint") => {
                let (h, p) = v.rsplit_once(':').ok_or_else(|| bad("address:port"))?;
                endpoint = Some((ipv4(h).ok_or_else(|| bad("an IPv4 address and port"))?, p.parse::<u16>().ok().filter(|p| *p > 0).ok_or_else(|| bad("an IPv4 address and port"))?));
            }
            ("peer", "AllowedIPs") => for part in v.split(',') { allowed.push(cidr(part.trim()).ok_or_else(|| bad("a list of IPv4 networks"))?) },
            ("peer", "PersistentKeepalive") => keepalive = if v == "off" { 0 } else { v.parse().ok().filter(|s| *s <= 3600).ok_or_else(|| bad("seconds (0 to 3600) or off"))? },
            ("", _) => return Err(format!("line {}: {} outside a section", n, k)),
            _ => return Err(format!("line {}: {} is not supported in this section", n, k)),
        }
    }
    let missing = |what: &str| format!("missing {}", what);
    Ok(WgConf {
        private: private.ok_or_else(|| missing("[Interface] PrivateKey"))?,
        address: address.ok_or_else(|| missing("[Interface] Address"))?,
        peer_public: public.ok_or_else(|| missing("[Peer] PublicKey"))?,
        psk,
        endpoint: endpoint.ok_or_else(|| missing("[Peer] Endpoint"))?,
        allowed: if allowed.is_empty() { return Err(missing("[Peer] AllowedIPs")) } else { allowed },
        keepalive_s: keepalive,
    })
}

/// Whether `ip` lies in the network `net`.
pub fn in_net(ip: [u8; 4], net: ([u8; 4], u8)) -> bool {
    let mask = if net.1 == 0 { 0 } else { u32::MAX << (32 - net.1) };
    u32::from_be_bytes(ip) & mask == u32::from_be_bytes(net.0) & mask
}
