//! TLS to a device that signs its own certificate (a printer, for `printd`): no certificate authority vouches
//! for it, so the caller names the one certificate it expects by its SHA-256 fingerprint. The server must show that
//! certificate and prove it holds its key (its signature over this handshake) before one byte of the request is sent.
//! Without a fingerprint to expect, the exchange still needs the proof, and reports the fingerprint seen: enough to ask a
//! printer what it is, never to send it a document. `aurora-tls` does all of that; P-256 and RSA certificates (2048 to
//! 4096 bits).
use crate::tls::{Stream, SYS};
use aurora_tls::{Client, Refused, Seen, Who};
use aurora_userland::*;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// Why an exchange failed.
pub struct Failure {
    pub why: String,
    /// Trying again may help (no answer, a lost connection); not when the certificate or the TLS is wrong.
    pub again: bool,
}

/// Who answered: the fingerprint of the certificate shown, also when it was refused, and what was agreed on ("TLS 1.3").
#[derive(Default)]
pub struct Met { pub print: Option<[u8; 32]>, pub version: &'static str }

/// Sends what `out` gives, piece by piece until it gives none (an error of its own ends it), over TLS on `conn` and reads until `done` has made something of the answer (`done` gets all of it so
/// far, and whether the other side closed). Stops at `until` (uptime, ms), or when nothing goes or comes for `idle_ms`. The caller closes `conn`.
pub fn exchange<T>(conn: NetConn, name: &str, pin: Option<[u8; 32]>, mut out: impl FnMut() -> Result<Option<Vec<u8>>, String>, (until, idle_ms): (u64, u64), met: &mut Met, mut done: impl FnMut(&[u8], bool) -> Option<T>) -> Result<T, Failure> {
    let late = |what: &str| Failure { why: if uptime_ms() >= until { String::from("no answer in time") } else { String::from(what) }, again: true };
    let mut seen = Seen::default();
    let opened = Client::open(Stream::idle(conn, until, idle_ms), name, Who::Pinned(pin), SYS, &mut seen);
    met.print = seen.print;
    let mut tls = match opened {
        Ok(t) => t,
        Err(Refused::Who(why)) => return Err(Failure { why: String::from(why), again: false }),
        Err(Refused::Tls(why)) => return Err(Failure { why: format!("no TLS connection: {}", why), again: false }),
        Err(Refused::Lost | Refused::Cut) => return Err(late("the connection ended during the TLS handshake")),
    };
    met.version = tls.terms().0;
    while let Some(piece) = out().map_err(|why| Failure { why, again: false })? { if tls.write(&piece).is_err() { return Err(late("the connection ended while sending")); } }
    let mut got = Vec::new();
    let mut buf = alloc::vec![0u8; 4096];
    loop {
        // (Printers may close without saying so. What an answer lacks then shows in it: IPP has an end of its own.)
        let (k, closed) = match tls.read(&mut buf) {
            Ok(0) | Err(Refused::Cut) => (0, true),
            Ok(k) => (k, false),
            Err(_) => return Err(late("the connection ended before the answer did")),
        };
        got.extend_from_slice(&buf[..k]);
        if let Some(v) = done(&got, closed) { tls.close(); return Ok(v); }
        if closed { return Err(late("the connection ended before the answer did")); }
    }
}
