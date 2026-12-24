//! TLS 1.3 to a device that signs its own certificate (a printer, for `printd`): no certificate authority vouches
//! for it, so the caller names the one certificate it expects by its SHA-256 fingerprint. The server must show that
//! certificate and prove it holds its key (its CertificateVerify signature over this handshake) before one byte of
//! the request is sent. Without a fingerprint to expect, the exchange still needs the proof, and reports the
//! fingerprint seen: enough to ask a printer what it is, never to send it a document.
//!
//! P-256 certificates only (embedded-tls does the handshake and records; the signature is checked here).
use aurora_userland::*;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use embedded_tls::blocking::{TlsConnection, TlsContext};
use embedded_tls::{Aes128GcmSha256, CertificateEntryRef, CertificateRef, CertificateVerifyRef, CryptoProvider, SignatureScheme, TlsCipherSuite, TlsConfig, TlsError, TlsVerifier};
use sha2::{Digest, Sha256};

/// Why an exchange failed.
pub struct Failure {
    pub why: String,
    /// Trying again may help (no answer, a lost connection); not when the certificate or the TLS is wrong.
    pub again: bool,
}

/// The connection as embedded-io, given up at a time.
struct Stream { conn: NetConn, until: u64 }
#[derive(Debug)]
struct IoErr;
impl core::fmt::Display for IoErr { fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result { f.write_str("network error") } }
impl core::error::Error for IoErr {}
impl embedded_io::Error for IoErr { fn kind(&self) -> embedded_io::ErrorKind { embedded_io::ErrorKind::Other } }
impl embedded_io::ErrorType for Stream { type Error = IoErr; }
impl Stream {
    /// Waits for the connection to have something (or room); false once the time is up.
    fn wait(&self, read: bool) -> bool {
        let left = self.until.saturating_sub(uptime_ms());
        if left == 0 { return false; }
        let mut r = [NetReady { conn: self.conn, read: false, write: false, gone: false }; 1];
        if net_wait(&[self.conn], read, !read, left.min(100) as u32, &mut r).is_err() { sleep(5); }
        true
    }
}
impl embedded_io::Read for Stream {
    fn read(&mut self, buf: &mut [u8]) -> Result<usize, IoErr> {
        loop {
            match net_recv(self.conn, buf) {
                Ok((0, NetState::Open | NetState::Opening)) => if !self.wait(true) { return Err(IoErr) },
                Ok((k, _)) => return Ok(k),
                Err(_) => return Err(IoErr),
            }
        }
    }
}
impl embedded_io::Write for Stream {
    fn write(&mut self, buf: &[u8]) -> Result<usize, IoErr> {
        loop {
            match net_send(self.conn, buf) {
                Ok(0) => if !self.wait(false) { return Err(IoErr) },
                Ok(k) => return Ok(k),
                Err(_) => return Err(IoErr),
            }
        }
    }
    fn flush(&mut self) -> Result<(), IoErr> { Ok(()) }
}

struct Rng;
impl rand_core::RngCore for Rng {
    fn next_u32(&mut self) -> u32 { let mut b = [0u8; 4]; self.fill_bytes(&mut b); u32::from_le_bytes(b) }
    fn next_u64(&mut self) -> u64 { let mut b = [0u8; 8]; self.fill_bytes(&mut b); u64::from_le_bytes(b) }
    // Without randomness there is no key exchange: the program ends rather than go on with guessable keys.
    fn fill_bytes(&mut self, d: &mut [u8]) { for c in d.chunks_mut(256) { if random(c).is_err() { exit(70); } } }
    fn try_fill_bytes(&mut self, d: &mut [u8]) -> Result<(), rand_core::Error> { self.fill_bytes(d); Ok(()) }
}
impl rand_core::CryptoRng for Rng {}

struct Pinned<'a> { pin: Option<[u8; 32]>, seen: &'a mut Option<[u8; 32]>, key: Option<[u8; 65]>, hash: Option<[u8; 32]>, why: Option<&'static str>, proved: bool }

impl Pinned<'_> {
    fn no<T>(&mut self, why: &'static str) -> Result<T, TlsError> { self.why = Some(why); Err(TlsError::InvalidCertificate) }
}

impl TlsVerifier<Aes128GcmSha256> for Pinned<'_> {
    fn set_hostname_verification(&mut self, _: &str) -> Result<(), TlsError> { Ok(()) }
    fn verify_certificate(&mut self, transcript: &<Aes128GcmSha256 as TlsCipherSuite>::Hash, cert: CertificateRef) -> Result<(), TlsError> {
        let Some(CertificateEntryRef::X509(leaf)) = cert.entries.first() else { return self.no("it showed no certificate") };
        let print: [u8; 32] = Sha256::digest(leaf).into();
        *self.seen = Some(print);
        if self.pin.is_some_and(|p| p != print) { return self.no("its certificate is not the one trusted for it"); }
        let Some(key) = netproto::x509::p256_key(leaf) else { return self.no("its certificate has no P-256 key") };
        self.key = Some(key);
        self.hash = Some(transcript.clone().finalize().into());
        Ok(())
    }
    fn verify_signature(&mut self, verify: CertificateVerifyRef) -> Result<(), TlsError> {
        use p256::ecdsa::{signature::hazmat::PrehashVerifier, Signature, VerifyingKey};
        let (Some(key), Some(hash)) = (self.key, self.hash) else { return self.no("it showed no certificate") };
        if !matches!(verify.signature_scheme, SignatureScheme::EcdsaSecp256r1Sha256) { return self.no("it signed in a way this system does not check"); }
        // RFC 8446 §4.4.3: 64 spaces, the context, a zero byte, the transcript hash.
        let mut h = Sha256::new();
        h.update([0x20u8; 64]);
        h.update(b"TLS 1.3, server CertificateVerify\x00");
        h.update(hash);
        let good = match (VerifyingKey::from_sec1_bytes(&key), Signature::from_der(verify.signature)) {
            (Ok(k), Ok(s)) => k.verify_prehash(&h.finalize(), &s).is_ok(),
            _ => false,
        };
        if !good { return self.no("it did not prove that the certificate is its own"); }
        self.proved = true;
        Ok(())
    }
}

struct Provider<'a> { rng: Rng, pinned: Pinned<'a> }
impl CryptoProvider for Provider<'_> {
    type CipherSuite = Aes128GcmSha256;
    type Signature = &'static [u8];
    fn rng(&mut self) -> impl embedded_tls::CryptoRngCore { &mut self.rng }
    fn verifier(&mut self) -> Result<&mut impl TlsVerifier<Aes128GcmSha256>, TlsError> { Ok(&mut self.pinned) }
}

/// Sends `out` over TLS on `conn` and reads until `done` has made something of the answer (`done` gets all of it so
/// far, and whether the other side closed). Stops at `until` (uptime, ms). `seen` gets the fingerprint of the
/// certificate shown, also when it is refused. The caller closes `conn`.
pub fn exchange<T>(conn: NetConn, name: &str, pin: Option<[u8; 32]>, out: &[u8], until: u64, seen: &mut Option<[u8; 32]>, mut done: impl FnMut(&[u8], bool) -> Option<T>) -> Result<T, Failure> {
    let late = |what: &str| Failure { why: if uptime_ms() >= until { String::from("no answer in time") } else { String::from(what) }, again: true };
    let mut rbuf = alloc::vec![0u8; 16640];
    let mut wbuf = alloc::vec![0u8; 16640];
    // An IP address is not a server name (RFC 6066 §3).
    let mut config = TlsConfig::new();
    if !name.bytes().all(|c| c.is_ascii_digit() || c == b'.') { config = config.with_server_name(name); }
    let mut tls: TlsConnection<'_, Stream, Aes128GcmSha256> = TlsConnection::new(Stream { conn, until }, &mut rbuf, &mut wbuf);
    let mut provider = Provider { rng: Rng, pinned: Pinned { pin, seen, key: None, hash: None, why: None, proved: false } };
    let opened = tls.open(TlsContext::new(&config, &mut provider));
    if let Some(why) = provider.pinned.why { return Err(Failure { why: String::from(why), again: false }); }
    match opened {
        Ok(()) => {}
        Err(TlsError::Io(_) | TlsError::IoError | TlsError::ConnectionClosed) => return Err(late("the connection ended during the TLS handshake")),
        Err(e) => return Err(Failure { why: format!("no TLS 1.3 connection ({:?})", e), again: false }),
    }
    // The library calls both checks in every handshake; this holds even if one day it did not.
    if !provider.pinned.proved { return Err(Failure { why: String::from("it did not prove that the certificate is its own"), again: false }); }
    let mut sent = 0;
    while sent < out.len() {
        match tls.write(&out[sent..]) { Ok(k) if k > 0 => sent += k, _ => return Err(late("the connection ended while sending")) }
    }
    if tls.flush().is_err() { return Err(late("the connection ended while sending")); }
    let mut got = Vec::new();
    let mut buf = alloc::vec![0u8; 4096];
    loop {
        let (k, closed) = match tls.read(&mut buf) {
            Ok(0) => (0, true),
            Ok(k) => (k, false),
            Err(TlsError::ConnectionClosed) => (0, true),
            Err(_) => return Err(late("the connection ended before the answer did")),
        };
        got.extend_from_slice(&buf[..k]);
        if let Some(v) = done(&got, closed) { let _ = tls.close(); return Ok(v); }
        if closed { return Err(late("the connection ended before the answer did")); }
    }
}
