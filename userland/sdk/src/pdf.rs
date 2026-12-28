//! PDF documents (1.17). A process of the system's own, locked in so that it can only compute, reads and draws the document
//! ([`Document`]); the app gets pictures of its pages, their words, links and table of contents. A document that is broken, or
//! made to do harm, can end that process, not the app.
//!
//! Nothing here waits: what the app asks for is worked on one after the other, and [`Document::step`], called from `App::work`,
//! brings what is there. Return [`Document::waits`] from `App::waits`, so that `work` is called as soon as there is an answer.
use crate::fs::File;
use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::vec::Vec;
use aurora_userland::pdf::Worker;
use aurora_userland::pdfipc::{self as ipc, Ask};
use aurora_userland::sysabi::Errno;
use aurora_userland::{sleep, uptime_ms};
pub use aurora_userland::pdfipc::side;

/// Pixels of a page that can be asked for in one go.
pub const PIXELS_MAX: usize = ipc::DATA_BYTES / 4;
/// How long one answer may take. A document that keeps the reader busy for longer is given up.
const LONGEST_MS: u64 = 60_000;
/// How long [`Document::step`] goes on reading the file before it lets the app look at keys and clicks.
const TURN_MS: u64 = 20;
const CHUNK: usize = 48 << 10;

/// A letter and its place on the page: left, top, right, bottom, in points from the upper left corner.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Letter { pub c: char, pub at: [f32; 4] }
/// A line of the table of contents: how deep it is, and the page (from 0) it leads to, with how far down that is.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry { pub level: u32, pub title: String, pub to: Option<(usize, f32)> }
/// A part of a page that leads to another page, or to a web address.
#[derive(Clone, Debug, PartialEq)]
pub struct Link { pub at: [f32; 4], pub to: Target }
#[derive(Clone, Debug, PartialEq)]
pub enum Target { Page(usize, f32), Web(String) }

/// What an app can ask for. Pages count from 0; `k` is pixels for each point, and a page then has [`side`] pixels each way.
#[derive(Clone, Debug, PartialEq)]
pub enum Question {
    /// A part of a page's picture, at most [`PIXELS_MAX`] pixels.
    Draw { page: usize, k: f32, x: i32, y: i32, w: i32, h: i32 },
    Text(usize),
    /// Where a text is on a page. Large and small letters are the same.
    Find(usize, String),
    Contents,
    Links(usize),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Said {
    /// It can be read: its title, if it has one, and the sizes of its pages in points.
    Open { title: String, pages: Vec<(f32, f32)> },
    /// The picture that was asked for: 0x00RRGGBB, row by row.
    Picture { page: usize, k: f32, x: i32, y: i32, w: i32, h: i32, px: Vec<u32> },
    Text(usize, Vec<Letter>),
    /// From which letter to which.
    Found(usize, String, Vec<(usize, usize)>),
    Contents(Vec<Entry>),
    Links(usize, Vec<Link>),
    /// It needs a password ([`Document::unlock`]); `wrong`: another one than that.
    Locked { wrong: bool },
    /// It cannot be read, or not any more. That was the last word.
    Failed(Why),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why { Damaged, Lock, TooLong, File(Errno), System(Errno), Gone, Slow }
impl Why {
    pub fn text(self) -> &'static str {
        match self {
            Why::Damaged => "it is not a PDF document, or it is damaged",
            Why::Lock => "it is locked in a way that is not known here",
            Why::TooLong => "it is longer than 64 MiB",
            Why::File(Errno::NoEnt) => "the file is not there any more",
            Why::File(Errno::Pipe) => "its disk was taken out",
            Why::File(e) => e.text(),
            Why::System(Errno::Again) => "too many documents are open",
            Why::System(e) => e.text(),
            Why::Gone => "it broke the program that reads documents",
            Why::Slow => "reading it takes too long",
        }
    }
}

#[derive(Clone, PartialEq)]
enum Now { New, Part, Open, Sizes, Ready }

pub struct Document {
    w: Option<Worker>,
    file: Option<File>,
    now: Now,
    /// How much of the file is there, and of the part that is being read.
    sent: u64,
    got: usize,
    size: u64,
    buf: Vec<u8>,
    password: String,
    title: String,
    sizes: Vec<(f32, f32)>,
    pages: usize,
    /// What was asked for, and what is being worked on; since when, and whether the app still wants it.
    queue: VecDeque<Question>,
    on: Option<Question>,
    asked: Option<u64>,
    dropped: bool,
    /// The worker did not take the last request.
    broke: bool,
}

impl Document {
    /// Begins to read a document. [`Document::step`] says when it is there.
    pub fn open(path: &str) -> Result<Document, Why> {
        let file = File::open(path).map_err(Why::File)?;
        let size = file.size();
        if size > ipc::FILE_MAX { return Err(Why::TooLong); }
        if size == 0 { return Err(Why::Damaged); }
        let mut w = Worker::start();
        // The one of the document before may be about to end.
        for _ in 0..20 { if !matches!(w, Err(Errno::Again)) { break; } sleep(50); w = Worker::start(); }
        let w = w.map_err(Why::System)?;
        Ok(Document { w: Some(w), file: Some(file), now: Now::New, sent: 0, got: 0, size, buf: Vec::new(), password: String::new(), title: String::new(), sizes: Vec::new(), pages: 0, queue: VecDeque::new(), on: None, asked: None, dropped: false, broke: false })
    }
    /// The password for a document that said it was [`Said::Locked`].
    pub fn unlock(&mut self, password: &str) { if self.now == Now::Open && self.asked.is_none() { self.password = String::from(password); self.send(Ask { op: ipc::OPEN, ..Ask::default() }); } }

    /// Asks for something; it comes after what was asked for before. Nothing is taken twice.
    pub fn ask(&mut self, q: Question) { if self.on.as_ref().filter(|_| !self.dropped) != Some(&q) && !self.queue.contains(&q) { self.queue.push_back(q); } }
    /// The same, but before everything else that waits.
    pub fn ask_first(&mut self, q: Question) { self.queue.retain(|o| *o != q); if self.on.as_ref().filter(|_| !self.dropped) != Some(&q) { self.queue.push_front(q); } }
    /// Forgets what was asked for and is not wanted any more; what is worked on is given up.
    pub fn forget(&mut self, mut which: impl FnMut(&Question) -> bool) {
        self.queue.retain(|q| !which(q));
        if self.on.as_ref().is_some_and(which) && !self.dropped { self.dropped = true; if let Some(w) = &mut self.w { w.stop(); } }
    }
    /// Whether something is still to come.
    pub fn busy(&self) -> bool { self.w.is_some() && (self.asked.is_some() || !self.queue.is_empty() || self.now == Now::New || self.now == Now::Part) }
    /// Whether [`Document::step`] has something to do at once (then `App::work` returns true); if not, it waits for an answer.
    pub fn eager(&self) -> bool { self.broke || self.w.is_some() && match self.now { Now::New | Now::Part => self.asked.is_none(), Now::Ready => self.asked.is_none() && !self.queue.is_empty(), _ => false } }
    /// For `App::waits`.
    pub fn waits(&self) -> Option<u32> { self.asked.and(self.w.as_ref()).map(|w| w.handle()) }

    /// Waits for an answer, but at most so long: for a picture that is most likely there in a moment, so that the window need
    /// not show it twice.
    pub fn pause(&self, ms: u64) { if let Some(h) = self.waits() { let _ = aurora_userland::chan_wait(&[h], ms); } }

    fn send(&mut self, q: Ask) {
        let text = match self.on.as_ref() { Some(Question::Find(_, t)) if q.op == ipc::FIND => t.as_str(), _ if q.op == ipc::OPEN => self.password.as_str(), _ => "" };
        // (A text that is too long is not on any page.)
        if let Some(w) = &mut self.w { if w.ask(q, if text.len() <= ipc::TEXT_MAX { text } else { "" }).is_ok() { self.asked = Some(uptime_ms()); } else { self.broke = true; } }
    }
    fn fail(&mut self, why: Why) -> Option<Said> { (self.w, self.file, self.asked) = (None, None, None); self.queue.clear(); Some(Said::Failed(why)) }

    /// Does what can be done now, and brings what is there. Never waits.
    pub fn step(&mut self) -> Option<Said> {
        if core::mem::take(&mut self.broke) { return self.fail(Why::Gone); }
        self.w.as_ref()?;
        if let Some(since) = self.asked {
            let mut text = [0u8; ipc::TEXT_MAX];
            let (a, title) = match self.w.as_ref().unwrap().answer(&mut text) {
                Ok(Some((a, t))) => (a, String::from(t)),
                Ok(None) if uptime_ms().saturating_sub(since) > LONGEST_MS => return self.fail(Why::Slow),
                Ok(None) => return None,
                Err(_) => return self.fail(Why::Gone),
            };
            self.asked = None;
            return self.heard(a, title);
        }
        match self.now {
            Now::New => { let n = self.size; self.send(Ask { op: ipc::NEW, a: n as u32, b: (n >> 32) as u32, ..Ask::default() }); None }
            Now::Part => self.read(),
            Now::Ready => {
                let q = self.queue.pop_front()?;
                let page = |op, p: usize| Ask { op, a: p as u32, ..Ask::default() };
                let a = match &q {
                    Question::Draw { page, k, x, y, w, h } => Ask { op: ipc::DRAW, a: *page as u32, b: k.to_bits(), c: k.to_bits(), x: *x, y: *y, w: *w, h: *h, ..Ask::default() },
                    Question::Text(p) => page(ipc::TEXT, *p),
                    Question::Find(p, _) => page(ipc::FIND, *p),
                    Question::Contents => page(ipc::CONTENTS, 0),
                    Question::Links(p) => page(ipc::LINKS, *p),
                };
                (self.on, self.dropped) = (Some(q), false);
                self.send(a);
                None
            }
            _ => None,
        }
    }

    /// Reads on in the file, and hands over what makes a part.
    fn read(&mut self) -> Option<Said> {
        let until = uptime_ms() + TURN_MS;
        let part = (self.size - self.sent).min(ipc::DATA_BYTES as u64) as usize;
        self.buf.resize(CHUNK, 0);
        while self.got < part {
            let n = (part - self.got).min(CHUNK);
            let from = self.sent + self.got as u64;
            match self.file.as_mut().map(|f| f.read_at(from, &mut self.buf[..n])) {
                Some(Ok(r)) if r == n => { self.w.as_mut()?.put(self.got, &self.buf[..n]); self.got += n; }
                Some(Err(e)) => return self.fail(Why::File(e)),
                _ => return self.fail(Why::Damaged),
            }
            if uptime_ms() >= until && self.got < part { return None; }
        }
        let at = self.sent;
        self.sent += part as u64;
        self.got = 0;
        self.send(Ask { op: ipc::PART, a: at as u32, b: (at >> 32) as u32, c: part as u32, ..Ask::default() });
        None
    }

    fn heard(&mut self, a: ipc::Answer, title: String) -> Option<Said> {
        let wrong = match a.state { ipc::DONE => None, ipc::TOO_LONG => Some(Why::TooLong), ipc::UNKNOWN_LOCK => Some(Why::Lock), _ => Some(Why::Damaged) };
        match self.now {
            Now::Open if a.state == ipc::LOCKED => { let wrong = !self.password.is_empty(); self.password.clear(); return Some(Said::Locked { wrong }); }
            Now::Ready => return self.brought(a),
            _ => {}
        }
        if let Some(w) = wrong { return self.fail(w); }
        match self.now {
            Now::New => self.now = Now::Part,
            Now::Part if self.sent < self.size => {}
            Now::Part => { (self.now, self.file, self.buf) = (Now::Open, None, Vec::new()); self.send(Ask { op: ipc::OPEN, ..Ask::default() }); }
            Now::Open => {
                self.password.clear();
                (self.now, self.title, self.pages) = (Now::Sizes, title, a.a as usize);
                self.send(Ask { op: ipc::SIZES, ..Ask::default() });
            }
            Now::Sizes => {
                let b = self.data(a.a as usize, 8)?;
                self.sizes.extend(b.chunks_exact(8).map(|b| (float(b, 0), float(b, 4))));
                if a.a == 0 || self.sizes.len() >= self.pages {
                    self.now = Now::Ready;
                    return Some(Said::Open { title: core::mem::take(&mut self.title), pages: core::mem::take(&mut self.sizes) });
                }
                self.send(Ask { op: ipc::SIZES, a: self.sizes.len() as u32, ..Ask::default() });
            }
            Now::Ready => {}
        }
        None
    }

    /// `n` items of `size` bytes, or as many as there is room for.
    fn data(&self, n: usize, size: usize) -> Option<Vec<u8>> {
        let mut b = alloc::vec![0u8; n.min(ipc::DATA_BYTES / size) * size];
        self.w.as_ref()?.take(0, &mut b).then_some(b)
    }

    fn brought(&mut self, a: ipc::Answer) -> Option<Said> {
        let q = self.on.take()?;
        if a.state == ipc::STOPPED || core::mem::take(&mut self.dropped) { return None; }
        // What cannot be had is nothing: an empty answer, so that nobody waits for it.
        let n = if a.state == ipc::DONE { a.a as usize } else { 0 };
        Some(match q {
            Question::Draw { page, k, x, y, w, h } => {
                let len = w.max(0) as usize * h.max(0) as usize;
                // A page that cannot be drawn is an empty one.
                if a.state != ipc::DONE || (a.a, a.b) != (w as u32, h as u32) { return Some(Said::Picture { page, k, x, y, w, h, px: alloc::vec![0xFF_FFFF; len.min(PIXELS_MAX)] }); }
                let b = self.data(len, 4)?;
                Said::Picture { page, k, x, y, w, h, px: b.chunks_exact(4).map(|p| u32::from_le_bytes([p[0], p[1], p[2], 0])).collect() }
            }
            Question::Text(p) => Said::Text(p, self.data(n, ipc::LETTER)?.chunks_exact(ipc::LETTER).map(|b| Letter { c: char::from_u32(word(b, 0)).unwrap_or('\u{FFFD}'), at: place(b, 4) }).collect()),
            Question::Find(p, t) => Said::Found(p, t, self.data(n, 8)?.chunks_exact(8).map(|b| (word(b, 0) as usize, word(b, 4) as usize)).collect()),
            Question::Contents => {
                let b = self.data(a.b as usize, 1)?;
                let mut at = 0;
                let mut v = Vec::new();
                for _ in 0..n {
                    let Some(e) = b.get(at..at + ipc::ENTRY) else { break };
                    let Some(t) = b.get(at + ipc::ENTRY..).and_then(|t| t.get(..word(e, 12) as usize)) else { break };
                    v.push(Entry { level: word(e, 0), title: String::from_utf8_lossy(t).into_owned(), to: (word(e, 4) != ipc::NOWHERE).then(|| (word(e, 4) as usize, float(e, 8))) });
                    at += ipc::ENTRY + t.len();
                }
                Said::Contents(v)
            }
            Question::Links(p) => {
                let b = self.data(a.b as usize, 1)?;
                let mut at = 0;
                let mut v = Vec::new();
                for _ in 0..n {
                    let Some(l) = b.get(at..at + ipc::LINK) else { break };
                    let Some(t) = b.get(at + ipc::LINK..).and_then(|t| t.get(..word(l, 24) as usize)) else { break };
                    v.push(Link { at: place(l, 0), to: if word(l, 16) == ipc::NOWHERE { Target::Web(String::from_utf8_lossy(t).into_owned()) } else { Target::Page(word(l, 16) as usize, float(l, 20)) } });
                    at += ipc::LINK + t.len();
                }
                Said::Links(p, v)
            }
        })
    }
}

fn word(b: &[u8], at: usize) -> u32 { u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]) }
/// (Nothing but numbers comes out of a document.)
fn float(b: &[u8], at: usize) -> f32 { let f = f32::from_bits(word(b, at)); if f.is_finite() { f } else { 0.0 } }
fn place(b: &[u8], at: usize) -> [f32; 4] { [float(b, at), float(b, at + 4), float(b, at + 8), float(b, at + 12)] }
