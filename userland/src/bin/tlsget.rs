//! An HTTPS request over TLS 1.3 (embedded-tls: TLS_AES_128_GCM_SHA256, P-256 key exchange and certificates),
//! through a network connection of the system service (`CALL_NET_*`).
//!
//! `tlsget <address> <port> <name> [path]`: connects to the address, asks for `name` (SNI) and checks that the
//! server's certificate chain ends at a certificate authority in the system trust store
//! (`/System/Library/Certificates`, DER or PEM files) and names `name`, and is valid now. Prints the answer's
//! status line and the start of its body. Refuses servers it cannot check: there is no way to skip the checks.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;
use aurora_userland::sysabi;
use aurora_userland::*;
use embedded_tls::blocking::{TlsConnection, TlsContext};
use embedded_tls::pki::CertVerifier;
use embedded_tls::{Aes128GcmSha256, Certificate, CertificateRef, CertificateVerifyRef, CryptoProvider, SignatureScheme, TlsCipherSuite, TlsClock, TlsConfig, TlsError, TlsVerifier};
entry!(main);
heap!(768 * 1024);

const STORE: &str = "/System/Library/Certificates";

fn main() -> i32 {
    heap_init();
    run_on_stack(512 * 1024, start)
}

extern "C" fn start() -> ! { exit(run()) }

// ---------------------------------------------------------------- the connection as embedded-io
struct Stream(NetConn);
#[derive(Debug)]
struct IoErr;
impl core::fmt::Display for IoErr { fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result { f.write_str("network error") } }
impl core::error::Error for IoErr {}
impl embedded_io::Error for IoErr { fn kind(&self) -> embedded_io::ErrorKind { embedded_io::ErrorKind::Other } }
impl embedded_io::ErrorType for Stream { type Error = IoErr; }
impl embedded_io::Read for Stream {
    fn read(&mut self, buf: &mut [u8]) -> Result<usize, IoErr> {
        let t0 = uptime_ms();
        loop {
            match net_recv(self.0, buf) {
                Ok((0, NetState::Open | NetState::Opening)) if uptime_ms() - t0 < 10_000 => sleep(5),
                Ok((0, _)) => return Ok(0),
                Ok((k, _)) => return Ok(k),
                Err(_) => return Err(IoErr),
            }
        }
    }
}
impl embedded_io::Write for Stream {
    fn write(&mut self, buf: &[u8]) -> Result<usize, IoErr> {
        let t0 = uptime_ms();
        loop {
            match net_send(self.0, buf) {
                Ok(0) if uptime_ms() - t0 < 10_000 => sleep(5),
                Ok(0) => return Err(IoErr),
                Ok(k) => return Ok(k),
                Err(_) => return Err(IoErr),
            }
        }
    }
    fn flush(&mut self) -> Result<(), IoErr> { Ok(()) }
}

// ---------------------------------------------------------------- randomness, time, certificates
struct Rng;
impl rand_core::RngCore for Rng {
    fn next_u32(&mut self) -> u32 { let mut b = [0u8; 4]; self.fill_bytes(&mut b); u32::from_le_bytes(b) }
    fn next_u64(&mut self) -> u64 { let mut b = [0u8; 8]; self.fill_bytes(&mut b); u64::from_le_bytes(b) }
    fn fill_bytes(&mut self, d: &mut [u8]) { for c in d.chunks_mut(256) { if random(c).is_err() { exit(70); } } }
    fn try_fill_bytes(&mut self, d: &mut [u8]) -> Result<(), rand_core::Error> { self.fill_bytes(d); Ok(()) }
}
impl rand_core::CryptoRng for Rng {}

/// Certificates are checked against the real-time clock.
struct Clock;
impl TlsClock for Clock { fn now() -> Option<u64> { Some(unix_time()) } }

/// Chooses the trust anchor whose subject is the issuer of the last certificate the server sent (or which is
/// that certificate), then lets embedded-tls check the chain, the dates and the name against it.
struct Store { cas: Vec<(&'static [u8], String)>, host: String, inner: Option<CertVerifier<'static, Aes128GcmSha256, Clock, 4096>>, anchor: String }
impl TlsVerifier<Aes128GcmSha256> for Store {
    fn set_hostname_verification(&mut self, hostname: &str) -> Result<(), TlsError> { self.host = String::from(hostname); Ok(()) }
    fn verify_certificate(&mut self, transcript: &<Aes128GcmSha256 as TlsCipherSuite>::Hash, cert: CertificateRef) -> Result<(), TlsError> {
        let last = match cert.entries.last() { Some(embedded_tls::CertificateEntryRef::X509(d)) => *d, _ => return Err(TlsError::InvalidCertificate) };
        let (issuer, _) = netproto::x509::names(last).ok_or(TlsError::InvalidCertificate)?;
        let Some((ca, file)) = self.cas.iter().find(|(ca, _)| netproto::x509::names(ca).is_some_and(|(_, s)| s == issuer)) else {
            say("tlsget: no certificate authority in the trust store issued the server's certificate\n");
            return Err(TlsError::InvalidCertificate);
        };
        let mut v = CertVerifier::new(Certificate::X509(*ca));
        TlsVerifier::<Aes128GcmSha256>::set_hostname_verification(&mut v, &self.host)?;
        v.verify_certificate(transcript, cert)?;
        self.anchor = file.clone();
        self.inner = Some(v);
        Ok(())
    }
    fn verify_signature(&mut self, verify: CertificateVerifyRef) -> Result<(), TlsError> {
        self.inner.as_mut().ok_or(TlsError::InvalidCertificate)?.verify_signature(verify)
    }
}

struct Provider { rng: Rng, store: Store }
impl CryptoProvider for Provider {
    type CipherSuite = Aes128GcmSha256;
    type Signature = &'static [u8];
    fn rng(&mut self) -> impl embedded_tls::CryptoRngCore { &mut self.rng }
    fn verifier(&mut self) -> Result<&mut impl TlsVerifier<Aes128GcmSha256>, TlsError> { Ok(&mut self.store) }
}

// ---------------------------------------------------------------- the trust store
fn file_call(id: u8, args: &[&str], reply: &mut Vec<u8>) -> Result<(String, Vec<u8>), String> {
    let mut req = alloc::vec![id];
    req.extend_from_slice(b"");
    for a in args { req.push(0); req.extend_from_slice(a.as_bytes()); }
    let n = call_result(&req, reply).map_err(|e| String::from(e.text()))?;
    let body = &reply[..n];
    let z = body.iter().position(|&b| b == 0).ok_or_else(|| String::from("no answer from the file service"))?;
    let rest = &body[z + 1..];
    let nl = rest.iter().position(|&b| b == b'\n').unwrap_or(rest.len());
    let line = String::from_utf8_lossy(&rest[..nl]);
    match line.strip_prefix("ok") {
        Some(ok) => Ok((String::from(ok.trim()), rest[(nl + 1).min(rest.len())..].to_vec())),
        None => Err(String::from(line.trim_start_matches(|c: char| c.is_ascii_digit() || c.is_control()).trim())),
    }
}

fn read_file(path: &str, reply: &mut Vec<u8>) -> Result<Vec<u8>, String> {
    let (line, _) = file_call(sysabi::CALL_OPEN, &[path, "r"], reply)?;
    let mut w = line.split(' ');
    let id = String::from(w.next().unwrap_or(""));
    let size: usize = w.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    let mut data = Vec::new();
    let r = if size > 256 * 1024 { Err(String::from("too big")) } else {
        let mut res = Ok(());
        while data.len() < size {
            let (o, l) = (alloc::format!("{}", data.len()), alloc::format!("{}", (size - data.len()).min(sysabi::FILE_CHUNK_MAX)));
            match file_call(sysabi::CALL_FREAD, &[&id, &o, &l], reply) {
                Ok((_, b)) if !b.is_empty() => data.extend_from_slice(&b),
                Ok(_) => { res = Err(String::from("file ended early")); break; }
                Err(e) => { res = Err(e); break; }
            }
        }
        res
    };
    let _ = file_call(sysabi::CALL_CLOSE, &[&id], reply);
    r.map(|_| data)
}

/// Every certificate in the trust store, with the file it came from.
fn trust_store() -> Vec<(&'static [u8], String)> {
    let mut reply = alloc::vec![0u8; 512 + sysabi::FILE_CHUNK_MAX];
    let names: Vec<String> = match file_call(sysabi::CALL_LIST, &[STORE], &mut reply) {
        Ok((_, rows)) => String::from_utf8_lossy(&rows).lines()
            .filter_map(|r| { let f: Vec<&str> = r.split('\t').collect(); (f.len() >= 5 && f[0] == "f").then(|| String::from(f[4])) }).collect(),
        Err(e) => { say_all(alloc::format!("tlsget: the trust store {} cannot be read: {}\n", STORE, e).as_bytes()); return Vec::new(); }
    };
    let mut out = Vec::new();
    for n in names.iter().take(256) {
        let path = alloc::format!("{}/{}", STORE, n);
        match read_file(&path, &mut reply) {
            Ok(d) => for c in netproto::x509::certificates(&d) { out.push((&*alloc::boxed::Box::leak(c.into_boxed_slice()), n.clone())); },
            Err(e) => say_all(alloc::format!("tlsget: {}: skipped: {}\n", path, e).as_bytes()),
        }
    }
    out
}

fn run() -> i32 {
    let mut ab = [0u8; 1024];
    let block = args_into(&mut ab);
    let a: Vec<&str> = arg_block(block).0.collect();
    let (Some(addr), Some(port), Some(name)) = (a.first(), a.get(1).and_then(|p| p.parse::<u16>().ok()), a.get(2)) else {
        say("usage: tlsget <address> <port> <name> [path]\n");
        return 2;
    };
    let path = a.get(3).copied().unwrap_or("/");
    let cas = trust_store();
    say_all(alloc::format!("tlsget: {} certificate authorit{} in the trust store\n", cas.len(), if cas.len() == 1 { "y" } else { "ies" }).as_bytes());
    let conn = match net_open("tcp", addr, port) {
        Ok(c) => c,
        Err(e) => { say_all(alloc::format!("tlsget: connection to {}:{} not opened: {}\n", addr, port, e.text()).as_bytes()); return 1; }
    };
    let t0 = uptime_ms();
    let mut rbuf = alloc::vec![0u8; 16640];
    let mut wbuf = alloc::vec![0u8; 16640];
    let config = TlsConfig::new().with_server_name(name).enable_rsa_signatures();
    let _ = SignatureScheme::EcdsaSecp256r1Sha256;
    let mut tls: TlsConnection<'_, Stream, Aes128GcmSha256> = TlsConnection::new(Stream(conn), &mut rbuf, &mut wbuf);
    let provider = Provider { rng: Rng, store: Store { cas, host: String::new(), inner: None, anchor: String::new() } };
    let mut provider = provider;
    if let Err(e) = tls.open(TlsContext::new(&config, &mut provider)) {
        say_all(alloc::format!("tlsget: TLS handshake with {} refused: {:?}\n", name, e).as_bytes());
        let _ = net_close(conn);
        return 1;
    }
    say_all(alloc::format!("tlsget: TLS 1.3 with {} (TLS_AES_128_GCM_SHA256) in {} ms; certificate checked against {}\n", name, uptime_ms() - t0, provider.store.anchor).as_bytes());
    let req = alloc::format!("GET {} HTTP/1.0\r\nHost: {}\r\nUser-Agent: AuroraOS tlsget\r\nConnection: close\r\n\r\n", path, name);
    if tls.write(req.as_bytes()).is_err() || tls.flush().is_err() { say("tlsget: the request was not sent\n"); return 1; }
    let mut answer = Vec::new();
    let mut buf = [0u8; 2048];
    while answer.len() < 64 * 1024 {
        match tls.read(&mut buf) { Ok(0) => break, Ok(k) => answer.extend_from_slice(&buf[..k]), Err(_) => break }
    }
    let text = String::from_utf8_lossy(&answer);
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    say_all(alloc::format!("tlsget: {}\n", head.lines().next().unwrap_or("(no status line)")).as_bytes());
    for l in body.lines().filter(|l| !l.trim().is_empty()).take(8) { say_all(alloc::format!("tlsget: | {}\n", l.trim_end()).as_bytes()); }
    let _ = tls.close();
    0
}
