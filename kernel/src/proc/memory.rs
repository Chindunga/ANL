//! Process memory: the budget, reclaim and out-of-memory policy, page faults, mapping requests, swap, and copies
//! to and from user memory.
use super::*;

/// Tracks how long a task has waited for one swapped page; false once it has waited too long.
pub(super) fn pagein_wait(t: &mut Task, va: u64, now: u64) -> bool {
    let (a, start, last) = t.pwait;
    let start = if a != va || now > last + 100 { now } else { start };
    t.pwait = (va, start, now);
    now <= start + PAGEIN_TICKS
}

/// Copies `len` bytes in from user space (the caller checked the range).
pub(super) fn user_copy(sp: &Space, ptr: u64, len: u64) -> Option<Vec<u8>> {
    sp.read_vec(ptr, len as usize).filter(|v| v.len() as u64 == len)
}

pub(super) fn copy_out(sp: &Space, ptr: u64, data: &[u8]) -> bool { sp.write_all(ptr, data) }

pub(super) static OOM_KILLS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// Free frames below which the system counts as out of memory. (Programs' pages come from the frame pool only: what the
/// kernel needs for itself is in its heap, which they cannot use up.)
const FRAMES_RESERVE: u64 = 8 << 20 >> 12;

/// Pages the machine has for people's programs together (`pressure::share`), and what an administrator set instead (0: nothing).
static SHARE: AtomicU64 = AtomicU64::new(sysabi::USER_BUDGET_PAGES);
static SET_SHARE: AtomicU64 = AtomicU64::new(0);
/// Says how much memory was found for page frames, once, at the start.
pub fn memory_found(bytes: u64) { SHARE.store(crate::pressure::share(bytes / 4096), Ordering::Relaxed); }
/// Pages the programs of all people may have together, shared memory included.
pub fn program_memory() -> u64 { match SET_SHARE.load(Ordering::Relaxed) { 0 => SHARE.load(Ordering::Relaxed), n => n } }
/// The setting `program-memory`: so many MiB, or 0 for what the machine has. True if that is a change.
pub fn set_program_memory(mib: u64) -> bool { SET_SHARE.swap(mib * 256, Ordering::Relaxed) != mib * 256 }
/// The setting, in MiB (0: what the machine has).
pub fn set_memory() -> u64 { SET_SHARE.load(Ordering::Relaxed) / 256 }
/// Pages a program that starts now may map.
pub fn program_limit() -> u64 { crate::pressure::one_program(program_memory()) }
/// Huge pages come from the kernel's heap, so all programs together may have no more than this many pages in them.
const HUGE_ALL: u64 = 12_288;

/// How long a program may wait for a page on disk, in ticks, before it is ended.
pub(super) const PAGEIN_TICKS: u64 = 1500;

/// Pages taken from programs running on other CPUs while a request waited for room (`mem_stat` 22).
pub static SYNC_RECLAIMED: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// User pages in use: resident pages of live address spaces plus shared objects.
/// System servers (`mark_service`: drivers, file systems, media, network, power, desktop) are not counted: each
/// has its own map limit, and they hold what the kernel held for them before they moved out.
pub(super) fn user_in_use(s: &Sched) -> u64 {
    s.tasks.iter().flatten().filter(|t| t.state != State::Dead && !t.service).filter_map(|t| t.own(&s.spaces)).map(|sp| sp.pages() as u64).sum::<u64>() + crate::shm::total_pages()
}

/// Pages promised to all processes: their mappings (whether touched or not) and grown heaps, plus shared objects.
/// Commit policy (`overcommit`): mode and ratio in percent.
pub(super) static OVERCOMMIT: AtomicU64 = AtomicU64::new(sysabi::OVERCOMMIT_HEURISTIC | sysabi::OVERCOMMIT_RATIO_DEFAULT << 8);

/// The most pages all processes may be promised under the current policy and swap space.
pub(super) fn commit_limit() -> u64 {
    let p = OVERCOMMIT.load(Ordering::Relaxed);
    let swap = crate::swap::DISK_CAPACITY.load(Ordering::Relaxed);
    match p & 0xff {
        sysabi::OVERCOMMIT_STRICT => program_memory() + swap,
        sysabi::OVERCOMMIT_ALWAYS => u64::MAX,
        _ => program_memory() * (p >> 8) / 100 + swap,
    }
}

pub(super) fn committed(s: &Sched) -> u64 {
    s.tasks.iter().flatten().filter(|t| t.state != State::Dead && !t.service && t.own(&s.spaces).is_some()).map(|t| t.own(&s.spaces).unwrap().mapped + t.heap).sum::<u64>() + crate::shm::total_pages()
}

pub(super) fn over_budget(s: &Sched, extra: u64) -> bool {
    let (used, total) = crate::paging::ram_frames();
    user_in_use(s).saturating_add(extra) > program_memory() || total.saturating_sub(used) / 4096 < FRAMES_RESERVE.saturating_add(extra)
}

/// The ordinary-user process holding the most memory, where that of a session in the background counts for more
/// (`pressure`). The kernel, drivers, system servers (file systems, media, desktop), the admin's processes, the shell and the service manager are never chosen.
pub(super) fn oom_victim(s: &Sched) -> Option<usize> {
    let mut best: Option<(usize, u64)> = None;
    for (i, t) in s.tasks.iter().enumerate() {
        let Some(t) = t else { continue };
        let Some(sp) = t.own(&s.spaces) else { continue };
        if t.state == State::Dead || t.pid == 0 || is_init(t.pid) || t.idle || t.uid == 0 || t.service || text(&t.name) == "aush" || crate::udrv::granted(t.pid) { continue; }
        let n = crate::pressure::end_weight(s.parked.contains(&t.uid), sp.pages() as u64);
        if n > 0 && best.is_none_or(|(_, b)| n >= b) { best = Some((i, n)); }
    }
    best.map(|(i, _)| i)
}

#[derive(PartialEq, Eq)]
pub(super) enum Room { Ok, SelfKilled, Refused, Wait }

/// Searches for pages to swap out, and the longest one took (TSC cycles). Everything else waits meanwhile: the
/// scheduler is locked and interrupts are off.
static RECLAIMS: AtomicU64 = AtomicU64::new(0);
static RECLAIM_LONGEST: AtomicU64 = AtomicU64::new(0);
/// How often pages to swap out were searched for, and the longest search in microseconds.
pub fn reclaim_times() -> (u64, u64) { (RECLAIMS.load(Ordering::Relaxed), tsc_us(RECLAIM_LONGEST.load(Ordering::Relaxed))) }

/// Swaps out pages of processes that are ready, sleeping or blocked in a call (not the buffers of the call itself). Spaces running on another CPU are only touched when `deferred`: their pages go to limbo and the caller must run a TLB shootdown and `finish_limbo`.
/// Returns the pages freed.
pub(super) fn reclaim(s: &mut Sched, want: u64, deferred: bool) -> u64 {
    if !crate::swap::room(1) && !s.tasks.iter().flatten().any(|t| t.own(&s.spaces).is_some_and(|sp| sp.droppable())) { return 0; }
    let begun = crate::entropy::tsc();
    let got = reclaim_from(s, want, deferred);
    crate::swap::RECLAIMED.fetch_add(got, Ordering::Relaxed);
    RECLAIMS.fetch_add(1, Ordering::Relaxed);
    RECLAIM_LONGEST.fetch_max(crate::entropy::tsc().saturating_sub(begun), Ordering::Relaxed);
    got
}
fn reclaim_from(s: &mut Sched, want: u64, deferred: bool) -> u64 {
    let cpu = smp::cpu() as u8;
    let mut c: Vec<(bool, usize, (usize, bool, Vec<(u64, u64)>))> = Vec::new();
    for (i, t) in s.tasks.iter().enumerate() {
        let Some(t) = t else { continue };
        let Some(sp) = t.own(&s.spaces) else { continue };
        // System servers (file systems, media, desktop) are left alone: the kernel reads and writes their buffers directly.
        if t.idle || t.pid == 0 || t.service || crate::udrv::granted(t.pid) { continue; }
        // Programs blocked in a call are fine: the buffers the kernel still has to fill or read stay put (see `pins`).
        // Service requests in flight (memory setup, drivers) read their buffers at once, so those are left alone.
        if s.tasks.iter().flatten().any(|o| o.group == t.group && matches!(o.state, State::Grow | State::Driver | State::Dead) && o.pid != 0) { continue; }
        let busy = (t.on != NONE && t.on != cpu) || s.tasks.iter().flatten().any(|o| o.group == t.group && o.on != NONE && o.on != cpu);
        if busy && !deferred { continue; }
        let mut pins: Vec<(u64, u64)> = Vec::new();
        for o in s.tasks.iter().flatten().filter(|o| o.group == t.group) {
            match o.state {
                State::Input => pins.push((o.req.0, o.req.1)),
                State::Call => { pins.push((o.req.0, o.req.1)); pins.push((o.req.2, o.req.3)); }
                State::MsgWait(_) => pins.push((o.req.0, o.req.1.max(1))),
                State::WaitChild(_) => pins.push((o.req.0, 8)),
                _ => {}
            }
        }
        c.push((s.parked.contains(&t.uid), sp.pages(), (i, busy, pins)));
    }
    crate::pressure::swap_order(&mut c);
    let mut got = 0;
    for pass in 0..2 {
        for (i, _, busy, pins) in c.iter().map(|x| (x.2.0, x.1, x.2.1, &x.2.2)) {
            if got >= want { return got; }
            if let Some(sp) = s.tasks[i].as_mut().and_then(|t| t.own_mut(&mut s.spaces)) { got += if busy { sp.reclaim_limbo(want - got, pass == 1, pins) } else { sp.reclaim(want - got, pass == 1, pins) }; }
        }
    }
    got
}

/// Whether a memory request of task `i` may still wait for limbo pages (2 seconds from its first wait).
pub(super) fn mem_may_wait(s: &mut Sched, i: usize) -> bool {
    let now = TICKS.load(Ordering::Relaxed);
    let Some(t) = s.tasks[i].as_mut() else { return false };
    if t.nowait == 0 { t.nowait = now.max(1); }
    now <= t.nowait + 200
}

/// Makes room for `extra` pages by ending the biggest ordinary-user process, instead of refusing the request.
/// `me` is the pid asking; if it is the one ended the answer is `SelfKilled`.
pub(super) fn make_room(s: &mut Sched, me: u32, extra: u64) -> Room { make_room_wait(s, me, extra, false) }

/// `make_room`, where the caller can try again shortly (`Room::Wait`): pages just taken from programs running on
/// other CPUs are still in limbo until the kernel task's next TLB shootdown, so their frames are not free yet, and swap
/// that fills the memory set aside for it is on its way to the disk.
pub(super) fn make_room_wait(s: &mut Sched, me: u32, extra: u64, may_wait: bool) -> Room {
    if over_budget(s, extra) {
        let over = user_in_use(s).saturating_add(extra).saturating_sub(program_memory());
        reclaim(s, over.max(1) + 32, false);
    }
    if over_budget(s, extra) {
        // Synchronous reclaim from running programs: their pages go to limbo now (the entries are cleared
        // atomically, the frames are kept until every CPU has flushed), so nobody has to be ended for them.
        let over = user_in_use(s).saturating_add(extra).saturating_sub(program_memory());
        let got = reclaim(s, over.max(1) + 32, true);
        SYNC_RECLAIMED.fetch_add(got, Ordering::Relaxed);
        let coming = got > 0 || crate::swap::LIMBO.load(Ordering::Relaxed) > 0 || crate::swap::spill_due(TICKS.load(Ordering::Relaxed));
        if over_budget(s, extra) && may_wait && coming { return Room::Wait; }
    }
    for _ in 0..4 {
        if !over_budget(s, extra) { return Room::Ok; }
        let Some(i) = oom_victim(s) else { return Room::Refused };
        let now = TICKS.load(Ordering::Relaxed);
        let (pid, group) = { let v = s.tasks[i].as_mut().unwrap(); v.state = State::Dead; v.code = sysabi::EXIT_OOM; v.died = now; (v.pid, v.group) };
        end_group(s, group, sysabi::EXIT_OOM);
        OOM_KILLS.fetch_add(1, Ordering::Relaxed);
        if pid == me || s.tasks.iter().flatten().any(|t| t.pid == me && t.group == group) { return Room::SelfKilled; }
    }
    if over_budget(s, extra) { Room::Refused } else { Room::Ok }
}

/// Result of trying to resolve a user page fault without killing the task.
/// `Wait`: the page is on its way; the task sleeps (`page_wait`) and then makes the access again.
pub enum Resolved { Handled, Wait, NotMine, Oom }

/// Demand paging and copy-on-write for the mmap area. Never allocates: frames come from a pool the kernel task keeps full.
pub fn demand_fault(f: &x86_64::structures::idt::InterruptStackFrame, addr: u64, code: x86_64::structures::idt::PageFaultErrorCode) -> Resolved {
    use x86_64::structures::idt::PageFaultErrorCode as E;
    if f.code_segment.0 & 3 != 3 { return Resolved::NotMine; }
    let (write, exec, prot) = (code.contains(E::CAUSED_BY_WRITE), code.contains(E::INSTRUCTION_FETCH), code.contains(E::PROTECTION_VIOLATION));
    if code.contains(E::MALFORMED_TABLE) { return Resolved::NotMine; }
    let cpu = smp::cpu();
    let mut lock = SCHED.lock(); let s = &mut *lock;
    let cur = s.cur[cpu];
    let (pid, uid) = { let t = s.tasks[cur].as_ref().unwrap(); (t.pid, t.uid) };
    let Some(sp) = s.tasks[cur].as_mut().unwrap().sp_mut(&mut s.spaces) else { return Resolved::NotMine };
    if !prot && uid != 0 && !exec {
        // A page about to be filled counts against the system budget first.
        if sp.is_guard(addr) { s.tasks[cur].as_mut().unwrap().guard = true; return Resolved::NotMine; }
        if over_budget(s, 1) {
            // Wait (by retrying the fault) up to 2 seconds for pages taken from running programs to be freed.
            let now = TICKS.load(Ordering::Relaxed);
            let t = s.tasks[cur].as_ref().unwrap();
            let may_wait = t.nowait == 0 || now <= t.nowait + 200;
            match make_room_wait(s, pid, 1, may_wait) {
                Room::Ok => {}
                Room::Wait => { let t = s.tasks[cur].as_mut().unwrap(); if t.nowait == 0 { t.nowait = now.max(1); } return Resolved::Wait; }
                _ => return Resolved::Oom,
            }
        }
    }
    let injected = !prot && crate::faultinj::fail_named(crate::faultinj::Point::PageIn, &s.tasks[cur].as_ref().unwrap().name);
    let Some(sp) = s.tasks[cur].as_mut().unwrap().sp_mut(&mut s.spaces) else { return Resolved::NotMine };
    match if injected { paging::Fault::NoFrame } else { sp.fault_in(addr, write, exec) } {
        paging::Fault::Mapped if prot && !write => Resolved::NotMine,
        paging::Fault::Mapped => { s.tasks[cur].as_mut().unwrap().nowait = 0; Resolved::Handled }
        paging::Fault::NoFrame => {
            let now = TICKS.load(Ordering::Relaxed);
            let t = s.tasks[cur].as_mut().unwrap();
            let r = if t.nowait == 0 { t.nowait = now.max(1); Resolved::Handled } else if now > t.nowait + 200 { Resolved::Oom } else { Resolved::Wait };
            // The pool ran dry between two desktop passes: take a few frames here, without waiting for any lock,
            // rather than leave the program stalled until the next pass.
            drop(lock);
            if matches!(r, Resolved::Handled | Resolved::Wait) { paging::pool_refill_nowait(32); }
            r
        }
        paging::Fault::Wait => {
            let now = TICKS.load(Ordering::Relaxed);
            let _ = crate::swap::take_want();
            let t = s.tasks[cur].as_mut().unwrap();
            t.pagein = addr & !0xFFF;
            if pagein_wait(t, t.pagein, now) { Resolved::Wait } else { Resolved::NotMine }
        }
        paging::Fault::Guard => { s.tasks[cur].as_mut().unwrap().guard = true; Resolved::NotMine }
        paging::Fault::Segv => Resolved::NotMine,
    }
}

/// What the kernel task asks of a file for a program: map it, map it shared and writable (the write check too), map
/// it page by page if it can be held, start it, or write mapped bytes back.
pub enum FileOp<'a> { Map, MapShared, MapWrite, MapWriteback, MapParts, Exec, Write(&'a [u8], &'a vfs::MappingBinding) }
/// The answer: what is in it, or for `MapParts` the file itself.
pub enum Filed { Bytes(Vec<u8>, Option<vfs::MappingBinding>), Held(crate::filemap::HeldFile) }
impl Filed {
    fn bytes(self) -> Result<Vec<u8>, Errno> { match self { Filed::Bytes(b, _) => Ok(b), Filed::Held(_) => Err(Errno::Inval) } }
    fn len(&self) -> u64 { match self { Filed::Bytes(b, _) => b.len() as u64, Filed::Held(h) => h.size() } }
}

/// Serves the setup calls that allocate (`mem_grow`, `mem_shrink`, `spawn`, `thread`, `mmap`, `munmap`,
/// `mprotect`, `shm_open`, `shm_unlink`) for the kernel task, which owns the heap, and keeps the page-fault
/// frame pool full. `spawner(name, image, uid, user)` starts a signed system program by name, or the signed program or package `image` read from a file (by `filer`, with the caller's rights), for a user; `filer` reads a file for
/// `mmap` with the caller's rights (or refuses).
pub fn serve_memory(spawner: &mut dyn FnMut(&str, Option<&[u8]>, u32, &str) -> Result<u32, Errno>, filer: &mut dyn FnMut(u32, &str, u32, &str, FileOp) -> Result<Filed, Errno>) {
    serve_memory_of(None, false, spawner, filer)
}

/// `serve_memory` for one process only (its requests that need files or new processes are refused): for kernel
/// code that waits on a program it started, while the desktop loop is not running.
pub fn serve_memory_only(pid: u32) {
    serve_memory_of(Some(pid), false, &mut |_, _, _, _| Err(Errno::Perm), &mut |_, _, _, _, _| Err(Errno::Perm));
    flush_kick();
}

/// Every process's requests that need no file and no new process (anonymous and shared mappings, unmapping,
/// protection, heap growth, page-out, shared objects); the rest wait for `serve_memory`. For kernel code that waits
/// a long time (the desktop loop while `desktopd` draws): a program's `munmap` used to wait for the end of that
/// pass, 30 to 35 us a page for 8 MiB.
pub fn serve_memory_quick() {
    serve_memory_of(None, true, &mut |_, _, _, _| Err(Errno::Perm), &mut |_, _, _, _, _| Err(Errno::Perm));
    flush_kick();
}

/// Gives the next slice of a `MAP_POPULATE` mapping its memory: `t.req` says where it is, its pages and how many have
/// theirs. The mapping's address once all have; `None` if there is more to do in the next pass, which `t` is made ready
/// for (23, or, if there is no memory left, 5: what is there is unmapped as the program itself would, as other threads may
/// have found it, and the answer is `NoMem`).
fn fill_slice(t: &mut Task, spaces: &mut Spaces) -> Option<u64> {
    let (va, pages, done, _) = t.req;
    let n = paging::SLICE.min(pages - done);
    if !t.sp_mut(spaces).is_some_and(|sp| sp.fill(va + done * 4096, n)) {
        (t.svc, t.req, t.req2, t.taken) = (5, (va, pages * 4096, 0, 0), (Errno::NoMem.ret(), 0), false);
        return None;
    }
    if done + n == pages { return Some(va); }
    (t.svc, t.req.2, t.taken) = (23, done + n, false);
    None
}

pub(super) fn serve_memory_of(only: Option<u32>, quick: bool, spawner: &mut dyn FnMut(&str, Option<&[u8]>, u32, &str) -> Result<u32, Errno>, filer: &mut dyn FnMut(u32, &str, u32, &str, FileOp) -> Result<Filed, Errno>) {
    struct Job { pid: u32, kind: u8, name: String, uid: u32, user: String, req: (u64, u64, u64, u64), group: u32, space: Option<SpaceId>, cr3: u64, prio: u8, nice: i8, tname: [u8; 16], data: Vec<u8>, writeback: Option<paging::Writeback> }
    paging::pool_refill();
    let mut jobs: Vec<Job> = Vec::new();
    let user_bytes = |sp: &Space, ptr: u64, len: u64| -> Vec<u8> {
        sp.read_vec(ptr, len as usize).unwrap_or_default()
    };
    // Calls that are done once every processor has flushed its translations, with the answer (`None`: there is more to do), and
    // for a change of rights what is to be granted then: before it, rights were only taken away.
    struct Pending { pid: u32, group: u32, ret: Option<u64>, protect: Option<(u64, u64, bool, bool)> }
    let mut pending: Vec<Pending> = Vec::new();
    let mut more = false;
    // Pages handled so far with the lock held: past two slices the rest has its turn in the next pass, which begins with it.
    let mut work = 0;
    static TURN: AtomicUsize = AtomicUsize::new(0);
    let flush_through = without_interrupts(|| {
        let mut lock = SCHED.lock(); let s = &mut *lock;
        let first = TURN.swap(0, Ordering::Relaxed);
        for i in (0..MAX).map(|k| (first + k) % MAX) {
            // Does the process have other threads (which may be running on other CPUs)?
            let multi = match s.tasks[i].as_ref() {
                Some(t) if t.state == State::Grow && !t.taken && t.on == NONE => space_has_peer(s, t.group, t.pid),
                _ => false,
            };
            let Some(t) = s.tasks[i].as_mut() else { continue };
            if t.state != State::Grow || t.taken || t.on != NONE { continue; }
            if only.is_some_and(|p| t.group != p) { continue; }
            if quick && (matches!(t.svc, 2 | 3 | 11 | 20 | 22) || (t.svc == 4 && t.req.2 & sysabi::MAP_FILE != 0)) { continue; }
            // What was changed in this address space must have reached every processor before anything else is changed there: a
            // new mapping at an address just given back would else still be the old one for some thread.
            if pending.iter().any(|p| p.group == t.group) { more = true; continue; }
            if work >= 2 * paging::SLICE && matches!(t.svc, 4 | 5 | 6 | 10 | 23) {
                more = true;
                if TURN.load(Ordering::Relaxed) == 0 { TURN.store(i, Ordering::Relaxed); }
                continue;
            }
            t.taken = true;
            let (pid, uid, svc, req, req2) = (t.pid, t.uid, t.svc, t.req, t.req2);
            let (pages, group) = (req.0, t.group);
            let top = USER_BASE + sysabi::HEAP_OFFSET + t.hbase;
            match svc {
                1 => {
                    // (Never more than a program's image and heap may have, `Space::image_limit`: less than a slice.)
                    let mut freed = 0;
                    if let Some(sp) = t.sp_mut(&mut s.spaces) {
                        sp.defer = multi;
                        if !multi { sp.flush_later(); }
                        while freed < pages && sp.unmap_user(top + (t.heap - 1 - freed) * 4096) { freed += 1; }
                    }
                    t.heap -= freed;
                    let ret = if freed == pages { 0 } else { Errno::Fault.ret() };
                    // As for `munmap`: other threads may still write to these pages until a shootdown.
                    if multi { pending.push(Pending { pid, group, ret: Some(ret), protect: None }); } else { complete(t, &s.spaces, 0, 0, &[], ret); }
                }
                11 => {
                    // msync: copy the mapping now; the file is written after the lock is dropped.
                    let entry = t.sp(&s.spaces).and_then(|sp| sp.files.iter().find(|f| f.start == req.0).cloned());
                    match entry {
                        None => complete(t, &s.spaces, 0, 0, &[], Errno::Inval.ret()),
                        Some(f) if !f.live() => complete(t, &s.spaces, 0, 0, &[], Errno::NoEnt.ret()),
                        Some(f) => {
                            match t.sp(&s.spaces).and_then(|sp| user_copy(sp, f.start, f.len)) {
                                None => complete(t, &s.spaces, 0, 0, &[], Errno::Again.ret()),
                                Some(data) => jobs.push(Job { pid, kind: 11, name: String::from(f.binding.path()), uid, user: text(&t.user), req, group: t.group, space: None, cr3: 0, prio: 0, nice: 0, tname: t.name, data, writeback: Some(f) }),
                            }
                        }
                    }
                }
                2 | 3 | 20 | 22 => {
                    let (mut name, mut data) = (Vec::new(), Vec::new());
                    if t.svc == 2 || t.svc == 20 { if let Some(sp) = t.sp(&s.spaces) { name = user_bytes(sp, t.req.0, t.req.1); if req2.1 > 0 { data = user_bytes(sp, req2.0, req2.1); } } }
                    jobs.push(Job { pid: t.pid, kind: t.svc, name: String::from_utf8_lossy(&name).into_owned(), uid: t.uid, user: text(&t.user), req: t.req,
                        group: t.group, space: t.space, cr3: t.cr3, prio: t.prio, nice: t.nice, tname: t.name, data, writeback: None });
                }
                4 if req.2 & sysabi::MAP_FILE != 0 => {
                    let path = t.sp(&s.spaces).map(|sp| user_bytes(sp, req.3, req2.0)).unwrap_or_default();
                    jobs.push(Job { pid, kind: 9, name: String::from_utf8_lossy(&path).into_owned(), uid, user: text(&t.user), req, group: t.group, space: None, cr3: 0, prio: 0, nice: 0, tname: t.name, data: Vec::new(), writeback: None });
                }
                4 => {
                    // Anonymous pages are only counted when touched (demand paging); shared pages already exist.
                    let (len, prot, flags, obj) = req;
                    let pages = len.div_ceil(4096);
                    let huge = flags & sysabi::MAP_HUGE != 0;
                    let eager = flags & sysabi::MAP_POPULATE != 0 || huge;
                    let huge_now = if huge { s.tasks.iter().flatten().filter_map(|t| t.own(&s.spaces)).map(|sp| sp.huge_pages()).sum::<u64>() } else { 0 };
                    // Global commit accounting: lazy pages count too, so many untouched mappings cannot promise far more than exists.
                    let may_wait = mem_may_wait(s, i);
                    let room = if committed(s).saturating_add(pages) > commit_limit() || huge_now + if huge { pages } else { 0 } > HUGE_ALL { Room::Refused } else if eager { make_room_wait(s, pid, pages, may_wait) } else { Room::Ok };
                    let Some(t) = s.tasks[i].as_mut() else { continue };
                    if t.state == State::Dead { continue; }
                    // Pages were taken from running programs: try again once the kernel task has freed them.
                    if room == Room::Wait { t.taken = false; continue; }
                    t.nowait = 0;
                    let ret = if room == Room::Refused { Errno::NoMem.ret() } else if room == Room::SelfKilled { continue } else {
                        let write = prot & 2 != 0;
                        let r = if huge {
                            match t.sp_mut(&mut s.spaces) { Some(sp) => sp.mmap_huge(pages / sysabi::HUGE_PAGES, write), None => Err(Errno::Fault) }
                        } else if flags & sysabi::MAP_SHM != 0 {
                            match crate::shm::attach(obj as u32, uid, group, pages, flags & sysabi::MAP_PRIVATE != 0) {
                                Ok(frames) => match t.sp_mut(&mut s.spaces) { Some(sp) => sp.mmap_region(pages, write, paging::Kind::Shm(obj as u32), flags & sysabi::MAP_PRIVATE != 0, false, frames, req2.1), None => { crate::shm::detach(obj as u32); Err(Errno::Fault) } },
                                Err(e) => Err(e),
                            }
                        } else { match t.sp_mut(&mut s.spaces) { Some(sp) => sp.mmap_region(pages, write, paging::Kind::Anon, false, false, Vec::new(), req2.1), None => Err(Errno::Fault) } };
                        match r {
                            Ok(va) if eager && !huge && flags & sysabi::MAP_SHM == 0 => {
                                t.req = (va, pages, 0, 0);
                                work += pages.min(paging::SLICE);
                                match fill_slice(t, &mut s.spaces) { Some(va) => va, None => { more = true; continue; } }
                            }
                            Ok(va) => va,
                            Err(e) => e.ret(),
                        }
                    };
                    complete(t, &s.spaces, 0, 0, &[], ret);
                }
                23 => {
                    work += paging::SLICE.min(req.1 - req.2);
                    match fill_slice(t, &mut s.spaces) { Some(va) => complete(t, &s.spaces, 0, 0, &[], va), None => more = true }
                }
                5 | 6 | 10 => {
                    // As much of it as one hold of the lock may take; `req2.0` counts the pages moved so far (or is what `fill_slice` says).
                    work += req.1.div_ceil(4096).min(paging::SLICE);
                    let (w, x) = (req.2 & sysabi::PROT_WRITE != 0, req.2 & sysabi::PROT_EXEC != 0);
                    let step = |sp: &mut Space| -> Result<(u64, u64), Errno> {
                        sp.defer = multi;
                        if !multi { sp.flush_later(); }
                        let n = sp.slice(req.0, req.1)?;
                        let moved = match svc {
                            5 => sp.munmap(req.0, n).map(|()| 0),
                            // (The whole of it is looked at each time, so that nothing is changed of one that is wrong.)
                            6 => { sp.may_protect(req.0, req.1, w, x)?; if multi { sp.prepare_protect(req.0, n, w, x) } else { sp.protect(req.0, n, w, x) }.map(|()| 0) }
                            _ if multi => sp.pageout_limbo(req.0, n),
                            _ => sp.pageout(req.0, n, req.2 & sysabi::PAGEOUT_FORCE != 0),
                        }?;
                        Ok((n, moved))
                    };
                    let mut protect = None;
                    let ret = match t.sp_mut(&mut s.spaces).ok_or(Errno::Fault).and_then(step) {
                        Ok((n, moved)) => {
                            if svc == 6 { protect = Some((req.0, n, w, x)); }
                            if n < req.1 { (t.req.0, t.req.1, t.req2.0) = (req.0 + n, req.1 - n, req2.0 + moved); None } else { Some(req2.0 + moved) }
                        }
                        Err(e) => Some(e.ret()),
                    };
                    // Other threads may hold translations of the changed pages: finish after a TLB shootdown.
                    if multi { pending.push(Pending { pid, group, ret, protect }); } else if let Some(ret) = ret { complete(t, &s.spaces, 0, 0, &[], ret); } else { (t.taken, more) = (false, true); }
                }
                7 | 8 => {
                    let name = t.sp(&s.spaces).map(|sp| user_bytes(sp, req.0, req.1)).unwrap_or_default();
                    let create = svc == 7 && req.3 & sysabi::SHM_CREATE != 0;
                    // Revalidate snapshotted user data before the reclaimer has any side effects.
                    if svc == 7 && (req.2 > sysabi::SHM_MAX_PAGES || !crate::shm::valid_name(&name)) {
                        complete(t, &s.spaces, 0, 0, &[], Errno::Inval.ret()); continue;
                    }
                    let room = if create { make_room(s, pid, req.2) } else { Room::Ok };
                    let Some(t) = s.tasks[i].as_mut() else { continue };
                    if t.state == State::Dead { continue; }
                    let ret = if room != Room::Ok { Errno::NoMem.ret() } else if svc == 7 {
                        match crate::shm::open(uid, &name, req.2, req.3) { Ok(id) => id as u64, Err(e) => e.ret() }
                    } else {
                        match crate::shm::unlink(uid, &name) { Ok(()) => 0, Err(e) => e.ret() }
                    };
                    complete(t, &s.spaces, 0, 0, &[], ret);
                }
                21 => {
                    let g = t.group;
                    let room = make_room(s, pid, crate::soundport::ipc::PAGES);
                    let gone = |p: u32| !s.tasks.iter().flatten().any(|t| t.pid == p && t.state != State::Dead);
                    let made = if room != Room::Ok { Err(Errno::NoMem) } else { crate::soundport::open(g, uid, req.1 as u32, gone) };
                    if let Ok((_, soundd)) = made { wake_sleeper(s, soundd); }
                    let ret = match made { Ok((id, _)) => id as u64, Err(e) => e.ret() };
                    let Some(t) = s.tasks[i].as_mut() else { continue };
                    if t.state != State::Dead { complete(t, &s.spaces, 0, 0, &[], ret); }
                }
                _ => {
                    // mem_grow: refuse only when no process can be ended to make room.
                    let may_wait = mem_may_wait(s, i);
                    let room = make_room_wait(s, pid, pages, may_wait);
                    let Some(t) = s.tasks[i].as_mut() else { continue };
                    if t.state == State::Dead { continue; }
                    if room == Room::Wait { t.taken = false; continue; }
                    t.nowait = 0;
                    let base = top + t.heap * 4096;
                    let mut done = 0;
                    if room == Room::Ok {
                        if let Some(sp) = t.sp_mut(&mut s.spaces) {
                            while done < pages && sp.map_user(base + done * 4096, true, false).is_ok() { done += 1; }
                        }
                    }
                    t.heap += done;
                    let ret = if done == pages { base } else { Errno::NoMem.ret() };
                    complete(t, &s.spaces, 0, 0, &[], ret);
                }
            }
        }
        // Close the epoch while holding SCHED. AP faults may reclaim more pages after the lock
        // is released, but those pages must wait for a later shootdown.
        (!pending.is_empty()).then(crate::swap::begin_flush)
    });
    if let Some(through) = flush_through {
        // Every CPU drops its cached translations before the frames are freed and the callers go on.
        let flushed = smp::shootdown();
        let published = without_interrupts(|| {
            let mut lock = SCHED.lock(); let s = &mut *lock;
            let mut published = false;
            for p in &mut pending {
                let Some(t) = find(&mut s.tasks, p.pid) else { continue };
                let live = t.state == State::Grow;
                // Test-only withheld acknowledgement: the real IPI still completed, so it is safe to
                // retire frames, but this caller must observe the same fail-closed permission transition.
                let revoke_failed = p.protect.is_some() && live && flushed
                    && crate::faultinj::fail_named(crate::faultinj::Point::ProtectRevoke, &t.name);
                if let Some(sp) = t.sp_mut(&mut s.spaces) {
                    if flushed { sp.flush_later(); sp.finish_limbo(through); }
                    sp.defer = false;
                    if let Some((addr, len, write, exec)) = p.protect {
                        if !flushed || revoke_failed { p.ret = Some(Errno::Again.ret()); }
                        else if live {
                            // Opposing permissions have now been revoked on every CPU.
                            match sp.protect(addr, len, write, exec) {
                                Ok(()) => published = true,
                                Err(e) => p.ret = Some(e.ret()),
                            }
                        }
                    }
                } else if p.protect.is_some() { p.ret = Some(Errno::Fault.ret()); }
            }
            published
        });
        // A peer may have cached the restrictive intermediate PTE after its first acknowledgement.
        // Drop those translations too before reporting the new protection as usable.
        let published_flushed = !published || smp::shootdown();
        without_interrupts(|| {
            let mut lock = SCHED.lock(); let s = &mut *lock;
            for p in pending {
                let Some(t) = find(&mut s.tasks, p.pid) else { continue };
                if t.state != State::Grow { continue; }
                let published = p.protect.is_some() && p.ret.is_none_or(|r| r == 0);
                let refused = published && (!published_flushed || crate::faultinj::fail_named(crate::faultinj::Point::ProtectPublish, &t.name));
                match if refused { Some(Errno::Again.ret()) } else { p.ret } {
                    Some(ret) => complete(t, &s.spaces, 0, 0, &[], ret),
                    None => (t.taken, more) = (false, true),
                }
            }
        });
    }
    // The next slice in the next pass, which comes at once: others have their turn in between.
    if more { ask_kernel(); }
    for mut j in jobs {
        if j.kind == 11 {
            let ret = match j.writeback.as_ref().filter(|f| f.live()) {
                Some(f) => match filer(j.pid, &j.name, j.uid, &j.user, FileOp::Write(&j.data, &f.binding)) { Ok(_) => j.data.len() as u64, Err(e) => e.ret() },
                None => Errno::NoEnt.ret(),
            };
            without_interrupts(|| { let mut lock = SCHED.lock(); let s = &mut *lock; if let Some(t) = find(&mut s.tasks, j.pid) { if t.state == State::Grow { complete(t, &s.spaces, 0, 0, &[], ret); } } });
            continue;
        }
        if j.kind == 9 {
            // A writable shared mapping changes the file's cached pages for everyone, so it needs the right to write.
            let shared_write = j.req.2 & sysabi::MAP_SHARED != 0 && j.req.1 & 2 != 0;
            // A private mapping that is never written back needs no page before it is touched.
            let parts = j.req.2 & (sysabi::MAP_SHARED | sysabi::MAP_WRITEBACK | sysabi::MAP_POPULATE) == 0;
            let explicit = j.req.2 & sysabi::MAP_WRITEBACK != 0;
            let op = if explicit { FileOp::MapWriteback } else if shared_write { FileOp::MapWrite }
                else if j.req.2 & sysabi::MAP_SHARED != 0 { FileOp::MapShared } else if parts { FileOp::MapParts } else { FileOp::Map };
            let data = filer(j.pid, &j.name, j.uid, &j.user, op);
            let key = aurafs::normalize("/", &j.name);
            let data = data.and_then(|d| match d {
                Filed::Bytes(b, _) if b.len() as u64 > sysabi::MAP_FILE_MAX_PAGES * 4096 => Err(Errno::TooBig),
                d if d.len() == 0 => Err(Errno::Inval),
                d => Ok(d),
            });
            without_interrupts(|| {
                let mut lock = SCHED.lock(); let s = &mut *lock;
                let Some(i) = s.tasks.iter().position(|t| t.as_ref().is_some_and(|t| t.pid == j.pid && !t.idle && t.state == State::Grow)) else { return };
                let (len, prot) = (j.req.0, j.req.1);
                let ret = match data {
                    Err(e) => e.ret(),
                    Ok(Filed::Held(file)) => {
                        let pages = file.size().min(len).div_ceil(4096);
                        if committed(s).saturating_add(pages) > commit_limit() { Errno::NoMem.ret() } else {
                            let Some(t) = s.tasks[i].as_mut() else { return };
                            if t.state == State::Dead { return; }
                            let write = prot & 2 != 0;
                            match t.sp_mut(&mut s.spaces).map(|sp| sp.mmap_file(pages, write, alloc::sync::Arc::new(file))) { Some(Ok(va)) => va, Some(Err(e)) => e.ret(), None => Errno::Fault.ret() }
                        }
                    }
                    Ok(Filed::Bytes(b, binding)) => {
                        let n = (b.len() as u64).min(len) as usize;
                        let pages = (n as u64).div_ceil(4096);
                        let shared = j.req.2 & sysabi::MAP_SHARED != 0;
                        // A shared copy that exists already costs nothing new.
                        let fresh = !shared || !crate::shm::file_shared(&key);
                        let need = if shared { (b.len() as u64).div_ceil(4096) } else { pages };
                        let room = if !fresh { Room::Ok } else if committed(s).saturating_add(need) > commit_limit() { Room::Refused } else { make_room(s, j.pid, need) };
                        let Some(t) = s.tasks[i].as_mut() else { return };
                        if t.state == State::Dead { return; }
                        if room != Room::Ok { Errno::NoMem.ret() }
                        else if explicit != binding.is_some() { Errno::Inval.ret() }
                        else if let Some(sp) = t.sp_mut(&mut s.spaces) {
                            if explicit && sp.files.try_reserve(1).is_err() { Errno::NoMem.ret() }
                            else if shared {
                                match crate::shm::attach_file(if shared_write { Some(j.uid) } else { None }, &key, &b, pages) {
                                    Err(e) => e.ret(),
                                    Ok((id, frames)) => {
                                        let got = frames.len() as u64;
                                        match sp.mmap_region(got, prot & 2 != 0, paging::Kind::Shm(id), false, false, frames, 0) {
                                            Ok(va) => {
                                                if !shared_write { sp.hold_readonly(va); }
                                                if let Some(binding) = binding {
                                                    let size = (b.len() as u64).min(got * 4096);
                                                    sp.files.push(paging::Writeback { start: va, len: size, binding, shared_id: Some(id) });
                                                }
                                                va
                                            }
                                            Err(e) => e.ret(),
                                        }
                                    }
                                }
                            } else {
                                match sp.mmap_region(pages, true, paging::Kind::Anon, false, true, Vec::new(), 0) {
                                    Ok(va) => {
                                        sp.write(va, &b[..n]);
                                        if prot & 2 == 0 { let _ = sp.mprotect(va, pages * 4096, false); }
                                        if let Some(binding) = binding {
                                            sp.files.push(paging::Writeback { start: va, len: n as u64, binding, shared_id: None });
                                        }
                                        va
                                    }
                                    Err(e) => e.ret(),
                                }
                            }
                        } else { Errno::Fault.ret() }
                    }
                };
                if let Some(t) = s.tasks[i].as_mut() { if t.state == State::Grow { complete(t, &s.spaces, 0, 0, &[], ret); } }
            });
            continue;
        }
        let ret = if j.kind == 2 || j.kind == 20 {
            let path = j.req.2 & sysabi::SPAWN_PATH != 0;
            // A path is absolute and plain; the program's own name (the last part) follows the rules for names.
            let base = if path { j.name.rsplit('/').next().unwrap_or("") } else { j.name.as_str() };
            let plain = !path || (j.name.starts_with('/') && !j.name.split('/').any(|p| p == ".." || p == ".") && !j.name.contains("//"));
            let ok = plain && !base.is_empty() && base != "aush" && base != "initd" && base.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_' || (path && c == b'.'));
            // A port daemon is started by initd alone, by name, never exec'd into another process.
            // So is a person's service manager (`agents::start`).
            let agent = base.starts_with("agentd-");
            let port = agent || INIT_PORTS.contains(&base);
            if !ok { Errno::Inval.ret() } else if port && (path || j.kind == 20 || !is_init(j.pid) || !init_managed()) { Errno::Perm.ret() } else {
                let image = if path {
                    match filer(j.pid, &j.name, j.uid, &j.user, FileOp::Exec).and_then(Filed::bytes) {
                        Ok(b) if b.len() as u64 > sysabi::SPAWN_FILE_MAX => Err(Errno::TooBig),
                        Ok(b) => Ok(Some(b)),
                        Err(e) => Err(e),
                    }
                } else { Ok(None) };
                match image.and_then(|img| spawner(base, img.as_deref(), j.uid, &j.user)) {
                    // exec: the new program's address space and first instruction move into the caller.
                    Ok(pid) if j.kind == 20 => {
                        match exec_into(j.pid, pid, core::mem::take(&mut j.data)) {
                            Ok(()) => { crate::serial::write_line(&format!("proc: pid {} now runs {}", j.pid, base)); continue; }
                            Err(e) => e.ret(),
                        }
                    }
                    Ok(pid) => {
                        let prepared = without_interrupts(|| {
                            let mut lock = SCHED.lock(); let s = &mut *lock;
                            let result = (|| -> Result<(), Errno> {
                                // The child is still held. If its requester was killed or the request changed
                                // while loading the image, do not start it with a default unrestricted policy.
                                let p = s.tasks.iter().flatten().find(|p| p.pid == j.pid && p.group == j.group
                                    && p.state == State::Grow && p.svc == 2 && p.taken && p.on == NONE
                                    && p.req == j.req && p.uid == j.uid).ok_or(Errno::Srch)?;
                                let (pg, sd, al, st, vl, rc) = (p.pgid, p.sid, p.allow, p.strict, p.veil.clone(), p.reach.clone());
                                let app = p.app.then_some((p.declared, p.appname));
                                let child = s.tasks.iter().flatten().find(|c| c.pid == pid && c.state != State::Dead).ok_or(Errno::Srch)?;
                                let held = child.state == State::Sleeping(u64::MAX) && child.on == NONE;
                                // initd is allowed to adopt an already-running privileged port daemon after boot.
                                // Adoption never transfers a requested handle or changes its scheduler state.
                                if !held && !(port && !agent && is_init(j.pid) && j.req.2 & (sysabi::SPAWN_HANDLE | sysabi::SPAWN_STOPPED) == 0) { return Err(Errno::Srch); }
                                // Verify the original capability and move it under SCHED, before the child can run.
                                if j.req.2 & sysabi::SPAWN_HANDLE != 0 {
                                    let chan = crate::chan::give_ticket(j.group, j.req.3, pid)?;
                                    wake_chan(s, chan);
                                }
                                let c = find(&mut s.tasks, pid).ok_or(Errno::Srch)?;
                                if let Some((declared, name)) = app { c.declared = if c.app { c.declared & declared } else { declared }; c.app = true; c.appname = name; }
                                // A service the kernel marked keeps the priority it was given.
                                if !c.service && !agent { c.prio = j.prio; c.nice = j.nice; }
                                c.parent = j.pid; c.agent = agent; (c.pgid, c.sid) = if agent { (pid, pid) } else { (pg, sd) }; c.allow = al & c.allow; c.strict = st || c.strict; if vl.is_some() { c.veil = vl; }
                                add_reach(&mut c.reach, rc);
                                c.args = core::mem::take(&mut j.data);
                                if j.req.2 & sysabi::SPAWN_STOPPED != 0 { c.stopped = true; }
                                // Commit the child's policy, handle and readiness atomically.
                                if held { c.state = State::Ready; woke(); }
                                Ok(())
                            })();
                            if result.is_err() {
                                // There is no successful child PID to return. Discard the held shell without
                                // leaving a zombie for the caller, and let normal collection release resources.
                                if let Some(c) = find(&mut s.tasks, pid) {
                                    if c.state == State::Sleeping(u64::MAX) && c.on == NONE {
                                        c.parent = 0; c.state = State::Dead; c.code = -9; c.died = TICKS.load(Ordering::Relaxed);
                                        note_exit();
                                    }
                                }
                            }
                            result
                        });
                        match prepared { Ok(()) => pid as u64, Err(e) => e.ret() }
                    }
                    Err(e) => e.ret(),
                }
            }
        } else if j.kind == 22 {
            match crate::helperport::open(j.req.0, j.req.1, j.group, j.uid) { Ok((h, mem)) => h as u64 | (mem as u64) << 32, Err(e) => e.ret() }
        } else {
            match make_thread(j.pid, &j.tname, j.uid, &j.user, j.req, j.group, j.space, j.cr3, j.prio) {
                Ok(pid) => {
                    without_interrupts(|| if let Some(c) = find(&mut SCHED.lock().tasks, pid) { c.nice = j.nice; });
                    pid as u64
                }
                Err(_) => Errno::NoMem.ret() }
        };
        without_interrupts(|| { let mut lock = SCHED.lock(); let s = &mut *lock; if let Some(t) = find(&mut s.tasks, j.pid) { if t.state == State::Grow { complete(t, &s.spaces, 0, 0, &[], ret); } } });
    }
}

/// Pages brought in with the one a program waits for, when they lie in the same cluster: all the others. The
/// cluster is read and opened as a whole anyway.
const READAHEAD: usize = crate::swap::CLUSTER_PAGES - 1;
/// After a page came in, how long the kernel task stays for the program's next one, and for how long in all. A
/// program that walks through its memory asks again within a fraction of the first.
const NEXT_PAGE_US: u64 = 1000;
const PAGEINS_US: u64 = 20_000;
/// A program went to sleep for a page on disk since `serve_pageins` last looked.
pub(super) static PAGE_WANTED: AtomicBool = AtomicBool::new(false);

/// What the kernel task asks of the swap area on disk, and of files that are mapped: `Part` is the bytes at an offset.
pub enum SwapOp<'a> { Write(u32, &'a [u8]), Read(u32), Delete(u32), Part(&'a crate::filemap::HeldFile, u64, usize) }

/// Background memory work for the kernel task: reclaim above the high-water mark, write in-memory swap to
/// sealed cluster files, fetch disk pages that programs are waiting for, and delete emptied clusters.
pub fn serve_swap(swapper: &mut dyn FnMut(SwapOp) -> Result<Vec<u8>, ()>) {
    use crate::swap;
    let now = TICKS.load(Ordering::Relaxed);
    // Reclaim in the background, so programs rarely have to do it themselves.
    without_interrupts(|| { let mut lock = SCHED.lock(); let s = &mut *lock; if user_in_use(s) > crate::pressure::high_water(program_memory()) { reclaim(s, 64, true); } });
    // Pages taken from running processes: wait until every CPU has dropped its translation, then free them.
    if swap::LIMBO.load(Ordering::Relaxed) > 0 {
        // If a CPU does not answer, the pages stay in limbo and the next round tries again.
        let through = without_interrupts(|| { let _s = SCHED.lock(); swap::begin_flush() });
        if smp::shootdown() {
            without_interrupts(|| { let mut lock = SCHED.lock(); let s = &mut *lock; for t in s.tasks.iter_mut().flatten() { if let Some(sp) = t.own_mut(&mut s.spaces) { sp.finish_limbo(through); } } });
        }
    }
    serve_pageins(true, swapper);
    // Move in-memory swap to disk: one cluster a pass, more while programs may be waiting for room in it.
    for _ in 0..if swap::RAM_BYTES.load(Ordering::Relaxed) > sysabi::SWAP_MAX_BYTES / 2 { 8 } else { 1 } {
        if !swap::spill_due(now) { break; }
        let mut batch: Vec<(u32, u64, Vec<u8>)> = Vec::new();
        without_interrupts(|| {
            let s = SCHED.lock();
            for t in s.tasks.iter().flatten() {
                if t.thread || batch.len() >= swap::CLUSTER_PAGES { continue; }
                if let Some(sp) = t.own(&s.spaces) { for (va, d) in sp.ram_entries(swap::CLUSTER_PAGES - batch.len()) { batch.push((t.pid, va, d)); } }
            }
        });
        if batch.len() < 8 { break; }
        let id = swap::new_cluster();
        let blob = { let refs: Vec<&[u8]> = batch.iter().map(|b| b.2.as_slice()).collect(); swap::encode(id, &refs) };
        if swapper(SwapOp::Write(id, &blob)).is_ok() {
            swap::DISK_WRITES.fetch_add(1, Ordering::Relaxed);
            without_interrupts(|| {
                let mut lock = SCHED.lock(); let s = &mut *lock;
                let still: Vec<bool> = batch.iter().map(|(pid, va, d)| s.tasks.iter().flatten().find(|t| t.pid == *pid && !t.idle && !t.thread).and_then(|t| t.own(&s.spaces)).is_some_and(|sp| sp.ram_matches(*va, d))).collect();
                swap::register(id, still.iter().filter(|&&b| b).count() as u32);
                for (k, (pid, va, _)) in batch.iter().enumerate() {
                    if !still[k] { continue; }
                    if let Some(sp) = s.tasks.iter_mut().flatten().find(|t| t.pid == *pid && !t.idle && !t.thread).and_then(|t| t.own_mut(&mut s.spaces)) { sp.mark_disk(*va, id, k as u16); }
                }
            });
        } else { swap::disk_failed(now); }
    }
    for c in swap::take_dead() { let _ = swapper(SwapOp::Delete(c)); }
}

/// Fetches the pages programs wait for. Also called between the kernel loop's slow phases (`all` false: only when
/// one has asked since), so that a program does not wait for a whole pass, drawing included, for each cluster.
pub fn serve_pageins(all: bool, swapper: &mut dyn FnMut(SwapOp) -> Result<Vec<u8>, ()>) {
    let t0 = rdtsc();
    let us = |from: u64| tsc_us(rdtsc().saturating_sub(from));
    if !PAGE_WANTED.swap(false, Ordering::AcqRel) && !all { return; }
    // With one processor the program runs only once the kernel task is done.
    while pageins_once(swapper) && smp::online() > 1 && us(t0) < PAGEINS_US {
        let since = rdtsc();
        while !PAGE_WANTED.load(Ordering::Acquire) && us(since) < NEXT_PAGE_US { core::hint::spin_loop(); }
        if !PAGE_WANTED.swap(false, Ordering::AcqRel) { break; }
    }
}

/// One round over the waiting programs; true if a page came in.
fn pageins_once(swapper: &mut dyn FnMut(SwapOp) -> Result<Vec<u8>, ()>) -> bool {
    use crate::swap;
    let mut came = false;
    let mut reqs: Vec<(u32, u64, u32, u16)> = Vec::new();
    let mut files: Vec<(u32, u64)> = Vec::new();
    without_interrupts(|| {
        let mut lock = SCHED.lock(); let s = &mut *lock;
        for t in s.tasks.iter_mut().flatten() {
            if t.pagein == 0 { continue; }
            let va = t.pagein;
            let (slot, file) = t.sp_mut(&mut s.spaces).map_or((None, false), |sp| (sp.disk_slot(va), sp.file_missing(va)));
            match slot { Some((c, i)) => reqs.push((t.pid, va, c, i)), None if file => files.push((t.pid, va)), None => t.pagein = 0 }
        }
    });
    reqs.sort_by_key(|r| r.2);
    let mut cache: Option<(u32, Option<Vec<Vec<u8>>>)> = None;
    for (pid, va, c, i) in reqs {
        if cache.as_ref().map(|x| x.0) != Some(c) {
            let blob = swapper(SwapOp::Read(c)).ok();
            if blob.is_some() { swap::DISK_READS.fetch_add(1, Ordering::Relaxed); }
            cache = Some((c, blob.and_then(|b| swap::decode(c, &b))));
        }
        let pages = cache.as_ref().and_then(|(_, p)| p.as_ref());
        let data = pages.and_then(|p| p.get(i as usize));
        without_interrupts(|| {
            let mut lock = SCHED.lock(); let s = &mut *lock;
            // Room for pages nobody asked for yet, well below the point where a fault has to take pages itself.
            let room = program_memory().saturating_sub(user_in_use(s) + 2 * READAHEAD as u64) as usize;
            let Some(t) = s.tasks.iter_mut().flatten().find(|t| t.pid == pid && !t.idle) else { return };
            let r = match (data, t.sp_mut(&mut s.spaces)) {
                (Some(d), Some(sp)) => {
                    let r = sp.install_page(va, c, i, d);
                    // The cluster is read and opened as a whole: the program's next pages in it come along, so a
                    // walk through memory waits once per `READAHEAD` pages, not once per page.
                    if r == 1 {
                        for (near, k) in sp.cluster_after(va, c, READAHEAD.min(room)) {
                            let Some(d) = pages.and_then(|p| p.get(k as usize)) else { break };
                            if sp.install_page(near, c, k, d) != 1 { break; }
                            swap::READ_AHEAD.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                    r
                }
                (None, Some(sp)) => { sp.lose_page(va, c, i); 2 }
                _ => 2,
            };
            if r != 0 && t.pagein == va { t.pagein = 0; }
            came |= r == 1;
        });
    }
    for (pid, va) in files { came |= file_pages(pid, va, swapper); }
    // Everyone whose page came, or who waited for frames, tries again.
    without_interrupts(|| {
        let mut lock = SCHED.lock();
        for t in lock.tasks.iter_mut().flatten() { if matches!(t.state, State::Paging(_)) && t.pagein == 0 { t.state = State::Ready; woke(); } }
    });
    flush_kick();
    came
}

/// Brings the page of a file that `pid` waits for at `va`, and some after it (`Space::file_want`).
fn file_pages(pid: u32, va: u64, swapper: &mut dyn FnMut(SwapOp) -> Result<Vec<u8>, ()>) -> bool {
    fn with<R>(pid: u32, f: impl FnOnce(&mut Space, u64) -> R) -> Option<R> {
        without_interrupts(|| {
            let mut lock = SCHED.lock(); let s = &mut *lock;
            // Pages nobody asked for yet only well below the point where a fault has to take pages itself.
            let room = program_memory().saturating_sub(user_in_use(s) + 2 * READAHEAD as u64);
            find(&mut s.tasks, pid).filter(|t| t.state != State::Dead).and_then(|t| t.sp_mut(&mut s.spaces)).map(|sp| f(sp, room))
        })
    }
    let done = || { without_interrupts(|| { if let Some(t) = find(&mut SCHED.lock().tasks, pid) { if t.pagein == va { t.pagein = 0; } } }); };
    // Another thread may have had it brought meanwhile.
    let Some(Some(w)) = with(pid, |sp, room| sp.file_want(va, room)) else { done(); return false };
    let data = swapper(SwapOp::Part(&w.file, w.off, w.len)).unwrap_or_default();
    if data.len() != w.len {
        crate::serial::write_line(&format!("[warn] mmap: a page of a file pid {} has mapped cannot be read", pid));
        with(pid, |sp, _| sp.lose_file_page(&w));
        done();
        return false;
    }
    let mut came = false;
    for (k, piece) in data.chunks(COPY_CHUNK).enumerate() {
        let r = with(pid, |sp, _| piece.chunks(4096).enumerate().map(|(i, page)| (i, sp.install_file(&w, (k * COPY_CHUNK + i * 4096) as u64, page))).find(|(_, r)| *r != paging::Fault::Mapped));
        match r {
            Some(None) => came = true,
            // No memory for the first page: it is still waited for.
            Some(Some((0, paging::Fault::NoFrame))) if k == 0 => return false,
            Some(Some((i, _))) => { came |= i != 0; break; }
            None => break,
        }
    }
    done();
    came
}

/// How much one hold of the scheduler lock copies, at most: a picture or a whole screen is copied in pieces,
/// so other CPUs are not kept from scheduling (and this one from its interrupts) for the whole copy.
pub(super) const COPY_CHUNK: usize = 64 * 1024;

/// Arithmetic validation for a daemon-published address. Actual page permissions
/// and presence are still checked under the scheduler lock during each copy.
pub fn user_span(base: u64, offset: u64, len: u64) -> Option<u64> {
    crate::driver_guard::checked_span(base, offset, len, paging::USER_BASE, paging::USER_END)
}

pub fn peek_at(pid: u32, base: u64, offset: u64, out: &mut [u8]) -> bool {
    user_span(base, offset, out.len() as u64).is_some_and(|addr| peek(pid, addr, out))
}

pub fn poke_at(pid: u32, base: u64, offset: u64, data: &[u8]) -> bool {
    user_span(base, offset, data.len() as u64).is_some_and(|addr| poke(pid, addr, data))
}

/// Copies `out.len()` bytes at `addr` out of process `pid`'s memory, a page at a time. False if the
/// process is gone or a page is not mapped.
pub fn peek(pid: u32, addr: u64, out: &mut [u8]) -> bool {
    if !out.is_empty() && user_span(addr, 0, out.len() as u64).is_none() { return false; }
    let mut done = 0usize;
    while done < out.len() {
        let end = done.saturating_add(COPY_CHUNK).min(out.len());
        let ok = without_interrupts(|| {
            let mut lock = SCHED.lock(); let s = &mut *lock;
            let Some(t) = find(&mut s.tasks, pid) else { return false };
            if t.state == State::Dead { return false; }
            let Some(sp) = t.sp(&s.spaces) else { return false };
            sp.read_all(addr + done as u64, &mut out[done..end])
        });
        if !ok { return false; }
        done = end;
    }
    true
}

/// Copies `data` into process `pid`'s memory at `addr`, a page at a time; every page must be mapped writable.
pub fn poke(pid: u32, addr: u64, data: &[u8]) -> bool {
    if !data.is_empty() && user_span(addr, 0, data.len() as u64).is_none() { return false; }
    let mut done = 0usize;
    while done < data.len() {
        let end = done.saturating_add(COPY_CHUNK).min(data.len());
        let ok = without_interrupts(|| {
            let mut lock = SCHED.lock(); let s = &mut *lock;
            let Some(t) = find(&mut s.tasks, pid) else { return false };
            if t.state == State::Dead { return false; }
            let Some(sp) = t.sp(&s.spaces) else { return false };
            sp.write_all(addr + done as u64, &data[done..end])
        });
        if !ok { return false; }
        done = end;
    }
    true
}

/// Copies `len` bytes from process `from`'s memory at `src` straight into process `to`'s at `dst` (one copy,
/// no kernel buffer). Every source page must be mapped, every destination page mapped writable.
pub fn transfer(from: u32, src: u64, to: u32, dst: u64, len: usize) -> bool {
    if from == to || (len != 0 && (user_span(src, 0, len as u64).is_none() || user_span(dst, 0, len as u64).is_none())) { return false; }
    let mut done = 0usize;
    while done < len {
        let end = done.saturating_add(COPY_CHUNK).min(len);
        let ok = without_interrupts(|| {
            let mut lock = SCHED.lock(); let s = &mut *lock;
            let Some(from) = find(&mut s.tasks, from).filter(|t| t.state != State::Dead).and_then(|t| t.sp(&s.spaces)) else { return false };
            let Some(to) = find(&mut s.tasks, to).filter(|t| t.state != State::Dead).and_then(|t| t.sp(&s.spaces)) else { return false };
            while done < end {
                let n = from.copy_page_to(src + done as u64, to, dst + done as u64, end - done);
                if n == 0 { return false; }
                done += n;
            }
            true
        });
        if !ok { return false; }
    }
    COPIED.fetch_add(len as u64, Ordering::Relaxed);
    true
}

/// Bytes moved by [`transfer`] (straight process-to-process copies).
pub static COPIED: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// Raises the pages a process the kernel started may map (before it runs).
pub fn set_map_limit(pid: u32, pages: u64) {
    without_interrupts(|| { let mut lock = SCHED.lock(); let s = &mut *lock; if let Some(t) = find(&mut s.tasks, pid) { if let Some(sp) = t.sp_mut(&mut s.spaces) { sp.map_limit = pages; } } })
}

/// Output lines `(pid, uid, line)` from processes, plus exit notices for finished
/// ones (which are then freed once no CPU can still be on their stack).
/// Address spaces of ended drivers, kept until their devices' in-flight DMA has surely landed: (when parked,
/// waiting until the device is confirmed stopped, space).
pub(super) static DMA_QUARANTINE: crate::klock::Mutex<Vec<(u64, bool, Space)>> = crate::klock::Mutex::new(Vec::new());

/// How long a stopped driver's memory waits before reuse (ticks of 10 ms).
pub(super) const DMA_QUARANTINE_TICKS: u64 = 5;

/// Frees quarantined driver memory whose time is up. Runs on the kernel task, with no lock held.
pub(super) fn release_quarantine(now: u64) {
    // Taken out before the devices are asked again: that takes locks of its own, and a driver that ends meanwhile waits
    // for the next time. Dropping a Space returns its frames, also with no lock held.
    let mut due = Vec::new();
    {
        let mut q = DMA_QUARANTINE.lock();
        let mut i = 0;
        while i < q.len() { if now >= q[i].0 + DMA_QUARANTINE_TICKS { due.push(q.swap_remove(i)); } else { i += 1; } }
    }
    let held = due.iter().filter(|e| e.1).count();
    if held == 0 { return; }
    if crate::udrv::retry_blocks() {
        crate::serial::write_line(&alloc::format!("[ ok ] drivers: the memory of {} ended driver(s) is free again: their devices are confirmed stopped", held));
    } else {
        let mut q = DMA_QUARANTINE.lock();
        while let Some(i) = due.iter().position(|e| e.1) { q.push(due.swap_remove(i)); }
    }
}

/// Driver address spaces waiting in quarantine (for reports and tests).
pub fn dma_quarantined() -> usize { DMA_QUARANTINE.lock().len() }
