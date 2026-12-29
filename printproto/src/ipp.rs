//! IPP/1.1 messages: RFC 8010 (encoding) and RFC 8011 (operations).
//!
//! A message is a version (1.1), an operation id (requests) or status code (responses), a request id, groups of
//! attributes each opened by a delimiter tag, an end tag, then the document for Print-Job.
use crate::options::Options;
use alloc::string::String;
use alloc::vec::Vec;

pub const PRINT_JOB: u16 = 0x0002;
pub const GET_PRINTER_ATTRIBUTES: u16 = 0x000B;

/// Delimiter tags.
pub const TAG_OPERATION: u8 = 0x01;
pub const TAG_JOB: u8 = 0x02;
pub const TAG_END: u8 = 0x03;
pub const TAG_PRINTER: u8 = 0x04;
pub const TAG_UNSUPPORTED: u8 = 0x05;
/// Value tags used here.
pub const V_INTEGER: u8 = 0x21;
pub const V_BOOLEAN: u8 = 0x22;
pub const V_ENUM: u8 = 0x23;
pub const V_RESOLUTION: u8 = 0x32;
pub const V_RANGE: u8 = 0x33;
pub const V_TEXT: u8 = 0x41;
pub const V_NAME: u8 = 0x42;
pub const V_KEYWORD: u8 = 0x44;
pub const V_URI: u8 = 0x45;
pub const V_CHARSET: u8 = 0x47;
pub const V_LANGUAGE: u8 = 0x48;
pub const V_MIME: u8 = 0x49;

/// Status codes (RFC 8011 appendix B) a printer may answer.
pub const OK: u16 = 0x0000;
pub const OK_IGNORED_OR_SUBSTITUTED: u16 = 0x0001;

/// The value of an attribute, as far as `printd` reads them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Value {
    Int(i32),
    Bool(bool),
    Enum(i32),
    /// From and to.
    Range(i32, i32),
    /// A resolution, across and along, and whether that is for an inch (else for a centimetre).
    Dots(i32, i32, bool),
    Text(String),
    Other(u8, Vec<u8>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attr {
    /// The group the attribute came in (TAG_OPERATION, TAG_JOB, TAG_PRINTER...).
    pub group: u8,
    pub name: String,
    pub values: Vec<Value>,
}

/// A request being built: the operation attributes every request starts with, then any others.
pub struct Request { buf: Vec<u8> }

impl Request {
    /// A request for `op` on the printer at `uri`, by `user`.
    pub fn new(op: u16, id: u32, uri: &str, user: &str) -> Request {
        let mut buf = Vec::with_capacity(256);
        buf.extend_from_slice(&[1, 1]);
        buf.extend_from_slice(&op.to_be_bytes());
        buf.extend_from_slice(&id.to_be_bytes());
        buf.push(TAG_OPERATION);
        let mut r = Request { buf };
        r.attr(V_CHARSET, "attributes-charset", b"utf-8");
        r.attr(V_LANGUAGE, "attributes-natural-language", b"en");
        r.attr(V_URI, "printer-uri", uri.as_bytes());
        r.attr(V_NAME, "requesting-user-name", clip(user.as_bytes()));
        r
    }
    /// One attribute with one value (longer values are cut to the 1023 bytes IPP allows for text).
    pub fn attr(&mut self, tag: u8, name: &str, value: &[u8]) -> &mut Self {
        self.buf.push(tag);
        self.buf.extend_from_slice(&(name.len() as u16).to_be_bytes());
        self.buf.extend_from_slice(name.as_bytes());
        let v = clip(value);
        self.buf.extend_from_slice(&(v.len() as u16).to_be_bytes());
        self.buf.extend_from_slice(v);
        self
    }
    /// A further value of the attribute just added (a name length of 0).
    pub fn more(&mut self, tag: u8, value: &[u8]) -> &mut Self {
        self.buf.push(tag);
        self.buf.extend_from_slice(&0u16.to_be_bytes());
        let v = clip(value);
        self.buf.extend_from_slice(&(v.len() as u16).to_be_bytes());
        self.buf.extend_from_slice(v);
        self
    }
    /// Opens another group of attributes.
    pub fn group(&mut self, tag: u8) -> &mut Self { self.buf.push(tag); self }
    /// The end tag, then the document (empty for anything but Print-Job).
    pub fn finish(mut self, document: &[u8]) -> Vec<u8> {
        self.buf.push(TAG_END);
        self.buf.extend_from_slice(document);
        self.buf
    }
}

fn clip(v: &[u8]) -> &[u8] { &v[..v.len().min(1023)] }

/// Print-Job: `document` of MIME type `format` (`text/plain`, `application/pdf`, `application/octet-stream`
/// for the printer to recognise...), named `job` in the printer's queue. What `how` leaves open is not in it. A printer
/// that cannot do something of it prints without it (`ipp-attribute-fidelity` is not asked for) and says so
/// ([`Response::ignored`]).
pub fn print_job(id: u32, uri: &str, user: &str, job: &str, format: &str, how: &Options, document: &[u8]) -> Vec<u8> {
    let mut r = Request::new(PRINT_JOB, id, uri, user);
    r.attr(V_NAME, "job-name", job.as_bytes());
    r.attr(V_MIME, "document-format", format.as_bytes());
    if *how != Options::default() { r.group(TAG_JOB); }
    if how.copies > 1 { r.attr(V_INTEGER, "copies", &i32::from(how.copies).to_be_bytes()); }
    if let Some(s) = how.sides { r.attr(V_KEYWORD, "sides", s.keyword().as_bytes()); }
    if how.grey { r.attr(V_KEYWORD, "print-color-mode", b"monochrome"); }
    if !how.paper.is_empty() { r.attr(V_KEYWORD, "media", how.paper.as_bytes()); }
    for (k, &(a, b)) in how.pages.iter().enumerate() {
        let v = [(a as i32).to_be_bytes(), (b as i32).to_be_bytes()].concat();
        if k == 0 { r.attr(V_RANGE, "page-ranges", &v); } else { r.more(V_RANGE, &v); }
    }
    r.finish(document)
}

/// Get-Printer-Attributes for what `printd` shows: the printer's name, state and its reasons, the
/// document formats it takes, and what a person can choose on it ([`Can::of`](crate::options::Can::of)).
pub fn get_printer_attributes(id: u32, uri: &str, user: &str) -> Vec<u8> {
    let mut r = Request::new(GET_PRINTER_ATTRIBUTES, id, uri, user);
    r.attr(V_KEYWORD, "requested-attributes", b"printer-name");
    for a in ["printer-state", "printer-state-reasons", "printer-is-accepting-jobs", "document-format-supported", "printer-make-and-model",
        "copies-supported", "sides-supported", "sides-default", "print-color-mode-supported", "color-supported", "page-ranges-supported", "media-supported", "media-default", "media-ready",
        "pwg-raster-document-resolution-supported", "pwg-raster-document-type-supported", "pwg-raster-document-sheet-back", "urf-supported"] {
        r.more(V_KEYWORD, a.as_bytes());
    }
    r.finish(&[])
}

#[derive(Debug, PartialEq, Eq)]
pub struct Response {
    pub version: (u8, u8),
    pub status: u16,
    pub id: u32,
    pub attrs: Vec<Attr>,
}

impl Response {
    /// Reads a response. Refuses one that ends inside an attribute or has no end tag.
    pub fn parse(b: &[u8]) -> Option<Response> {
        if b.len() < 9 { return None; }
        let version = (b[0], b[1]);
        let status = u16::from_be_bytes([b[2], b[3]]);
        let id = u32::from_be_bytes([b[4], b[5], b[6], b[7]]);
        let mut attrs: Vec<Attr> = Vec::new();
        let mut i = 8;
        let mut group = 0u8;
        loop {
            let tag = *b.get(i)?;
            i += 1;
            if tag == TAG_END { break; }
            if tag < 0x10 { group = tag; continue; }
            if group == 0 { return None; }
            let nl = u16::from_be_bytes([*b.get(i)?, *b.get(i + 1)?]) as usize;
            let name = b.get(i + 2..i + 2 + nl)?;
            i += 2 + nl;
            let vl = u16::from_be_bytes([*b.get(i)?, *b.get(i + 1)?]) as usize;
            let raw = b.get(i + 2..i + 2 + vl)?;
            i += 2 + vl;
            let v = value(tag, raw)?;
            if nl == 0 {
                // Another value of the attribute before.
                attrs.last_mut()?.values.push(v);
            } else {
                attrs.push(Attr { group, name: String::from_utf8_lossy(name).into_owned(), values: alloc::vec![v] });
            }
            if attrs.len() > 512 { return None; }
        }
        Some(Response { version, status, id, attrs })
    }

    pub fn ok(&self) -> bool { self.status <= 0x00FF }
    pub fn get(&self, name: &str) -> Option<&Attr> { self.attrs.iter().find(|a| a.name == name) }
    /// The first value of `name` if it is an integer or enum.
    pub fn int(&self, name: &str) -> Option<i32> {
        match self.get(name)?.values.first()? { Value::Int(v) | Value::Enum(v) => Some(*v), _ => None }
    }
    /// The values of `name` that are text, a name, a keyword, a URI or a MIME type.
    pub fn texts(&self, name: &str) -> Vec<&str> {
        self.get(name).map(|a| a.values.iter().filter_map(|v| match v { Value::Text(t) => Some(t.as_str()), _ => None }).collect()).unwrap_or_default()
    }
    pub fn text(&self, name: &str) -> Option<&str> { self.texts(name).first().copied() }
    /// What of a request the printer went on without.
    pub fn ignored(&self) -> Vec<&str> { self.attrs.iter().filter(|a| a.group == TAG_UNSUPPORTED).map(|a| a.name.as_str()).collect() }
}

fn value(tag: u8, raw: &[u8]) -> Option<Value> {
    Some(match tag {
        V_INTEGER | V_ENUM if raw.len() == 4 => {
            let v = i32::from_be_bytes([raw[0], raw[1], raw[2], raw[3]]);
            if tag == V_INTEGER { Value::Int(v) } else { Value::Enum(v) }
        }
        V_INTEGER | V_ENUM => return None,
        V_RANGE if raw.len() == 8 => Value::Range(i32::from_be_bytes([raw[0], raw[1], raw[2], raw[3]]), i32::from_be_bytes([raw[4], raw[5], raw[6], raw[7]])),
        V_RANGE => return None,
        V_RESOLUTION if raw.len() == 9 => Value::Dots(i32::from_be_bytes([raw[0], raw[1], raw[2], raw[3]]), i32::from_be_bytes([raw[4], raw[5], raw[6], raw[7]]), raw[8] == 3),
        V_RESOLUTION => return None,
        V_BOOLEAN if raw.len() == 1 => Value::Bool(raw[0] != 0),
        V_BOOLEAN => return None,
        0x41..=0x49 => Value::Text(String::from_utf8_lossy(raw).into_owned()),
        _ => Value::Other(tag, raw.to_vec()),
    })
}

/// The printer state (`printer-state`): 3 idle, 4 processing, 5 stopped.
pub fn printer_state(v: i32) -> &'static str {
    match v { 3 => "idle", 4 => "printing", 5 => "stopped", _ => "in an unknown state" }
}

/// The job state (`job-state`, RFC 8011 5.3.7).
pub fn job_state(v: i32) -> &'static str {
    match v { 3 => "pending", 4 => "held", 5 => "printing", 6 => "stopped", 7 => "canceled", 8 => "aborted", 9 => "completed", _ => "in an unknown state" }
}

/// A status code in words (the ones a printer is likely to give; others by number).
pub fn status_text(s: u16) -> String {
    let t = match s {
        0x0000 => "successful",
        0x0001 => "successful, some attributes ignored or substituted",
        0x0400 => "the printer refused the request as bad",
        0x0401 => "the printer refused: forbidden",
        0x0402 => "the printer wants a sign-in",
        0x0403 => "the printer refused: not authorized",
        0x0406 => "the printer does not exist at that address",
        0x040A => "the printer does not take that document format",
        0x040B => "the printer does not support an attribute or value asked for",
        0x0500 => "the printer had an internal error",
        0x0501 => "the printer does not support that operation",
        0x0502 => "the printer service is unavailable",
        0x0506 => "the printer is not accepting jobs",
        0x0507 => "the printer is busy",
        _ => return alloc::format!("the printer answered status {:#06x}", s),
    };
    String::from(t)
}
