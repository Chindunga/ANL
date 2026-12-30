//! Helpers: processes of the system's that work for one program alone. `pdfd` reads and draws a PDF document (`abi/pdfipc.rs`,
//! docs/adr/0014-pdf-documents.md), `gpud` computes with a program's shaders (`abi/gpuipc.rs`, docs/AGX.md).
//!
//! A program asks for one with `helper_open`. The kernel starts a process of its own for it, under that helper's account and a
//! sandbox of console, memory and messages, and gives both a channel and shared memory that nobody else can map. From then on
//! the two talk to each other alone; the kernel only sees to it that a worker does not outlive its program, also one that a
//! broken document or an endless shader keeps busy for ever.
use crate::proc::{self, sysabi, sysabi::Errno};
use crate::{chan, gpuport, paging, serial, shm};
use alloc::format;
use alloc::vec::Vec;

#[path = "../../abi/pdfipc.rs"]
#[allow(dead_code)]
pub mod pdfipc;
#[path = "../../abi/gpuipc.rs"]
#[allow(dead_code)]
mod gpuipc;

struct Kind {
    program: &'static str, uid: u32, account: &'static str,
    /// What the log calls it, and what it does.
    area: &'static str, does: &'static str,
    /// The least and the most heap a worker gets (in between: this part of the memory), and what else it maps.
    heap: (u64, u64, u64), more: u64,
    /// Pages of the memory it shares with its program.
    pages: u64,
    /// Workers in all (fewer if their heaps together would be more than half of the memory), of one person, and of one program.
    all: usize, person: usize, each: usize,
}
static KINDS: [Kind; 2] = [
    // (More: the document, the shared memory, its stack.)
    Kind { program: "pdfd", uid: 913, account: "document", area: "pdf", does: "a document of pid", heap: (96 << 20, 256 << 20, 8), more: pdfipc::FILE_MAX + pdfipc::BYTES as u64 + (16 << 20),
        pages: pdfipc::PAGES, all: 8, person: 6, each: 2 },
    // (More: the shared memory, that for whole pictures, its box and window, its stack.)
    Kind { program: "gpud", uid: gpuport::GPU_UID, account: "gpu", area: "gpu", does: "the work of pid", heap: (64 << 20, 128 << 20, 16), more: gpuipc::BYTES as u64 + MORE_ALL + gpuport::MAPS + (16 << 20),
        pages: gpuipc::PAGES, all: 6, person: 4, each: 2 },
];
const GPU: usize = 1;
/// No worker is started with less memory than this free.
const FREE_MIN: u64 = 64 << 20;
/// The most memory for whole pictures that a GPU worker has with its program, of the machine's (this part of it), and in all.
const MORE_PART: u64 = 16;
const MORE_ALL: u64 = 64 << 20;
/// How long a worker may take to notice that its program is gone, before it is ended.
const LEAVE_MS: u64 = 2000;

/// `gone`: when its program was first seen to be done with it (ms, 0: it is not).
struct Worker { kind: usize, pid: u32, of: u32, uid: u32, chan: u32, mem: u32, gone: u64, more: Vec<More> }
/// Memory for whole pictures between a worker and its program. `held`: the kernel holds it, for the two do not both have it yet.
struct More { id: u32, pages: u64, held: bool }
/// Only the kernel task touches it.
static WORKERS: crate::klock::Mutex<Vec<Worker>> = crate::klock::Mutex::new(Vec::new());

/// Whether there is a helper of this number.
pub fn known(kind: u64) -> bool { (sysabi::HELPER_PDF..=sysabi::HELPER_MORE).contains(&kind) }

/// `helper_open(kind, with)` for the process `of`: its handle, and the number of the shared memory. On the kernel task.
pub fn open(kind: u64, with: u64, of: u32, uid: u32) -> Result<(u32, u32), Errno> {
    tidy();
    if !known(kind) { return Err(Errno::Inval); }
    if kind == sysabi::HELPER_MORE { return more(with as u32, with >> 32, of, uid).map(|id| (id, 0)); }
    let nr = (kind - sysabi::HELPER_PDF) as usize;
    let k = &KINDS[nr];
    // Of the system's own only the printer daemon has documents to draw.
    if proc::system_account(uid) && (nr == GPU || uid != crate::printport::PRINT_UID) { return Err(Errno::Perm); }
    let (used, total) = paging::ram_frames();
    let heap = (total / k.heap.2).clamp(k.heap.0, k.heap.1) >> 20 << 20;
    let (all, person, each) = {
        let w = WORKERS.lock();
        let of_kind = || w.iter().filter(|w| w.kind == nr);
        (of_kind().count(), of_kind().filter(|w| w.uid == uid).count(), of_kind().filter(|w| w.of == of).count())
    };
    if all >= k.all || (all as u64 + 1) * heap > total / 2 || person >= k.person || each >= k.each { return Err(Errno::Again); }
    if total.saturating_sub(used) < FREE_MIN { return Err(Errno::NoMem); }
    let image = crate::program(k.program).ok_or(Errno::NoSys)?;
    let pid = proc::spawn_held(k.program, &image, k.uid, k.account).map_err(|e| { serial::write_line(&format!("[fail] {}: {} did not start: {}", k.area, k.program, e)); Errno::NoMem })?;
    proc::sandbox(pid, sysabi::ALLOW_CONSOLE | sysabi::ALLOW_MEMORY | sysabi::ALLOW_IPC, None);
    proc::set_map_limit(pid, (heap + k.more) / 4096);
    proc::mark_service(pid);
    // Its own part of the GPU, if there is one left.
    let line = if nr == GPU { gpuport::claim(pid) } else { (0, 0) };
    match connect(k, of, uid, pid, heap, line) {
        Ok((h, chan, mem)) => {
            WORKERS.lock().push(Worker { kind: nr, pid, of, uid, chan, mem, gone: 0, more: Vec::new() });
            proc::release(pid);
            if crate::TEST_SERIAL {
                let at = if nr != GPU { "" } else if line.0 != 0 { ", with a place on the GPU" } else { ", without a GPU" };
                serial::write_line(&format!("[ ok ] {}: {} {} is {} in {} (pid {}, uid {}, console/memory/messages only, {} MiB heap{})", k.area, k.does, of, if nr == GPU { "done" } else { "read" }, k.program, pid, k.uid, heap >> 20, at));
            }
            Ok((h, mem))
        }
        Err(e) => { let _ = proc::end(pid, 0, true); Err(e) }
    }
}

/// The channel and the memory between the two, and the message that tells the worker of them.
fn connect(k: &Kind, of: u32, uid: u32, pid: u32, heap: u64, line: (u32, u32)) -> Result<(u32, u32, u32), Errno> {
    let (mine, theirs, id) = chan::between(of, pid, uid)?;
    let close = |h| { let _ = chan::close(of, h); };
    let mem = match shm::between(uid, of, pid, k.pages) { Ok(m) => m, Err(e) => { close(mine); return Err(e); } };
    const { assert!(pdfipc::MSG_START == gpuipc::MSG_START) };
    let mut m = alloc::vec![pdfipc::MSG_START];
    for w in [mem, theirs, (heap >> 20) as u32, crate::TEST_SERIAL as u32] { m.extend_from_slice(&w.to_le_bytes()); }
    if k.uid == gpuport::GPU_UID { for w in [line.0, line.1] { m.extend_from_slice(&w.to_le_bytes()); } }
    if !proc::kernel_send(pid, &m) { close(mine); shm::detach(mem); return Err(Errno::NoMem); }
    Ok((mine, id, mem))
}

/// Memory of so many pages for whole pictures, between the process `of` and the GPU worker at the other end of its handle `h`. Both can map it
/// by its number; it goes when both have let go of it, or the worker has ended before.
fn more(h: u32, pages: u64, of: u32, uid: u32) -> Result<u32, Errno> {
    const { assert!(gpuipc::LENT_BYTES as u64 == sysabi::HELPER_PAGES * 4096 && sysabi::HELPER_PAGES * 4096 <= MORE_ALL) };
    if pages == 0 || pages > sysabi::HELPER_PAGES { return Err(Errno::Inval); }
    let chan = chan::chan_of(of, h).ok_or(Errno::Inval)?;
    let (used, total) = paging::ram_frames();
    // (As in `tidy`: the list is taken out meanwhile.)
    let mut all = core::mem::take(&mut *WORKERS.lock());
    let r = (|| {
        let w = all.iter_mut().find(|w| w.chan == chan && w.of == of && w.kind == GPU).ok_or(Errno::Inval)?;
        // (What nobody has mapped by now, because the worker would not take it, say, is not wanted any more.)
        for m in w.more.iter_mut().filter(|m| m.held && shm::holders(m.id) == 1) { shm::detach(m.id); m.held = false; }
        handed(&mut w.more);
        let there: u64 = w.more.iter().map(|m| m.pages).sum();
        if w.more.len() >= gpuipc::LENT || there + pages > (MORE_ALL / 4096).min(total / MORE_PART / 4096) { return Err(Errno::Again); }
        if total.saturating_sub(used) < FREE_MIN + pages * 4096 { return Err(Errno::NoMem); }
        w.more.try_reserve(1).map_err(|_| Errno::NoMem)?;
        let id = shm::between(uid, of, w.pid, pages)?;
        w.more.push(More { id, pages, held: true });
        Ok(id)
    })();
    *WORKERS.lock() = all;
    r
}
/// Lets go of memory for pictures that both have mapped, and forgets what is gone. (Whoever has it mapped keeps it.)
fn handed(more: &mut Vec<More>) {
    for m in more.iter_mut().filter(|m| m.held && shm::holders(m.id) > 2) { shm::detach(m.id); m.held = false; }
    more.retain(|m| m.held || shm::there(m.id));
}

/// Forgets the workers that have ended.
fn tidy() {
    // (Nothing else is locked under this lock: only the kernel task comes here, so the list is taken out meanwhile.)
    let all = core::mem::take(&mut *WORKERS.lock());
    let (mut there, gone): (Vec<Worker>, Vec<Worker>) = all.into_iter().partition(|w| proc::alive(w.pid));
    for w in &mut there { handed(&mut w.more); }
    *WORKERS.lock() = there;
    for w in gone { shm::detach(w.mem); for m in w.more.iter().filter(|m| m.held) { shm::detach(m.id); } }
    gpuport::tidy();
}

/// One pass of the main loop: ends the workers whose program is gone, or has closed the channel, if they do not end by themselves.
pub fn poll(now_ms: u64) {
    if WORKERS.lock().is_empty() { return gpuport::tidy(); }
    tidy();
    let mut over = Vec::new();
    let mut all = core::mem::take(&mut *WORKERS.lock());
    for w in all.iter_mut().filter(|w| !chan::first_open(w.chan)) {
        if w.gone == 0 { w.gone = now_ms.max(1); } else if now_ms.saturating_sub(w.gone) > LEAVE_MS { over.push((w.kind, w.pid)); w.gone = now_ms; }
    }
    *WORKERS.lock() = all;
    for (kind, pid) in over {
        serial::write_line(&format!("[warn] {}: {} (pid {}) went on without its program; it was ended", KINDS[kind].area, KINDS[kind].program, pid));
        let _ = proc::end(pid, 0, true);
    }
}
