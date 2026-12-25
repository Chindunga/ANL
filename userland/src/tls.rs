//! What TLS 1.3 connections of programs have in common (embedded-tls does the handshake and the records): the connection
//! as bytes to read and write, randomness, and the check of a server against the system's trust store. A program with a heap takes this file in as a module.
use aurora_userland::*;
use alloc::string::String;
use alloc::vec::Vec;
use embedded_tls::pki::CertVerifier;
use embedded_tls::{Aes128GcmSha256, Certificate, CertificateEntryRef, CertificateRef, CertificateVerifyRef, CryptoProvider, TlsCipherSuite, TlsClock, TlsError, TlsVerifier};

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

pub struct Rng;
impl rand_core::RngCore for Rng {
    fn next_u32(&mut self) -> u32 { let mut b = [0u8; 4]; self.fill_bytes(&mut b); u32::from_le_bytes(b) }
    fn next_u64(&mut self) -> u64 { let mut b = [0u8; 8]; self.fill_bytes(&mut b); u64::from_le_bytes(b) }
    // Without randomness there is no key exchange: the program ends rather than go on with guessable keys.
    fn fill_bytes(&mut self, d: &mut [u8]) { for c in d.chunks_mut(256) { if random(c).is_err() { exit(70); } } }
    fn try_fill_bytes(&mut self, d: &mut [u8]) -> Result<(), rand_core::Error> { self.fill_bytes(d); Ok(()) }
}
impl rand_core::CryptoRng for Rng {}

/// Certificates are checked against the real-time clock.
struct Clock;
impl TlsClock for Clock { fn now() -> Option<u64> { Some(unix_time()) } }

/// A certificate authority of the trust store, and the file it is in.
pub struct Authority { pub der: Vec<u8>, pub file: String }

/// Checks a server against the trust store: takes the authority whose subject is the issuer of the last certificate the
/// server sent (or which is that certificate), and has embedded-tls check the chain, the dates and the name against it.
pub struct Trust<'a> {
    store: &'a [Authority],
    host: String,
    inner: Option<CertVerifier<'a, Aes128GcmSha256, Clock, 8192>>,
    /// The file of the authority that vouches for the server.
    pub anchor: Option<&'a str>,
    /// Why the server was refused, if that is known.
    pub why: Option<&'static str>,
}
impl<'a> Trust<'a> {
    pub fn new(store: &'a [Authority]) -> Trust<'a> { Trust { store, host: String::new(), inner: None, anchor: None, why: None } }
}
impl TlsVerifier<Aes128GcmSha256> for Trust<'_> {
    fn set_hostname_verification(&mut self, hostname: &str) -> Result<(), TlsError> { self.host = String::from(hostname); Ok(()) }
    fn verify_certificate(&mut self, transcript: &<Aes128GcmSha256 as TlsCipherSuite>::Hash, cert: CertificateRef) -> Result<(), TlsError> {
        self.why = Some("it showed no certificate");
        let last = match cert.entries.last() { Some(CertificateEntryRef::X509(d)) => *d, _ => return Err(TlsError::InvalidCertificate) };
        let (issuer, _) = netproto::x509::names(last).ok_or(TlsError::InvalidCertificate)?;
        let store = self.store;
        let Some(ca) = store.iter().find(|a| netproto::x509::names(&a.der).is_some_and(|(_, s)| s == issuer)) else {
            self.why = Some("no certificate authority in the trust store issued the server's certificate");
            return Err(TlsError::InvalidCertificate);
        };
        self.why = Some("its certificate is not good for this name now");
        let mut v = CertVerifier::new(Certificate::X509(&ca.der[..]));
        TlsVerifier::<Aes128GcmSha256>::set_hostname_verification(&mut v, &self.host)?;
        v.verify_certificate(transcript, cert)?;
        self.why = None;
        self.anchor = Some(&ca.file);
        self.inner = Some(v);
        Ok(())
    }
    fn verify_signature(&mut self, verify: CertificateVerifyRef) -> Result<(), TlsError> {
        let r = self.inner.as_mut().ok_or(TlsError::InvalidCertificate).and_then(|v| v.verify_signature(verify));
        if r.is_err() { self.why = Some("it did not prove that the certificate is its own"); self.anchor = None; }
        r
    }
}

/// Everything a handshake with a server of the trust store needs.
pub struct Checked<'a> { rng: Rng, pub trust: Trust<'a> }
impl<'a> Checked<'a> { pub fn new(store: &'a [Authority]) -> Checked<'a> { Checked { rng: Rng, trust: Trust::new(store) } } }
impl CryptoProvider for Checked<'_> {
    type CipherSuite = Aes128GcmSha256;
    type Signature = &'static [u8];
    fn rng(&mut self) -> impl embedded_tls::CryptoRngCore { &mut self.rng }
    fn verifier(&mut self) -> Result<&mut impl TlsVerifier<Aes128GcmSha256>, TlsError> { Ok(&mut self.trust) }
}
