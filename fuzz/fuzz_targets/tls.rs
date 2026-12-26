//! A TLS connection (`aurora-tls`) with a server in this process, and somebody on the way who changes, takes away or adds
//! what the server says. Whatever they do, the program hears nothing that the server did not say, in the order it said it;
//! and if they do nothing, all of it.
//! Input: a byte of choices, one that picks how much comes at a time, and then either (choices, bit 7) what "the server" says, all of
//! it, or changes: what kind, where (two bytes, little-endian), and with what.
#![no_main]
use aurora_tls::{suites, Authority, Client, Lost, Refused, Seen, System, Who, Wire};
use libfuzzer_sys::fuzz_target;
use rustls::crypto::{GetRandomFailed, SecureRandom};
use rustls::pki_types::{CertificateDer, UnixTime};
use rustls::server::{ClientHello, ResolvesServerCert, UnbufferedServerConnection};
use rustls::sign::{CertifiedKey, Signer, SigningKey};
use rustls::unbuffered::{ConnectionState, EncodeError, EncryptError, UnbufferedStatus};
use rustls::{ServerConfig, SignatureAlgorithm, SignatureScheme};
use std::cell::Cell;
use std::sync::{Arc, OnceLock};

const CERT: &[u8] = include_bytes!("../../scripts/testdata/tls/server.pem");
const KEY: &[u8] = include_bytes!("../../scripts/testdata/tls/server.key");
const CA: &[u8] = include_bytes!("../../scripts/testdata/tls/test-ca.der");
const HOST: &str = "aurora-test.invalid";

thread_local! { static AT: Cell<u64> = const { Cell::new(0) }; }
/// The same "randomness" for the same input.
#[derive(Debug)]
struct Same;
impl System for Same {
    fn random(&self, b: &mut [u8]) -> bool {
        for c in b.chunks_mut(8) {
            let n = AT.get().wrapping_add(0x9E37_79B9_7F4A_7C15);
            AT.set(n);
            let z = (n ^ n >> 30).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            let z = (z ^ z >> 27).wrapping_mul(0x94D0_49BB_1331_11EB);
            c.copy_from_slice(&(z ^ z >> 31).to_le_bytes()[..c.len()]);
        }
        true
    }
    /// 2026-12-27.
    fn now(&self) -> u64 { 1_798_400_000 }
}
impl SecureRandom for Same { fn fill(&self, b: &mut [u8]) -> Result<(), GetRandomFailed> { self.random(b); Ok(()) } }
impl rustls::time_provider::TimeProvider for Same { fn current_time(&self) -> Option<UnixTime> { Some(UnixTime::since_unix_epoch(std::time::Duration::from_secs(self.now()))) } }
static SAME: Same = Same;

// ---------------------------------------------------------------- the server
#[derive(Debug, Clone)]
struct Key(p256::ecdsa::SigningKey);
impl SigningKey for Key {
    fn choose_scheme(&self, offered: &[SignatureScheme]) -> Option<Box<dyn Signer>> { offered.contains(&SignatureScheme::ECDSA_NISTP256_SHA256).then(|| Box::new(self.clone()) as _) }
    fn algorithm(&self) -> SignatureAlgorithm { SignatureAlgorithm::ECDSA }
}
impl Signer for Key {
    fn sign(&self, m: &[u8]) -> Result<Vec<u8>, rustls::Error> {
        use p256::ecdsa::{signature::hazmat::PrehashSigner, Signature};
        use sha2::Digest;
        let s: Signature = self.0.sign_prehash(&sha2::Sha256::digest(m)).unwrap();
        Ok(s.to_der().as_bytes().to_vec())
    }
    fn scheme(&self) -> SignatureScheme { SignatureScheme::ECDSA_NISTP256_SHA256 }
}
#[derive(Debug)]
struct One(Arc<CertifiedKey>);
impl ResolvesServerCert for One { fn resolve(&self, _: ClientHello<'_>) -> Option<Arc<CertifiedKey>> { Some(self.0.clone()) } }

/// The secret in the key's file: 32 bytes after the version (SEC 1), which stands within PKCS #8.
fn secret() -> p256::ecdsa::SigningKey {
    let text: String = std::str::from_utf8(KEY).unwrap().lines().filter(|l| !l.starts_with('-')).collect();
    let mut der = Vec::new();
    let (mut n, mut bits) = (0u32, 0);
    for c in text.bytes() {
        let Some(v) = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/".iter().position(|&x| x == c) else { break };
        (n, bits) = (n << 6 | v as u32, bits + 6);
        if bits >= 8 { bits -= 8; der.push((n >> bits) as u8); }
    }
    let at = der.windows(5).position(|w| w == [2, 1, 1, 4, 32]).unwrap() + 5;
    p256::ecdsa::SigningKey::from_slice(&der[at..at + 32]).unwrap()
}

struct Server { conn: UnbufferedServerConnection, inc: Vec<u8>, heard: Vec<u8>, say: Vec<u8>, said: bool }
impl Server {
    /// `how`: bit 0, TLS 1.2 only; bits 1 and 2, the cipher; bits 3 and 4, the key exchange.
    fn new(how: u8, say: Vec<u8>) -> Server {
        static CONFIGS: OnceLock<Vec<Arc<ServerConfig>>> = OnceLock::new();
        let all = CONFIGS.get_or_init(|| (0..32).map(|how| {
            let mut p = suites::provider(&SAME, suites::groups(&SAME));
            let old = how & 1 == 1;
            let of: Vec<_> = p.cipher_suites.iter().copied().filter(|s| s.tls13().is_none() == old && !format!("{:?}", s.suite()).contains("RSA")).collect();
            p.cipher_suites = vec![of[(how >> 1 & 3) % of.len()]];
            if how >> 3 < 3 { p.kx_groups = vec![p.kx_groups[how >> 3]]; }
            let cert = netproto::x509::certificates(CERT).into_iter().map(CertificateDer::from).collect();
            let mut c = ServerConfig::builder_with_details(Arc::new(p), Arc::new(Same)).with_protocol_versions(&[if old { &rustls::version::TLS12 } else { &rustls::version::TLS13 }]).unwrap()
                .with_no_client_auth().with_cert_resolver(Arc::new(One(Arc::new(CertifiedKey::new(cert, Arc::new(Key(secret())))))));
            c.send_tls13_tickets = 1;
            Arc::new(c)
        }).collect());
        Server { conn: UnbufferedServerConnection::new(all[how as usize & 31].clone()).unwrap(), inc: Vec::new(), heard: Vec::new(), say, said: false }
    }
    /// Takes what the client sent, and answers. Once the client has said something, all of `say` and the end.
    fn turn(&mut self, b: &[u8]) -> Vec<u8> {
        self.inc.extend_from_slice(b);
        let mut out = Vec::new();
        let grow = |out: &mut Vec<u8>, n: usize| { let at = out.len(); out.resize(at + n, 0); at };
        loop {
            let UnbufferedStatus { mut discard, state } = self.conn.process_tls_records(&mut self.inc);
            let mut end = false;
            match state {
                Err(_) => end = true,
                Ok(ConnectionState::ReadTraffic(mut t)) => while let Some(Ok(r)) = t.next_record() { discard += r.discard; self.heard.extend_from_slice(r.payload); },
                Ok(ConnectionState::EncodeTlsData(mut e)) => if let Err(EncodeError::InsufficientSize(s)) = e.encode(&mut []) { let at = grow(&mut out, s.required_size); e.encode(&mut out[at..]).unwrap(); },
                Ok(ConnectionState::TransmitTlsData(t)) => t.done(),
                Ok(ConnectionState::WriteTraffic(mut t)) => {
                    if !self.said && !self.heard.is_empty() {
                        self.said = true;
                        for c in self.say.chunks(3000) { if let Err(EncryptError::InsufficientSize(s)) = t.encrypt(c, &mut []) { let at = grow(&mut out, s.required_size); t.encrypt(c, &mut out[at..]).unwrap(); } }
                        let at = grow(&mut out, 64);
                        let n = t.queue_close_notify(&mut out[at..]).unwrap();
                        out.truncate(at + n);
                    }
                    end = true;
                }
                Ok(ConnectionState::PeerClosed) => {}
                Ok(_) => end = true,
            }
            self.inc.drain(..discard);
            if end { return out; }
        }
    }
}

// ---------------------------------------------------------------- the way
struct Way<'a> { server: Option<Server>, coming: Vec<u8>, came: usize, step: usize, edits: &'a [u8], changed: bool }
impl Wire for Way<'_> {
    fn read(&mut self, b: &mut [u8]) -> Result<usize, Lost> {
        assert!(!b.is_empty(), "nothing is asked for");
        let n = b.len().min(self.step).min(self.coming.len());
        b[..n].copy_from_slice(&self.coming[..n]);
        self.coming.drain(..n);
        self.came += n;
        Ok(n)
    }
    fn write(&mut self, b: &[u8]) -> Result<(), Lost> {
        let Some(s) = &mut self.server else { return Ok(()) };
        let mut new = s.turn(b);
        // The changes to what comes now: their places count from the beginning.
        let from = self.came + self.coming.len();
        for e in self.edits.chunks_exact(4) {
            let at = u16::from_le_bytes([e[1], e[2]]) as usize;
            if at < from || at - from >= new.len() { continue; }
            let (at, x) = (at - from, e[3]);
            let before = new.clone();
            match e[0] % 5 {
                0 => new[at] ^= x,
                1 => new[at] = x,
                2 => { let end = new.len().min(at + 1 + x as usize); new.drain(at..end); }
                3 => new.insert(at, x),
                _ => { let end = new.len().min(at + 1 + x as usize); let again = new[at..end].to_vec(); new.splice(at..at, again); }
            }
            self.changed |= new != before;
        }
        self.coming.extend_from_slice(&new);
        Ok(())
    }
}

fuzz_target!(|data: &[u8]| {
    let [how, step, rest @ ..] = data else { return };
    AT.set(u64::from(*how) << 8 | u64::from(*step));
    let raw = how & 0x80 != 0;
    let say: Vec<u8> = (0..7000u32).map(|i| (i.wrapping_mul(2654435761) >> 24) as u8).collect();
    let way = Way { server: (!raw).then(|| Server::new(*how, say.clone())), coming: if raw { rest.to_vec() } else { Vec::new() }, came: 0, step: 1 + *step as usize * 33, edits: if raw { &[] } else { rest }, changed: raw };
    static STORE: OnceLock<Arc<Vec<Authority>>> = OnceLock::new();
    let store = STORE.get_or_init(|| Arc::new(vec![Authority { der: CA.to_vec(), file: "ca".into() }]));
    let who = if how & 0x40 != 0 { Who::Pinned(None) } else { Who::Named(store.clone()) };
    let mut seen = Seen::default();
    let mut c = match Client::open(way, HOST, who, &SAME, &mut seen) {
        Ok(c) => c,
        Err(e) => { assert!(raw || !matches!(e, Refused::Lost)); return assert!(seen.why.is_some() == matches!(e, Refused::Who(_))) }
    };
    assert!(!raw && seen.proved && seen.why.is_none(), "nobody proved anything");
    let ask = b"what do you say?";
    let mut got = Vec::new();
    let mut b = [0u8; 1000];
    let end = c.write(ask).and_then(|()| loop { match c.read(&mut b) { Ok(0) => break Ok(()), Ok(n) => got.extend_from_slice(&b[..n]), Err(e) => break Err(e) } });
    assert!(say.starts_with(&got), "it said something else");
    // The end is what the server says it is, and no earlier.
    if end.is_ok() { assert!(got == say, "it said more: {} bytes came", got.len()); }
    if !c.wire.changed { assert!(end.is_ok(), "{end:?} on an honest way"); assert!(c.wire.server.as_ref().unwrap().heard == ask); }
    c.close();
});
