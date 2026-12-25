//! Fetching files with HTTP/1.1, one request to a connection: addresses, the request, and the answer as it comes in.
//!
//! The body is handed on piece by piece ([`Body`]), so a file need not fit in memory, and a broken transfer goes on
//! where it stopped (`Range`). Compressed answers are not asked for and not taken.
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// Longest answer head, and longest address, read.
pub const HEAD_MAX: usize = 16 * 1024;
const URL_MAX: usize = 512;

/// `http://host[:port]/path` or `https://…`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Url { pub https: bool, pub host: String, pub port: u16, pub path: String }

impl Url {
    pub fn parse(s: &str) -> Option<Url> {
        if s.len() > URL_MAX || !s.bytes().all(|b| b.is_ascii_graphic()) { return None; }
        let (https, r) = match s.split_once("://")? { (k, r) if k.eq_ignore_ascii_case("https") => (true, r), (k, r) if k.eq_ignore_ascii_case("http") => (false, r), _ => return None };
        let (at, path) = r.find('/').map_or((r, "/"), |i| r.split_at(i));
        if at.contains(['@', '?', '#', '\\']) || path.contains(['#', '\\']) { return None; }
        let (host, port) = if let Some(r) = at.strip_prefix('[') {
            let (h, rest) = r.split_once(']')?;
            if !h.contains(':') || !h.bytes().all(|b| b.is_ascii_hexdigit() || matches!(b, b':' | b'.')) { return None; }
            (h, match rest { "" => None, p => Some(p.strip_prefix(':')?) })
        } else {
            let (h, p) = at.split_once(':').map_or((at, None), |(h, p)| (h, Some(p)));
            if h.is_empty() || h.len() > 253 || h.starts_with(['-', '.']) || !h.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.')) { return None; }
            (h, p)
        };
        let port = match port { None => if https { 443 } else { 80 }, Some(p) if !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) => p.parse().ok().filter(|p| *p != 0)?, Some(_) => return None };
        Some(Url { https, host: host.to_ascii_lowercase(), port, path: String::from(path) })
    }

    fn authority(&self) -> String {
        let host = if self.host.contains(':') { format!("[{}]", self.host) } else { self.host.clone() };
        if self.port == if self.https { 443 } else { 80 } { host } else { format!("{}:{}", host, self.port) }
    }
    pub fn text(&self) -> String { format!("{}://{}{}", if self.https { "https" } else { "http" }, self.authority(), self.path) }

    /// The file `name` beside this one: in the same folder.
    pub fn beside(&self, name: &str) -> Url {
        let dir = self.path.split('?').next().unwrap_or("/");
        let dir = &dir[..dir.rfind('/').map_or(0, |i| i + 1)];
        Url { path: format!("{}{}", dir, name), ..self.clone() }
    }

    /// Where an answer sends the asker on to. Never from `https` to `http`.
    pub fn follow(&self, location: &str) -> Option<Url> {
        let to = if location.starts_with("//") { return None } else if location.starts_with('/') {
            let to = Url { path: String::from(location), ..self.clone() };
            Url::parse(&to.text())?
        } else { Url::parse(location)? };
        (to.https || !self.https).then_some(to)
    }
}

/// The request for `url`, from byte `from` on.
pub fn get(url: &Url, agent: &str, from: u64) -> Vec<u8> {
    let range = if from > 0 { format!("Range: bytes={}-\r\n", from) } else { String::new() };
    format!("GET {} HTTP/1.1\r\nHost: {}\r\nUser-Agent: {}\r\nAccept: */*\r\nAccept-Encoding: identity\r\n{}Connection: close\r\n\r\n", url.path, url.authority(), agent, range).into_bytes()
}

/// The head of an answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Head {
    pub code: u16,
    /// The byte of the file its body starts at (206), and how long the file is in all, if it says.
    pub from: u64,
    pub total: Option<u64>,
    pub location: Option<String>,
    body: Body,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bad;

impl Head {
    /// The head in the bytes received so far and where the body starts. None: more is needed. Interim answers are
    /// passed over.
    pub fn read(buf: &[u8]) -> Result<Option<(Head, usize)>, Bad> {
        let mut at = 0;
        for _ in 0..8 {
            let rest = &buf[at..];
            let Some(end) = rest.windows(4).position(|w| w == b"\r\n\r\n") else { return if rest.len() > HEAD_MAX { Err(Bad) } else { Ok(None) } };
            if end > HEAD_MAX { return Err(Bad); }
            at += end + 4;
            let h = Head::parse(core::str::from_utf8(&rest[..end]).map_err(|_| Bad)?).ok_or(Bad)?;
            if !(100..200).contains(&h.code) { return Ok(Some((h, at))); }
        }
        Err(Bad)
    }

    fn parse(t: &str) -> Option<Head> {
        let mut lines = t.split("\r\n");
        let mut w = lines.next()?.splitn(3, ' ');
        if !matches!(w.next()?, "HTTP/1.1" | "HTTP/1.0") { return None; }
        let code = w.next().filter(|c| c.len() == 3 && c.bytes().all(|b| b.is_ascii_digit()))?.parse::<u16>().ok()?;
        let num = |v: &str| if v.is_empty() || !v.bytes().all(|b| b.is_ascii_digit()) { None } else { v.parse::<u64>().ok() };
        let (mut length, mut chunked, mut range, mut location) = (None, false, None, None);
        for l in lines {
            let (k, v) = l.split_once(':')?;
            let v = v.trim();
            if k.eq_ignore_ascii_case("content-length") {
                let n = num(v)?;
                if length.is_some_and(|m| m != n) { return None; }
                length = Some(n);
            } else if k.eq_ignore_ascii_case("transfer-encoding") {
                if !v.eq_ignore_ascii_case("chunked") { return None; }
                chunked = true;
            } else if k.eq_ignore_ascii_case("content-encoding") {
                if !v.eq_ignore_ascii_case("identity") { return None; }
            } else if k.eq_ignore_ascii_case("content-range") {
                // bytes 100-199/200, or bytes 100-199/*
                let (part, total) = v.strip_prefix("bytes ")?.split_once('/')?;
                range = Some((part, total));
            } else if k.eq_ignore_ascii_case("location") { location = Some(String::from(v)); }
        }
        // Both at once is how requests are smuggled; no server means it.
        if chunked && length.is_some() { return None; }
        let (mut from, mut total) = (0, if code == 200 { length } else { None });
        if code == 206 {
            let (part, all) = range?;
            let (a, b) = part.split_once('-')?;
            let (a, b) = (num(a)?, num(b)?);
            if b < a || length.is_some_and(|n| n != b - a + 1) { return None; }
            total = if all == "*" { None } else { Some(num(all).filter(|t| *t > b)?) };
            from = a;
        }
        let body = if chunked { Body::Size(0, true) } else { length.map_or(Body::Open, Body::Left) };
        Some(Head { code, from, total, location, body })
    }

    pub fn body(&self) -> Body { self.body.clone() }
}

/// A body on its way.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Body {
    /// So many bytes more.
    Left(u64),
    /// Until the other side closes.
    Open,
    /// In chunks: within one, with so many bytes to come; the line end after it; the line with the next one's size,
    /// as far as it was read, and whether a digit is still missing; the lines after the last.
    Chunk(u64),
    ChunkEnd,
    Size(u64, bool),
    Rest(usize),
    Done,
}

impl Body {
    /// Takes the next bytes received: `give` gets what of them is the file's. True once the body is complete; what
    /// follows is not looked at.
    pub fn take(&mut self, mut b: &[u8], give: &mut dyn FnMut(&[u8])) -> Result<bool, Bad> {
        loop {
            match self {
                Body::Done | Body::Left(0) => { *self = Body::Done; return Ok(true); }
                Body::Open => { if !b.is_empty() { give(b); } return Ok(false); }
                _ if b.is_empty() => return Ok(false),
                Body::Left(n) | Body::Chunk(n) => {
                    let k = usize::try_from(*n).unwrap_or(usize::MAX).min(b.len());
                    give(&b[..k]);
                    *n -= k as u64;
                    b = &b[k..];
                    if matches!(self, Body::Chunk(0)) { *self = Body::ChunkEnd; }
                }
                Body::ChunkEnd => {
                    // Line ends come as CR LF; a lone LF is taken too.
                    if b[0] == b'\n' { *self = Body::Size(0, true); } else if b[0] != b'\r' { return Err(Bad); }
                    b = &b[1..];
                }
                Body::Size(n, empty) => {
                    let c = b[0];
                    b = &b[1..];
                    match (c as char).to_digit(16) {
                        Some(d) => { *n = n.checked_mul(16).and_then(|n| n.checked_add(d.into())).filter(|n| *n < 1 << 40).ok_or(Bad)?; *empty = false; }
                        None if *empty => return Err(Bad),
                        None if c == b'\n' => { let n = *n; *self = if n == 0 { Body::Rest(0) } else { Body::Chunk(n) }; }
                        None if c == b'\r' => {}
                        // An extension, which nobody uses, would need more to read; no server is asked to send one.
                        None => return Err(Bad),
                    }
                }
                Body::Rest(line) => {
                    // Lines after the last chunk, up to an empty one.
                    match b[0] { b'\n' if *line == 0 => *self = Body::Done, b'\n' => *line = 0, b'\r' => {}, _ => { *line += 1; if *line > 1024 { return Err(Bad); } } }
                    b = &b[1..];
                }
            }
        }
    }

    /// The other side closed: whether the body was complete.
    pub fn closed(&self) -> bool { matches!(self, Body::Open | Body::Done | Body::Left(0)) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn addresses() {
        let u = |s: &str| Url::parse(s).map(|u| (u.https, u.host, u.port, u.path));
        let ok = |h, n: &str, p, t: &str| Some((h, String::from(n), p, String::from(t)));
        for (s, want) in [("https://updates.example/aurora/list", ok(true, "updates.example", 443, "/aurora/list")), ("HTTP://Host.Example:8080", ok(false, "host.example", 8080, "/")),
            ("http://10.0.2.2:80/a?b=c", ok(false, "10.0.2.2", 80, "/a?b=c")), ("https://[fe80::1]:444/x", ok(true, "fe80::1", 444, "/x")),
            ("ftp://a/b", None), ("https://", None), ("https:///x", None), ("https://me@host/", None), ("https://host:0/", None), ("https://host:/", None), ("https://host:+1/", None), ("https://ho st/", None),
            ("https://host/a#b", None), ("https://host/a\r\nX: y", None), ("https://-h/", None), ("https://[host]/", None), ("https://[::1]x/", None), ("https://h\\x/", None), ("host/a", None)] {
            assert_eq!(u(s), want, "{s}");
        }
        assert!(Url::parse(&format!("https://h/{}", "a".repeat(600))).is_none());
        let l = Url::parse("https://h:444/a/b/list?x=/y").unwrap();
        assert_eq!(l.beside("files/v.aap").text(), "https://h:444/a/b/files/v.aap");
        assert_eq!(l.follow("/c").unwrap().text(), "https://h:444/c");
        assert_eq!(l.follow("https://cdn.example/c?d").unwrap().text(), "https://cdn.example/c?d");
        assert_eq!([l.follow("http://h/c"), l.follow("//h/c"), l.follow("c"), l.follow("/a b")], [None, None, None, None]);
        assert_eq!(Url::parse("http://h/").unwrap().follow("https://h/x").unwrap().port, 443);
    }

    #[test]
    fn requests() {
        let u = Url::parse("http://[::1]:81/a").unwrap();
        assert_eq!(get(&u, "A/1", 0), b"GET /a HTTP/1.1\r\nHost: [::1]:81\r\nUser-Agent: A/1\r\nAccept: */*\r\nAccept-Encoding: identity\r\nConnection: close\r\n\r\n");
        assert!(core::str::from_utf8(&get(&u, "A/1", 700)).unwrap().contains("\r\nRange: bytes=700-\r\n"));
    }

    /// The code, where the body starts, the file's length, the body and whether it was complete, in pieces of `step`.
    fn read(t: &[u8], step: usize) -> Option<(u16, u64, Option<u64>, Vec<u8>, bool)> {
        let mut got = Vec::new();
        let (mut head, mut out, mut done) = (None::<(Head, Body)>, Vec::new(), false);
        for p in t.chunks(step) {
            let mut p = p.to_vec();
            if head.is_none() {
                got.extend_from_slice(&p);
                let (h, at) = match Head::read(&got).ok()? { None => continue, Some(x) => x };
                p = got[at..].to_vec();
                let b = h.body();
                head = Some((h, b));
            }
            let (_, b) = head.as_mut()?;
            done = b.take(&p, &mut |d| out.extend_from_slice(d)).ok()?;
        }
        let (h, b) = head?;
        Some((h.code, h.from, h.total, out, done || b.closed()))
    }

    #[test]
    fn answers_in_pieces_of_any_size() {
        for step in [1, 2, 3, 7, 1000] {
            assert_eq!(read(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello and more", step), Some((200, 0, Some(5), b"hello".to_vec(), true)));
            assert_eq!(read(b"HTTP/1.0 200 OK\r\nServer: x\r\n\r\nhello", step), Some((200, 0, None, b"hello".to_vec(), true)));
            assert_eq!(read(b"HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 206 Part\r\ncontent-range: bytes 3-4/5\r\nContent-Length: 2\r\n\r\nlo", step), Some((206, 3, Some(5), b"lo".to_vec(), true)));
            assert_eq!(read(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nhel\r\n0a\r\n, all here\r\n0\r\nX: y\r\n\r\nno", step), Some((200, 0, None, b"hel, all here".to_vec(), true)));
            assert_eq!(read(b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\n\r\nhello", step), Some((200, 0, Some(6), b"hello".to_vec(), false)), "cut off");
            assert_eq!(read(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n", step), Some((200, 0, None, b"hello".to_vec(), false)));
            assert_eq!(read(b"HTTP/1.1 204 None\r\nContent-Length: 0\r\n\r\n", step), Some((204, 0, None, vec![], true)));
        }
        assert_eq!(Head::read(b"HTTP/1.1 302 Found\r\nLocation: https://x/y\r\n\r\n").unwrap().unwrap().0.location.as_deref(), Some("https://x/y"));
    }

    #[test]
    fn wrong_answers() {
        for t in ["SSH-2.0-x\r\n\r\n", "HTTP/2 200\r\n\r\n", "HTTP/1.1 20 OK\r\n\r\n", "HTTP/1.1 +20 OK\r\n\r\n", "HTTP/1.1 200 OK\r\nno colon\r\n\r\n", "HTTP/1.1 200 OK\r\nContent-Length: -1\r\n\r\n",
            "HTTP/1.1 200 OK\r\nContent-Length: 1\r\nContent-Length: 2\r\n\r\n", "HTTP/1.1 200 OK\r\nContent-Length: 1\r\nTransfer-Encoding: chunked\r\n\r\n", "HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\n\r\n",
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: gzip, chunked\r\n\r\n", "HTTP/1.1 206 P\r\n\r\n", "HTTP/1.1 206 P\r\nContent-Range: bytes 5-4/9\r\n\r\n", "HTTP/1.1 206 P\r\nContent-Range: bytes 0-4/5\r\nContent-Length: 6\r\n\r\n",
            "HTTP/1.1 206 P\r\nContent-Range: bytes 0-4/4\r\n\r\n", "HTTP/1.1 200 \u{e9}\r\nContent-Length: 99999999999999999999\r\n\r\n"] {
            assert_eq!(Head::read(t.as_bytes()), Err(Bad), "{t:?}");
        }
        assert_eq!(Head::read(&[b'a'; HEAD_MAX + 1]), Err(Bad));
        assert_eq!(Head::read(&b"HTTP/1.1 100 C\r\n\r\n".repeat(9)), Err(Bad));
        for t in ["x\r\n", "\r\n", "5;a=b\r\nhello", "fffffffffff\r\n", "2\r\nabc\r\n"] {
            let mut b = Body::Size(0, true);
            assert_eq!(b.take(t.as_bytes(), &mut |_| {}), Err(Bad), "{t:?}");
        }
        assert_eq!(Body::Rest(0).take(&[b'x'; 2000], &mut |_| {}), Err(Bad));
    }
}
