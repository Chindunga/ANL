//! The print port: the kernel's side of the print daemon (`printd`, see `abi/printipc.rs`).
//!
//! `print <file>` to a network printer reads the file with the asker's rights, then hands it to `printd`, which
//! keeps the queue and talks to the printer. The kernel keeps the list of printers (`/etc/aura/printers`, one
//! `name<TAB>ipp://...` per line; the first is the default) because `printd` sees no file system. Requests wait
//! here until `printd` took the one before. initd starts `printd`; without it, network printers cannot be
//! used and `print` says so (the parallel port still works).
use crate::proc::{self, sysabi};
use crate::serial;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::mem::offset_of;
use core::sync::atomic::{AtomicU32, Ordering};

#[path = "../../abi/printipc.rs"]
#[allow(dead_code)]
pub mod ipc;

pub const PRINT_UID: u32 = 909;
/// The daemon's heap and document buffer, with room to spare.
const MAP_LIMIT_PAGES: u64 = (ipc::HEAP_BYTES + ipc::BUF_BYTES + (1 << 20)) / 4096;
const START_WAIT_MS: u64 = 3_000;
/// Requests waiting here for `printd`, at most.
const OUTBOX_MAX: usize = 8;
const OUTBOX_BYTES: usize = (2 * ipc::BUF_BYTES) as usize;
const POST_ACK_MS: u64 = 30_000;

fn now_ms() -> u64 { crate::arch::idt::TICKS.load(Ordering::Relaxed) * 10 }

/// Jobs whose result is still to come, at most.
const WATCH_MAX: usize = 32;
/// Keep completed owners long enough to cover the daemon's eight-entry history.
const OWNERS_MAX: usize = 64;

/// A job handed over whose end the person who printed it is told about.
struct Watch { no: u32, uid: u32, name: String }

/// How a job ended, for its owner.
pub struct Ended { pub uid: u32, pub name: String, pub ok: bool, pub how: String }

struct Post { seq: u32, kind: u32, text: String, doc: Vec<u8> }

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
    written_at: u64,
    owners: VecDeque<(u32, u32)>,
    outbox: VecDeque<Post>,
    gen: u32,
    status: String,
    watch: Vec<Watch>,
    ended: Vec<Ended>,
}

static PORT: crate::klock::Mutex<Port> = crate::klock::Mutex::new(Port { pid: 0, life: 0, ctl: 0, buf: 0, next: 0, written: 0, written_at: 0, owners: VecDeque::new(), outbox: VecDeque::new(), gen: 0, status: String::new(), watch: Vec::new(), ended: Vec::new() });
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
    proc::peek_at(pid, ctl, off as u64, &mut b).then(|| u32::from_le_bytes(b))
}
fn get64(pid: u32, ctl: u64, off: usize) -> Option<u64> {
    let mut b = [0u8; 8];
    proc::peek_at(pid, ctl, off as u64, &mut b).then(|| u64::from_le_bytes(b))
}
fn put32(pid: u32, ctl: u64, off: usize, v: u32) -> bool { proc::poke_at(pid, ctl, off as u64, &v.to_le_bytes()) }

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
    if !ok || proc::user_span(ctl, 0, core::mem::size_of::<ipc::Ctl>() as u64).is_none()
        || proc::user_span(buf, 0, ipc::BUF_BYTES as u64).is_none() { return Err(String::from("its control block or buffer is not valid")); }
    Ok((ctl, buf))
}

/// Queues a request for `printd`; answers its number (for a print, the job number).
pub fn post(kind: u32, text: String, doc: Vec<u8>) -> Result<u32, String> {
    post_inner(kind, text, doc, None)
}

/// The owner comes from the kernel caller's effective credential, not daemon status text.
pub fn post_job(uid: u32, text: String, doc: Vec<u8>) -> Result<u32, String> {
    post_inner(ipc::POST_PRINT, text, doc, Some(uid))
}

fn post_inner(kind: u32, text: String, doc: Vec<u8>, owner: Option<u32>) -> Result<u32, String> {
    let mut p = PORT.lock();
    if p.pid == 0 { return Err(String::from("the print service (printd) is not running")); }
    if doc.len() as u64 > ipc::BUF_BYTES { return Err(format!("the document is larger than {} MiB", ipc::BUF_BYTES >> 20)); }
    if text.len() > ipc::POST_TEXT { return Err(String::from("the printer address or name is too long")); }
    if !ipc::valid_post(kind, &text, doc.len() as u64) || (kind == ipc::POST_PRINT) != owner.is_some() {
        return Err(String::from("invalid print request"));
    }
    let bytes = p.outbox.iter().map(|q| q.doc.len()).sum::<usize>();
    if p.outbox.len() >= OUTBOX_MAX || bytes.saturating_add(doc.len()) > OUTBOX_BYTES
        || (owner.is_some() && p.watch.len() >= WATCH_MAX) {
        return Err(String::from("the print service is busy; try again in a moment"));
    }
    loop {
        p.next = p.next.wrapping_add(1).max(1);
        if p.next != p.written && !p.owners.iter().any(|(no, _)| *no == p.next) && !p.outbox.iter().any(|q| q.seq == p.next) { break; }
    }
    let seq = p.next;
    if let Some(uid) = owner {
        if p.owners.len() >= OWNERS_MAX {
            let Some(i) = p.owners.iter().position(|(no, _)| !p.watch.iter().any(|w| w.no == *no)) else { return Err(String::from("the print service is busy")); };
            p.owners.remove(i);
        }
        p.owners.push_back((seq, uid));
        let name = text.split('\n').nth(1).unwrap_or("").into();
        p.watch.push(Watch { no: seq, uid, name });
    }
    p.outbox.push_back(Post { seq, kind, text, doc });
    Ok(seq)
}

impl Port {
    /// Moves the jobs the status shows as over from `watch` to `ended`.
    fn settle(&mut self) {
        let Port { watch, ended, status, .. } = self;
        watch.retain(|w| {
            let head = format!("  job {}  ", w.no);
            let Some(l) = status.lines().find(|l| l.starts_with(&head)) else { return true };
            let Some((ok, how)) = ipc::terminal_status(l) else { return true };
            ended.push(Ended { uid: w.uid, name: w.name.clone(), ok, how: String::from(how) });
            false
        });
    }
}

/// The jobs that ended since the last call.
pub fn take_ended() -> Vec<Ended> { core::mem::take(&mut PORT.lock().ended) }

/// What `printd` last reported (its status text), and requests still waiting here.
pub fn status() -> Vec<String> { status_for(0, true) }

pub fn status_for(uid: u32, admin: bool) -> Vec<String> {
    let p = PORT.lock();
    if p.pid == 0 { return alloc::vec![String::from("Print service (printd): not running")]; }
    let mut v: Vec<String> = p.status.lines().filter(|line| {
        let owner = ipc::status_job_no(line).and_then(|job| p.owners.iter().find(|&&(no, _)| no == job).map(|&(_, uid)| uid));
        ipc::status_visible(line, uid, admin, owner)
    }).map(String::from).collect();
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
                    let (next, life) = (p.next, p.life.wrapping_add(1));
                    let ended = core::mem::take(&mut p.ended);
                    *p = Port { pid: pending, life, ctl, buf, next, written: 0, written_at: 0, owners: VecDeque::new(), outbox: VecDeque::new(), gen: 0, status: String::new(), watch: Vec::new(), ended };
                }
                serial::write_line(&format!("[ ok ] print: printd (pid {}, uid {}, console/memory/messages/network only) started by initd; network printers can be used", pending, PRINT_UID));
            }
            Err(e) => {
                serial::write_line(&format!("[warn] print: printd did not start ({}); network printers cannot be used", e));
                if proc::alive(pending) { let _ = proc::end(pending, 0, true); }
            }
        }
    }
    let (pid, life, ctl, buf, written, written_at, gen) = { let p = PORT.lock(); (p.pid, p.life, p.ctl, p.buf, p.written, p.written_at, p.gen) };
    if pid == 0 { return; }
    // The port as it is now, if it still belongs to the daemon looked at above.
    let same = || Some(PORT.lock()).filter(|p| p.pid == pid && p.life == life);
    if !proc::alive(pid) {
        let Some(mut p) = same() else { return };
        let dropped = p.outbox.len();
        let next = p.next;
        // The queue went with it: each job not finished did not print.
        let mut ended = core::mem::take(&mut p.ended);
        ended.extend(core::mem::take(&mut p.watch).into_iter().map(|w| Ended { uid: w.uid, name: w.name, ok: false, how: String::from("the print service stopped") }));
        *p = Port { pid: 0, life, ctl: 0, buf: 0, next, written: 0, written_at: 0, owners: VecDeque::new(), outbox: VecDeque::new(), gen: 0, status: String::new(), watch: Vec::new(), ended };
        drop(p);
        serial::write_line(&format!("[warn] print: printd (pid {}) ended; its queue is lost, {} request(s) here dropped; initd decides whether it starts again", pid, dropped));
        return;
    }
    for l in proc::take_lines(pid) { serial::write_line(&l); }
    let Some(taken) = get32(pid, ctl, offset_of!(ipc::Ctl, taken_seq)) else {
        let _ = proc::end(pid, 0, true);
        return;
    };
    if taken != written && now_ms().saturating_sub(written_at) > POST_ACK_MS {
        serial::write_line("[warn] print: printd stopped acknowledging requests; ending the daemon");
        let _ = proc::end(pid, 0, true);
        return;
    }
    if taken == written {
        let post = same().and_then(|mut p| p.outbox.pop_front());
        if let Some(post) = post {
            let ok = (post.doc.is_empty() || proc::poke(pid, buf, &post.doc))
                && put32(pid, ctl, offset_of!(ipc::Ctl, post_kind), post.kind)
                && put32(pid, ctl, offset_of!(ipc::Ctl, post_len), post.doc.len() as u32)
                && put32(pid, ctl, offset_of!(ipc::Ctl, post_text_len), post.text.len() as u32)
                && proc::poke_at(pid, ctl, offset_of!(ipc::Ctl, post_text) as u64, post.text.as_bytes());
            core::sync::atomic::fence(Ordering::SeqCst);
            if ok && put32(pid, ctl, offset_of!(ipc::Ctl, post_seq), post.seq) {
                if let Some(mut p) = same() { p.written = post.seq; p.written_at = now_ms(); }
                let _ = proc::kernel_send(pid, &[ipc::MSG_POST]);
            } else {
                serial::write_line(&format!("[fail] print: request {} could not be handed to printd", post.seq));
                let _ = proc::end(pid, 0, true);
                return;
            }
        }
    }
    let Some(new) = get32(pid, ctl, offset_of!(ipc::Ctl, status_gen)) else { let _ = proc::end(pid, 0, true); return; };
    if new != gen && new & 1 == 0 {
        core::sync::atomic::fence(Ordering::SeqCst);
        let Some(n) = get32(pid, ctl, offset_of!(ipc::Ctl, status_len)).map(|n| n as usize).filter(|&n| n <= ipc::STATUS_BYTES) else {
            let _ = proc::end(pid, 0, true);
            return;
        };
        let mut b = Vec::new();
        if b.try_reserve_exact(n).is_err() { return; }
        b.resize(n, 0u8);
        let copied = proc::peek_at(pid, ctl, offset_of!(ipc::Ctl, status) as u64, &mut b);
        core::sync::atomic::fence(Ordering::SeqCst);
        if copied && get32(pid, ctl, offset_of!(ipc::Ctl, status_gen)) == Some(new) {
            // Printable text only: it comes from a process.
            let text = b.iter().map(|&c| if c == b'\n' || (0x20..0x7F).contains(&c) { c as char } else { '?' }).collect();
            if let Some(mut p) = same() { p.status = text; p.gen = new; p.settle(); }
        }
    }
}
