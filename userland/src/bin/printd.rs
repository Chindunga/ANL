//! The print daemon: printing to printers on the network and on USB, outside the kernel.
//!
//! initd starts it; the kernel gives it its own account and leaves it the console, memory, messages and network
//! connections. It keeps the queue of jobs, sends each to its printer with IPP (Print-Job, over HTTP), tries
//! again while a printer is busy or does not answer, and asks printers what they are (Get-Printer-Attributes).
//! An `ipps://` printer is spoken to over TLS and must show the certificate an admin trusted for it (`pintls`).
//! A printer on USB is reached over a channel to the driver of its controller (`usbline`): one that speaks IPP as any other,
//! and one that prints what it is sent in a language it reads (`printproto::plain`).
//! It finds printers on the network, and the address of a `.local` name each time it is needed, by multicast DNS.
//! A text file for a printer that takes none goes to it as pages, drawn here while they are sent (`gfx::paper`), and so
//! does a picture of a kind the printer does not take. A PDF document for a printer that cannot read it is read and drawn by a
//! process of its own (`pdfd`), strip by strip.
//! A long document is not kept here: the kernel holds its file and brings the parts that are sent or drawn next.
//! The protocol with the kernel is in `abi/printipc.rs`; the IPP and HTTP in the `printproto` crate.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;
use aurora_userland::pdf::Worker;
use aurora_userland::pdfipc::{self, Ask};
use aurora_userland::printipc::{self as ipc, Ctl};
use aurora_userland::sysabi::{self as s};
use aurora_userland::*;
use core::ptr::{addr_of, addr_of_mut, read_volatile as rv, write_volatile as wv};
use core::sync::atomic::{fence, Ordering};
use gfx::{paper::{Leaves, Photo, Sheets}, text::{Face, Fonts}};
use pictures::page::{Page as OnPage, Place};
use printproto::{http, ipp, mdns, options::{drawable, left_out, Can, Options, Raster, Sides}, pcl::Pcl, plain::Plain, uri::{PrinterUri, Way}};
use usbline::{Dev, Line as UsbLine};
entry!(main);
#[path = "../usbline.rs"]
mod usbline;
#[path = "../pintls.rs"]
mod pintls;
#[path = "../tls.rs"]
#[allow(dead_code)]
mod tls;

#[global_allocator]
static ALLOC: UserHeap = UserHeap::empty();
const HEAP_BYTES: usize = ipc::HEAP_BYTES as usize;
/// Documents waiting, in all (a job beyond it is refused).
const QUEUE_BYTES: usize = 16 << 20;
const QUEUE_JOBS: usize = 32;
const CHECKS_MAX: usize = 32;
/// Tries for a printer that is busy or does not answer, and the wait between them.
const TRIES: u32 = 4;
const RETRY_MS: u64 = 3_000;
/// The longest a check or a job may take, from the connection to the last byte of the answer.
const CHECK_MS: u64 = 8_000;
const JOB_MS: u64 = 60_000;
/// How long a printer may take no more of what comes in pieces: it prints meanwhile.
const PAGES_MS: u64 = 180_000;
/// How long it may take when it says that it has no paper or is not ready: somebody has to go there.
const HELP_MS: u64 = 900_000;
/// How long the reader of a document may take for one answer.
const DRAW_MS: u64 = 60_000;
/// How long a search for printers listens, and how long a printer's name is looked for before the try fails.
const FIND_MS: u64 = 3_000;
const NAME_MS: u64 = 3_000;
/// Questions of one search: at once, then twice more for answers that were lost or incomplete.
const ASK_AT_MS: [u64; 3] = [0, 400, 1_300];
/// An address learned from a name is used this long (RFC 6762 §10: 120 s for host names).
const NAME_KEPT_MS: u64 = 120_000;
/// Printers whose answers and certificates are kept: as many as the machine can know.
const HEARD_KEPT: usize = 16;
/// Jobs kept in the status once they are done.
const DONE_KEPT: usize = 8;

static mut CTL: *mut Ctl = core::ptr::null_mut();
fn ctl() -> *mut Ctl { unsafe { CTL } }
macro_rules! get { ($f:ident) => { { #[allow(unused_unsafe)] let v = unsafe { rv(addr_of!((*ctl()).$f)) }; v } }; }
macro_rules! put { ($f:ident, $v:expr) => { unsafe { wv(addr_of_mut!((*ctl()).$f), $v) } }; }

fn log(t: &str) { say(t); say("\n"); }

fn dotted(a: [u8; 4]) -> String { format!("{}.{}.{}.{}", a[0], a[1], a[2], a[3]) }

fn map(bytes: usize, now: bool) -> *mut u8 {
    match mmap_anon(bytes, true, now) { Ok(p) => p, Err(_) => { log("printd: out of memory"); exit(1) } }
}

struct Job {
    no: u32,
    uri: PrinterUri,
    name: String,
    user: String,
    format: String,
    how: Options,
    /// The certificate an `ipps://` printer must show.
    pin: Option<[u8; 32]>,
    doc: Doc,
    /// What it takes of the queue's room.
    room: usize,
    tries: u32,
    /// Not before this time (a retry).
    at_ms: u64,
    /// Why the last try failed.
    last: String,
    /// Its printer was asked what it takes, as nothing had been heard from it.
    asked: bool,
}

/// A document: here, or in its file, for the job with that number. While it is read as a picture, two have it.
#[derive(Clone)]
enum Doc { Here(Rc<Vec<u8>>), Long { parts: Rc<RefCell<Parts>>, job: u32, len: u64 } }
impl Doc {
    fn len(&self) -> u64 { match self { Doc::Here(d) => d.len() as u64, Doc::Long { len, .. } => *len } }
    /// All of one that is here.
    fn here(&self) -> &[u8] { match self { Doc::Here(d) => d, Doc::Long { .. } => &[] } }
    fn text(&self) -> &str { core::str::from_utf8(self.here()).unwrap_or("") }
    /// Bytes from `at` on; fewer only at the end. None: they cannot be read any more.
    fn read(&self, at: u64, buf: &mut [u8]) -> Option<usize> {
        let n = self.len().saturating_sub(at).min(buf.len() as u64) as usize;
        let mut done = 0;
        while done < n {
            let here = at + done as u64;
            let k = match self {
                Doc::Here(d) => { buf[..n].copy_from_slice(&d[here as usize..][..n]); n }
                Doc::Long { parts, job, len } => {
                    let mut p = parts.borrow_mut();
                    let part = &p.get(*job, here / PART, *len)?[(here % PART) as usize..];
                    let k = part.len().min(n - done);
                    buf[done..done + k].copy_from_slice(&part[..k]);
                    k
                }
            };
            done += k;
        }
        Some(n)
    }
    /// The next piece to send of what is sent as it is.
    fn piece(&self, at: u64) -> Result<Vec<u8>, String> {
        let mut v = alloc::vec![0u8; self.len().saturating_sub(at).min(PART) as usize];
        self.read(at, &mut v).map(|_| v).ok_or_else(|| GONE.into())
    }
}
impl pictures::Source for Doc { fn read_at(&mut self, off: u64, buf: &mut [u8]) -> Option<usize> { self.read(off, buf) } }

const PART: u64 = ipc::PART_BYTES as u64;
/// The disk was taken out, or its owner's key is gone.
const GONE: &str = "its file cannot be read any more";

/// Parts of long documents: those that were wanted last, the newest at the end, each with its job and its place in memory.
struct Parts { mem: *mut u8, kept: Vec<(u32, u64, usize)> }
impl Parts {
    /// Part `n` of a document of `len` bytes, once the kernel has brought it.
    fn get(&mut self, job: u32, n: u64, len: u64) -> Option<&[u8]> {
        // (The kernel writes there: the pages are there from the start.)
        if self.mem.is_null() { self.mem = map(ipc::PARTS * ipc::PART_BYTES, true); }
        let size = len.saturating_sub(n * PART).min(PART) as usize;
        let slot = match self.kept.iter().position(|k| (k.0, k.1) == (job, n)) {
            Some(i) => self.kept.remove(i).2,
            None => {
                let slot = if self.kept.len() < ipc::PARTS { self.kept.len() } else { self.kept.remove(0).2 };
                put!(want_job, job);
                put!(want_at, n * PART);
                put!(want_len, size as u32);
                put!(want_addr, self.mem as u64 + (slot * ipc::PART_BYTES) as u64);
                fence(Ordering::SeqCst);
                let seq = get!(want_seq).wrapping_add(1);
                put!(want_seq, seq);
                let mut b = [0u8; s::MSG_MAX + 4];
                // (It always answers. What else it says meanwhile is found in the control block.)
                while get!(got_seq) != seq { let _ = msg_recv_wait(&mut b, 20); }
                fence(Ordering::SeqCst);
                if get!(got_bad) != 0 { return None; }
                slot
            }
        };
        self.kept.push((job, n, slot));
        Some(unsafe { core::slice::from_raw_parts(self.mem.add(slot * ipc::PART_BYTES), size) })
    }
}

/// The font of text on paper: the Terminal's, with letters of other scripts. It is read when it is needed.
fn fonts() -> Fonts {
    static MONO: &[u8] = include_bytes!("../../../assets/fonts/JetBrainsMono-Regular-sub.ttf");
    let mut f = Fonts::new(MONO, MONO, MONO);
    f.add_more(Face::Mono, include_bytes!("../../../assets/fonts/JetBrainsMono-Regular-more.ttf"));
    f.add_fallback(gfx::text::Script::Arabic, include_bytes!("../../../assets/fonts/NotoSansArabic-sub.ttf"));
    f.add_fallback(gfx::text::Script::Hebrew, include_bytes!("../../../assets/fonts/NotoSansHebrew-sub.ttf"));
    f
}

/// What is drawn on them.
enum Drawn { Text(Sheets, Fonts), Picture(Photo), Document(Box<Document>) }

/// How pages go out: as the chunks of a request, or as they are to a printer on USB, turned into PCL if it reads that; then
/// what ends the job.
enum Dress { Chunks, Plain { pcl: Option<Pcl>, end: Vec<u8> } }
impl Dress {
    fn put(&mut self, v: Vec<u8>, last: bool) -> Result<Vec<u8>, String> {
        let mut out = Vec::new();
        match self {
            Dress::Chunks => {
                if !v.is_empty() { out = http::chunk(&v); }
                if last { out.extend_from_slice(&http::chunk(&[])); }
            }
            Dress::Plain { pcl, end } => {
                match pcl {
                    None => out = v,
                    Some(p) => {
                        if !p.feed(&v, &mut out) { return Err("its pages cannot be put in the printer's language".into()); }
                        if last { p.end(&mut out); }
                    }
                }
                if last { out.append(end); }
            }
        }
        Ok(out)
    }
}

/// A document on its way as pages.
struct Pages { drawn: Drawn, /// What they are, for the printer.
    format: &'static str, dress: Dress, /// Pieces that went out.
    pieces: u32, over: bool }

/// Something for paper that is being read, a little at a time: it can take seconds, and the kernel's requests go on.
struct Reading { job: Job, can: Can, what: What }
enum What { Picture(Box<(pictures::Job<Doc>, Place)>), Document(Opening) }

/// The answer of a document's reader, if it is there: its two numbers and the text with it.
fn heard(w: &Worker, asked: u64) -> Result<Option<(u32, u32)>, String> {
    let mut text = [0u8; pdfipc::TEXT_MAX];
    match w.answer(&mut text) {
        Ok(Some((a, _))) => match a.state {
            pdfipc::DONE => Ok(Some((a.a, a.b))),
            pdfipc::LOCKED => Err("it is locked with a password".into()),
            pdfipc::UNKNOWN_LOCK => Err("it is locked in a way that is not known here".into()),
            _ => Err("it is not a PDF document, or it is damaged".into()),
        },
        Ok(None) if uptime_ms().saturating_sub(asked) > DRAW_MS => Err("reading it takes too long".into()),
        Ok(None) => Ok(None),
        Err(_) => Err("it broke the program that reads documents".into()),
    }
}

/// A PDF document on its way into a process that reads it, until the sizes of its pages are known.
struct Opening { w: Worker, op: u32, asked: u64, sent: u64, pages: usize, sizes: Vec<(f32, f32)> }
impl Opening {
    fn new(len: u64) -> Result<Opening, s::Errno> {
        let mut o = Opening { w: Worker::start()?, op: 0, asked: 0, sent: 0, pages: 0, sizes: Vec::new() };
        o.ask(Ask { op: pdfipc::NEW, a: len as u32, ..Ask::default() });
        Ok(o)
    }
    /// (What does not go out is noticed when no answer comes: the reader is gone then.)
    fn ask(&mut self, q: Ask) { self.op = q.op; self.asked = uptime_ms(); let _ = self.w.ask(q, ""); }
    /// Goes on. True once everything is there.
    fn step(&mut self, doc: &Doc) -> Result<bool, String> {
        let Some((n, _)) = heard(&self.w, self.asked)? else { return Ok(false) };
        match self.op {
            pdfipc::OPEN => { self.pages = n as usize; self.ask(Ask { op: pdfipc::SIZES, ..Ask::default() }); }
            pdfipc::SIZES => {
                let mut b = alloc::vec![0u8; n as usize * 8];
                if !self.w.take(0, &mut b) { return Err("the program that reads documents does not answer as it should".into()); }
                let f = |b: &[u8]| f32::from_le_bytes([b[0], b[1], b[2], b[3]]);
                self.sizes.extend(b.chunks_exact(8).map(|b| (f(b), f(&b[4..]))));
                if n == 0 || self.sizes.len() >= self.pages { return Ok(true); }
                self.ask(Ask { op: pdfipc::SIZES, a: self.sizes.len() as u32, ..Ask::default() });
            }
            _ if self.sent < doc.len() => {
                let part = doc.piece(self.sent)?;
                self.w.put(0, &part);
                self.ask(Ask { op: pdfipc::PART, a: self.sent as u32, c: part.len() as u32, ..Ask::default() });
                self.sent += part.len() as u64;
            }
            _ => self.ask(Ask { op: pdfipc::OPEN, ..Ask::default() }),
        }
        Ok(false)
    }
}

/// A PDF document on its way to a printer. `asked`: since when a strip is waited for.
struct Document { leaves: Leaves, w: Worker, asked: Option<u64>, px: Vec<u8> }
impl Document {
    /// Goes on: what is new is added to `out`. None: a strip is still being drawn; false: that was all.
    fn more(&mut self, out: &mut Vec<u8>) -> Result<Option<bool>, String> {
        if let Some(asked) = self.asked {
            let Some((w, h)) = heard(&self.w, asked)? else { return Ok(None) };
            self.asked = None;
            self.px.resize((w as usize * h as usize * 4).min(pdfipc::DATA_BYTES), 0);
            if !self.w.take(0, &mut self.px) || !self.leaves.give(&self.px, out) { return Err("a page of it cannot be drawn".into()); }
        }
        let Some(s) = self.leaves.next(pdfipc::DATA_BYTES / 4, out) else { return Ok(Some(false)) };
        let k = s.k.to_bits();
        let _ = self.w.ask(Ask { op: pdfipc::DRAW, a: s.page as u32, b: k, c: k, x: s.x, y: s.y, w: s.w, h: s.h, ..Ask::default() }, "");
        self.asked = Some(uptime_ms());
        Ok(Some(true))
    }
}

/// So long at a time.
const READ_MS: u64 = 20;

impl Pages {
    fn new(drawn: Drawn, how: Raster) -> Pages { Pages { drawn, format: how.format(), dress: Dress::Chunks, pieces: 0, over: false } }
    fn printed(&self) -> usize { match &self.drawn { Drawn::Text(s, _) => s.printed(), Drawn::Picture(p) => p.printed(), Drawn::Document(d) => d.leaves.printed() } }
    /// For the log: how many pages of how many, on what paper, how fine.
    fn about(&self) -> String {
        let (n, all, paper, dpi) = match &self.drawn { Drawn::Text(s, _) => (s.printed(), s.pages(), s.paper(), s.dpi()), Drawn::Picture(p) => (p.printed(), 1, p.paper(), p.dpi()), Drawn::Document(d) => (d.leaves.printed(), d.leaves.pages(), d.leaves.paper(), d.leaves.dpi()) };
        format!("{} of {} on {}, {} dots per inch", n, all, paper, dpi)
    }
    /// The next piece of the request, and after the last one its end; then nothing. Nothing comes either while it is drawn.
    fn next(&mut self, text: &str) -> Result<Option<Vec<u8>>, String> {
        if self.over { return Ok(None); }
        let mut v = Vec::new();
        self.over = !match &mut self.drawn {
            Drawn::Text(s, f) => s.more(f, text, &mut v),
            Drawn::Picture(p) => p.more(&mut v),
            Drawn::Document(d) => match d.more(&mut v)? { Some(more) => more, None => return Ok(None) },
        };
        self.pieces += 1;
        self.dress.put(v, self.over).map(Some)
    }
}

/// What of a request goes out after its start: pages as they are drawn, or a document as it is, from there on, and then these
/// bytes.
enum Rest { Pages(Pages), Itself(Doc, u64, Vec<u8>) }
impl Rest {
    /// The next piece, or nothing: all went out, or the next one is still being drawn.
    fn next(&mut self, doc: &Doc) -> Result<Option<Vec<u8>>, String> {
        match self {
            Rest::Pages(p) => p.next(doc.text()),
            Rest::Itself(d, at, end) if *at < d.len() => {
                let mut v = d.piece(*at)?;
                *at += v.len() as u64;
                if *at >= d.len() { v.append(end); }
                Ok(Some(v))
            }
            Rest::Itself(..) => Ok(None),
        }
    }
    fn over(&self) -> bool { match self { Rest::Pages(p) => p.over, Rest::Itself(d, at, _) => *at >= d.len() } }
    /// The printer has some of it, and may have begun to print: another try could print pages twice.
    fn begun(&self) -> bool { matches!(self, Rest::Pages(p) if p.pieces > 1) }
    /// The time that is allowed for all of it, on top of that for one request: a slow printer prints meanwhile.
    fn takes_ms(&self) -> u64 { match self { Rest::Pages(p) => p.printed() as u64 * 5_000, Rest::Itself(d, ..) => d.len() / 64 } }
    /// What draws or reads the next piece, if that is another process.
    fn worker(&self) -> Option<&Document> { match self { Rest::Pages(Pages { drawn: Drawn::Document(d), .. }) => Some(d), _ => None } }
}

/// A job that is done, in the status.
struct Done { no: u32, name: String, user: String, uri: String, result: String }

enum Work { Print(Job), Check(Check) }

/// A printer to be asked what it is, and the certificate trusted for it.
struct Check { uri: PrinterUri, pin: Option<[u8; 32]> }

impl Work {
    fn to(&self) -> &PrinterUri { match self { Work::Check(c) => &c.uri, Work::Print(j) => &j.uri } }
}

fn hex(b: &[u8; 32]) -> String { b.iter().map(|x| format!("{:02x}", x)).collect() }
fn unhex(s: &str) -> Option<[u8; 32]> {
    if s.len() != 64 || !s.is_ascii() { return None; }
    let mut b = [0u8; 32];
    for (i, x) in b.iter_mut().enumerate() { *x = u8::from_str_radix(&s[2 * i..2 * i + 2], 16).ok()?; }
    Some(b)
}

/// The way to a printer: a connection, or a line to it on USB.
enum Wire { Net(NetConn), Usb(UsbLine) }
impl Wire {
    /// Sends what it takes of `out` from `sent` on: so many bytes.
    fn send(&mut self, out: &mut Vec<u8>, sent: usize) -> Result<usize, String> {
        match self {
            // Past the start, the room it needs is taken from what went out before.
            Wire::Net(c) => if sent < NET_SEND_ROOM { net_send(*c, &out[sent..]) } else { net_send_placed(*c, out, sent) }.map_err(|e| format!("the connection failed ({})", e.text())),
            Wire::Usb(l) => l.send(&out[sent..]),
        }
    }
    /// What came since: so many bytes, and whether that was the last.
    fn recv(&mut self, got: &mut Vec<u8>) -> Result<(usize, bool), String> {
        match self {
            Wire::Net(c) => {
                let mut buf = [0u8; NET_PIECE];
                let (k, st) = net_recv(*c, &mut buf).map_err(|e| format!("the connection failed ({})", e.text()))?;
                got.extend_from_slice(&buf[..k]);
                Ok((k, matches!(st, NetState::Eof | NetState::Closed)))
            }
            Wire::Usb(l) => Ok((l.recv(got)?, false)),
        }
    }
    /// `done`: all was said and answered.
    fn close(self, done: bool) { match self { Wire::Net(c) => { let _ = net_close(c); } Wire::Usb(l) => l.close(done) } }
    /// Waits a little for it: for what comes, and if there is more to send for room.
    fn wait(&self, more: bool) {
        match self {
            Wire::Net(c) => { let mut r = [NetReady { conn: *c, read: false, write: false, gone: false }; 1]; let _ = net_wait(&[*c], true, more, 50, &mut r); }
            Wire::Usb(l) => { let _ = chan_wait(&[s::WAIT_MAILBOX, l.handle()], if more { 10 } else { 50 }); }
        }
    }
}

/// One request on its way: the connection, what is still to send, what came back.
struct Xfer { wire: Wire, out: Vec<u8>, sent: usize, got: Vec<u8>, since: u64, limit: u64, /// The printer was in need of something.
    waited: bool, work: Work, rest: Option<Rest> }

/// How a request ended: with an answer (HTTP's number and the body), or a printer on USB took all of it.
enum End { Answer(u16, Vec<u8>), Taken }

impl Xfer {
    /// Whether another try can do no harm: the printer has not begun with the pages. One that prints what it is sent begins at
    /// once.
    fn again(&self) -> bool { !self.rest.as_ref().is_some_and(Rest::begun) && !matches!(&self.wire, Wire::Usb(l) if l.plain && l.went) }

    /// What the printer waits for, if it says so.
    fn trouble(&self) -> &'static str { if let Wire::Usb(l) = &self.wire { l.trouble() } else { "" } }

    /// Moves it along. An error comes with whether another try is worth it.
    fn go(&mut self, now: u64) -> Result<Option<End>, (String, bool)> {
        // (Somebody was there: it has its time from now on.)
        let waits = !self.trouble().is_empty();
        if core::mem::replace(&mut self.waited, waits) && !waits { self.since = now; }
        let limit = if self.waited { HELP_MS } else { self.limit };
        if now.saturating_sub(self.since) > limit { return Err(if self.trouble().is_empty() { (format!("no answer within {} s", limit / 1000), true) } else { (self.trouble().into(), false) }); }
        // Its next piece, once it took the last one. (One piece a time: the kernel's requests are not kept waiting.)
        if self.sent == self.out.len() {
            if let (Some(p), Work::Print(j)) = (self.rest.as_mut(), &self.work) {
                match p.next(&j.doc) {
                    Ok(Some(piece)) => (self.out, self.sent, self.since) = (piece, 0, now),
                    Ok(None) => {}
                    Err(why) => return Err((why, false)),
                }
            }
        }
        while self.sent < self.out.len() {
            match self.wire.send(&mut self.out, self.sent).map_err(|e| (e, true))? { 0 => break, k => self.sent += k }
            // (A slow printer on USB takes it as it prints.)
            if let Wire::Usb(_) = self.wire { self.since = now; }
        }
        if let Wire::Usb(l) = &mut self.wire {
            if l.plain && self.sent == self.out.len() && self.rest.as_ref().is_none_or(Rest::over) && l.took_all().map_err(|e| (e, true))? { return Ok(Some(End::Taken)); }
        }
        loop {
            let (k, closed) = self.wire.recv(&mut self.got).map_err(|e| (e, true))?;
            if closed && self.sent < self.out.len() && self.got.is_empty() { return Err(("the printer did not take the connection".into(), true)); }
            match http::answer(&self.got, closed) {
                http::Answer::Done(code, body) => return Ok(Some(End::Answer(code, body))),
                http::Answer::Bad => return Err(("the printer's answer is not HTTP".into(), false)),
                http::Answer::Partial if closed => return Err(("the printer closed the connection early".into(), true)),
                http::Answer::Partial => if k == 0 { return Ok(None) },
            }
        }
    }
}

/// A question to the network on its way: printers, or the address of the printer `work` is for.
struct Search { conn: NetConn, ask: mdns::Finder, since: u64, asked: usize, work: Option<Work> }

struct Printd {
    queue: VecDeque<Job>,
    checks: VecDeque<Check>,
    done: VecDeque<Done>,
    /// What was heard from each, and what it can do once it said so.
    printers: Vec<(String, String, Option<Can>)>,
    /// The certificates `ipps://` printers showed last, by address.
    certs: Vec<(String, String)>,
    xfer: Option<Xfer>,
    reading: Option<Reading>,
    /// What was read last, for the job with that number, and what is asked of the printer for it.
    ready: Option<(u32, Drawn, Options)>,
    /// A search was asked for and has not started.
    find: bool,
    search: Option<Search>,
    /// What the last search found, once one was made.
    found: Option<Vec<mdns::Found>>,
    /// The printers on USB, and the count of the kernel's table they are from.
    usb: Vec<Dev>,
    usb_gen: u32,
    /// What the printer that prints now waits for, as the status has it.
    trouble: &'static str,
    /// Addresses of `.local` names, each until a time.
    names: Vec<(String, [u8; 4], u64)>,
    queued_bytes: usize,
    /// Parts of long documents, and the jobs that have one: the kernel holds their files as long as they stand here.
    parts: Rc<RefCell<Parts>>,
    long: Vec<u32>,
    request_id: u32,
}

/// The status line of a finished job, and of the jobs in the queue.
fn short(name: &str) -> &str { let mut e = name.len().min(40); while !name.is_char_boundary(e) { e -= 1; } &name[..e] }

impl Printd {
    fn status(&self) {
        let mut t = String::from("Print service (printd)\n");
        if self.queue.is_empty() && self.done.is_empty() && self.reading.is_none() && self.xfer.as_ref().is_none_or(|x| matches!(x.work, Work::Check(_))) { t.push_str("  no jobs\n"); }
        if let Some(Xfer { work: Work::Print(j), .. }) = self.xfer.as_ref() {
            t.push_str(&format!("  job {}  {}  {}  -> {}  sending ({} bytes, try {} of {}){}{}\n", j.no, short(&j.name), j.user, j.uri.text(), j.doc.len(), j.tries + 1, TRIES, if self.trouble.is_empty() { "" } else { ": " }, self.trouble));
        }
        if let Some(Reading { job: j, .. }) = &self.reading { t.push_str(&format!("  job {}  {}  {}  -> {}  drawing its page\n", j.no, short(&j.name), j.user, j.uri.text())); }
        for j in &self.queue {
            let why = if j.last.is_empty() { String::new() } else { format!(": {}", j.last) };
            t.push_str(&format!("  job {}  {}  {}  -> {}  waiting (try {} of {}){}\n", j.no, short(&j.name), j.user, j.uri.text(), j.tries + 1, TRIES, why));
        }
        for d in self.done.iter().rev() { t.push_str(&format!("  job {}  {}  {}  -> {}  {}\n", d.no, short(&d.name), d.user, d.uri, d.result)); }
        for (u, p, can) in &self.printers {
            t.push_str(&format!("  printer {}: {}\n", u, p));
            if let Some(c) = can { t.push_str(&format!("  can {} {}\n", u, c.text())); }
        }
        for (u, c) in &self.certs { t.push_str(&format!("  certificate {} {}\n", u, c)); }
        // Those on USB are there without a search.
        let net = self.found.as_deref().unwrap_or(&[]);
        if self.found.is_some() && net.is_empty() { t.push_str("  found no printers on the network\n"); }
        let near = net.iter().map(|f| (f.name.as_str(), f.model.as_str(), &f.uri)).chain(self.usb.iter().map(|u| (u.name.as_str(), "", &u.uri)));
        for (i, (name, model, uri)) in near.enumerate() {
            t.push_str(&format!("  found {}: {}  {}{}\n", i + 1, name, if model.is_empty() { String::new() } else { format!("({})  ", model) }, uri.text()));
        }
        if self.find || self.search.as_ref().is_some_and(|s| s.work.is_none()) { t.push_str("  looking for printers on the network\n"); }
        // Whole lines: half an address is another one.
        let b = t.as_bytes();
        let n = if b.len() <= ipc::STATUS_BYTES { b.len() } else { b[..ipc::STATUS_BYTES].iter().rposition(|&c| c == b'\n').map_or(0, |e| e + 1) };
        put!(status_gen, get!(status_gen).wrapping_add(1) | 1);
        fence(Ordering::SeqCst);
        unsafe { core::ptr::copy_nonoverlapping(b.as_ptr(), addr_of_mut!((*ctl()).status) as *mut u8, n) };
        put!(status_len, n as u32);
        fence(Ordering::SeqCst);
        put!(status_gen, get!(status_gen).wrapping_add(1) & !1);
    }

    fn finish(&mut self, j: Job, result: String, ok: bool) {
        if ok { put!(printed, get!(printed).wrapping_add(1)); } else { put!(failed, get!(failed).wrapping_add(1)); }
        self.queued_bytes = self.queued_bytes.saturating_sub(j.room);
        if self.ready.as_ref().is_some_and(|r| r.0 == j.no) { self.ready = None; }
        self.long.retain(|&n| n != j.no);
        self.tell_long();
        self.done.push_back(Done { no: j.no, name: j.name, user: j.user, uri: j.uri.text(), result });
        while self.done.len() > DONE_KEPT { self.done.pop_front(); }
    }

    fn tell_long(&self) {
        let mut l = [0u32; ipc::LONG_JOBS];
        for (l, n) in l.iter_mut().zip(&self.long) { *l = *n; }
        put!(long_jobs, l);
    }

    /// A request from the kernel.
    fn post(&mut self) {
        let seq = get!(post_seq);
        if seq == get!(taken_seq) { return; }
        let (kind, long, len) = (get!(post_kind), get!(post_long) != 0, get!(post_len));
        let tl = get!(post_text_len) as usize;
        if tl > ipc::POST_TEXT { log("[warn] print: oversized request refused"); put!(taken_seq, seq); return; }
        let mut raw = [0u8; ipc::POST_TEXT];
        unsafe { core::ptr::copy_nonoverlapping(addr_of!((*ctl()).post_text) as *const u8, raw.as_mut_ptr(), tl) };
        let Ok(text) = core::str::from_utf8(&raw[..tl]) else { put!(taken_seq, seq); return; };
        if !ipc::valid_post(kind, text, len as u64, long) {
            log("[warn] print: malformed request refused");
            put!(taken_seq, seq);
            return;
        }
        // What of it is in the buffer.
        let here = if long { 0 } else { len as usize };
        let mut lines = text.split('\n');
        let first = lines.next().unwrap_or("");
        match kind {
            ipc::POST_PRINT => {
                let (name, user, format) = (lines.next().unwrap_or("document"), lines.next().unwrap_or(""), lines.next().unwrap_or("application/octet-stream"));
                let pin = lines.next().and_then(unhex);
                let how = Options::parse(lines.next().unwrap_or(""));
                put!(jobs, get!(jobs).wrapping_add(1));
                match PrinterUri::parse(first) {
                    None => { log(&format!("[fail] print: job {}: {:?} is not a printer address", seq, first)); self.failed_now(seq, name, user, first, "not a printer address"); }
                    Some(_) if how.is_none() => { log(&format!("[fail] print: job {}: what was chosen for it does not read", seq)); self.failed_now(seq, name, user, first, "what was chosen for it does not read"); }
                    Some(_) if self.queued_bytes.saturating_add(here) > QUEUE_BYTES || long && self.long.len() >= ipc::LONG_JOBS
                        || self.queue.len() + usize::from(self.reading.is_some()) + usize::from(self.xfer.as_ref().is_some_and(|x| matches!(x.work, Work::Print(_)))) >= QUEUE_JOBS => {
                        log(&format!("[fail] print: job {}: the queue is full ({} bytes waiting)", seq, self.queued_bytes));
                        self.failed_now(seq, name, user, first, "refused: the queue is full");
                    }
                    Some(uri) => {
                        let buf = get!(buf_addr) as *const u8;
                        let doc = if long {
                            self.long.push(seq);
                            self.tell_long();
                            Doc::Long { parts: self.parts.clone(), job: seq, len: len as u64 }
                        } else { Doc::Here(Rc::new(unsafe { core::slice::from_raw_parts(buf, here) }.to_vec())) };
                        self.queued_bytes += here;
                        let how = how.unwrap_or_default();
                        let chosen = how.text();
                        log(&format!("[ ok ] print: job {} ({} bytes, {}) queued for {}{}{}", seq, doc.len(), format, uri.text(), if chosen.is_empty() { "" } else { ": " }, chosen));
                        self.queue.push_back(Job { no: seq, uri, name: name.into(), user: user.into(), format: format.into(), how, pin, room: here, doc, tries: 0, at_ms: 0, last: String::new(), asked: false });
                    }
                }
            }
            ipc::POST_CHECK => match PrinterUri::parse(first) {
                Some(uri) if self.checks.len() < CHECKS_MAX => self.checks.push_back(Check { uri, pin: lines.next().and_then(unhex) }),
                Some(_) => log("[warn] print: the printer check queue is full"),
                None => log(&format!("[fail] print: {:?} is not a printer address", first)),
            },
            ipc::POST_CANCEL => {
                let no = first.trim().parse::<u32>().unwrap_or(0);
                if self.reading.as_ref().is_some_and(|r| r.job.no == no) { if let Some(r) = self.reading.take() { self.queue.push_front(r.job); } }
                if matches!(&self.xfer, Some(Xfer { work: Work::Print(j), .. }) if j.no == no) {
                    // (The printer keeps what it has of it, or forgets it.)
                    if let Some(Xfer { wire, work: Work::Print(j), .. }) = self.xfer.take() { wire.close(false); self.trouble = ""; log(&format!("[ ok ] print: job {} canceled while it was sent", no)); self.finish(j, String::from("canceled"), false); }
                } else { match self.queue.iter().position(|j| j.no == no) {
                    Some(i) => { let j = self.queue.remove(i).unwrap(); log(&format!("[ ok ] print: job {} canceled before it was sent", no)); self.finish(j, String::from("canceled"), false); }
                    None => log(&format!("[warn] print: job {} is not waiting (done or unknown); nothing canceled", no)),
                } }
            }
            ipc::POST_FIND => self.find = true,
            _ => {}
        }
        fence(Ordering::SeqCst);
        put!(taken_seq, seq);
        self.status();
    }

    fn failed_now(&mut self, no: u32, name: &str, user: &str, uri: &str, why: &str) {
        put!(failed, get!(failed).wrapping_add(1));
        self.done.push_back(Done { no, name: name.into(), user: user.into(), uri: uri.into(), result: format!("failed: {}", why) });
        while self.done.len() > DONE_KEPT { self.done.pop_front(); }
    }

    /// Starts the next request if none is on its way: the first job whose time has come, then a check (a printer that is
    /// gone would keep the jobs waiting).
    fn start(&mut self, now: u64) {
        if self.xfer.is_some() || self.search.is_some() || self.reading.is_some() { return; }
        if core::mem::take(&mut self.find) { return self.look(None, now); }
        let work = if let Some(i) = self.queue.iter().position(|j| j.at_ms <= now) {
                let mut j = self.queue.remove(i).unwrap();
                if drawable(&j.format) && !j.asked && self.can(&j.uri).is_none() {
                    // Whether it takes such a document has to be known first.
                    j.asked = true;
                    let c = Check { uri: j.uri.clone(), pin: j.pin };
                    self.queue.push_front(j);
                    Work::Check(c)
                } else {
                    let can = self.can(&j.uri).filter(|c| j.format != "text/plain" && c.drawn(&j.format)).cloned();
                    match can {
                        Some(can) if self.ready.as_ref().is_none_or(|r| r.0 != j.no) => return self.read(j, can, now),
                        _ => Work::Print(j),
                    }
                }
            }
            else if let Some(u) = self.checks.pop_front() { Work::Check(u) }
            else { return };
        let uri = work.to();
        if uri.way.usb() { return self.start_usb(work, now); }
        let host = if mdns::is_local(&uri.host) {
            self.names.retain(|n| n.2 > now);
            match self.names.iter().find(|n| n.0.eq_ignore_ascii_case(&uri.host)) { Some(n) => dotted(n.1), None => return self.look(Some(work), now) }
        } else { uri.host.clone() };
        self.request_id = self.request_id.wrapping_add(1).max(1);
        let id = self.request_id;
        let mut work = work;
        let (uri, (out, rest, limit)) = (work.to().clone(), match self.request(&mut work, id) { Ok(r) => r, Err(why) => return self.fail(work, why, false, now) });
        match net_open("tcp", &host, uri.port) {
            Ok(conn) if uri.tls() => return self.over_tls(conn, &uri, out, rest, now + limit, work),
            Ok(conn) => self.xfer = Some(Xfer { wire: Wire::Net(conn), out, sent: 0, got: Vec::new(), since: now, limit, waited: false, work, rest }),
            Err(e) => self.fail(work, format!("no connection to {}:{} ({})", uri.host, uri.port, e.text()), true, now),
        }
        self.status();
    }

    /// The request for `work`, in IPP: its start, what comes after it, and how long an answer may take.
    fn request(&mut self, work: &mut Work, id: u32) -> Result<(Vec<u8>, Option<Rest>, u64), String> {
        let uri = work.to().clone();
        let ((host, port), path, asked) = (uri.site(), &uri.path, uri.asked());
        let j = match work {
            Work::Check(_) => return Ok((http::post(host, port, path, &ipp::get_printer_attributes(id, &asked, "print")), None, CHECK_MS)),
            Work::Print(j) => j,
        };
        if let Some((p, how)) = self.pages(j)? {
            let mut out = http::post_in_pieces(host, port, path);
            out.extend_from_slice(&http::chunk(&ipp::print_job(id, &asked, &j.user, &j.name, p.format, &how, &[])));
            return Ok((out, Some(Rest::Pages(p)), PAGES_MS));
        }
        let start = ipp::print_job(id, &asked, &j.user, &j.name, &j.format, &j.how, j.doc.here());
        Ok(match &j.doc {
            Doc::Here(_) => (http::post(host, port, path, &start), None, JOB_MS),
            Doc::Long { len, .. } => {
                let mut out = http::post_start(host, port, path, start.len() as u64 + len);
                out.extend_from_slice(&start);
                (out, Some(Rest::Itself(j.doc.clone(), 0, Vec::new())), PAGES_MS)
            }
        })
    }

    /// The document as pages that are drawn here, with what is asked of the printer then, if it does not read it.
    fn pages(&mut self, j: &mut Job) -> Result<Option<(Pages, Options)>, String> {
        let Some(can) = self.can(&j.uri).filter(|c| c.drawn(&j.format)).cloned() else { return Ok(None) };
        let (p, how) = match self.ready.take().filter(|r| r.0 == j.no) { Some(r) => (Pages::new(r.1, can.raster.ok_or("it takes no pages")?), r.2), None => draw(j, &can)? };
        log(&format!("[ ok ] print: job {} goes as pages that are drawn here: {}", j.no, p.about()));
        Ok(Some((p, how)))
    }

    /// The same as `start` for a printer on USB.
    fn start_usb(&mut self, mut work: Work, now: u64) {
        let uri = work.to().clone();
        let Some((no, reads)) = self.usb.iter().find(|u| u.uri == uri).map(|u| (u.no, u.reads.clone())) else { return self.fail(work, String::from("it is not plugged in, or switched off"), true, now) };
        let made = if uri.way == Way::Usb {
            let p = Plain::of(&reads);
            let Work::Print(j) = &mut work else { self.tell_usb(); return self.status() };
            match self.pages(j) {
                Ok(Some((mut pages, _))) => {
                    let (out, end) = p.around_pages();
                    pages.dress = Dress::Plain { pcl: p.pcl.then(Pcl::default), end };
                    Ok((out, Some(Rest::Pages(pages)), PAGES_MS))
                }
                Ok(None) => match p.around(&j.format, &j.how) {
                    Some((out, end)) => Ok((out, Some(Rest::Itself(j.doc.clone(), 0, end)), PAGES_MS)),
                    None if reads.is_empty() => Err(String::from("the printer does not say what it reads")),
                    None => Err(format!("the printer does not read that ({}), only {}", j.format, reads)),
                },
                Err(why) => Err(why),
            }
        } else {
            self.request_id = self.request_id.wrapping_add(1).max(1);
            let id = self.request_id;
            self.request(&mut work, id)
        };
        let (out, rest, limit) = match made { Ok(m) => m, Err(why) => return self.fail(work, why, false, now) };
        match UsbLine::open(no, uri.way == Way::Usb) {
            Some(l) => self.xfer = Some(Xfer { wire: Wire::Usb(l), out, sent: 0, got: Vec::new(), since: now, limit, waited: false, work, rest }),
            None => return self.fail(work, String::from("its USB driver does not answer"), true, now),
        }
        self.status();
    }

    /// Takes over which printers are on USB.
    fn plugged(&mut self) {
        let gen = get!(usb_gen);
        if gen == self.usb_gen { return; }
        self.usb_gen = gen;
        fence(Ordering::SeqCst);
        let now = usbline::devices();
        for u in now.iter().filter(|u| !self.usb.iter().any(|v| v.no == u.no)) { log(&format!("[ ok ] print: {} is on USB: {}", u.name, u.uri.text())); }
        for u in self.usb.iter().filter(|u| !now.iter().any(|v| v.uri == u.uri)) {
            log(&format!("[ ok ] print: {} is gone from USB", u.uri.text()));
            // (What it can do stays known.)
            if let Some(p) = self.printers.iter_mut().find(|p| p.0 == u.uri.text()) { p.1 = String::from("not plugged in, or switched off"); }
        }
        // One that speaks IPP is asked what it is when it comes back; jobs that wait for one go on.
        for u in now.iter().filter(|u| u.uri.way == Way::IppUsb && !self.usb.iter().any(|v| v.no == u.no)) {
            if self.printers.iter().any(|p| p.0 == u.uri.text()) { self.checks.push_back(Check { uri: u.uri.clone(), pin: None }); }
        }
        for j in self.queue.iter_mut().filter(|j| now.iter().any(|u| u.uri == j.uri)) { j.at_ms = 0; }
        self.usb = now;
        self.tell_usb();
        self.status();
    }

    /// What is known of the printers on USB that are not asked: they said it when they were plugged in.
    fn tell_usb(&mut self) {
        let all: Vec<_> = self.usb.iter().filter(|u| u.uri.way == Way::Usb).map(|u| {
            let can = Plain::of(&u.reads).can;
            let what = if u.reads.is_empty() { String::from("it does not say what it reads") } else if can.raster.is_none() && !can.pdf { format!("it reads nothing that is known here, only {}", u.reads) } else { format!("ready, reads {}", u.reads) };
            (u.uri.text(), format!("{}, {}", short(&u.name), what), can)
        }).collect();
        for (u, what, can) in all { self.heard(u, what, Some(can)); }
    }

    /// Begins to read a picture or a document for a printer that does not take it.
    fn read(&mut self, j: Job, can: Can, now: u64) {
        if j.format == "application/pdf" {
            if j.doc.len() > pdfipc::FILE_MAX { return self.fail(Work::Print(j), format!("the printer cannot read PDF, and pages are drawn here only of documents up to {} MiB", pdfipc::FILE_MAX >> 20), false, now); }
            match Opening::new(j.doc.len()) {
                Ok(o) => { self.reading = Some(Reading { job: j, can, what: What::Document(o) }); self.status(); }
                Err(e) => self.fail(Work::Print(j), format!("the program that reads documents did not start ({})", e.text()), true, now),
            }
            return;
        }
        let begun = (|| {
            let raster = can.raster.ok_or("it takes no pages")?;
            let i = pictures::look(j.doc.clone()).map_err(|e| e.text())?;
            let place = Photo::place(&i, &j.how, raster, can.papers.first().map(|p| p.as_str()))?;
            // (Paper is white.)
            Ok::<_, String>((pictures::Job::new(j.doc.clone(), 0xFF_FFFF, |i| place.want(i)).map_err(|e| e.text())?, place))
        })();
        match begun {
            Ok((pic, place)) => { self.reading = Some(Reading { job: j, can, what: What::Picture(Box::new((pic, place))) }); self.status(); }
            Err(why) => self.fail(Work::Print(j), why, false, now),
        }
    }

    /// Reads on; true while there is more to read.
    fn reading(&mut self, now: u64) -> bool {
        let Some(r) = self.reading.as_mut() else { return false };
        let done = match &mut r.what {
            What::Picture(p) => loop {
                match p.0.step() { Ok(false) if uptime_ms().saturating_sub(now) < READ_MS => {} e => break e.map_err(|e| String::from(e.text())) }
            },
            What::Document(o) => o.step(&r.job.doc),
        };
        if done == Ok(false) { return true; }
        let Some(Reading { job, can, what }) = self.reading.take() else { return false };
        let made = done.and_then(|_| {
            let raster = can.raster.ok_or("it takes no pages")?;
            let first = can.papers.first().map(|p| p.as_str());
            let mut how = job.how.clone();
            let (drawn, paper) = match what {
                What::Picture(p) => {
                    let (pic, place) = *p;
                    // Half a picture is a wasted sheet.
                    if pic.damaged() { return Err(String::from(pictures::Why::Damaged.text())); }
                    let photo = Photo::new(OnPage::new(pic, place), &job.how, raster, first)?;
                    // (Every copy is a sheet of its own.)
                    how.sides = can.two_sided.then_some(Sides::One);
                    let paper = String::from(photo.paper());
                    (Drawn::Picture(photo), paper)
                }
                What::Document(o) => {
                    if how.sides.is_none() && can.two_sided { how.sides = Some(can.sides); }
                    let leaves = Leaves::new(o.sizes, &how, raster, first, pdfipc::side)?;
                    let paper = String::from(leaves.paper());
                    (Drawn::Document(Box::new(Document { leaves, w: o.w, asked: None, px: Vec::new() })), paper)
                }
            };
            if can.papers.contains(&paper) { how.paper = paper; }
            // Which pages, and how often, is seen to here.
            (how.copies, how.pages) = (1, Vec::new());
            Ok((drawn, how))
        });
        match made {
            Ok((drawn, how)) => { self.ready = Some((job.no, drawn, how)); self.queue.push_front(job); }
            Err(why) => self.fail(Work::Print(job), why, false, now),
        }
        false
    }

    /// A request to an `ipps://` printer, whole: the queue waits for it (for `until` at most). A document goes only
    /// to the certificate trusted for that printer.
    fn over_tls(&mut self, conn: NetConn, uri: &PrinterUri, out: Vec<u8>, mut rest: Option<Rest>, until: u64, work: Work) {
        let pin = match &work { Work::Print(j) => j.pin, Work::Check(c) => c.pin };
        let now = uptime_ms();
        if pin.is_none() && matches!(work, Work::Print(_)) {
            let _ = net_close(conn);
            return self.fail(work, String::from("no certificate is trusted for this printer"), false, now);
        }
        let mut met = pintls::Met::default();
        let doc = match &work { Work::Print(j) => j.doc.clone(), Work::Check(_) => Doc::Here(Rc::default()) };
        let time = (until + rest.as_ref().map_or(0, Rest::takes_ms), PAGES_MS);
        let mut first = Some(out);
        let next = || {
            if let Some(f) = first.take() { return Ok(Some(f)); }
            let Some(p) = rest.as_mut() else { return Ok(None) };
            loop {
                match p.next(&doc)? {
                    // Still being drawn.
                    None if !p.over() => if let Some(d) = p.worker() { let _ = chan_wait(&[d.w.handle()], 1000); },
                    r => return Ok(r),
                }
            }
        };
        let r = pintls::exchange(conn, &uri.host, pin, next, time, &mut met, |got, closed| match http::answer(got, closed) {
            http::Answer::Partial => None,
            a => Some(a),
        });
        let _ = net_close(conn);
        if let Some(s) = met.print {
            let (u, s) = (uri.text(), hex(&s));
            self.certs.retain(|c| c.0 != u);
            self.certs.push((u, s));
            if self.certs.len() > HEARD_KEPT { self.certs.remove(0); }
        }
        let now = uptime_ms();
        match r {
            Ok(http::Answer::Done(code, body)) => {
                if let Some(s) = met.print { log(&format!("[ ok ] print: {}: {}, certificate {}{}", uri.text(), met.version, hex(&s), if pin.is_some() { " (the trusted one)" } else { ", not trusted yet" })); }
                self.answered(work, code, body, now)
            }
            Ok(_) => self.fail(work, String::from("the printer's answer is not HTTP"), false, now),
            Err(f) => self.fail(work, f.why, f.again && !rest.is_some_and(|p| p.begun()), now),
        }
    }

    /// Asks the network: for printers, or for the address of the printer `work` is for.
    fn look(&mut self, work: Option<Work>, now: u64) {
        let mut id = [0u8; 2];
        let _ = random(&mut id);
        let id = u16::from_le_bytes(id);
        let ask = match &work {
            None => mdns::Finder::printers(id),
            Some(w) => mdns::Finder::host(id, &w.to().host),
        };
        match net_open("udp", mdns::GROUP, mdns::PORT) {
            Ok(conn) => self.search = Some(Search { conn, ask, since: now, asked: 0, work }),
            Err(e) => match work {
                Some(w) => return self.fail(w, format!("the network cannot be asked for its address ({})", e.text()), true, now),
                None => { log(&format!("[warn] print: the network cannot be asked for printers ({})", e.text())); self.found = Some(Vec::new()); }
            },
        }
        self.status();
    }

    /// Moves a search along; true while one is on its way.
    fn listen(&mut self, now: u64) -> bool {
        let Some(s) = self.search.as_mut() else { return false };
        let age = now.saturating_sub(s.since);
        if s.asked < ASK_AT_MS.len() && age >= ASK_AT_MS[s.asked] {
            s.asked += 1;
            if let Some(q) = s.ask.query() { let _ = net_send(s.conn, &q); }
        }
        let mut buf = [0u8; 1500];
        // Bounded: a flood of answers does not keep the queue waiting.
        for _ in 0..32 {
            match net_recv(s.conn, &mut buf) { Ok((k, _)) if k > 0 => { s.ask.take(&buf[..k]); } _ => break }
        }
        let host = s.work.as_ref().map(|w| w.to().host.clone());
        let known = host.as_ref().and_then(|h| s.ask.address(h));
        if known.is_none() && age < if host.is_some() { NAME_MS } else { FIND_MS } { return true; }
        let s = self.search.take().unwrap();
        let _ = net_close(s.conn);
        for (h, a) in s.ask.addresses() { self.names.retain(|n| n.0 != h); self.names.push((h, a, now + NAME_KEPT_MS)); }
        while self.names.len() > 2 * mdns::MAX_FOUND { self.names.remove(0); }
        match (s.work, host) {
            (Some(w), Some(h)) => match known {
                // Its turn again, now that the name is known.
                Some(a) => {
                    log(&format!("[ ok ] print: {} is at {}", h, dotted(a)));
                    match w { Work::Check(u) => self.checks.push_front(u), Work::Print(j) => self.queue.push_front(j) }
                }
                None => self.fail(w, format!("no machine on the network answers to {}", h), true, now),
            },
            _ => {
                let v = s.ask.found();
                for (i, f) in v.iter().enumerate() { log(&format!("[ ok ] print: found {}: {} at {}", i + 1, f.name, f.uri.text())); }
                log(&format!("[ ok ] print: the search found {} printer(s)", v.len()));
                self.found = Some(v);
            }
        }
        self.status();
        false
    }

    /// A request that did not get through. `again`: worth another try (no answer, busy).
    fn fail(&mut self, work: Work, why: String, again: bool, now: u64) {
        // The printer may have another address by now: its name is looked up again for the next try.
        self.trouble = "";
        let host = work.to().host.clone();
        self.names.retain(|n| !n.0.eq_ignore_ascii_case(&host));
        match work {
            Work::Check(Check { uri: u, .. }) => {
                log(&format!("[warn] print: {} did not answer the check: {}", u.text(), why));
                self.heard(u.text(), format!("not answering ({})", why), None);
            }
            Work::Print(mut j) => {
                j.tries += 1;
                if again && j.tries < TRIES {
                    log(&format!("[warn] print: job {} to {}: {}; trying again in {} s (try {} of {})", j.no, j.uri.text(), why, RETRY_MS / 1000, j.tries + 1, TRIES));
                    j.at_ms = now + RETRY_MS;
                    j.last = why;
                    self.queue.push_front(j);
                } else {
                    log(&format!("[fail] print: job {} to {}: {}{}", j.no, j.uri.text(), why, if again { format!(" (after {} tries)", j.tries) } else { String::new() }));
                    self.finish(j, format!("failed: {}", why), false);
                }
            }
        }
        self.status();
    }

    /// What the printer at `u` can do, once it said so.
    fn can(&self, u: &PrinterUri) -> Option<&Can> { let u = u.text(); self.printers.iter().find(|p| p.0 == u)?.2.as_ref() }

    /// What a printer was heard to say. What it can do stays known while it does not answer.
    fn heard(&mut self, uri: String, what: String, can: Option<Can>) {
        match self.printers.iter_mut().find(|p| p.0 == uri) {
            Some(p) => { p.1 = what; if can.is_some() { p.2 = can; } }
            None => { self.printers.push((uri, what, can)); if self.printers.len() > HEARD_KEPT { self.printers.remove(0); } }
        }
    }

    /// The answer to a request, read whole.
    fn answered(&mut self, work: Work, code: u16, body: Vec<u8>, now: u64) {
        if code != 200 { return self.fail(work, format!("the printer answered HTTP {}", code), code == 503, now); }
        let Some(r) = ipp::Response::parse(&body) else { return self.fail(work, String::from("the printer's answer is not IPP"), false, now) };
        match work {
            Work::Check(Check { uri: u, .. }) => {
                if !r.ok() { log(&format!("[warn] print: {}: {}", u.text(), ipp::status_text(r.status))); self.heard(u.text(), ipp::status_text(r.status), None); return self.status(); }
                let name = r.text("printer-name").unwrap_or("a printer");
                let state = r.int("printer-state").map_or("in an unknown state", ipp::printer_state);
                let accepting = match r.get("printer-is-accepting-jobs").and_then(|a| a.values.first()) { Some(ipp::Value::Bool(false)) => "not accepting jobs", _ => "accepting jobs" };
                let formats = r.texts("document-format-supported");
                let mut f = formats.iter().take(6).copied().collect::<Vec<_>>().join(", ");
                if formats.len() > 6 { f.push_str(", ..."); }
                let what = format!("{}, {}, {}, takes {}", short(name), state, accepting, if f.is_empty() { "formats it does not list" } else { &f });
                let can = Can::of(&r);
                log(&format!("[ ok ] print: {} is {}", u.text(), what));
                log(&format!("[ ok ] print: {} can: {}", u.text(), can.text()));
                self.heard(u.text(), what, Some(can));
                self.status();
            }
            Work::Print(j) => {
                if !r.ok() {
                    // Busy or unavailable: later. Anything else (a format it does not take, a bad request): failed.
                    let again = matches!(r.status, 0x0502 | 0x0506 | 0x0507);
                    return self.fail(Work::Print(j), ipp::status_text(r.status), again, now);
                }
                let id = r.int("job-id").map_or(String::from("no job number"), |n| format!("printer job {}", n));
                let state = r.int("job-state").map_or("", ipp::job_state);
                let mut what = if state.is_empty() { id } else { format!("{}, {}", id, state) };
                // It printed without something that was asked for, and says so.
                let without = left_out(&r.ignored());
                if !without.is_empty() { what.push_str(", without: "); what.push_str(&without); }
                log(&format!("[ ok ] print: job {} ({} bytes) sent to {}: {}", j.no, j.doc.len(), j.uri.text(), what));
                self.finish(j, format!("printed ({})", what), true);
                self.status();
            }
        }
    }

    /// The channel of the process that reads or draws a document now.
    fn waits(&self) -> Option<u32> {
        if let Some(Reading { what: What::Document(o), .. }) = &self.reading { return Some(o.w.handle()); }
        self.xfer.as_ref()?.rest.as_ref()?.worker().filter(|d| d.asked.is_some()).map(|d| d.w.handle())
    }

    /// Moves the request on its way along; true while one is.
    fn step(&mut self, now: u64) -> bool {
        let Some(x) = self.xfer.as_mut() else { return false };
        let r = x.go(now);
        let trouble = x.trouble();
        if let Ok(None) = r {
            if trouble != self.trouble {
                self.trouble = trouble;
                if let (Some(Xfer { work: Work::Print(j), .. }), false) = (&self.xfer, trouble.is_empty()) { log(&format!("[warn] print: job {} waits: {}", j.no, trouble)); }
                self.status();
            }
            return true;
        }
        self.trouble = "";
        let Some(x) = self.xfer.take() else { return false };
        match r {
            Ok(Some(End::Answer(code, body))) => { x.wire.close(true); self.answered(x.work, code, body, now); }
            Ok(_) => {
                x.wire.close(true);
                if let Work::Print(j) = x.work {
                    log(&format!("[ ok ] print: job {} ({} bytes) sent to {}", j.no, j.doc.len(), j.uri.text()));
                    self.finish(j, String::from("printed (the printer has all of it)"), true);
                    self.status();
                }
            }
            Err((why, again)) => { let again = again && x.again(); x.wire.close(false); self.fail(x.work, why, again, now); }
        }
        false
    }
}

/// Lays a text file out for a printer that takes none, and says what is asked of the printer then: which pages, and how
/// often, is seen to here.
fn draw(j: &mut Job, can: &Can) -> Result<(Pages, Options), String> {
    if matches!(j.doc, Doc::Long { .. }) { return Err(format!("the printer takes no text, and pages are drawn here only of texts up to {} MiB", ipc::BUF_BYTES >> 20)); }
    if core::str::from_utf8(j.doc.here()).is_err() { j.doc = Doc::Here(Rc::new(String::from_utf8_lossy(j.doc.here()).into_owned().into_bytes())); }
    let raster = can.raster.ok_or("it takes no pages")?;
    let mut how = j.how.clone();
    if how.sides.is_none() && can.two_sided { how.sides = Some(can.sides); }
    let mut fonts = fonts();
    let sheets = Sheets::new(&mut fonts, j.doc.text(), &j.name, &how, raster, can.papers.first().map(|p| p.as_str()))?;
    if can.papers.iter().any(|p| p == sheets.paper()) { how.paper = String::from(sheets.paper()); }
    (how.copies, how.pages) = (1, Vec::new());
    Ok((Pages::new(Drawn::Text(sheets, fonts), raster), how))
}

/// The TLS handshake needs more stack than a program starts with.
fn main() -> i32 { run_on_stack(512 * 1024, serve) }

extern "C" fn serve() -> ! {
    let _ = restrict(s::ALLOW_CONSOLE | s::ALLOW_MEMORY | s::ALLOW_IPC | s::ALLOW_FILES | s::ALLOW_NET, true);
    // (The heap takes memory as it is used: most of the time little of it is.)
    let heap = map(HEAP_BYTES, false);
    unsafe { ALLOC.init(heap, HEAP_BYTES) };
    let mut b = [0u8; s::MSG_MAX + 4];
    loop {
        if let Ok((0, n)) = msg_recv_wait(&mut b, 1000) { if n > 0 && b[4] == ipc::MSG_START { break; } }
    }
    let ctl_bytes = (core::mem::size_of::<Ctl>() + 4095) & !4095;
    unsafe { CTL = map(ctl_bytes, true) as *mut Ctl };
    put!(buf_addr, map(ipc::BUF_BYTES as usize, true) as u64);
    put!(version, ipc::VERSION);
    let mut d = Printd { queue: VecDeque::new(), checks: VecDeque::new(), done: VecDeque::new(), printers: Vec::new(), certs: Vec::new(), xfer: None, reading: None, ready: None, find: false, search: None, found: None, usb: Vec::new(), usb_gen: 0, trouble: "", names: Vec::new(), queued_bytes: 0, parts: Rc::new(RefCell::new(Parts { mem: core::ptr::null_mut(), kept: Vec::new() })), long: Vec::new(), request_id: 0 };
    d.status();
    fence(Ordering::SeqCst);
    put!(magic, ipc::MAGIC);
    Line::new().s("printd: ctl ").h(ctl() as u64).say();
    loop {
        let now = uptime_ms();
        d.post();
        d.plugged();
        d.start(now);
        let busy = d.step(now);
        // While a picture is read, or there are pages to draw, nothing is waited for.
        if d.reading(now) || d.xfer.as_ref().is_some_and(|x| x.sent == x.out.len() && x.rest.as_ref().is_some_and(|p| !p.over())) {
            // But for the process that reads a document.
            if let Some(h) = d.waits() { let _ = chan_wait(&[s::WAIT_MAILBOX, h], 50); }
            let _ = msg_recv(&mut b);
            continue;
        }
        // A request on its way: wait for its connection (briefly, so posts are taken too); otherwise for the
        // kernel, or until the next retry is due.
        if d.listen(now) {
            if let Some(s) = d.search.as_ref() {
                let mut r = [NetReady { conn: s.conn, read: false, write: false, gone: false }; 1];
                let _ = net_wait(&[s.conn], true, false, 100, &mut r);
            }
            let _ = msg_recv(&mut b);
        } else if busy {
            if let Some(x) = d.xfer.as_ref() { x.wire.wait(x.sent < x.out.len()); }
            let _ = msg_recv(&mut b);
        } else {
            let next = d.queue.iter().map(|j| j.at_ms).min().map_or(1000, |t| t.saturating_sub(now).clamp(10, 1000));
            let _ = msg_recv_wait(&mut b, if d.checks.is_empty() && !d.find { next } else { 10 });
        }
    }
}
