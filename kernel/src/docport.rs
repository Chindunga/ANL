//! Document workers: the kernel's side of `pdfd` (see `abi/pdfipc.rs` and docs/adr/0014-pdf-documents.md).
//!
//! A program asks for a worker with `helper_open(HELPER_PDF)`. The kernel starts a `pdfd` of its own for it, under the document
//! account and a sandbox of console, memory and messages, and gives both a channel and shared memory that nobody else can map.
//! From then on the two talk to each other alone; the kernel only sees to it that a worker does not outlive its program, also
//! one that a broken document keeps busy for ever.
use crate::proc::{self, sysabi, sysabi::Errno};
use crate::{chan, paging, serial, shm};
use alloc::format;
use alloc::vec::Vec;

#[path = "../../abi/pdfipc.rs"]
#[allow(dead_code)]
pub mod ipc;

pub const PDF_UID: u32 = 913;
/// The least and the most heap a worker gets: an eighth of the memory, between these.
const HEAP_MIN: u64 = 96 << 20;
const HEAP_MAX: u64 = 256 << 20;
/// What else it maps: the document, the shared memory, its stack.
const MORE: u64 = ipc::FILE_MAX + ipc::BYTES as u64 + (16 << 20);
/// Workers in all (fewer if their heaps together would be more than half of the memory), of one person, and of one program.
const ALL: usize = 8;
const PERSON: usize = 6;
const EACH: usize = 2;
/// No worker is started with less memory than this free.
const FREE_MIN: u64 = 64 << 20;
/// How long a worker may take to notice that its program is gone, before it is ended.
const LEAVE_MS: u64 = 2000;

/// `gone`: when its program was first seen to be done with it (ms, 0: it is not).
struct Worker { pid: u32, of: u32, uid: u32, chan: u32, mem: u32, gone: u64 }
/// Only the kernel task touches it.
static WORKERS: crate::klock::Mutex<Vec<Worker>> = crate::klock::Mutex::new(Vec::new());

/// `helper_open(HELPER_PDF)` for the process `of`: its handle, and the number of the shared memory. On the kernel task.
pub fn open(of: u32, uid: u32) -> Result<(u32, u32), Errno> {
    tidy();
    // Of the system's own only the printer daemon has documents to draw.
    if proc::system_account(uid) && uid != crate::printport::PRINT_UID { return Err(Errno::Perm); }
    let (all, person, each) = { let w = WORKERS.lock(); (w.len(), w.iter().filter(|w| w.uid == uid).count(), w.iter().filter(|w| w.of == of).count()) };
    let (used, total) = paging::ram_frames();
    let heap = (total / 8).clamp(HEAP_MIN, HEAP_MAX) >> 20 << 20;
    if all >= ALL || (all as u64 + 1) * heap > total / 2 || person >= PERSON || each >= EACH { return Err(Errno::Again); }
    if total.saturating_sub(used) < FREE_MIN { return Err(Errno::NoMem); }
    let image = crate::PROGRAMS.iter().find(|(n, _)| *n == "pdfd").map(|(_, i)| *i).ok_or(Errno::NoSys)?;
    let pid = proc::spawn_held("pdfd", image, PDF_UID, "document").map_err(|e| { serial::write_line(&format!("[fail] pdf: pdfd did not start: {}", e)); Errno::NoMem })?;
    proc::sandbox(pid, sysabi::ALLOW_CONSOLE | sysabi::ALLOW_MEMORY | sysabi::ALLOW_IPC, None);
    proc::set_map_limit(pid, (heap + MORE) / 4096);
    proc::mark_service(pid);
    let made = connect(of, uid, pid, heap);
    match made {
        Ok((h, chan, mem)) => {
            WORKERS.lock().push(Worker { pid, of, uid, chan, mem, gone: 0 });
            proc::release(pid);
            if crate::TEST_SERIAL { serial::write_line(&format!("[ ok ] pdf: a document of pid {} is read in pdfd (pid {}, uid {}, console/memory/messages only, {} MiB heap)", of, pid, PDF_UID, heap >> 20)); }
            Ok((h, mem))
        }
        Err(e) => { let _ = proc::end(pid, 0, true); Err(e) }
    }
}

/// The channel and the memory between the two, and the message that tells the worker of them.
fn connect(of: u32, uid: u32, pid: u32, heap: u64) -> Result<(u32, u32, u32), Errno> {
    let (mine, other) = chan::create(of, uid)?;
    let close = |h| { let _ = chan::close(of, h); };
    let id = chan::chan_of(of, mine).unwrap_or(0);
    let theirs = match chan::give(of, other, pid) { Ok(h) => h, Err(e) => { close(mine); close(other); return Err(e); } };
    let mem = match shm::between(uid, of, pid, ipc::PAGES) { Ok(m) => m, Err(e) => { close(mine); return Err(e); } };
    let mut m = alloc::vec![ipc::MSG_START];
    for w in [mem, theirs, (heap >> 20) as u32, crate::TEST_SERIAL as u32] { m.extend_from_slice(&w.to_le_bytes()); }
    if !proc::kernel_send(pid, &m) { close(mine); shm::detach(mem); return Err(Errno::NoMem); }
    Ok((mine, id, mem))
}

/// Forgets the workers that have ended.
fn tidy() {
    // (Nothing else is locked under this lock: only the kernel task comes here, so the list is taken out meanwhile.)
    let all = core::mem::take(&mut *WORKERS.lock());
    let (there, gone): (Vec<Worker>, Vec<Worker>) = all.into_iter().partition(|w| proc::alive(w.pid));
    *WORKERS.lock() = there;
    for w in gone { shm::detach(w.mem); }
}

/// One pass of the main loop: ends the workers whose program is gone, or has closed the channel, if they do not end by themselves.
pub fn poll(now_ms: u64) {
    if WORKERS.lock().is_empty() { return; }
    tidy();
    let mut over = Vec::new();
    let mut all = core::mem::take(&mut *WORKERS.lock());
    for w in all.iter_mut().filter(|w| !chan::first_open(w.chan)) {
        if w.gone == 0 { w.gone = now_ms.max(1); } else if now_ms.saturating_sub(w.gone) > LEAVE_MS { over.push(w.pid); w.gone = now_ms; }
    }
    *WORKERS.lock() = all;
    for pid in over {
        serial::write_line(&format!("[warn] pdf: pdfd (pid {}) went on without its program; it was ended", pid));
        let _ = proc::end(pid, 0, true);
    }
}
