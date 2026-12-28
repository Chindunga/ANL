//! The document worker: reads and draws one PDF document for the program that opened it (docs/adr/0014-pdf-documents.md).
//!
//! The kernel starts one `pdfd` for each document under the document account, with a system-call filter that leaves it the
//! console, memory and messages: no files, processes, sockets or devices. A document that breaks it can only end this process,
//! and what it could ever send goes to the program that has the document anyway. The protocol is in `abi/pdfipc.rs`.
//!
//! Pages that were drawn are kept as pictures, as many as there is room for; when there is nothing to do, the next one is
//! drawn ahead. The steps are logged on test images: sizes and times, nothing of what is in the document.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::boxed::Box;
use alloc::string::String;
use alloc::rc::Rc;
use alloc::vec::Vec;
use aurora_userland::pdfipc::{self as ipc, Answer, Ask, Shared};
use aurora_userland::sysabi::{self as s, Errno};
use aurora_userland::*;
use core::ptr::{addr_of, addr_of_mut, read_volatile as rv};
use core::sync::atomic::{fence, Ordering};
use ::pdf::canvas::Layer;
use ::pdf::text::{find, Letter};
use ::pdf::ways::{To, Ways};
use ::pdf::{Area, DecryptionError, Doc, LoadPdfError, Pdf};
entry!(main);

#[global_allocator]
static ALLOC: UserHeap = UserHeap::empty();
/// Mapped up front and filled in as it is touched, like the heap, whose size the kernel says. (The document is mapped by itself.)
const STACK_BYTES: usize = 8 << 20;
/// Pages are kept as pictures in this part of the heap (one of them may need all of it; what is larger is drawn in parts).
const KEPT_PART: usize = 3;
/// Pages whose letters are kept.
const WORDS_KEPT: usize = 8;
/// How long there must be nothing to do before a page is drawn ahead.
const IDLE_MS: u64 = 60;

fn bail(why: &str) -> ! { Line::new().s("pdfd: ").s(why).say(); exit(1) }

fn map(bytes: usize) -> *mut u8 { mmap_anon(bytes, true, false).unwrap_or_else(|_| bail("no memory")) }

fn main() -> i32 {
    // Nothing but the console, memory and messages from here on; anything else ends the process.
    let _ = restrict(s::ALLOW_CONSOLE | s::ALLOW_MEMORY | s::ALLOW_IPC, true);
    let mut b = [0u8; s::MSG_MAX + 4];
    let [mem, h, mib, logs] = loop {
        if let Ok((0, n)) = msg_recv_wait(&mut b, 10_000) {
            if n == 17 && b[4] == ipc::MSG_START { break [5, 9, 13, 17].map(|i| u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]])); }
        }
    };
    let Ok(mem) = mmap_shm(mem, ipc::PAGES as usize, true, false) else { bail("no shared memory") };
    unsafe {
        PEER = Some(Peer { h, mem, logs: logs != 0, room: ((mib as usize) << 20) / KEPT_PART });
        ALLOC.init(map((mib as usize) << 20), (mib as usize) << 20);
    }
    let top = (map(STACK_BYTES) as u64 + STACK_BYTES as u64) & !15;
    // Forms within forms within patterns: that needs more stack than a process starts with.
    unsafe { core::arch::asm!("mov rsp, {0}", "call {1}", "ud2", in(reg) top, in(reg) run as extern "C" fn() -> !, options(noreturn)) }
}

/// The channel to the program, and the memory shared with it.
/// `room`: for the pages that are kept, in bytes.
struct Peer { h: u32, mem: *mut u8, logs: bool, room: usize }
/// Set once, before the stack is changed; there is one thread.
static mut PEER: Option<Peer> = None;
impl Peer {
    fn shared(&self) -> (u32, u32) { let p = self.mem as *const Shared; unsafe { (rv(addr_of!((*p).stop)), rv(addr_of!((*p).asked))) } }
    /// Copies out of the shared memory, and into it.
    fn take(&self, to: &mut [u8]) { unsafe { core::ptr::copy_nonoverlapping(self.mem.add(ipc::DATA_AT), to.as_mut_ptr(), to.len().min(ipc::DATA_BYTES)) }; }
    fn give(&self, at: usize, b: &[u8]) -> bool {
        let fits = at.checked_add(b.len()).is_some_and(|end| end <= ipc::DATA_BYTES);
        if fits { unsafe { core::ptr::copy_nonoverlapping(b.as_ptr(), self.mem.add(ipc::DATA_AT + at), b.len()) }; }
        fits
    }
    fn answer(&self, a: Answer, text: &str) {
        fence(Ordering::SeqCst);
        let mut b = Vec::with_capacity(ipc::ANSWER + text.len());
        b.extend_from_slice(&a.bytes());
        b.extend_from_slice(text.as_bytes());
        // (One request at a time, so there is always room. If the program is gone, the next read says so.)
        let _ = chan_write(self.h, &b, &[]);
    }
    fn log(&self, l: impl FnOnce(&mut Line) -> &mut Line) { if self.logs { l(Line::new().s("pdfd: ")).say(); } }
}

/// A page as it was drawn with so many pixels for each point (f32 bits).
struct Kept { page: usize, k: (u32, u32), pic: Layer, used: u64 }

struct Open {
    doc: Doc<'static>,
    ways: Ways<'static>,
    kept: Vec<Kept>,
    room: usize,
    words: Vec<(usize, Vec<Letter>)>,
    clock: u64,
    /// What was asked for last: the page after it (or before it, going back) is drawn ahead.
    last: Option<(usize, (u32, u32), bool)>,
}

/// The pixels a page has at this size.
fn pixels((w, h): (f32, f32), k: (u32, u32)) -> Option<Area> {
    Some(Area::new(0, 0, ipc::side(w, f32::from_bits(k.0))?, ipc::side(h, f32::from_bits(k.1))?))
}

impl Open {
    fn draw(&self, page: usize, k: (u32, u32), a: Area, stop: &dyn Fn() -> bool) -> Option<Layer> {
        self.doc.draw(page, f32::from_bits(k.0) as f64, f32::from_bits(k.1) as f64, a, stop)
    }
    /// The whole page, drawn if it is not there yet. None: it is too large to be kept, or `stop` said so.
    fn whole(&mut self, page: usize, k: (u32, u32), all: Area, stop: &dyn Fn() -> bool) -> Option<&Layer> {
        self.clock += 1;
        let bytes = |l: &Layer| l.px.len() * 4;
        if let Some(i) = self.kept.iter().position(|p| p.page == page && p.k == k) {
            self.kept[i].used = self.clock;
            return Some(&self.kept[i].pic);
        }
        if all.pixels() * 4 > self.room { return None; }
        while self.kept.iter().map(|p| bytes(&p.pic)).sum::<usize>() + all.pixels() * 4 > self.room {
            let old = self.kept.iter().enumerate().min_by_key(|(_, p)| p.used).map(|(i, _)| i)?;
            self.kept.swap_remove(old);
        }
        let pic = self.draw(page, k, all, stop)?;
        self.kept.push(Kept { page, k, pic, used: self.clock });
        self.kept.last().map(|p| &p.pic)
    }
    fn letters(&mut self, page: usize) -> &[Letter] {
        let i = match self.words.iter().position(|w| w.0 == page) {
            Some(i) => i,
            None => {
                if self.words.len() == WORDS_KEPT { self.words.remove(0); }
                self.words.push((page, self.doc.text(page)));
                self.words.len() - 1
            }
        };
        &self.words[i].1
    }
}

/// The bytes of the document while they arrive, and it once it is open.
struct File { at: *mut u8, len: usize, there: usize }

fn open(f: &File, password: &str) -> Result<Pdf, u32> {
    let data: &'static [u8] = unsafe { core::slice::from_raw_parts(f.at, f.len) };
    let data = Rc::new(data);
    match Pdf::new_with_password(data, password) {
        Ok(p) if p.pages().is_empty() => Err(ipc::DAMAGED),
        Ok(p) => Ok(p),
        Err(LoadPdfError::Decryption(DecryptionError::PasswordProtected)) => Err(ipc::LOCKED),
        Err(LoadPdfError::Decryption(_)) => Err(ipc::UNKNOWN_LOCK),
        Err(LoadPdfError::Invalid) => Err(ipc::DAMAGED),
    }
}

struct Out<'p> { peer: &'p Peer, at: usize, n: u32 }
impl Out<'_> {
    /// Adds an item to what is in the shared memory; false if there is no room.
    fn add(&mut self, words: &[u32], text: &str) -> bool {
        let len = words.len() * 4 + text.len();
        if self.at + len > ipc::DATA_BYTES { return false; }
        for w in words { self.peer.give(self.at, &w.to_le_bytes()); self.at += 4; }
        self.peer.give(self.at, text.as_bytes());
        self.at += text.len();
        self.n += 1;
        true
    }
}

fn done(nr: u32, a: u32, b: u32) -> Answer { Answer { nr, state: ipc::DONE, a, b } }

fn draw(p: &Peer, o: &mut Open, q: &Ask) -> Answer {
    let fail = |state| Answer { nr: q.nr, state, a: 0, b: 0 };
    let (page, k) = (q.a as usize, (q.b, q.c));
    let Some(all) = o.doc.size(page).and_then(|s| pixels(s, k)) else { return fail(ipc::WRONG) };
    let part = Area::new(q.x, q.y, q.x.saturating_add(q.w), q.y.saturating_add(q.h));
    if q.d != ipc::AHEAD && (part.is_empty() || part.both(all) != part || part.pixels() * 4 > ipc::DATA_BYTES) { return fail(ipc::WRONG); }
    let t0 = uptime_ms();
    let stop = || p.shared().0 >= q.nr;
    let there = o.kept.iter().any(|l| l.page == page && l.k == k);
    let back = o.last.is_some_and(|l| page < l.0 || (page == l.0 && l.2));
    o.last = Some((page, k, back));
    let own;
    let pic = match o.whole(page, k, all, &stop) {
        Some(l) => l,
        None if stop() => return fail(ipc::STOPPED),
        None if q.d == ipc::AHEAD => return done(q.nr, 0, 0),
        None => match o.draw(page, k, part, &stop) { Some(l) => { own = l; &own } None => return fail(ipc::STOPPED) },
    };
    if !there { p.log(|l| l.s("drew a page of ").u(all.width() as u64).s(" by ").u(all.height() as u64).s(" pixels in ").u(uptime_ms() - t0).s(" ms")); }
    if q.d == ipc::AHEAD { return done(q.nr, 0, 0); }
    let wide = part.width();
    let mut row = Vec::with_capacity(wide * 4);
    for (i, y) in (part.y0..part.y1).enumerate() {
        let Some((_, px)) = pic.row(y, part.x0, wide) else { return fail(ipc::WRONG) };
        row.clear();
        row.extend(px.iter().flat_map(|c| [c[2], c[1], c[0], 0]));
        p.give(i * wide * 4, &row);
    }
    done(q.nr, wide as u32, part.height() as u32)
}

fn serve(p: &Peer, file: &mut Option<File>, doc: &mut Option<Open>, q: &Ask, text: &str) -> (Answer, String) {
    let fail = |state| (Answer { nr: q.nr, state, a: 0, b: 0 }, String::new());
    let long = q.a as u64 | (q.b as u64) << 32;
    match (q.op, doc) {
        (ipc::NEW, None) if file.is_none() => {
            if long > ipc::FILE_MAX { return fail(ipc::TOO_LONG); }
            if long == 0 { return fail(ipc::DAMAGED); }
            *file = Some(File { at: map(long as usize), len: long as usize, there: 0 });
            (done(q.nr, 0, 0), String::new())
        }
        // The parts come one after the other, so that the document is all there in the end.
        (ipc::PART, None) => {
            let Some(f) = file.as_mut().filter(|f| long == f.there as u64 && q.c as usize <= ipc::DATA_BYTES && q.c as usize <= f.len - f.there) else { return fail(ipc::WRONG) };
            p.take(unsafe { core::slice::from_raw_parts_mut(f.at.add(f.there), q.c as usize) });
            f.there += q.c as usize;
            (done(q.nr, 0, 0), String::new())
        }
        (ipc::OPEN, doc @ None) => {
            let Some(f) = file.as_ref().filter(|f| f.there == f.len) else { return fail(ipc::WRONG) };
            let t0 = uptime_ms();
            match open(f, text) {
                Ok(pdf) => {
                    // It is there as long as this process.
                    let pdf: &'static Pdf = Box::leak(Box::new(pdf));
                    let o = Open { doc: Doc::new(pdf), ways: Ways::new(pdf), kept: Vec::new(), room: p.room, words: Vec::new(), clock: 0, last: None };
                    let (n, title) = (o.doc.pages() as u32, o.doc.title().unwrap_or_default());
                    p.log(|l| l.s("opened a document of ").u(f.len as u64).s(" bytes, ").u(n as u64).s(" page(s), in ").u(uptime_ms() - t0).s(" ms"));
                    *doc = Some(o);
                    (done(q.nr, n, 0), title)
                }
                Err(state) => { p.log(|l| l.s("did not open a document of ").u(f.len as u64).s(" bytes: ").u(state as u64)); fail(state) }
            }
        }
        (ipc::SIZES, Some(o)) => {
            let mut out = Out { peer: p, at: 0, n: 0 };
            for i in q.a as usize..o.doc.pages() { let (w, h) = o.doc.size(i).unwrap_or((0.0, 0.0)); if !out.add(&[w.to_bits(), h.to_bits()], "") { break; } }
            (done(q.nr, out.n, 0), String::new())
        }
        (ipc::DRAW, Some(o)) => (draw(p, o, q), String::new()),
        (ipc::TEXT, Some(o)) => {
            let mut out = Out { peer: p, at: 0, n: 0 };
            for l in o.letters(q.a as usize) { if !out.add(&[l.c as u32, l.x0.to_bits(), l.y0.to_bits(), l.x1.to_bits(), l.y1.to_bits()], "") { break; } }
            (done(q.nr, out.n, 0), String::new())
        }
        (ipc::FIND, Some(o)) => {
            let mut out = Out { peer: p, at: 0, n: 0 };
            for (a, b) in find(o.letters(q.a as usize), text) { if !out.add(&[a as u32, b as u32], "") { break; } }
            (done(q.nr, out.n, 0), String::new())
        }
        (ipc::CONTENTS, Some(o)) => {
            let mut out = Out { peer: p, at: 0, n: 0 };
            for e in o.ways.contents() {
                let (page, down) = e.to.map_or((ipc::NOWHERE, 0.0), |t| (t.page, t.down));
                if !out.add(&[e.level as u32, page, down.to_bits(), e.title.len() as u32], &e.title) { break; }
            }
            (done(q.nr, out.n, out.at as u32), String::new())
        }
        (ipc::LINKS, Some(o)) => {
            let mut out = Out { peer: p, at: 0, n: 0 };
            for l in o.ways.links(q.a as usize) {
                let (page, down, web) = match &l.to { To::Place(t) => (t.page, t.down, ""), To::Web(w) => (ipc::NOWHERE, 0.0, w.as_str()) };
                if !out.add(&[l.x0.to_bits(), l.y0.to_bits(), l.x1.to_bits(), l.y1.to_bits(), page, down.to_bits(), web.len() as u32], web) { break; }
            }
            (done(q.nr, out.n, out.at as u32), String::new())
        }
        _ => fail(ipc::WRONG),
    }
}

/// Draws the page that will most likely be wanted next. It is left off as soon as anything is asked.
fn ahead(p: &Peer, o: &mut Open, nr: u32) {
    let Some((page, k, back)) = o.last.take() else { return };
    let next = if back { page.checked_sub(1) } else { page.checked_add(1) };
    let Some((next, all)) = next.and_then(|n| Some((n, pixels(o.doc.size(n)?, k)?))) else { return };
    // The one before it has to stay.
    if all.pixels() * 8 > o.room { return; }
    let new = !o.kept.iter().any(|l| l.page == next && l.k == k);
    if o.whole(next, k, all, &|| p.shared().1 != nr).is_some() && new { p.log(|l| l.s("drew a page ahead")); }
}

extern "C" fn run() -> ! {
    let Some(p) = (unsafe { (*addr_of_mut!(PEER)).take() }) else { bail("no program") };
    let (mut file, mut doc) = (None, None);
    let mut nr = 0;
    let mut b = alloc::vec![0u8; ipc::ASK + ipc::TEXT_MAX];
    loop {
        match chan_read(p.h, &mut b, &mut []) {
            Ok((n, _)) => {
                let Some(q) = Ask::from(&b[..n]) else { bail("a request that is none") };
                nr = q.nr;
                let text = core::str::from_utf8(&b[ipc::ASK..n]).unwrap_or("");
                let (a, t) = serve(&p, &mut file, &mut doc, &q, text);
                // (A password does not stay longer than it is needed.)
                b.fill(0);
                p.answer(a, &t);
            }
            Err(Errno::Again) => {
                let wait = if doc.as_ref().is_some_and(|o: &Open| o.last.is_some()) { IDLE_MS } else { 60_000 };
                if chan_wait(&[p.h], wait) == Err(Errno::Again) { if let Some(o) = doc.as_mut() { ahead(&p, o, nr); } }
            }
            // The program is gone, or is done with it.
            Err(_) => exit(0),
        }
    }
}
