//! WireGuard for AuroraOS netd: the Noise_IKpsk2 handshake from either side, transport data messages with a replay
//! window, and the protocol's timers (retry, rekey, expiry, keepalive, a peer that went silent). `no_std` with
//! `alloc`; the caller supplies the clock, the wall-clock timestamp and random bytes, and moves datagrams over UDP.
//! [`parse_conf`] reads the configuration, and [`through`] says which destinations a tunnel carries.
//!
//! Follows the WireGuard paper (Donenfeld, NDSS 2017, sections 5 and 6) and the reference implementations. Host tests
//! talk to an independent implementation (boringtun). Not here: sending cookie replies (a busy server's defence; the
//! ones it receives are used) and roaming (the caller decides where the peer is).
#![no_std]
extern crate alloc;

use alloc::collections::VecDeque;
use alloc::vec::Vec;
use blake2::digest::{Digest, FixedOutput, Update};
use blake2::{Blake2s256, Blake2sMac};
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{ChaCha20Poly1305, Nonce, XChaCha20Poly1305, XNonce};
use x25519_dalek::{PublicKey, StaticSecret};
use zeroize::Zeroize;

mod conf;
pub use conf::{addr, in_net, is_v4, packet, parse_conf, through, v4, Addr, Host, Net, Packet, WgConf, MTU_MAX};

const CONSTRUCTION: &[u8] = b"Noise_IKpsk2_25519_ChaChaPoly_BLAKE2s";
const IDENTIFIER: &[u8] = b"WireGuard v1 zx2c4 Jason@zx2c4.com";
const LABEL_MAC1: &[u8] = b"mac1----";
const LABEL_COOKIE: &[u8] = b"cookie--";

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
/// Sent and nothing heard for this long: the peer has lost the session (it restarted, say), so a new one is made.
pub const SILENT_MS: u64 = KEEPALIVE_MS + REKEY_TIMEOUT_MS;
/// A cookie from a busy peer is good for this long.
pub const COOKIE_MS: u64 = 120_000;
/// Initiations are answered at most this often.
const ANSWER_GAP_MS: u64 = 20;
/// Packets that wait for a handshake; past that the oldest goes.
pub const PENDING_MAX: usize = 16;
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
/// The `mac1` of a handshake message `msg` (all of it before the two authenticators) to the owner of `public`.
pub fn mac1(public: &[u8; 32], msg: &[u8]) -> [u8; 16] { mac(&hash(&[LABEL_MAC1, public]), msg) }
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
impl Drop for Config { fn drop(&mut self) { self.private.zeroize(); self.psk.zeroize(); } }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// Too short, an unknown type or a field out of place.
    Malformed,
    /// Not for a handshake or session of ours.
    Unknown,
    /// Failed authentication (a forged or damaged message).
    Auth,
    /// A counter or an initiation's timestamp seen already or too old.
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

/// `initiator`: this side started the handshake, so it is the one to renew the session.
struct Session { initiator: bool, sender: u32, receiver: u32, send: [u8; 32], recv: [u8; 32], counter: u64, window: [u64; (WINDOW / 64) as usize], top: u64, seen_any: bool, born: u64 }
impl Drop for Session { fn drop(&mut self) { self.send.zeroize(); self.recv.zeroize(); } }
impl Session {
    fn new(initiator: bool, sender: u32, receiver: u32, send: [u8; 32], recv: [u8; 32], now: u64) -> Session {
        Session { initiator, sender, receiver, send, recv, counter: 0, window: [0; (WINDOW / 64) as usize], top: 0, seen_any: false, born: now }
    }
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

/// One tunnel to one peer.
pub struct Tunnel {
    cfg: Config,
    peer: PublicKey,
    /// This side's keys: the private one, and the public one with the key of the `mac1` of messages to us.
    me: StaticSecret,
    mine: PublicKey,
    my_mac1_key: [u8; 32],
    mac1_key: [u8; 32],
    /// Hash and chaining key after the peer's static key (the same for every handshake).
    pre_hash: [u8; 32],
    pre_chain: [u8; 32],
    hs: Option<Handshake>,
    current: Option<Session>,
    previous: Option<Session>,
    /// The session of a handshake this side answered, until the peer's first message on it.
    next: Option<Session>,
    /// Packets waiting for the handshake.
    pending: VecDeque<Vec<u8>>,
    /// Since when packets have gone out with nothing heard, and whether the peer's traffic asks for a new session.
    unheard: Option<u64>,
    renew: bool,
    /// The newest timestamp of an initiation from the peer, and when one was last looked at.
    peer_stamp: [u8; 12],
    answered: Option<u64>,
    /// The `mac1` of the last handshake message sent, and the cookie a busy peer gave for it, with its time.
    last_mac1: [u8; 16],
    cookie: Option<([u8; 16], u64)>,
    last_sent: u64,
    last_received: u64,
    /// The newest TAI64N timestamp sent (must grow at the responder).
    last_stamp: [u8; 12],
    next_index: u32,
    /// Handshakes started, answered, and given up after `REKEY_ATTEMPT_MS`.
    pub handshakes: u64,
    pub answers: u64,
    pub gave_up: u64,
}

/// Bytes a caller supplies for each handshake: an ephemeral private key and a fresh sender index.
pub struct Fresh { pub ephemeral: [u8; 32], pub index: u32 }

impl Tunnel {
    pub fn new(cfg: Config, seed_index: u32) -> Tunnel {
        let peer = PublicKey::from(cfg.peer_public);
        let me = StaticSecret::from(cfg.private);
        let mine = PublicKey::from(&me);
        let chain = hash(&[CONSTRUCTION]);
        let pre_hash = hash(&[&hash(&[&chain, IDENTIFIER]), &cfg.peer_public]);
        Tunnel { peer, my_mac1_key: hash(&[LABEL_MAC1, mine.as_bytes()]), mac1_key: hash(&[LABEL_MAC1, &cfg.peer_public]), me, mine, cfg, pre_hash, pre_chain: chain,
                 hs: None, current: None, previous: None, next: None, pending: VecDeque::new(), unheard: None, renew: false, peer_stamp: [0; 12], answered: None,
                 last_mac1: [0; 16], cookie: None, last_sent: 0, last_received: 0, last_stamp: [0; 12], next_index: seed_index, handshakes: 0, answers: 0, gave_up: 0 }
    }

    pub fn established(&self) -> bool { self.current.is_some() }

    /// A sender index for a new session, from fresh random bits.
    fn index(&mut self, random: u32) -> u32 {
        let i = random ^ self.next_index;
        self.next_index = self.next_index.wrapping_mul(0x9E37_79B9).wrapping_add(1);
        i
    }

    /// Ends a handshake message with its two authenticators: `mac1` shows that the sender knows the peer's public
    /// key, `mac2` that it got the cookie a busy peer sent to its address.
    fn seal_macs(&mut self, msg: &mut Vec<u8>, now: u64) {
        let m1 = mac(&self.mac1_key, msg);
        msg.extend_from_slice(&m1);
        self.last_mac1 = m1;
        match self.cookie {
            Some((c, at)) if now.saturating_sub(at) < COOKIE_MS => { let m2 = mac(&c, msg); msg.extend_from_slice(&m2); }
            _ => msg.extend_from_slice(&[0; 16]),
        }
    }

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
        let index = self.index(fresh.index);
        msg.extend_from_slice(&index.to_le_bytes());
        // e
        c = kdf::<1>(&c, eph_pub.as_bytes())[0];
        msg.extend_from_slice(eph_pub.as_bytes());
        h = hash(&[&h, eph_pub.as_bytes()]);
        // es
        let [c1, k] = kdf::<2>(&c, eph.diffie_hellman(&self.peer).as_bytes());
        c = c1;
        let st = seal(&k, 0, self.mine.as_bytes(), &h);
        h = hash(&[&h, &st]);
        msg.extend_from_slice(&st);
        // ss
        let [c2, k] = kdf::<2>(&c, self.me.diffie_hellman(&self.peer).as_bytes());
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
        self.seal_macs(&mut msg, now);
        self.hs = Some(Handshake { sender: index, eph, hash: h, chain: c, started: now, first });
        self.renew = false;
        self.unheard = None;
        self.handshakes += 1;
        self.last_sent = now;
        msg
    }

    fn take_response(&mut self, d: &[u8], now: u64) -> Result<(), Error> {
        if d.len() != RESPONSE_LEN { return Err(Error::Malformed); }
        let receiver = u32::from_le_bytes(d[8..12].try_into().unwrap());
        let hs = self.hs.as_ref().ok_or(Error::Unknown)?;
        if receiver != hs.sender { return Err(Error::Unknown); }
        if !ct_eq(&mac(&self.my_mac1_key, &d[..60]), &d[60..76]) { return Err(Error::Auth); }
        let sender = u32::from_le_bytes(d[4..8].try_into().unwrap());
        let eph_r = PublicKey::from(<[u8; 32]>::try_from(&d[12..44]).unwrap());
        let mut c = kdf::<1>(&hs.chain, eph_r.as_bytes())[0];
        let mut h = hash(&[&hs.hash, eph_r.as_bytes()]);
        c = kdf::<1>(&c, hs.eph.diffie_hellman(&eph_r).as_bytes())[0];
        c = kdf::<1>(&c, self.me.diffie_hellman(&eph_r).as_bytes())[0];
        let [c3, t, k] = kdf::<3>(&c, &self.cfg.psk);
        c = c3;
        h = hash(&[&h, &t]);
        open(&k, 0, &d[44..60], &h).ok_or(Error::Auth)?;
        let [send, recv] = kdf::<2>(&c, &[]);
        let s = Session::new(true, hs.sender, sender, send, recv, now);
        self.previous = self.current.replace(s);
        self.hs = None;
        self.heard(now);
        Ok(())
    }

    /// The peer's initiation: the response to send. The session it makes is used once the peer's first message on it
    /// has come, which shows that the peer has the keys too and that the initiation was not an old one sent again.
    fn take_initiation(&mut self, d: &[u8], now: u64, fresh: Fresh) -> Result<Vec<u8>, Error> {
        if d.len() != INIT_LEN { return Err(Error::Malformed); }
        if !ct_eq(&mac(&self.my_mac1_key, &d[..116]), &d[116..132]) { return Err(Error::Auth); }
        if self.answered.is_some_and(|t| now.saturating_sub(t) < ANSWER_GAP_MS) { return Err(Error::Replay); }
        self.answered = Some(now);
        let sender = u32::from_le_bytes(d[4..8].try_into().unwrap());
        let eph_i = PublicKey::from(<[u8; 32]>::try_from(&d[8..40]).unwrap());
        let mut h = hash(&[&hash(&[&self.pre_chain, IDENTIFIER]), self.mine.as_bytes()]);
        let mut c = kdf::<1>(&self.pre_chain, eph_i.as_bytes())[0];
        h = hash(&[&h, eph_i.as_bytes()]);
        // es, then who it is
        let [c1, k] = kdf::<2>(&c, self.me.diffie_hellman(&eph_i).as_bytes());
        let who = open(&k, 0, &d[40..88], &h).ok_or(Error::Auth)?;
        if !ct_eq(&who, &self.cfg.peer_public) { return Err(Error::Unknown); }
        h = hash(&[&h, &d[40..88]]);
        // ss, then when
        let [c2, k] = kdf::<2>(&c1, self.me.diffie_hellman(&self.peer).as_bytes());
        let stamp: [u8; 12] = open(&k, 0, &d[88..116], &h).ok_or(Error::Auth)?.try_into().map_err(|_| Error::Malformed)?;
        if stamp <= self.peer_stamp { return Err(Error::Replay); }
        self.peer_stamp = stamp;
        h = hash(&[&h, &d[88..116]]);
        // The response: e, ee, se, psk
        let eph = StaticSecret::from(fresh.ephemeral);
        let eph_pub = PublicKey::from(&eph);
        let index = self.index(fresh.index);
        let mut msg = Vec::with_capacity(RESPONSE_LEN);
        msg.extend_from_slice(&[MSG_RESPONSE, 0, 0, 0]);
        msg.extend_from_slice(&index.to_le_bytes());
        msg.extend_from_slice(&sender.to_le_bytes());
        msg.extend_from_slice(eph_pub.as_bytes());
        c = kdf::<1>(&c2, eph_pub.as_bytes())[0];
        h = hash(&[&h, eph_pub.as_bytes()]);
        c = kdf::<1>(&c, eph.diffie_hellman(&eph_i).as_bytes())[0];
        c = kdf::<1>(&c, eph.diffie_hellman(&self.peer).as_bytes())[0];
        let [c3, t, k] = kdf::<3>(&c, &self.cfg.psk);
        h = hash(&[&h, &t]);
        msg.extend_from_slice(&seal(&k, 0, &[], &h));
        self.seal_macs(&mut msg, now);
        let [recv, send] = kdf::<2>(&c3, &[]);
        self.next = Some(Session::new(false, index, sender, send, recv, now));
        self.answers += 1;
        self.last_sent = now;
        Ok(msg)
    }

    /// A cookie from a busy peer, for the last handshake message sent: the next one carries it (paper, 5.4.7).
    fn take_cookie(&mut self, d: &[u8], now: u64) -> Result<(), Error> {
        if d.len() != COOKIE_LEN { return Err(Error::Malformed); }
        let receiver = u32::from_le_bytes(d[4..8].try_into().unwrap());
        if self.hs.as_ref().map(|h| h.sender) != Some(receiver) && self.next.as_ref().map(|s| s.sender) != Some(receiver) { return Err(Error::Unknown); }
        let key = hash(&[LABEL_COOKIE, &self.cfg.peer_public]);
        let plain = XChaCha20Poly1305::new((&key).into()).decrypt(XNonce::from_slice(&d[8..32]), Payload { msg: &d[32..], aad: &self.last_mac1 }).map_err(|_| Error::Auth)?;
        self.cookie = Some((plain.try_into().map_err(|_| Error::Malformed)?, now));
        Ok(())
    }

    /// Something authentic came from the peer.
    fn heard(&mut self, now: u64) { self.last_received = now; self.unheard = None; }

    /// The packets that waited for a session, or a keepalive that confirms it to the peer.
    fn flush(&mut self, now: u64) -> Vec<Vec<u8>> {
        if self.pending.is_empty() { return self.seal_data(&[], now).into_iter().collect(); }
        let waiting = core::mem::take(&mut self.pending);
        waiting.iter().filter_map(|p| self.seal_data(p, now)).collect()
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
        if !packet.is_empty() && self.unheard.is_none() { self.unheard = Some(now); }
        Some(out)
    }

    /// An IP packet to send through the tunnel: the datagrams to send now. Without a session the packet waits (the
    /// newest `PENDING_MAX` do) and a handshake starts.
    pub fn send(&mut self, packet: &[u8], now: u64, tai64n: (u64, u32), fresh: impl FnOnce() -> Fresh) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        let rekey = self.current.as_ref().is_some_and(|s| s.initiator && now.saturating_sub(s.born) >= REKEY_AFTER_MS || s.counter >= REKEY_AFTER_MESSAGES);
        match self.seal_data(packet, now) {
            Some(d) => out.push(d),
            None => { if self.pending.len() >= PENDING_MAX { self.pending.pop_front(); } self.pending.push_back(packet.to_vec()); }
        }
        if (rekey || out.is_empty()) && self.hs.is_none() { out.push(self.initiate(now, tai64n, fresh())); }
        out
    }

    /// A datagram from the peer: the packet it carried, and the datagrams to send in answer (a handshake response, the
    /// waiting packets, or a keepalive that confirms a new session to the peer that answered).
    pub fn receive(&mut self, d: &[u8], now: u64, fresh: impl FnOnce() -> Fresh) -> Result<(Received, Vec<Vec<u8>>), Error> {
        if d.len() < 4 || d[1..4] != [0, 0, 0] { return Err(Error::Malformed); }
        match d[0] {
            MSG_INIT => { let r = self.take_initiation(d, now, fresh())?; Ok((Received::Nothing, alloc::vec![r])) }
            MSG_RESPONSE => { self.take_response(d, now)?; Ok((Received::Nothing, self.flush(now))) }
            MSG_COOKIE => { self.take_cookie(d, now)?; Ok((Received::Nothing, Vec::new())) }
            MSG_DATA => {
                if d.len() < DATA_HEADER + TAG { return Err(Error::Malformed); }
                let receiver = u32::from_le_bytes(d[4..8].try_into().unwrap());
                let n = u64::from_le_bytes(d[8..16].try_into().unwrap());
                let s = [self.current.as_mut(), self.previous.as_mut(), self.next.as_mut()].into_iter().flatten().find(|s| s.sender == receiver).ok_or(Error::Unknown)?;
                if !s.fresh(now) { return Err(Error::Expired); }
                let plain = open(&s.recv, n, &d[DATA_HEADER..], &[]).ok_or(Error::Auth)?;
                if !s.accept(n) { return Err(Error::Replay); }
                // A session this side started and the peer still sends on near its end: renewed, so that a download
                // does not stop when the session does.
                if s.initiator && now.saturating_sub(s.born) >= REJECT_AFTER_MS - SILENT_MS { self.renew = true; }
                self.heard(now);
                // The first message on the session of a handshake we answered: it takes over.
                let mut out = Vec::new();
                if self.next.as_ref().is_some_and(|s| s.sender == receiver) {
                    self.previous = self.current.take();
                    self.current = self.next.take();
                    self.hs = None;
                    self.renew = false;
                    if !self.pending.is_empty() { out = self.flush(now); }
                }
                Ok((if plain.is_empty() { Received::Nothing } else { Received::Packet(plain) }, out))
            }
            _ => Err(Error::Malformed),
        }
    }

    /// Timers, called every few hundred ms: handshake retries and giving up, session expiry, keepalives.
    pub fn tick(&mut self, now: u64, tai64n: (u64, u32), fresh: impl FnOnce() -> Fresh) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        if let Some(h) = &self.hs {
            if now.saturating_sub(h.first) >= REKEY_ATTEMPT_MS { self.hs = None; self.pending.clear(); self.gave_up += 1; }
            else if now.saturating_sub(h.started) >= REKEY_TIMEOUT_MS { out.push(self.initiate(now, tai64n, fresh())); return out; }
        }
        if self.current.as_ref().is_some_and(|s| !s.fresh(now)) { self.current = None; }
        if self.previous.as_ref().is_some_and(|s| !s.fresh(now)) { self.previous = None; }
        // A handshake this side answered and the peer never used.
        if self.next.as_ref().is_some_and(|s| now.saturating_sub(s.born) >= REKEY_TIMEOUT_MS * 2) { self.next = None; }
        let silent = self.unheard.is_some_and(|t| now.saturating_sub(t) >= SILENT_MS);
        if (silent || self.renew) && self.current.is_some() && self.hs.is_none() { out.push(self.initiate(now, tai64n, fresh())); return out; }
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
