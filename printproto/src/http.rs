//! HTTP/1.1 as IPP uses it: one POST of `application/ipp` per connection, and its answer.
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// The POST that carries `body` (an encoded IPP request) to `path` on `host:port`. The connection is closed
/// after the answer. Port 0 is for a printer on USB, whose connection there is no closing.
pub fn post(host: &str, port: u16, path: &str, body: &[u8]) -> Vec<u8> {
    let mut v = post_start(host, port, path, body.len() as u64);
    v.extend_from_slice(body);
    v
}

/// The start of a POST whose body has `len` bytes, which follow as they are.
pub fn post_start(host: &str, port: u16, path: &str, len: u64) -> Vec<u8> {
    head(host, port, path, &format!("Content-Length: {}", len))
}

fn head(host: &str, port: u16, path: &str, body: &str) -> Vec<u8> {
    let (port, close) = if port == 0 { (String::new(), "") } else { (format!(":{}", port), "Connection: close\r\n") };
    format!("POST {path} HTTP/1.1\r\nHost: {host}{port}\r\nContent-Type: application/ipp\r\n{body}\r\n{close}User-Agent: AuroraOS-printd/1\r\n\r\n").into_bytes()
}

/// The start of a POST whose body comes in pieces ([`chunk`]), as pages do that are drawn while they are sent.
pub fn post_in_pieces(host: &str, port: u16, path: &str) -> Vec<u8> {
    head(host, port, path, "Transfer-Encoding: chunked")
}

/// A piece of such a body. An empty one is its end.
pub fn chunk(piece: &[u8]) -> Vec<u8> {
    let mut v = format!("{:x}\r\n", piece.len()).into_bytes();
    v.extend_from_slice(piece);
    v.extend_from_slice(b"\r\n");
    v
}

#[derive(Debug, PartialEq, Eq)]
pub enum Answer {
    /// More bytes are needed (or the close, when the answer has no length).
    Partial,
    /// The status code and the body.
    Done(u16, Vec<u8>),
    /// Not HTTP, or a header or chunk that cannot be read.
    Bad,
}

/// Longest header block read.
const HEAD_MAX: usize = 16 * 1024;
/// Largest body read (IPP answers are small).
pub const BODY_MAX: usize = 1 << 20;

/// Longest answer kept while more is awaited: headers and chunk sizes come on top of the body.
pub const ANSWER_MAX: usize = 2 * BODY_MAX;

/// Interim answers (100 Continue) skipped before the real one; a printer that sends more is not one.
const INTERIM_MAX: usize = 8;

/// Reads an answer from the bytes received so far; `closed` is true once the other side closed.
pub fn answer(buf: &[u8], closed: bool) -> Answer {
    // An answer that never ends (no length, or chunk headers without end) must not fill the daemon's memory.
    if buf.len() > ANSWER_MAX { return Answer::Bad; }
    let mut rest = buf;
    for _ in 0..=INTERIM_MAX {
        match one(rest, closed) { Ok(a) => return a, Err(after) => rest = after }
    }
    Answer::Bad
}

/// One answer; Err with what follows it if it was an interim one.
fn one(buf: &[u8], closed: bool) -> Result<Answer, &[u8]> {
    let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") else {
        return Ok(if buf.len() > HEAD_MAX || closed { Answer::Bad } else { Answer::Partial });
    };
    let Ok(head) = core::str::from_utf8(&buf[..end]) else { return Ok(Answer::Bad) };
    let mut lines = head.split("\r\n");
    let status = lines.next().unwrap_or("");
    let mut parts = status.splitn(3, ' ');
    let (Some(ver), Some(code)) = (parts.next(), parts.next()) else { return Ok(Answer::Bad) };
    if !ver.starts_with("HTTP/1.") { return Ok(Answer::Bad); }
    let Some(code) = code.parse::<u16>().ok().filter(|c| (100..600).contains(c)) else { return Ok(Answer::Bad) };
    let (mut length, mut chunked) = (None, false);
    for l in lines {
        let Some((k, v)) = l.split_once(':') else { return Ok(Answer::Bad) };
        let v = v.trim();
        if k.eq_ignore_ascii_case("content-length") {
            match v.parse::<usize>() { Ok(n) if n <= BODY_MAX => length = Some(n), _ => return Ok(Answer::Bad) }
        } else if k.eq_ignore_ascii_case("transfer-encoding") {
            chunked = v.eq_ignore_ascii_case("chunked");
        }
    }
    let body = &buf[end + 4..];
    // An interim answer (100 Continue): what follows it is the real one.
    if code == 100 { return Err(body); }
    if chunked { return Ok(unchunk(body, code, closed)); }
    Ok(match length {
        Some(n) if body.len() >= n => Answer::Done(code, body[..n].to_vec()),
        Some(_) => if closed { Answer::Bad } else { Answer::Partial },
        None if closed => if body.len() <= BODY_MAX { Answer::Done(code, body.to_vec()) } else { Answer::Bad },
        None => Answer::Partial,
    })
}

fn unchunk(mut b: &[u8], code: u16, closed: bool) -> Answer {
    let mut out = Vec::new();
    let more = if closed { Answer::Bad } else { Answer::Partial };
    loop {
        let Some(e) = b.windows(2).position(|w| w == b"\r\n") else { return more };
        let Ok(size) = core::str::from_utf8(&b[..e]) else { return Answer::Bad };
        let size = size.split(';').next().unwrap_or("").trim();
        let Ok(n) = usize::from_str_radix(size, 16) else { return Answer::Bad };
        // Compared this way round: the size is the printer's word and may be anything.
        if n > BODY_MAX - out.len() { return Answer::Bad; }
        b = &b[e + 2..];
        if n == 0 { return Answer::Done(code, out); }
        if b.len() < n + 2 { return more; }
        if &b[n..n + 2] != b"\r\n" { return Answer::Bad; }
        out.extend_from_slice(&b[..n]);
        b = &b[n + 2..];
    }
}
