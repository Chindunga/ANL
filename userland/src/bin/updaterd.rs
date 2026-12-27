//! The update daemon: new versions of the programs that are here, from a server an administrator named, outside the kernel.
//!
//! initd starts it; the kernel gives it its own account and leaves it the console, memory, messages and network
//! connections. It asks for the server's signed list (`apppkg::updates`) once a day, and fetches the packages and
//! deltas that lead from what is here to what is newest, the programs a person asked for, a newer revocation list, and a
//! newer version of the system itself where the boot partition has a slot for it.
//! Each file must have the size and the digest the list gives; the kernel checks its signature besides, and keeps
//! it. Without a server nothing here ever runs. The protocol with the kernel is in `abi/updateipc.rs`.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use aurora_tls::Authority;
use apppkg::updates::{self, Facts, Item, List, Pace, What};
use aurora_userland::sysabi::{self as s, Errno};
use aurora_userland::updateipc::*;
use aurora_userland::*;
use core::ptr::{addr_of, addr_of_mut};
use core::sync::atomic::{fence, Ordering};
use netproto::http::Url;
use sha2::{Digest, Sha256};
#[path = "../tls.rs"]
#[allow(dead_code)]
mod tls;
#[path = "../web.rs"]
mod web;
use web::{Failure, Sink};
/// Grows as a list needs it: a full one has thousands of entries.
#[global_allocator]
static ALLOC: GrowHeap = GrowHeap::new(1 << 20, 8 << 20);
entry!(main);

/// What servers are told of the asker: which system, and nothing about the computer.
const AGENT: &str = "AuroraOS-updaterd/1";
/// The longest a list and a file may take, and how often a broken transfer is taken up again.
const LIST_MS: u64 = 60_000;
const FILE_MS: u64 = 3_600_000;
const TRIES: u32 = 4;
const AGAIN_MS: u64 = 2_000;
/// How long the kernel may look at a file.
const LOOK_MS: u64 = 60_000;
/// After a person's question the server is asked again at the earliest after this.
const REST_MS: u64 = 5_000;

static mut CTL: *mut Ctl = core::ptr::null_mut();
fn ctl() -> *mut Ctl { unsafe { CTL } }
macro_rules! get { ($f:ident) => { unsafe { addr_of!((*ctl()).$f).read_volatile() } }; }
macro_rules! put { ($f:ident, $v:expr) => { unsafe { addr_of_mut!((*ctl()).$f).write_volatile($v) } }; }

fn say_line(t: &str) { say_all(format!("{}\n", t).as_bytes()); }

/// Memory of its own for one file, given back when it is dropped.
struct Room { at: *mut u8, len: usize, used: usize }
impl Room {
    fn new(len: usize) -> Option<Room> { mmap_anon(len.max(1), true, false).ok().map(|at| Room { at, len, used: 0 }) }
    fn bytes(&self) -> &[u8] { unsafe { core::slice::from_raw_parts(self.at, self.used) } }
    /// Adds `d`; false if there is no room for it.
    fn add(&mut self, d: &[u8]) -> bool {
        if d.len() > self.len - self.used { return false; }
        unsafe { core::ptr::copy_nonoverlapping(d.as_ptr(), self.at.add(self.used), d.len()); }
        self.used += d.len();
        true
    }
}
impl Drop for Room { fn drop(&mut self) { let _ = munmap(self.at, self.len.max(1)); } }

/// A transfer on its way into memory. `size` is how long the file has to be, if the list says.
struct Take<'a> { room: Room, size: Option<u64>, server: &'a str }
impl Sink for Take<'_> {
    fn start(&mut self, from: u64, total: Option<u64>) -> bool {
        // A server that cannot go on in the middle starts at the front.
        if from == 0 { self.room.used = 0; }
        from == self.room.used as u64 && total.is_none_or(|t| self.size.map_or(t <= self.room.len as u64, |s| s == t))
    }
    fn piece(&mut self, d: &[u8]) -> bool { self.room.add(d) && !gone(self.server) }
}

/// Whether the kernel has newer facts, and they name another server, or none: what is on its way from this one is given up.
fn gone(server: &str) -> bool {
    if get!(facts_seq) == get!(taken_seq) { return false; }
    let (at, n) = (get!(facts_addr) as *const u8, (get!(facts_len) as usize).min(FACTS_BYTES));
    let t = unsafe { core::slice::from_raw_parts(at, n) };
    let line = t.split(|b| *b == b'\n').next().unwrap_or(&[]);
    line.strip_prefix(b"server ") != Some(server.as_bytes())
}

struct Daemon {
    facts: Facts,
    store: Arc<Vec<Authority>>,
    /// The last good list, and the server it came from.
    list: Option<(String, List)>,
    /// Files the kernel did not take: not fetched again while the list names the same ones.
    refused: Vec<[u8; 32]>,
    /// Files that did not come in this round.
    failed: Vec<[u8; 32]>,
    offers: u32,
    /// Messages that came while something else was going on.
    new_facts: bool,
    check: bool,
}

impl Daemon {
    /// Waits for a message, for `ms` at most, and notes what it says.
    fn listen(&mut self, ms: u64) -> bool {
        let mut b = [0u8; 4 + s::MSG_MAX];
        // Only the kernel is listened to: its messages come from no process.
        let Ok((0, n)) = msg_recv_wait(&mut b, ms) else { return false };
        match b.get(4).filter(|_| n > 0) { Some(&MSG_FACTS) => self.new_facts = true, Some(&MSG_CHECK) => self.check = true, _ => {} }
        true
    }

    /// Reads the facts in the buffer; false if they cannot be read.
    fn take_facts(&mut self) -> bool {
        self.new_facts = false;
        let seq = get!(facts_seq);
        if seq == get!(taken_seq) { return false; }
        fence(Ordering::SeqCst);
        let (n, c) = (get!(facts_len) as usize, get!(certs_len) as usize);
        let all = unsafe { core::slice::from_raw_parts(get!(facts_addr) as *const u8, FACTS_BYTES) };
        let facts = all.get(..n).and_then(|t| core::str::from_utf8(t).ok()).and_then(Facts::parse);
        let mut store = Vec::new();
        let mut certs = n.checked_add(c).and_then(|e| all.get(n..e)).unwrap_or(&[]);
        while let Some((len, rest)) = certs.split_first_chunk::<4>() {
            let len = u32::from_le_bytes(*len) as usize;
            let Some(der) = rest.get(..len) else { break };
            if netproto::x509::list_date(der).is_some() && !netproto::chain::list_is_good(der) { say_line("[warn] updates: the trust store has a list of withdrawn certificates that cannot be used"); }
            store.push(Authority { der: der.to_vec(), file: String::new() });
            certs = &rest[len..];
        }
        fence(Ordering::SeqCst);
        put!(taken_seq, seq);
        let Some(f) = facts else { say_line("updaterd: what the kernel said cannot be read"); return false };
        self.facts = f;
        self.store = Arc::new(store);
        true
    }

    /// Fetches the file at `url`: `size` bytes with this digest, or a list of any length.
    fn fetch(&self, url: &Url, known: Option<(u64, [u8; 32])>) -> Result<Room, Failure> {
        let no = |why: &str, again| Failure { why: String::from(why), again };
        let room = Room::new(known.map_or(updates::LIST_MAX, |k| k.0 as usize)).ok_or_else(|| no("there is not enough memory for it", true))?;
        let until = uptime_ms() + if known.is_some() { FILE_MS } else { LIST_MS };
        let mut take = Take { room, size: known.map(|k| k.0), server: &self.facts.server };
        let mut tries = 1;
        loop {
            // A list may have changed meanwhile: it is always read from the front.
            let from = if known.is_some() { take.room.used as u64 } else { 0 };
            match web::get(url, from, AGENT, &self.store, until, &mut take) {
                Ok(()) => break,
                Err(f) if !f.again || tries >= TRIES || uptime_ms() + AGAIN_MS >= until || gone(&self.facts.server) => return Err(f),
                Err(_) => { tries += 1; sleep(AGAIN_MS); }
            }
        }
        let room = take.room;
        if let Some((size, sum)) = known {
            if room.used as u64 != size { return Err(no("the file there is not as long as the list says", false)); }
            if <[u8; 32]>::from(Sha256::digest(room.bytes())) != sum { return Err(no("the file there is not the one the list names", false)); }
        }
        Ok(room)
    }

    /// Hands a file to the kernel; `Err` with why it did not take it.
    fn offer(&mut self, name: &str, d: &[u8]) -> Result<(), String> { self.offer_piece(name, d, 0, d.len()) }

    /// Hands on the part of a file that begins at `at`.
    fn offer_piece(&mut self, name: &str, d: &[u8], at: usize, total: usize) -> Result<(), String> {
        self.offers = self.offers.wrapping_add(1).max(1);
        if !valid_offer_name(name) { return Err(String::from("invalid update file name")); }
        let name = name.as_bytes();
        let mut n = [0u8; NAME_BYTES];
        n[..name.len()].copy_from_slice(name);
        put!(offer_name, n);
        put!(offer_name_len, name.len() as u32);
        put!(offer_addr, d.as_ptr() as u64);
        put!(offer_len, d.len() as u32);
        put!(offer_at, at as u64);
        put!(offer_total, total as u64);
        fence(Ordering::SeqCst);
        put!(offer_seq, self.offers);
        let until = uptime_ms() + LOOK_MS;
        while get!(answer_seq) != self.offers {
            let left = until.saturating_sub(uptime_ms());
            // The bytes may be read at any time from now on: going on without an answer would pull them away.
            if left == 0 { say_line("updaterd: the kernel does not look at what was fetched"); exit(1); }
            self.listen(left);
        }
        fence(Ordering::SeqCst);
        let (a, n) = (get!(answer), (get!(answer_len) as usize).min(ANSWER_BYTES));
        if n == 0 { Ok(()) } else { Err(String::from_utf8_lossy(&a[..n]).into_owned()) }
    }

    /// Fetches the list, has the kernel keep it, and answers what is wrong if something is.
    fn renew(&mut self, url: &Url) -> Result<(), Failure> {
        let no = |why: String| Failure { why, again: false };
        let file = self.fetch(url, None)?;
        let day = updates::date(unix_time());
        let list = updates::open(&self.facts.key, file.bytes(), day).map_err(|e| no(String::from(e)))?;
        list.fresh(day, self.facts.seen).map_err(no)?;
        // The kernel's earlier kept names referred to an earlier catalogue. Until it
        // recalculates them against this exact list, do not suppress any needed fetch.
        if !self.list.as_ref().is_some_and(|(server, old)| server == &self.facts.server && old == &list) {
            self.facts.kept.clear();
        }
        self.offer(updates::LIST_FILE, file.bytes()).map_err(no)?;
        self.refused.retain(|r| list.items.iter().any(|i| i.sha256 == *r));
        self.facts.seen = list.generation;
        self.list = Some((self.facts.server.clone(), list));
        Ok(())
    }

    /// Fetches one file the list names, and has the kernel keep it.
    fn bring(&mut self, url: &Url, i: &Item) -> Result<(), Failure> {
        let what = match &i.what { What::Revoked(g) => format!("revocation list {}", g), _ => format!("{} {}", i.name(), updates::version_text(i.version())) };
        say_line(&format!("{}fetching {} ({} KiB)", LINE_DOING, what, i.size.div_ceil(1024)));
        let file = self.fetch(&url.beside(&i.path), Some((i.size, i.sha256))).map_err(|f| Failure { why: format!("{}: {}", what, f.why), again: f.again })?;
        let b = file.bytes();
        let took = if matches!(i.what, What::System(_)) { b.chunks(PIECE_BYTES).enumerate().try_for_each(|(k, p)| self.offer_piece(&i.file(), p, k * PIECE_BYTES, b.len())) } else { self.offer(&i.file(), b) };
        match took {
            Ok(()) => { if let What::Revoked(g) = i.what { self.facts.revoked = self.facts.revoked.max(g); } self.facts.kept.push(i.file()); say_line(&format!("updaterd: fetched {}, {} bytes", i.file(), i.size)); Ok(()) }
            Err(why) => {
                if !matches!(i.what, What::Revoked(_)) { self.refused.push(i.sha256); }
                Err(Failure { why: format!("{}: {}", what, why), again: false })
            }
        }
    }

    /// One round: the list, if it is due, and every file that is wanted. Answers what went wrong first.
    fn round(&mut self, ask: bool) -> Result<(), Failure> {
        let url = Url::parse(&self.facts.server).ok_or(Failure { why: String::from("its address cannot be read"), again: false })?;
        if ask {
            say_line(&format!("{}asking for the list", LINE_DOING));
            self.renew(&url)?;
        }
        self.failed.clear();
        let mut wrong = None;
        // What is wanted is worked out anew after each file: a delta that was not taken leaves the package.
        loop {
            if gone(&self.facts.server) { return Ok(()); }
            let Some(next) = self.next() else { break };
            if let Err(f) = self.bring(&url, &next) {
                self.failed.push(next.sha256);
                let f = wrong.get_or_insert(f);
                if f.again || matches!(next.what, What::Revoked(_)) { break; }
            }
        }
        wrong.map_or(Ok(()), Err)
    }

    /// The next file to fetch. One that did not come or was refused is passed over; for a delta its package is taken.
    fn next(&self) -> Option<Item> {
        let (_, list) = self.list.as_ref()?;
        let out = |i: &Item| self.refused.contains(&i.sha256) || self.failed.contains(&i.sha256);
        if let Some(revocation) = list.items.iter().filter(|i| matches!(i.what, What::Revoked(g) if g > self.facts.revoked)).max_by_key(|i| if let What::Revoked(g) = i.what { g } else { 0 }) {
            return (!out(revocation)).then(|| revocation.clone());
        }
        list.wanted(&self.facts).into_iter().find_map(|i| {
            if !out(i) { return Some(i.clone()); }
            if !matches!(i.what, What::Delta { .. }) { return None; }
            list.newest(i.name()).filter(|f| !out(f) && !self.facts.kept.contains(&f.file())).cloned()
        })
    }
}

extern "C" fn start() -> ! {
    let _ = restrict(s::ALLOW_CONSOLE | s::ALLOW_MEMORY | s::ALLOW_IPC | s::ALLOW_FILES | s::ALLOW_NET, true);
    let map = |n: usize| match mmap_anon(n, true, true) { Ok(p) => p, Err(_) => { say("updaterd: out of memory\n"); exit(1) } };
    let mut b = [0u8; 4 + s::MSG_MAX];
    loop {
        match msg_recv_wait(&mut b, s::MSG_FOREVER) { Ok((0, n)) if n > 0 && b[4] == MSG_START => break, Ok(_) | Err(Errno::Again) => {} Err(_) => exit(1) }
    }
    unsafe { CTL = map(core::mem::size_of::<Ctl>()) as *mut Ctl; }
    put!(facts_addr, map(FACTS_BYTES) as u64);
    put!(version, VERSION);
    put!(magic, MAGIC);
    Line::new().s(LINE_CTL).hex(ctl() as u64).say();
    let mut d = Daemon { facts: Facts::default(), store: Arc::default(), list: None, refused: Vec::new(), failed: Vec::new(), offers: 0, new_facts: false, check: false };
    let (mut pace, mut due, mut asked) = (Pace::new(), 0u64, None::<u64>);
    // The files are looked over without a new list: something changed here, and the list is not old.
    let mut look = false;
    loop {
        let wait = if d.facts.server.is_empty() { s::MSG_FOREVER } else if look || d.check { 0 } else { due.saturating_sub(uptime_ms()) };
        if wait > 0 && !d.new_facts { d.listen(wait); }
        if d.new_facts || get!(facts_seq) != get!(taken_seq) {
            let was = core::mem::take(&mut d.facts);
            if !d.take_facts() { d.facts = was; continue; }
            if d.facts.server != was.server {
                // Another server, or the network is back. One that was asked today is asked again tomorrow.
                pace = Pace::new();
                let since = unix_time().saturating_sub(d.facts.checked).saturating_mul(1000);
                due = uptime_ms() + if d.facts.checked == 0 { 0 } else { updates::DAY_MS.saturating_sub(since) };
            }
            let had = d.list.as_ref().is_some_and(|(s, _)| *s == d.facts.server);
            if !had { d.list = None; }
            // Without the list nobody knows whether a program that came to be here is the newest.
            if (d.facts.have != was.have && !was.server.is_empty()) || !d.facts.asked.is_empty() { if had { look = true; } else { due = 0; } }
            continue;
        }
        if d.facts.server.is_empty() { d.check = false; look = false; continue; }
        let now = uptime_ms();
        if due > now && !look && !d.check { continue; }
        let ask = due <= now || (d.check && asked.is_none_or(|t| now >= t + REST_MS)) || d.list.is_none();
        d.check = false;
        look = false;
        // Files that did not come are tried again whenever the server is.
        if ask { asked = Some(now); }
        let r = d.round(ask);
        // Not the server's fault: the kernel says what is next.
        if gone(&d.facts.server) { continue; }
        if ask || r.is_err() {
            let mut any = [0u8; 1];
            let _ = random(&mut any);
            due = uptime_ms() + pace.next(r.is_ok(), any[0]);
        }
        let why = r.err().map_or(String::new(), |f| format!(" {}", f.why));
        say_line(&format!("{}{}{}", LINE_WAIT, due.saturating_sub(uptime_ms()), why));
    }
}

fn main() -> i32 {
    // The TLS handshake needs a deep stack.
    run_on_stack(512 * 1024, start)
}
