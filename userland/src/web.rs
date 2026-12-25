//! Fetching a file from a web server, over TLS 1.3 or in the clear, handed on as it comes in. A program takes this file in as a module beside
//! `tls.rs`.
use crate::tls::{Authority, Checked, Stream};
use aurora_userland::*;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::Cell;
use embedded_io::{Read, Write};
use embedded_tls::blocking::{TlsConnection, TlsContext};
use embedded_tls::{Aes128GcmSha256, TlsConfig, TlsError};
use netproto::http::{self, Body, Head, Url};

/// Why a file did not come.
pub struct Failure {
    pub why: String,
    /// Trying again soon may help: no answer, a lost connection, a busy server.
    pub again: bool,
}
fn no<T>(why: impl Into<String>, again: bool) -> Result<T, Failure> { Err(Failure { why: why.into(), again }) }

/// How long nothing may move, and how often an answer may send the asker elsewhere.
const IDLE_MS: u64 = 30_000;
const FOLLOW: usize = 4;

/// What is done with the pieces of a file as they come in; false ends the transfer.
pub trait Sink {
    /// An answer begins: the first byte it brings, and how long the file is in all, if that is known.
    fn start(&mut self, from: u64, total: Option<u64>) -> bool;
    fn piece(&mut self, d: &[u8]) -> bool;
}

/// Asks for the file at `url`, from byte `from` on, until `until` (uptime, ms) at the latest. `Ok` once all of it came.
pub fn get(url: &Url, from: u64, agent: &str, store: &[Authority], until: u64, sink: &mut dyn Sink) -> Result<(), Failure> {
    let mut url = url.clone();
    for _ in 0..=FOLLOW {
        match one(&url, from, agent, store, until, sink)? { None => return Ok(()), Some(to) => url = to }
    }
    no("it sends from one place to the next", false)
}

/// One request; answers where to ask instead, if the server says so.
fn one(url: &Url, from: u64, agent: &str, store: &[Authority], until: u64, sink: &mut dyn Sink) -> Result<Option<Url>, Failure> {
    let conn = match net_open("tcp", &url.host, url.port) {
        Ok(c) => c,
        Err(sysabi::Errno::NoEnt) => return no("its name has no address", true),
        Err(e) => return no(e.text(), true),
    };
    let r = talk(conn, url, &http::get(url, agent, from), from, store, until, sink);
    let _ = net_close(conn);
    r
}

fn talk(conn: NetConn, url: &Url, ask: &[u8], from: u64, store: &[Authority], until: u64, sink: &mut dyn Sink) -> Result<Option<Url>, Failure> {
    let mut plain = Stream::idle(conn, until, IDLE_MS);
    if !url.https {
        if plain.write_all(ask).is_err() { return no("it does not answer", true); }
        return hear(url, from, sink, |b| plain.read(b).map_err(|_| ()));
    }
    if url.host.bytes().all(|c| c.is_ascii_digit() || matches!(c, b'.' | b':')) { return no("https needs a server's name, not its address", false); }
    let mut rbuf = alloc::vec![0u8; 16640];
    let mut wbuf = alloc::vec![0u8; 16640];
    let config = TlsConfig::new().with_server_name(&url.host).enable_rsa_signatures();
    let mut tls: TlsConnection<'_, Stream, Aes128GcmSha256> = TlsConnection::new(plain, &mut rbuf, &mut wbuf);
    let mut checked = Checked::new(store);
    let opened = tls.open(TlsContext::new(&config, &mut checked));
    if let Some(why) = checked.trust.why { return no(why, false); }
    match opened {
        Ok(()) if checked.trust.anchor.is_some() => {}
        Ok(()) => return no("its certificate was not checked", false),
        Err(TlsError::Io(_) | TlsError::IoError | TlsError::ConnectionClosed) => return no("the connection ended during the TLS handshake", true),
        Err(e) => return no(format!("no TLS 1.3 connection ({:?})", e), false),
    }
    let mut sent = 0;
    while sent < ask.len() {
        match tls.write(&ask[sent..]) { Ok(k) if k > 0 => sent += k, _ => return no("the connection ended while asking", true) }
    }
    if tls.flush().is_err() { return no("the connection ended while asking", true); }
    let r = hear(url, from, sink, |b| match tls.read(b) { Ok(k) => Ok(k), Err(TlsError::ConnectionClosed) => Ok(0), Err(_) => Err(()) });
    let _ = tls.close();
    r
}

/// Reads the answer. `read` gives 0 once the other side closed.
fn hear(url: &Url, from: u64, sink: &mut dyn Sink, mut read: impl FnMut(&mut [u8]) -> Result<usize, ()>) -> Result<Option<Url>, Failure> {
    let cut = || no("the connection ended before the file did", true);
    let mut buf = alloc::vec![0u8; 8192];
    let mut head = Vec::new();
    let (h, at) = loop {
        match read(&mut buf) { Ok(0) => return cut(), Ok(k) => head.extend_from_slice(&buf[..k]), Err(()) => return no("it does not answer", true) }
        match Head::read(&head) { Ok(Some(x)) => break x, Ok(None) => {} Err(_) => return no("it does not answer as a web server does", false) }
    };
    match h.code {
        200 | 206 => {}
        301 | 302 | 303 | 307 | 308 => return match h.location.as_deref().and_then(|l| url.follow(l)) { Some(to) => Ok(Some(to)), None => no("it sends elsewhere, but not to a place that can be used", false) },
        404 | 410 => return no("it does not have the file", false),
        416 => return no("the file there is another one now", false),
        c => return no(format!("it answers with error {}", c), c >= 500 || matches!(c, 408 | 429)),
    }
    if h.from != if h.code == 206 { from } else { 0 } { return no("it sends another part than was asked for", false); }
    if !sink.start(h.from, h.total) { return no("the file there is not as long as it should be", false); }
    let mut body: Body = h.body();
    let going = Cell::new(true);
    let mut give = |d: &[u8]| going.set(going.get() && sink.piece(d));
    let bad = || no("it does not answer as a web server does", false);
    let mut done = match body.take(&head[at..], &mut give) { Ok(d) => d, Err(_) => return bad() };
    while !done {
        let k = match read(&mut buf) { Ok(k) => k, Err(()) => return cut() };
        if k == 0 { if body.closed() { break; } return cut(); }
        done = match body.take(&buf[..k], &mut give) { Ok(d) => d, Err(_) => return bad() };
        if !going.get() { break; }
    }
    if going.get() { Ok(None) } else { no("the transfer was given up", false) }
}
