//! The print port: the kernel's side of the print daemon (`printd`, see `abi/printipc.rs`).
//!
//! `print <file>` to a printer in the list reads the file with the asker's rights, then hands it to `printd`, which
//! keeps the queue and talks to the printer. The kernel keeps the list of printers (`/etc/aura/printers`, one
//! `name<TAB>ipp://...` per line; the first is the default) because `printd` sees no file system. Requests wait
//! here until `printd` took the one before. initd starts `printd`; without it, network printers cannot be
//! used and `print` says so (the parallel port still works).
//!
//! A long document is not read then: its file is held, as it is at that moment, and `printd` gets the parts it asks for
//! (`supply`), until the job is over.
use crate::proc::{self, sysabi};
use crate::serial;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use aush::Document;
use core::mem::offset_of;
use core::sync::atomic::{AtomicU32, Ordering};

#[path = "../../abi/printipc.rs"]
#[allow(dead_code)]
pub mod ipc;

pub const PRINT_UID: u32 = 909;
/// The daemon's heap, document buffer and the parts of long documents, with room to spare.
const MAP_LIMIT_PAGES: u64 = (ipc::HEAP_BYTES + ipc::BUF_BYTES + (ipc::PARTS * ipc::PART_BYTES) as u64 + crate::docport::ipc::BYTES as u64 + (1 << 20)) / 4096;
const START_WAIT_MS: u64 = 3_000;
/// Requests waiting here for `printd`, at most.
const OUTBOX_MAX: usize = 8;

const _: () = assert!(core::mem::size_of::<ipc::UsbPrinter>() == sysabi::usb::PRN_BYTES && offset_of!(ipc::UsbPrinter, no) == sysabi::usb::P_NO && offset_of!(ipc::UsbPrinter, name) == sysabi::usb::P_NAME && offset_of!(ipc::UsbPrinter, reads) == sysabi::usb::P_READS);

fn now_ms() -> u64 { crate::arch::idt::TICKS.load(Ordering::Relaxed) * 10 }

/// Jobs whose result is still to come, at most.
const WATCH_MAX: usize = 32;

/// A job handed over whose end the person who printed it is told about.
struct Watch { no: u32, user: String, name: String, /// They were told what the printer waits for.
    told: bool }

/// How a job ended, for its owner; `waits`: it did not, and the printer needs somebody.
pub struct Ended { pub user: String, pub name: String, pub ok: bool, pub waits: bool, pub how: String }

/// `long`: how long the document is that is held for it.
struct Post { seq: u32, kind: u32, text: String, doc: Vec<u8>, long: Option<u32> }

/// The lock rule: `PORT` is a leaf (docs/KERNEL-INVARIANTS.md §1). `poll` copies what it needs, lets go, calls
/// `proc` (which takes the scheduler lock), and stores the result only if the same daemon is still there.
struct Port {
    pid: u32,
    /// Counts takeovers: a result for an earlier `printd` is dropped, even if the pid were the same.
    life: u64,
    ctl: u64,
    buf: u64,
    /// The last number given to a request, and the last one written to `printd`.
    next: u32,
    written: u32,
    outbox: VecDeque<Post>,
    gen: u32,
    status: String,
    watch: Vec<Watch>,
    ended: Vec<Ended>,
    /// The files of long documents, with the numbers of their jobs, and those no longer needed (`take_loose`).
    long: Vec<(u32, vfs::Held)>,
    loose: Vec<vfs::Held>,
    /// The last part brought, and the last line to a printer on USB.
    got: u32,
    line: u32,
}

static PORT: crate::klock::Mutex<Port> = crate::klock::Mutex::new(Port { pid: 0, life: 0, ctl: 0, buf: 0, next: 0, written: 0, outbox: VecDeque::new(), gen: 0, status: String::new(), watch: Vec::new(), ended: Vec::new(), long: Vec::new(), loose: Vec::new(), got: 0, line: 0 });
/// A `printd` initd started that the main loop has not taken over yet (0: none).
static PENDING: AtomicU32 = AtomicU32::new(0);

fn image() -> Option<&'static [u8]> { crate::PROGRAMS.iter().find(|(n, _)| *n == "printd").map(|(_, i)| *i) }

fn prepare() -> Result<u32, String> {
    let image = image().ok_or_else(|| String::from("printd is not installed"))?;
    let pid = proc::spawn_held("printd", image, PRINT_UID, "print")?;
    // Files for the call itself only: the print account has none, and its calls other than network ones are
    // refused (see `calls::net_service`).
    proc::sandbox(pid, sysabi::ALLOW_CONSOLE | sysabi::ALLOW_MEMORY | sysabi::ALLOW_IPC | sysabi::ALLOW_FILES | sysabi::ALLOW_NET, None);
    proc::set_map_limit(pid, MAP_LIMIT_PAGES);
    proc::mark_port(pid);
    Ok(pid)
}

/// initd starts `printd` (its `printd` unit): created held, under its own account and sandbox; the main loop
/// hands it its start message on the next pass. A running `printd` is the one a restarted initd gets.
pub fn spawn_for_init() -> Result<u32, String> {
    let running = PORT.lock().pid;
    if running != 0 && proc::alive(running) {
        serial::write_line(&format!("[ ok ] print: initd took over the running printd (pid {})", running));
        return Ok(running);
    }
    let pending = PENDING.load(Ordering::Relaxed);
    if pending != 0 && proc::alive(pending) { return Ok(pending); }
    let pid = prepare()?;
    PENDING.store(pid, Ordering::Relaxed);
    Ok(pid)
}

pub fn pid() -> u32 { PORT.lock().pid }

fn get32(pid: u32, ctl: u64, off: usize) -> Option<u32> {
    let mut b = [0u8; 4];
    proc::peek(pid, ctl + off as u64, &mut b).then(|| u32::from_le_bytes(b))
}
fn get64(pid: u32, ctl: u64, off: usize) -> Option<u64> {
    let mut b = [0u8; 8];
    proc::peek(pid, ctl + off as u64, &mut b).then(|| u64::from_le_bytes(b))
}
fn put32(pid: u32, ctl: u64, off: usize, v: u32) -> bool { proc::poke(pid, ctl + off as u64, &v.to_le_bytes()) }

/// Sends the start message and waits for the control block. Called without the `PORT` lock (the wait dozes).
fn handshake(pid: u32) -> Result<(u64, u64), String> {
    if !proc::kernel_send(pid, &[ipc::MSG_START]) { return Err(String::from("it did not take the start message")); }
    let t0 = now_ms();
    let mut ctl = 0;
    while ctl == 0 && proc::alive(pid) && now_ms().saturating_sub(t0) < START_WAIT_MS {
        proc::serve_memory_only(pid);
        for l in proc::take_lines(pid) {
            match l.strip_prefix("printd: ctl 0x") { Some(h) => ctl = u64::from_str_radix(h.trim(), 16).unwrap_or(0), None => serial::write_line(&l) }
        }
        if ctl == 0 { proc::doze(); }
    }
    if ctl == 0 { return Err(String::from("it did not answer")); }
    let ok = get32(pid, ctl, offset_of!(ipc::Ctl, magic)) == Some(ipc::MAGIC) && get32(pid, ctl, offset_of!(ipc::Ctl, version)) == Some(ipc::VERSION);
    let buf = get64(pid, ctl, offset_of!(ipc::Ctl, buf_addr)).unwrap_or(0);
    if !ok || buf == 0 { return Err(String::from("its control block is not valid")); }
    Ok((ctl, buf))
}

/// Queues a request for `printd`; answers its number (for a print, the job number).
pub fn post(kind: u32, text: String, doc: Document) -> Result<u32, String> {
    let mut p = PORT.lock();
    if let Some(why) = p.refuses(&text, &doc) {
        if let Document::Held(h) = doc { p.loose.push(h); }
        return Err(why);
    }
    p.next = p.next.wrapping_add(1).max(1);
    let seq = p.next;
    if kind == ipc::POST_PRINT && p.watch.len() < WATCH_MAX {
        let mut l = text.lines().skip(1);
        let (name, user) = (l.next().unwrap_or("").into(), l.next().unwrap_or("").into());
        p.watch.push(Watch { no: seq, user, name, told: false });
    }
    let (doc, long) = match doc {
        Document::Whole(d) => (d, None),
        Document::Held(h) => { let n = h.size as u32; p.long.push((seq, h)); (Vec::new(), Some(n)) }
    };
    p.outbox.push_back(Post { seq, kind, text, doc, long });
    Ok(seq)
}

/// The files that are not needed any more: whoever has the disks gives them back.
pub fn take_loose() -> Vec<vfs::Held> { core::mem::take(&mut PORT.lock().loose) }

/// Brings the part of a long document that `printd` wants, if it wants one. `read`: so many bytes of a file, from a place on.
pub fn supply(read: impl FnOnce(&vfs::Held, u64, usize) -> Option<Vec<u8>>) {
    let (pid, life, ctl, got) = { let p = PORT.lock(); (p.pid, p.life, p.ctl, p.got) };
    if pid == 0 { return; }
    let Some(seq) = get32(pid, ctl, offset_of!(ipc::Ctl, want_seq)).filter(|&s| s != got) else { return };
    core::sync::atomic::fence(Ordering::SeqCst);
    let part = (|| {
        let (job, len) = (get32(pid, ctl, offset_of!(ipc::Ctl, want_job))?, get32(pid, ctl, offset_of!(ipc::Ctl, want_len))? as usize);
        let (at, addr) = (get64(pid, ctl, offset_of!(ipc::Ctl, want_at))?, get64(pid, ctl, offset_of!(ipc::Ctl, want_addr))?);
        // (Taken out while it is read, which takes other locks.)
        let one = { let mut p = PORT.lock(); let i = p.long.iter().position(|l| l.0 == job)?; p.long.swap_remove(i) };
        let r = read(&one.1, at, len.min(ipc::PART_BYTES));
        PORT.lock().long.push(one);
        r.filter(|d| d.len() == len && proc::poke(pid, addr, d))
    })();
    let _ = put32(pid, ctl, offset_of!(ipc::Ctl, got_bad), part.is_none() as u32);
    core::sync::atomic::fence(Ordering::SeqCst);
    let _ = put32(pid, ctl, offset_of!(ipc::Ctl, got_seq), seq);
    if let Some(mut p) = Some(PORT.lock()).filter(|p| p.pid == pid && p.life == life) { p.got = seq; }
    let _ = proc::kernel_send(pid, &[ipc::MSG_PART]);
}

/// Tells `printd` which printers are on USB. False: it is not there.
pub fn usb_printers(table: &[crate::usbprn::Entry; ipc::USB_PRINTERS]) -> bool {
    let (pid, ctl) = { let p = PORT.lock(); (p.pid, p.ctl) };
    let gen = offset_of!(ipc::Ctl, usb_gen);
    let Some(g) = get32(pid, ctl, gen).filter(|_| pid != 0) else { return false };
    // (What it reads meanwhile may be half of it: it reads again when the number has moved.)
    if !proc::poke(pid, ctl + offset_of!(ipc::Ctl, usb) as u64, table.as_flattened()) { return false; }
    core::sync::atomic::fence(Ordering::SeqCst);
    let ok = put32(pid, ctl, gen, g.wrapping_add(1));
    let _ = proc::kernel_send(pid, &[ipc::MSG_USB]);
    ok
}

/// The printer on USB that `printd` wants to speak with, and the number of the question.
pub fn line_wanted() -> Option<(u32, u32)> {
    let (pid, ctl, line) = { let p = PORT.lock(); (p.pid, p.ctl, p.line) };
    if pid == 0 { return None; }
    let seq = get32(pid, ctl, offset_of!(ipc::Ctl, line_seq)).filter(|&s| s != line)?;
    core::sync::atomic::fence(Ordering::SeqCst);
    let no = get32(pid, ctl, offset_of!(ipc::Ctl, line_no))?;
    PORT.lock().line = seq;
    Some((seq, no))
}

/// The answer: `printd`'s end of the channel.
pub fn line_made(seq: u32, handle: Option<u32>) {
    let (pid, ctl) = { let p = PORT.lock(); (p.pid, p.ctl) };
    let _ = put32(pid, ctl, offset_of!(ipc::Ctl, line_handle), handle.unwrap_or(ipc::NO_LINE));
    core::sync::atomic::fence(Ordering::SeqCst);
    let _ = put32(pid, ctl, offset_of!(ipc::Ctl, line_got), seq);
    let _ = proc::kernel_send(pid, &[ipc::MSG_USB]);
}

impl Port {
    /// Why a request cannot be taken.
    fn refuses(&self, text: &str, doc: &Document) -> Option<String> {
        if self.pid == 0 { return Some(String::from("the print service (printd) is not running")); }
        let (len, most) = match doc { Document::Whole(d) => (d.len() as u64, ipc::BUF_BYTES), Document::Held(h) => (h.size, ipc::LONG_BYTES) };
        if len > most { return Some(format!("the document is larger than {} MiB", most >> 20)); }
        if text.len() > ipc::POST_TEXT { return Some(String::from("the printer address or name is too long")); }
        if self.outbox.len() >= OUTBOX_MAX { return Some(String::from("the print service is busy; try again in a moment")); }
        if matches!(doc, Document::Held(_)) && self.long.len() >= ipc::LONG_JOBS { return Some(String::from("too many long documents are waiting; try again when some have been printed")); }
        None
    }

    /// The port without a daemon. What it held is given back.
    fn empty(&mut self) -> Port {
        let mut loose = core::mem::take(&mut self.loose);
        loose.extend(core::mem::take(&mut self.long).into_iter().map(|l| l.1));
        Port { pid: 0, life: self.life, ctl: 0, buf: 0, next: self.next, written: 0, outbox: VecDeque::new(), gen: 0, status: String::new(), watch: Vec::new(), ended: core::mem::take(&mut self.ended), long: Vec::new(), loose, got: 0, line: 0 }
    }

    /// Moves the jobs the status shows as over from `watch` to `ended`.
    fn settle(&mut self) {
        let Port { watch, ended, status, .. } = self;
        watch.retain_mut(|w| {
            let head = format!("  job {}  ", w.no);
            let Some(l) = status.lines().find(|l| l.starts_with(&head)) else { return true };
            let Some((_, how)) = l.split_once("  -> ").and_then(|(_, r)| r.split_once("  ")) else { return true };
            if how.starts_with("sending") {
                if let (Some((_, why)), false) = (how.split_once("): "), w.told) {
                    w.told = true;
                    ended.push(Ended { user: w.user.clone(), name: w.name.clone(), ok: false, waits: true, how: String::from(why) });
                }
                return true;
            }
            // Whatever else it says (it waits, its pages are being drawn), it is not over.
            if !["printed", "failed", "canceled"].iter().any(|end| how.starts_with(end)) { return true; }
            ended.push(Ended { user: w.user.clone(), name: w.name.clone(), waits: false, ok: how.starts_with("printed"), how: String::from(how.strip_prefix("failed: ").unwrap_or(how)) });
            false
        });
    }
}

/// The jobs that ended since the last call, and those whose printer needs somebody.
pub fn take_ended() -> Vec<Ended> { core::mem::take(&mut PORT.lock().ended) }

/// What `printd` last reported (its status text), and requests still waiting here.
pub fn status() -> Vec<String> {
    let p = PORT.lock();
    if p.pid == 0 { return alloc::vec![String::from("Print service (printd): not running")]; }
    let mut v: Vec<String> = p.status.lines().map(String::from).collect();
    if v.is_empty() { v.push(String::from("Print service (printd): starting")); }
    if !p.outbox.is_empty() { v.push(format!("  {} request(s) waiting for printd to take them", p.outbox.len())); }
    v
}

/// One pass of the main loop: takes over a `printd` initd started, passes its log lines on, hands it the next
/// request once it took the one before, and reads its status when it changed.
pub fn poll() {
    let pending = PENDING.load(Ordering::Relaxed);
    if pending != 0 && PORT.lock().pid == 0 {
        PENDING.store(0, Ordering::Relaxed);
        match handshake(pending) {
            Ok((ctl, buf)) => {
                {
                    let mut p = PORT.lock();
                    *p = Port { pid: pending, life: p.life + 1, ctl, buf, ..p.empty() };
                }
                serial::write_line(&format!("[ ok ] print: printd (pid {}, uid {}, console/memory/messages/network only) started by initd; network printers can be used", pending, PRINT_UID));
            }
            Err(e) => {
                serial::write_line(&format!("[warn] print: printd did not start ({}); network printers cannot be used", e));
                if proc::alive(pending) { let _ = proc::end(pending, 0, true); }
            }
        }
    }
    let (pid, life, ctl, buf, written, gen) = { let p = PORT.lock(); (p.pid, p.life, p.ctl, p.buf, p.written, p.gen) };
    if pid == 0 { return; }
    // The port as it is now, if it still belongs to the daemon looked at above.
    let same = || Some(PORT.lock()).filter(|p| p.pid == pid && p.life == life);
    if !proc::alive(pid) {
        let Some(mut p) = same() else { return };
        let dropped = p.outbox.len();
        // The queue went with it: each job not finished did not print.
        let lost = core::mem::take(&mut p.watch).into_iter().map(|w| Ended { user: w.user, name: w.name, ok: false, waits: false, how: String::from("the print service stopped") });
        p.ended.extend(lost);
        *p = p.empty();
        drop(p);
        serial::write_line(&format!("[warn] print: printd (pid {}) ended; its queue is lost, {} request(s) here dropped; initd decides whether it starts again", pid, dropped));
        return;
    }
    for l in proc::take_lines(pid) { serial::write_line(&l); }
    let taken = get32(pid, ctl, offset_of!(ipc::Ctl, taken_seq)).unwrap_or(u32::MAX);
    if taken == written {
        // It has all requests that left here: the files of jobs that are not in its list are not needed any more.
        let jobs = offset_of!(ipc::Ctl, long_jobs);
        let has: [Option<u32>; ipc::LONG_JOBS] = core::array::from_fn(|i| get32(pid, ctl, jobs + 4 * i));
        if let Some(mut p) = same().filter(|p| !p.long.is_empty() && has.iter().all(|j| j.is_some())) {
            let Port { long, loose, outbox, .. } = &mut *p;
            loose.extend(long.extract_if(.., |l| !has.contains(&Some(l.0)) && !outbox.iter().any(|o| o.seq == l.0)).map(|l| l.1));
        }
        let post = same().and_then(|mut p| p.outbox.pop_front());
        if let Some(post) = post {
            let ok = (post.doc.is_empty() || proc::poke(pid, buf, &post.doc))
                && put32(pid, ctl, offset_of!(ipc::Ctl, post_kind), post.kind)
                && put32(pid, ctl, offset_of!(ipc::Ctl, post_len), post.long.unwrap_or(post.doc.len() as u32))
                && put32(pid, ctl, offset_of!(ipc::Ctl, post_long), post.long.is_some() as u32)
                && put32(pid, ctl, offset_of!(ipc::Ctl, post_text_len), post.text.len() as u32)
                && proc::poke(pid, ctl + offset_of!(ipc::Ctl, post_text) as u64, post.text.as_bytes());
            core::sync::atomic::fence(Ordering::SeqCst);
            if ok && put32(pid, ctl, offset_of!(ipc::Ctl, post_seq), post.seq) {
                if let Some(mut p) = same() { p.written = post.seq; }
                let _ = proc::kernel_send(pid, &[ipc::MSG_POST]);
            } else {
                serial::write_line(&format!("[fail] print: request {} could not be handed to printd", post.seq));
            }
        }
    }
    let new = get32(pid, ctl, offset_of!(ipc::Ctl, status_gen)).unwrap_or(0);
    if new != gen {
        let n = (get32(pid, ctl, offset_of!(ipc::Ctl, status_len)).unwrap_or(0) as usize).min(ipc::STATUS_BYTES);
        let mut b = alloc::vec![0u8; n];
        if proc::peek(pid, ctl + offset_of!(ipc::Ctl, status) as u64, &mut b) {
            // Printable text only: it comes from a process.
            let text = b.iter().map(|&c| if c == b'\n' || (0x20..0x7F).contains(&c) { c as char } else { '?' }).collect();
            if let Some(mut p) = same() { p.status = text; p.gen = new; p.settle(); }
        }
    }
}
