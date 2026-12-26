//! TLS for programs: a connection to a server whose identity was checked, over whatever carries its bytes. Version 1.3, and
//! 1.2 for servers that have no newer one; which of the two is the newest that both know, and nobody in between can talk
//! them down (RFC 8446 §4.1.3).
//!
//! `rustls` does the handshake and the records, [`suites`] has the ciphers, and [`who`] says whom to believe. There is no
//! way to leave the checks out. Nothing is kept from one connection for the next, and nothing is sent before the server
//! has proved who it is.
//!
//! The program gives the randomness and the time ([`System`]); it is the same for all of a program's connections.
#![no_std]
extern crate alloc;
pub mod suites;
pub mod who;

pub use who::{Authority, Seen, Who};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;
use rustls::client::{Resumption, UnbufferedClientConnection};
use rustls::crypto::{GetRandomFailed, SecureRandom};
use rustls::pki_types::{IpAddr, Ipv4Addr, ServerName, UnixTime};
use rustls::time_provider::TimeProvider;
use rustls::unbuffered::{ConnectionState, EncodeError, EncryptError, UnbufferedStatus};
use rustls::{AlertDescription, ClientConfig, Error, ProtocolVersion};

/// What a program lends its connections.
pub trait System: Send + Sync + core::fmt::Debug {
    /// Fills `b` with randomness fit for keys; false if there is none.
    fn random(&self, b: &mut [u8]) -> bool;
    /// The time, in seconds since 1970.
    fn now(&self) -> u64;
}

/// What carries the bytes.
pub trait Wire {
    /// Waits for bytes. 0: the other side closed. An error: the connection is lost, or it took too long.
    fn read(&mut self, b: &mut [u8]) -> Result<usize, Lost>;
    /// Sends all of `b`.
    fn write(&mut self, b: &[u8]) -> Result<(), Lost>;
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Lost;

/// Why there is no connection, or no longer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refused {
    /// The server is not who it should be: why.
    Who(&'static str),
    /// It breaks the rules of TLS, or knows none of what this system does.
    Tls(String),
    /// The connection was lost, or took too long. Trying again may help.
    Lost,
    /// The other side closed it without saying that this is the end. Not everything may have come: anybody on the way can do this.
    Cut,
}
impl From<Lost> for Refused { fn from(_: Lost) -> Self { Refused::Lost } }

#[derive(Debug)]
struct Sys(&'static dyn System);
impl SecureRandom for Sys { fn fill(&self, b: &mut [u8]) -> Result<(), GetRandomFailed> { if self.0.random(b) { Ok(()) } else { Err(GetRandomFailed) } } }
impl TimeProvider for Sys { fn current_time(&self) -> Option<UnixTime> { Some(UnixTime::since_unix_epoch(core::time::Duration::from_secs(self.0.now()))) } }

/// The most that waits to be read, encrypted: one record and its head. What a server says in the handshake may take more.
const IN: usize = 18 * 1024;
const IN_MOST: usize = 128 * 1024;
/// The most that one record takes of what is sent.
const PIECE: usize = 16 * 1024;

/// An open connection.
pub struct Client<W: Wire> {
    conn: UnbufferedClientConnection,
    pub wire: W,
    /// What came and is not decrypted yet, and how much that is.
    inc: Vec<u8>, have: usize,
    /// What is to be sent, encrypted, and how much that is.
    out: Vec<u8>, full: usize,
    /// What came for the program, and how much of it it has taken.
    got: Vec<u8>, taken: usize,
    /// The server said that nothing more comes.
    over: bool,
    seen: Seen,
}

/// Why `rustls` gave up, for people to read.
fn reason(e: &Error) -> String {
    match e {
        Error::PeerIncompatible(_) | Error::AlertReceived(AlertDescription::ProtocolVersion | AlertDescription::HandshakeFailure | AlertDescription::InsufficientSecurity) =>
            format!("it knows neither TLS 1.3 nor 1.2 with a cipher this system takes ({e})"),
        Error::InvalidMessage(_) => format!("it does not speak TLS ({e})"),
        Error::AlertReceived(AlertDescription::CertificateRequired) => String::from("it asks for a certificate of this computer, which has none to show"),
        _ => e.to_string(),
    }
}

impl<W: Wire> Client<W> {
    /// Opens a connection to `host` (a name, or an address) over `wire`. `seen` gets what was found out about the server, also when it is
    /// refused. `sys` must be the same for all connections of a program.
    pub fn open(wire: W, host: &str, who: Who, sys: &'static dyn System, seen: &mut Seen) -> Result<Client<W>, Refused> {
        let tls = |e: Error| Refused::Tls(reason(&e));
        // What a pinned server is called doesn't matter; to one that is named by an address no name is sent (RFC 6066 §3).
        let name = match ServerName::try_from(String::from(host)) {
            Ok(n) => n,
            Err(_) if matches!(who, Who::Pinned(_)) => ServerName::IpAddress(IpAddr::V4(Ipv4Addr::from([0, 0, 0, 0]))),
            Err(_) => { const WHY: &str = "that is no name a certificate could be for"; *seen = Seen { why: Some(WHY), ..Seen::default() }; return Err(Refused::Who(WHY)) }
        };
        static RNG: spin::Once<Sys> = spin::Once::new();
        let rng: &'static Sys = RNG.call_once(|| Sys(sys));
        let check = Arc::new(who::Check { who, host: String::from(host), seen: spin::Mutex::new(Seen::default()) });
        let mut config = ClientConfig::builder_with_details(Arc::new(suites::provider(rng, suites::groups(rng))), Arc::new(Sys(sys)))
            .with_protocol_versions(&[&rustls::version::TLS13, &rustls::version::TLS12]).map_err(tls)?
            .dangerous().with_custom_certificate_verifier(check.clone())
            .with_no_client_auth();
        config.resumption = Resumption::disabled();
        let conn = UnbufferedClientConnection::new(Arc::new(config), name).map_err(tls)?;
        let mut c = Client { conn, wire, inc: alloc::vec![0; IN], have: 0, out: Vec::new(), full: 0, got: Vec::new(), taken: 0, over: false, seen: Seen::default() };
        let r = c.shake();
        c.seen = check.seen.lock().clone();
        *seen = c.seen.clone();
        // (Why it is refused comes before what the library makes of that.)
        if let Some(why) = c.seen.why { return Err(Refused::Who(why)); }
        r?;
        // The library calls both checks in every full handshake, and there are no others; this holds even if one day it did not.
        if !c.seen.proved { return Err(Refused::Who("it did not prove that the certificate is its own")); }
        Ok(c)
    }

    /// The version and the cipher, as IANA names them.
    pub fn terms(&self) -> (&'static str, String) {
        let v = if self.conn.protocol_version() == Some(ProtocolVersion::TLSv1_2) { "TLS 1.2" } else { "TLS 1.3" };
        (v, self.conn.negotiated_cipher_suite().map(|s| format!("{:?}", s.suite()).replace("TLS13_", "TLS_")).unwrap_or_default())
    }
    pub fn seen(&self) -> &Seen { &self.seen }

    fn shake(&mut self) -> Result<(), Refused> { while !self.turn(None)? { self.hear()?; } Ok(()) }

    /// Reads more from the wire.
    fn hear(&mut self) -> Result<(), Refused> {
        if self.have == self.inc.len() {
            if self.have >= IN_MOST { return Err(Refused::Tls(String::from("it says too much at once"))); }
            self.inc.resize(self.have * 2, 0);
        }
        match self.wire.read(&mut self.inc[self.have..])? { 0 => Err(Refused::Cut), n => { self.have += n.min(self.inc.len() - self.have); Ok(()) } }
    }

    /// Goes on with what is there until more is needed (false) or the connection is ready to carry something (true); then `say` is sent.
    fn turn(&mut self, mut say: Option<&[u8]>) -> Result<bool, Refused> {
        loop {
            let UnbufferedStatus { mut discard, state } = self.conn.process_tls_records(&mut self.inc[..self.have]);
            let mut end = None;
            match state {
                Err(e) => {
                    self.inc.copy_within(discard..self.have, 0);
                    self.have -= discard;
                    self.last_words();
                    return Err(Refused::Tls(reason(&e)));
                }
                Ok(ConnectionState::ReadTraffic(mut t)) => while let Some(r) = t.next_record() {
                    match r { Ok(r) => { discard += r.discard; self.got.extend_from_slice(r.payload); } Err(e) => return Err(Refused::Tls(reason(&e))) }
                },
                Ok(ConnectionState::EncodeTlsData(mut e)) => loop {
                    match e.encode(&mut self.out[self.full..]) {
                        Ok(n) => { self.full += n; break; }
                        Err(EncodeError::InsufficientSize(s)) => self.out.resize(self.full + s.required_size, 0),
                        Err(EncodeError::AlreadyEncoded) => break,
                    }
                },
                Ok(ConnectionState::TransmitTlsData(t)) => { self.wire.write(&self.out[..self.full])?; self.full = 0; t.done(); }
                Ok(ConnectionState::BlockedHandshake) => end = Some(false),
                Ok(ConnectionState::WriteTraffic(mut t)) => {
                    if let Some(d) = say.take() {
                        for piece in d.chunks(PIECE) {
                            let n = loop {
                                match t.encrypt(piece, &mut self.out) {
                                    Ok(n) => break n,
                                    Err(EncryptError::InsufficientSize(s)) => self.out.resize(s.required_size, 0),
                                    Err(EncryptError::EncryptExhausted) => return Err(Refused::Lost),
                                }
                            };
                            self.wire.write(&self.out[..n])?;
                        }
                    }
                    end = Some(true);
                }
                Ok(ConnectionState::PeerClosed) => self.over = true,
                Ok(ConnectionState::Closed) => { self.over = true; end = Some(true); }
                Ok(_) => return Err(Refused::Tls(String::from("the handshake took a turn that is not known"))),
            }
            self.inc.copy_within(discard..self.have, 0);
            self.have -= discard;
            if let Some(ready) = end { return Ok(ready); }
        }
    }
    /// After an error: sends the alert that tells the server why, if it still hears it. (The library must see the buffer as it is: it
    /// remembers where in it an unfinished message lies. Once it has given everything away it would read on, and find the same error
    /// again: so it is not asked again after the alert.)
    fn last_words(&mut self) {
        while let Ok(ConnectionState::EncodeTlsData(mut e)) = self.conn.process_tls_records(&mut self.inc[..self.have]).state {
            let Err(EncodeError::InsufficientSize(s)) = e.encode(&mut []) else { break };
            let at = self.full;
            self.out.resize(at + s.required_size, 0);
            self.full += e.encode(&mut self.out[at..]).unwrap_or(0);
            // An alert (21), or something encrypted that may be one (23).
            if matches!(self.out[at], 21 | 23) { break; }
        }
        if self.full > 0 { let _ = self.wire.write(&self.out[..self.full]); self.full = 0; }
    }

    /// Sends `d`, all of it.
    pub fn write(&mut self, d: &[u8]) -> Result<(), Refused> {
        if self.over { return Err(Refused::Lost); }
        if d.is_empty() { return Ok(()); }
        if self.turn(Some(d))? { Ok(()) } else { Err(Refused::Lost) }
    }

    /// Waits for something from the server. 0: it said that nothing more comes. A connection that just ends is an error.
    pub fn read(&mut self, b: &mut [u8]) -> Result<usize, Refused> {
        while self.taken == self.got.len() {
            (self.taken, self.got) = (0, Vec::new());
            self.turn(None)?;
            if !self.got.is_empty() { break; }
            if self.over { return Ok(0); }
            self.hear()?;
        }
        let n = b.len().min(self.got.len() - self.taken);
        b[..n].copy_from_slice(&self.got[self.taken..self.taken + n]);
        self.taken += n;
        Ok(n)
    }

    /// Says that nothing more comes from here. The connection under it is the caller's to close.
    pub fn close(mut self) {
        let mut out = [0u8; 64];
        if self.turn(None) != Ok(true) { return; }
        if let Ok(ConnectionState::WriteTraffic(mut t)) = self.conn.process_tls_records(&mut self.inc[..self.have]).state {
            if let Ok(n) = t.queue_close_notify(&mut out) { let _ = self.wire.write(&out[..n]); }
        }
    }
}
