//! HTTP/1.1 as IPP uses it: one POST of `application/ipp` per connection, and its answer.
use alloc::format;
use alloc::vec::Vec;

/// The POST that carries `body` (an encoded IPP request) to `path` on `host:port`. The connection is closed
/// after the answer.
pub fn post(host: &str, port: u16, path: &str, body: &[u8]) -> Vec<u8> {
    let mut v = format!(
        "POST {} HTTP/1.1\r\nHost: {}:{}\r\nContent-Type: application/ipp\r\nContent-Length: {}\r\nConnection: close\r\nUser-Agent: AuroraOS-printd/1\r\n\r\n",
        path, host, port, body.len()).into_bytes();
    v.extend_from_slice(body);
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

/// Reads an answer from the bytes received so far; `closed` is true once the other side closed.
pub fn answer(buf: &[u8], closed: bool) -> Answer {
    let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") else {
        return if buf.len() > HEAD_MAX || closed { Answer::Bad } else { Answer::Partial };
    };
    let Ok(head) = core::str::from_utf8(&buf[..end]) else { return Answer::Bad };
    let mut lines = head.split("\r\n");
    let status = lines.next().unwrap_or("");
    let mut parts = status.splitn(3, ' ');
    let (Some(ver), Some(code)) = (parts.next(), parts.next()) else { return Answer::Bad };
    if !ver.starts_with("HTTP/1.") { return Answer::Bad; }
    let Some(code) = code.parse::<u16>().ok().filter(|c| (100..600).contains(c)) else { return Answer::Bad };
    let (mut length, mut chunked) = (None, false);
    for l in lines {
        let Some((k, v)) = l.split_once(':') else { return Answer::Bad };
        let v = v.trim();
        if k.eq_ignore_ascii_case("content-length") {
            match v.parse::<usize>() { Ok(n) if n <= BODY_MAX => length = Some(n), _ => return Answer::Bad }
        } else if k.eq_ignore_ascii_case("transfer-encoding") {
            chunked = v.eq_ignore_ascii_case("chunked");
        }
    }
    let body = &buf[end + 4..];
    // An interim answer (100 Continue): what follows it is the real one.
    if code == 100 { return answer(body, closed); }
    if chunked { return unchunk(body, code, closed); }
    match length {
        Some(n) if body.len() >= n => Answer::Done(code, body[..n].to_vec()),
        Some(_) => if closed { Answer::Bad } else { Answer::Partial },
        None if closed => if body.len() <= BODY_MAX { Answer::Done(code, body.to_vec()) } else { Answer::Bad },
        None => Answer::Partial,
    }
}

fn unchunk(mut b: &[u8], code: u16, closed: bool) -> Answer {
    let mut out = Vec::new();
    let more = if closed { Answer::Bad } else { Answer::Partial };
    loop {
        let Some(e) = b.windows(2).position(|w| w == b"\r\n") else { return more };
        let Ok(size) = core::str::from_utf8(&b[..e]) else { return Answer::Bad };
        let size = size.split(';').next().unwrap_or("").trim();
        let Ok(n) = usize::from_str_radix(size, 16) else { return Answer::Bad };
        if out.len() + n > BODY_MAX { return Answer::Bad; }
        b = &b[e + 2..];
        if n == 0 { return Answer::Done(code, out); }
        if b.len() < n + 2 { return more; }
        if &b[n..n + 2] != b"\r\n" { return Answer::Bad; }
        out.extend_from_slice(&b[..n]);
        b = &b[n + 2..];
    }
}
