//! What TLS 1.3 connections of programs have in common (embedded-tls does the handshake and the records): the connection
//! as bytes to read and write, randomness, and the check of a server against the system's trust store. A program with a heap takes this file in as a module.
use aurora_userland::*;
use alloc::string::String;
use alloc::vec::Vec;
use embedded_tls::{Aes128GcmSha256, CertificateEntryRef, CertificateRef, CertificateVerifyRef, CryptoProvider, SignatureScheme, TlsCipherSuite, TlsConfig, TlsError, TlsVerifier};
use sha2::Digest;

/// A connection given up at a time, or once nothing has moved for a while.
pub struct Stream { conn: NetConn, until: u64, idle_ms: u64, moved: u64 }
#[derive(Debug)]
pub struct IoErr;
impl core::fmt::Display for IoErr { fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result { f.write_str("network error") } }
impl core::error::Error for IoErr {}
impl embedded_io::Error for IoErr { fn kind(&self) -> embedded_io::ErrorKind { embedded_io::ErrorKind::Other } }
impl embedded_io::ErrorType for Stream { type Error = IoErr; }
impl Stream {
    /// Gives `conn` up at `until` (uptime, ms). The caller closes it.
    pub fn new(conn: NetConn, until: u64) -> Stream { Stream { conn, until, idle_ms: u64::MAX, moved: 0 } }
    /// Gives it up also once nothing has moved for `idle_ms`.
    pub fn idle(conn: NetConn, until: u64, idle_ms: u64) -> Stream { Stream { conn, until, idle_ms, moved: uptime_ms() } }
    /// Waits for the connection to have something (or room); false once the time is up.
    fn wait(&self, read: bool) -> bool {
        let now = uptime_ms();
        let left = self.until.saturating_sub(now).min(self.moved.saturating_add(self.idle_ms).saturating_sub(now));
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
                Ok((k, _)) => { self.moved = uptime_ms(); return Ok(k); }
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
                Ok(k) => { self.moved = uptime_ms(); return Ok(k); }
                Err(_) => return Err(IoErr),
            }
        }
    }
    fn flush(&mut self) -> Result<(), IoErr> { Ok(()) }
}

/// The buffers for a connection. A record holds 16 KiB at most: the library fills the one it writes with all but the 128
/// bytes it keeps for itself, and a longer record ends the connection.
pub const READ_BUF: usize = 16 * 1024 + 256;
pub const WRITE_BUF: usize = 16 * 1024 + 128;

pub struct Rng;
impl rand_core::RngCore for Rng {
    fn next_u32(&mut self) -> u32 { let mut b = [0u8; 4]; self.fill_bytes(&mut b); u32::from_le_bytes(b) }
    fn next_u64(&mut self) -> u64 { let mut b = [0u8; 8]; self.fill_bytes(&mut b); u64::from_le_bytes(b) }
    // Without randomness there is no key exchange: the program ends rather than go on with guessable keys.
    fn fill_bytes(&mut self, d: &mut [u8]) { for c in d.chunks_mut(256) { if random(c).is_err() { exit(70); } } }
    fn try_fill_bytes(&mut self, d: &mut [u8]) -> Result<(), rand_core::Error> { self.fill_bytes(d); Ok(()) }
}
impl rand_core::CryptoRng for Rng {}

/// A certificate authority of the trust store, and the file it is in.
pub struct Authority { pub der: Vec<u8>, pub file: String }
impl AsRef<[u8]> for Authority { fn as_ref(&self) -> &[u8] { &self.der } }

/// Checks a server against the trust store (`netproto::chain`): its certificates when it shows them, and then its
/// signature over this handshake, which proves that the certificate is its own.
pub struct Trust<'a> {
    store: &'a [Authority],
    host: &'a str,
    /// The server's certificate, the handshake so far, and the file of the authority that vouches for it.
    shown: Option<(Vec<u8>, [u8; 32], &'a str)>,
    /// The file of the authority that vouches for the server, once the server has proved who it is.
    pub anchor: Option<&'a str>,
    /// Why the server was refused, if that is known.
    pub why: Option<&'static str>,
}
impl TlsVerifier<Aes128GcmSha256> for Trust<'_> {
    // The name comes with `Checked::new`: the library tells it only when it sends one to the server.
    fn set_hostname_verification(&mut self, _: &str) -> Result<(), TlsError> { Ok(()) }
    fn verify_certificate(&mut self, transcript: &<Aes128GcmSha256 as TlsCipherSuite>::Hash, cert: CertificateRef) -> Result<(), TlsError> {
        (self.shown, self.anchor) = (None, None);
        let shown: Vec<&[u8]> = cert.entries.iter().filter_map(|e| if let CertificateEntryRef::X509(d) = e { Some(*d) } else { None }).collect();
        match netproto::chain::check(self.store, &shown, self.host, unix_time()) {
            Ok(i) => self.shown = Some((shown[0].to_vec(), transcript.clone().finalize().into(), &self.store[i].file)),
            Err(why) => { self.why = Some(why); return Err(TlsError::InvalidCertificate); }
        }
        Ok(())
    }
    fn verify_signature(&mut self, verify: CertificateVerifyRef) -> Result<(), TlsError> {
        if let Some((own, hash, file)) = self.shown.take() {
            if netproto::chain::proved(&own, scheme(verify.signature_scheme), &signed(&hash), verify.signature) { self.anchor = Some(file); return Ok(()); }
        }
        self.why = Some("it did not prove that the certificate is its own");
        Err(TlsError::InvalidSignature)
    }
}

/// What a server signs to prove that the certificate is its own (RFC 8446 §4.4.3): 64 spaces, the context, a zero byte
/// and the hash of the handshake so far.
pub fn signed(hash: &[u8; 32]) -> Vec<u8> {
    let mut m = [0x20u8; 64].to_vec();
    m.extend_from_slice(b"TLS 1.3, server CertificateVerify\x00");
    m.extend_from_slice(hash);
    m
}

/// The numbers of the signature schemes that are checked (RFC 8446 §4.2.3); 0 for every other.
fn scheme(s: SignatureScheme) -> u16 {
    match s {
        SignatureScheme::EcdsaSecp256r1Sha256 => 0x0403,
        SignatureScheme::EcdsaSecp384r1Sha384 => 0x0503,
        SignatureScheme::RsaPssRsaeSha256 => 0x0804,
        SignatureScheme::RsaPssRsaeSha384 => 0x0805,
        SignatureScheme::RsaPssRsaeSha512 => 0x0806,
        SignatureScheme::Ed25519 => 0x0807,
        _ => 0,
    }
}

/// Everything a handshake with the server `host` (a name, or an address) needs.
pub struct Checked<'a> { rng: Rng, pub trust: Trust<'a> }
impl<'a> Checked<'a> {
    pub fn new(store: &'a [Authority], host: &'a str) -> Checked<'a> { Checked { rng: Rng, trust: Trust { store, host, shown: None, anchor: None, why: None } } }
}
impl CryptoProvider for Checked<'_> {
    type CipherSuite = Aes128GcmSha256;
    type Signature = &'static [u8];
    fn rng(&mut self) -> impl embedded_tls::CryptoRngCore { &mut self.rng }
    fn verifier(&mut self) -> Result<&mut impl TlsVerifier<Aes128GcmSha256>, TlsError> { Ok(&mut self.trust) }
}

/// What a client says to begin with. An address is no name to send (RFC 6066 §3).
pub fn hello(host: &str) -> TlsConfig<'_> {
    let config = TlsConfig::new().enable_rsa_signatures();
    if host.contains(':') || host.bytes().all(|c| c.is_ascii_digit() || c == b'.') { config } else { config.with_server_name(host) }
}
