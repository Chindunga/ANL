//! The print daemon: printing to network printers, outside the kernel.
//!
//! initd starts it; the kernel gives it its own account and leaves it the console, memory, messages and network
//! connections. It keeps the queue of jobs, sends each to its printer with IPP (Print-Job, over HTTP), tries
//! again while a printer is busy or does not answer, and asks printers what they are (Get-Printer-Attributes).
//! An `ipps://` printer is spoken to over TLS 1.3 and must show the certificate an admin trusted for it (`pintls`).
//! It finds printers on the network, and the address of a `.local` name each time it is needed, by multicast DNS.
//! The protocol with the kernel is in `abi/printipc.rs`; the IPP and HTTP in the `printproto` crate.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use aurora_userland::printipc::{self as ipc, Ctl};
use aurora_userland::sysabi::{self as s};
use aurora_userland::*;
use core::ptr::{addr_of, addr_of_mut, read_volatile as rv, write_volatile as wv};
use core::sync::atomic::{fence, Ordering};
use printproto::{http, ipp, mdns, options::{left_out, Can, Options}, uri::PrinterUri};
entry!(main);
#[path = "../pintls.rs"]
mod pintls;
#[path = "../tls.rs"]
#[allow(dead_code)]
mod tls;

#[global_allocator]
static ALLOC: UserHeap = UserHeap::empty();
const HEAP_BYTES: usize = 24 << 20;
/// Documents waiting, in all (a job beyond it is refused).
const QUEUE_BYTES: usize = 16 << 20;
/// Tries for a printer that is busy or does not answer, and the wait between them.
const TRIES: u32 = 4;
const RETRY_MS: u64 = 3_000;
/// The longest a check or a job may take, from the connection to the last byte of the answer.
const CHECK_MS: u64 = 8_000;
const JOB_MS: u64 = 60_000;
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

fn map(bytes: usize) -> *mut u8 {
    match mmap_anon(bytes, true, true) { Ok(p) => p, Err(_) => { log("printd: out of memory"); exit(1) } }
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
    doc: Vec<u8>,
    tries: u32,
    /// Not before this time (a retry).
    at_ms: u64,
    /// Why the last try failed.
    last: String,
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

/// One request on its way: the connection, what is still to send, what came back.
struct Xfer { conn: NetConn, out: Vec<u8>, sent: usize, got: Vec<u8>, since: u64, limit: u64, work: Work }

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
    /// A search was asked for and has not started.
    find: bool,
    search: Option<Search>,
    /// What the last search found, once one was made.
    found: Option<Vec<mdns::Found>>,
    /// Addresses of `.local` names, each until a time.
    names: Vec<(String, [u8; 4], u64)>,
    queued_bytes: usize,
    request_id: u32,
}

/// The status line of a finished job, and of the jobs in the queue.
fn short(name: &str) -> &str { let mut e = name.len().min(40); while !name.is_char_boundary(e) { e -= 1; } &name[..e] }

impl Printd {
    fn status(&self) {
        let mut t = String::from("Print service (printd)\n");
        if self.queue.is_empty() && self.done.is_empty() && self.xfer.as_ref().is_none_or(|x| matches!(x.work, Work::Check(_))) { t.push_str("  no jobs\n"); }
        if let Some(Xfer { work: Work::Print(j), .. }) = self.xfer.as_ref() {
            t.push_str(&format!("  job {}  {}  {}  -> {}  sending ({} bytes, try {} of {})\n", j.no, short(&j.name), j.user, j.uri.text(), j.doc.len(), j.tries + 1, TRIES));
        }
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
        if let Some(v) = &self.found {
            if v.is_empty() { t.push_str("  found no printers on the network\n"); }
            for (i, f) in v.iter().enumerate() {
                t.push_str(&format!("  found {}: {}  {}{}\n", i + 1, f.name, if f.model.is_empty() { String::new() } else { format!("({})  ", f.model) }, f.uri.text()));
            }
        }
        if self.find || self.search.as_ref().is_some_and(|s| s.work.is_none()) { t.push_str("  looking for printers on the network\n"); }
        // Whole lines: half an address is another one.
        let b = t.as_bytes();
        let n = if b.len() <= ipc::STATUS_BYTES { b.len() } else { b[..ipc::STATUS_BYTES].iter().rposition(|&c| c == b'\n').map_or(0, |e| e + 1) };
        unsafe { core::ptr::copy_nonoverlapping(b.as_ptr(), addr_of_mut!((*ctl()).status) as *mut u8, n) };
        put!(status_len, n as u32);
        fence(Ordering::SeqCst);
        put!(status_gen, get!(status_gen).wrapping_add(1));
    }

    fn finish(&mut self, j: Job, result: String, ok: bool) {
        if ok { put!(printed, get!(printed).wrapping_add(1)); } else { put!(failed, get!(failed).wrapping_add(1)); }
        self.queued_bytes = self.queued_bytes.saturating_sub(j.doc.len());
        self.done.push_back(Done { no: j.no, name: j.name, user: j.user, uri: j.uri.text(), result });
        while self.done.len() > DONE_KEPT { self.done.pop_front(); }
    }

    /// A request from the kernel.
    fn post(&mut self) {
        let seq = get!(post_seq);
        if seq == get!(taken_seq) { return; }
        let (kind, len) = (get!(post_kind), (get!(post_len) as usize).min(ipc::BUF_BYTES as usize));
        let tl = (get!(post_text_len) as usize).min(ipc::POST_TEXT);
        let mut raw = [0u8; ipc::POST_TEXT];
        unsafe { core::ptr::copy_nonoverlapping(addr_of!((*ctl()).post_text) as *const u8, raw.as_mut_ptr(), tl) };
        let text = String::from_utf8_lossy(&raw[..tl]).into_owned();
        let mut lines = text.split('\n');
        let first = lines.next().unwrap_or("");
        match kind {
            ipc::POST_PRINT => {
                let (name, user, format) = (lines.next().unwrap_or("document"), lines.next().unwrap_or(""), lines.next().unwrap_or("application/octet-stream"));
                let pin = lines.next().and_then(unhex);
                let how = Options::parse(lines.next().unwrap_or(""));
                put!(jobs, get!(jobs).wrapping_add(1));
                match PrinterUri::parse(first) {
                    None => { log(&format!("[fail] print: job {}: {:?} is not an ipp:// printer address", seq, first)); self.failed_now(seq, name, user, first, "not a printer address"); }
                    Some(_) if how.is_none() => { log(&format!("[fail] print: job {}: what was chosen for it does not read", seq)); self.failed_now(seq, name, user, first, "what was chosen for it does not read"); }
                    Some(_) if self.queued_bytes + len > QUEUE_BYTES => {
                        log(&format!("[fail] print: job {}: the queue is full ({} bytes waiting)", seq, self.queued_bytes));
                        self.failed_now(seq, name, user, first, "refused: the queue is full");
                    }
                    Some(uri) => {
                        let buf = get!(buf_addr) as *const u8;
                        let doc = unsafe { core::slice::from_raw_parts(buf, len) }.to_vec();
                        self.queued_bytes += doc.len();
                        let how = how.unwrap_or_default();
                        let chosen = how.text();
                        log(&format!("[ ok ] print: job {} ({} bytes, {}) queued for {}{}{}", seq, doc.len(), format, uri.text(), if chosen.is_empty() { "" } else { ": " }, chosen));
                        self.queue.push_back(Job { no: seq, uri, name: name.into(), user: user.into(), format: format.into(), how, pin, doc, tries: 0, at_ms: 0, last: String::new() });
                    }
                }
            }
            ipc::POST_CHECK => match PrinterUri::parse(first) {
                Some(uri) => self.checks.push_back(Check { uri, pin: lines.next().and_then(unhex) }),
                None => log(&format!("[fail] print: {:?} is not an ipp:// printer address", first)),
            },
            ipc::POST_CANCEL => {
                let no = first.trim().parse::<u32>().unwrap_or(0);
                match self.queue.iter().position(|j| j.no == no) {
                    Some(i) => { let j = self.queue.remove(i).unwrap(); log(&format!("[ ok ] print: job {} canceled before it was sent", no)); self.finish(j, String::from("canceled"), false); }
                    None => log(&format!("[warn] print: job {} is not waiting (sent, done or unknown); nothing canceled", no)),
                }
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
        if self.xfer.is_some() || self.search.is_some() { return; }
        if core::mem::take(&mut self.find) { return self.look(None, now); }
        let work = if let Some(i) = self.queue.iter().position(|j| j.at_ms <= now) { Work::Print(self.queue.remove(i).unwrap()) }
            else if let Some(u) = self.checks.pop_front() { Work::Check(u) }
            else { return };
        let uri = work.to();
        let host = if mdns::is_local(&uri.host) {
            self.names.retain(|n| n.2 > now);
            match self.names.iter().find(|n| n.0.eq_ignore_ascii_case(&uri.host)) { Some(n) => dotted(n.1), None => return self.look(Some(work), now) }
        } else { uri.host.clone() };
        self.request_id = self.request_id.wrapping_add(1).max(1);
        let id = self.request_id;
        let (uri, body, limit) = match &work {
            Work::Check(c) => (c.uri.clone(), ipp::get_printer_attributes(id, &c.uri.text(), "print"), CHECK_MS),
            Work::Print(j) => (j.uri.clone(), ipp::print_job(id, &j.uri.text(), &j.user, &j.name, &j.format, &j.how, &j.doc), JOB_MS),
        };
        let out = http::post(&uri.host, uri.port, &uri.path, &body);
        match net_open("tcp", &host, uri.port) {
            Ok(conn) if uri.tls => return self.over_tls(conn, &uri, out, now + limit, work),
            Ok(conn) => self.xfer = Some(Xfer { conn, out, sent: 0, got: Vec::new(), since: now, limit, work }),
            Err(e) => self.fail(work, format!("no connection to {}:{} ({})", uri.host, uri.port, e.text()), true, now),
        }
        self.status();
    }

    /// A request to an `ipps://` printer, whole: the queue waits for it (for `until` at most). A document goes only
    /// to the certificate trusted for that printer.
    fn over_tls(&mut self, conn: NetConn, uri: &PrinterUri, out: Vec<u8>, until: u64, work: Work) {
        let pin = match &work { Work::Print(j) => j.pin, Work::Check(c) => c.pin };
        let now = uptime_ms();
        if pin.is_none() && matches!(work, Work::Print(_)) {
            let _ = net_close(conn);
            return self.fail(work, String::from("no certificate is trusted for this printer"), false, now);
        }
        let mut seen = None;
        let r = pintls::exchange(conn, &uri.host, pin, &out, until, &mut seen, |got, closed| match http::answer(got, closed) {
            http::Answer::Partial => None,
            a => Some(a),
        });
        let _ = net_close(conn);
        if let Some(s) = seen {
            let (u, s) = (uri.text(), hex(&s));
            self.certs.retain(|c| c.0 != u);
            self.certs.push((u, s));
            if self.certs.len() > HEARD_KEPT { self.certs.remove(0); }
        }
        let now = uptime_ms();
        match r {
            Ok(http::Answer::Done(code, body)) => {
                if let Some(s) = seen { log(&format!("[ ok ] print: {}: TLS 1.3, certificate {}{}", uri.text(), hex(&s), if pin.is_some() { " (the trusted one)" } else { ", not trusted yet" })); }
                self.answered(work, code, body, now)
            }
            Ok(_) => self.fail(work, String::from("the printer's answer is not HTTP"), false, now),
            Err(f) => self.fail(work, f.why, f.again, now),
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

    /// Moves the request on its way along; true while one is.
    fn step(&mut self, now: u64) -> bool {
        let Some(x) = self.xfer.as_mut() else { return false };
        if now.saturating_sub(x.since) > x.limit {
            let x = self.xfer.take().unwrap();
            let _ = net_close(x.conn);
            self.fail(x.work, format!("no answer within {} s", x.limit / 1000), true, now);
            return false;
        }
        while x.sent < x.out.len() {
            // Past the start, the room it needs is taken from what went out before.
            let r = if x.sent < NET_SEND_ROOM { net_send(x.conn, &x.out[x.sent..]) } else { net_send_placed(x.conn, &mut x.out, x.sent) };
            match r {
                Ok(0) => break,
                Ok(k) => x.sent += k,
                Err(e) => { let x = self.xfer.take().unwrap(); let _ = net_close(x.conn); self.fail(x.work, format!("the connection failed ({})", e.text()), true, now); return false; }
            }
        }
        let mut buf = [0u8; NET_PIECE];
        loop {
            match net_recv(x.conn, &mut buf) {
                Ok((k, st)) => {
                    x.got.extend_from_slice(&buf[..k]);
                    let closed = matches!(st, NetState::Eof | NetState::Closed);
                    if closed && x.sent < x.out.len() && x.got.is_empty() {
                        let x = self.xfer.take().unwrap();
                        let _ = net_close(x.conn);
                        self.fail(x.work, String::from("the printer did not take the connection"), true, now);
                        return false;
                    }
                    match http::answer(&x.got, closed) {
                        http::Answer::Done(code, body) => { let x = self.xfer.take().unwrap(); let _ = net_close(x.conn); self.answered(x.work, code, body, now); return false; }
                        http::Answer::Bad => { let x = self.xfer.take().unwrap(); let _ = net_close(x.conn); self.fail(x.work, String::from("the printer's answer is not HTTP"), false, now); return false; }
                        http::Answer::Partial if closed => { let x = self.xfer.take().unwrap(); let _ = net_close(x.conn); self.fail(x.work, String::from("the printer closed the connection early"), true, now); return false; }
                        http::Answer::Partial => if k == 0 { break },
                    }
                }
                Err(e) => { let x = self.xfer.take().unwrap(); let _ = net_close(x.conn); self.fail(x.work, format!("the connection failed ({})", e.text()), true, now); return false; }
            }
        }
        true
    }
}

/// The TLS handshake needs more stack than a program starts with.
fn main() -> i32 { run_on_stack(512 * 1024, serve) }

extern "C" fn serve() -> ! {
    let _ = restrict(s::ALLOW_CONSOLE | s::ALLOW_MEMORY | s::ALLOW_IPC | s::ALLOW_FILES | s::ALLOW_NET, true);
    let heap = map(HEAP_BYTES);
    unsafe { ALLOC.init(heap, HEAP_BYTES) };
    let mut b = [0u8; s::MSG_MAX + 4];
    loop {
        if let Ok((0, n)) = msg_recv_wait(&mut b, 1000) { if n > 0 && b[4] == ipc::MSG_START { break; } }
    }
    let ctl_bytes = (core::mem::size_of::<Ctl>() + 4095) & !4095;
    unsafe { CTL = map(ctl_bytes) as *mut Ctl };
    put!(buf_addr, map(ipc::BUF_BYTES as usize) as u64);
    put!(version, ipc::VERSION);
    let mut d = Printd { queue: VecDeque::new(), checks: VecDeque::new(), done: VecDeque::new(), printers: Vec::new(), certs: Vec::new(), xfer: None, find: false, search: None, found: None, names: Vec::new(), queued_bytes: 0, request_id: 0 };
    d.status();
    fence(Ordering::SeqCst);
    put!(magic, ipc::MAGIC);
    Line::new().s("printd: ctl ").h(ctl() as u64).say();
    loop {
        let now = uptime_ms();
        d.post();
        d.start(now);
        let busy = d.step(now);
        // A request on its way: wait for its connection (briefly, so posts are taken too); otherwise for the
        // kernel, or until the next retry is due.
        if d.listen(now) {
            if let Some(s) = d.search.as_ref() {
                let mut r = [NetReady { conn: s.conn, read: false, write: false, gone: false }; 1];
                let _ = net_wait(&[s.conn], true, false, 100, &mut r);
            }
            let _ = msg_recv(&mut b);
        } else if busy {
            if let Some(x) = d.xfer.as_ref() {
                let mut r = [NetReady { conn: x.conn, read: false, write: false, gone: false }; 1];
                let _ = net_wait(&[x.conn], true, x.sent < x.out.len(), 50, &mut r);
            }
            let _ = msg_recv(&mut b);
        } else {
            let next = d.queue.iter().map(|j| j.at_ms).min().map_or(1000, |t| t.saturating_sub(now).clamp(10, 1000));
            let _ = msg_recv_wait(&mut b, if d.checks.is_empty() && !d.find { next } else { 10 });
        }
    }
}
