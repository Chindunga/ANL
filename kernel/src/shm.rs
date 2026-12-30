//! Named shared-memory objects. An object belongs to one user: only that user (or a process of the
//! same uid) can open it by name, and names are scoped by uid, so two users can reuse a name without
//! seeing each other. Pages are zeroed 4 KiB frames; an object lives until it is unlinked and the
//! last mapping of it is gone.
//!
//! Two kinds have no name and can be mapped by one more user, the guest: streams of sound (`stream`), and memory of a driver or
//! its device that is lent (`lend`). Both live until the kernel (`soundport`, `gpuport`) and every mapping let go of them.
use crate::owned::{Block, Frame};
use crate::paging;
use crate::proc::sysabi::{self, Errno};
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use crate::klock::Mutex;
use x86_64::instructions::interrupts::without_interrupts;

/// `file` is set for a page-cache entry: the pages of a file mapped with `MAP_SHARED` (one entry per file, for
/// every user). It has no name, cannot be attached by id, and lives while it is mapped. `flen` is the file's
/// length, `writer` the user of the last writable mapping (whose rights write it back), `cut` marks an entry
/// whose file was removed, renamed or outgrew it: its mappings keep their pages, nothing else sees them.
/// `dirty`: a mapping of a file entry wrote to it (the CPU's dirty bit, gathered when each mapping goes or at
/// `msync`); a writable file mapping that never wrote is not written back.
/// `guest`: who may map it besides its user. `only`: no one but these two processes may map it, whoever they run for. `lent`: its pages are these (and `frames` is empty).
struct Obj { guest: Option<u32>, only: Option<(u32, u32)>, lent: Option<Lent>, id: u32, uid: u32, name: [u8; 24], len: u8, frames: Vec<Frame>, refs: u32, unlinked: bool, file: Option<String>, flen: u64, writer: Option<u32>, cut: bool, dirty: bool }
/// Pages that are not the object's own.
#[derive(Clone)]
pub enum Lent {
    /// Of a driver's DMA block: from this byte on, so many pages.
    Block(Arc<Block>, usize, usize),
    /// Of a device's memory that is like any other to whoever maps it (a prefetchable BAR of a granted device, as the caller
    /// has checked): from this address on, so many pages. The kernel itself never reads or writes there.
    Device(u64, usize),
}
impl Lent { fn pages(&self) -> usize { match self { Lent::Block(_, _, n) | Lent::Device(_, n) => *n } } }

static OBJECTS: Mutex<Vec<Obj>> = Mutex::new(Vec::new());
/// Cache entries whose last mapping is gone, waiting for the kernel task to write them back.
static PENDING: Mutex<Vec<Obj>> = Mutex::new(Vec::new());
static NEXT: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(1);

fn next_id() -> Result<u32, Errno> {
    use core::sync::atomic::Ordering::Relaxed;
    NEXT.fetch_update(Relaxed, Relaxed, |n| n.checked_add(1)).map_err(|_| Errno::NoMem)
}

fn copied_name(name: &str) -> Result<String, Errno> {
    let mut s = String::new();
    s.try_reserve_exact(name.len()).map_err(|_| Errno::NoMem)?;
    s.push_str(name);
    Ok(s)
}

fn under(name: &str, path: &str) -> bool {
    name == path || (path == "/" && name.starts_with('/')) ||
        name.strip_prefix(path).is_some_and(|tail| tail.starts_with('/'))
}

fn same(o: &Obj, uid: u32, name: &[u8]) -> bool { !o.unlinked && o.uid == uid && &o.name[..o.len as usize] == name }

pub fn valid_name(name: &[u8]) -> bool {
    !name.is_empty() && name.len() <= sysabi::SHM_NAME_MAX as usize && name.iter().all(|c| c.is_ascii_alphanumeric() || *c == b'-' || *c == b'_' || *c == b'.')
}

/// Opens or creates the object `name` for `uid`. Returns its id.
pub fn open(uid: u32, name: &[u8], pages: u64, flags: u64) -> Result<u32, Errno> {
    if !valid_name(name) || pages > sysabi::SHM_MAX_PAGES || flags & !(sysabi::SHM_CREATE | sysabi::SHM_EXCL) != 0 { return Err(Errno::Inval); }
    without_interrupts(|| {
        let mut all = OBJECTS.lock();
        if let Some(o) = all.iter().find(|o| same(o, uid, name) || (uid == 0 && !o.unlinked && &o.name[..o.len as usize] == name)) {
            if flags & sysabi::SHM_EXCL != 0 && flags & sysabi::SHM_CREATE != 0 { return Err(Errno::Exist); }
            if pages != 0 && pages > o.frames.len() as u64 { return Err(Errno::Inval); }
            return Ok(o.id);
        }
        if flags & sysabi::SHM_CREATE == 0 { return Err(Errno::NoEnt); }
        if pages == 0 || pages > sysabi::SHM_MAX_PAGES { return Err(Errno::Inval); }
        // (An object whose name is gone but that is still mapped holds its memory: it counts.)
        let plain = |o: &&Obj| o.file.is_none() && o.guest.is_none();
        if all.iter().filter(plain).count() >= sysabi::SHM_MAX_OBJECTS || all.iter().filter(plain).filter(|o| o.uid == uid).count() >= 8 { return Err(Errno::NoMem); }
        all.try_reserve(1).map_err(|_| Errno::NoMem)?;
        let frames = zeroed(pages)?;
        let id = next_id()?;
        let mut n = [0u8; 24];
        n[..name.len()].copy_from_slice(name);
        all.push(Obj { guest: None, only: None, lent: None, id, uid, name: n, len: name.len() as u8, frames, refs: 0, unlinked: false, file: None, flen: 0, writer: None, cut: false, dirty: false });
        Ok(id)
    })
}

fn zeroed(pages: u64) -> Result<Vec<Frame>, Errno> {
    let mut frames = Vec::new();
    frames.try_reserve_exact(pages as usize).map_err(|_| Errno::NoMem)?;
    for _ in 0..pages { frames.push(Frame::new().ok_or(Errno::NoMem)?); }
    Ok(frames)
}

/// An object of `uid`'s without a name that `guest` may map, too. The caller holds it, and lets go with `detach`.
pub fn stream(uid: u32, pages: u64, guest: u32) -> Result<u32, Errno> { nameless(uid, zeroed(pages)?, None, guest, None) }
/// The same for two processes, and for no other of the same accounts.
pub fn between(uid: u32, a: u32, b: u32, pages: u64) -> Result<u32, Errno> { nameless(uid, zeroed(pages)?, None, uid, Some((a, b))) }
/// The same with `pages` pages of a driver's block, from the byte `from` on, which only `guest` may map.
pub fn lend(block: Arc<Block>, from: usize, pages: usize, guest: u32) -> Option<u32> { lent(Lent::Block(block, from, pages), guest, None) }
/// The same for one process of `guest`'s alone.
pub fn lend_to(what: Lent, guest: u32, only: u32) -> Option<u32> { lent(what, guest, Some((only, only))) }
fn lent(what: Lent, guest: u32, only: Option<(u32, u32)>) -> Option<u32> {
    match &what {
        Lent::Block(block, from, pages) => if from % 4096 != 0 || from.checked_add(pages.checked_mul(4096)?)? > block.size() { return None; },
        Lent::Device(at, pages) => if at % 4096 != 0 || at.checked_add((*pages as u64).checked_mul(4096)?)? > paging::PHYS_END { return None; },
    }
    nameless(guest, Vec::new(), Some(what), guest, only).ok()
}
fn nameless(uid: u32, frames: Vec<Frame>, lent: Option<Lent>, guest: u32, only: Option<(u32, u32)>) -> Result<u32, Errno> {
    let id = next_id()?;
    let o = Obj { guest: Some(guest), only, lent, id, uid, name: [0; 24], len: 0, frames, refs: 1, unlinked: true, file: None, flen: 0, writer: None, cut: false, dirty: false };
    without_interrupts(|| OBJECTS.lock().push(o));
    Ok(id)
}

pub fn unlink(uid: u32, name: &[u8]) -> Result<(), Errno> {
    without_interrupts(|| {
        let mut all = OBJECTS.lock();
        let Some(i) = all.iter().position(|o| same(o, uid, name)) else { return Err(Errno::NoEnt) };
        all[i].unlinked = true;
        if all[i].refs == 0 { all.swap_remove(i); }
        Ok(())
    })
}

/// The frames of object `id` if `uid` owns it (the admin may map any object by id, except what is between two processes), with a
/// mapping reference taken. `group`: the process that maps it. `private`: with a copy of its own of what it changes, which a
/// device's memory does not allow.
pub fn attach(id: u32, uid: u32, group: u32, pages: u64, private: bool) -> Result<Vec<u64>, Errno> {
    without_interrupts(|| {
        let mut all = OBJECTS.lock();
        let Some(o) = all.iter_mut().find(|o| o.id == id && o.file.is_none()) else { return Err(Errno::NoEnt) };
        let may = match o.only { Some((a, b)) => group == a || group == b, None => uid == 0 || o.uid == uid || o.guest == Some(uid) };
        if !may { return Err(Errno::Acces); }
        let there = o.lent.as_ref().map_or(o.frames.len(), Lent::pages);
        if pages == 0 || pages > there as u64 || private && matches!(o.lent, Some(Lent::Device(..))) { return Err(Errno::Inval); }
        let mut v = Vec::new();
        v.try_reserve_exact(pages as usize).map_err(|_| Errno::NoMem)?;
        match &o.lent {
            Some(Lent::Block(b, from, _)) => v.extend((0..pages).map(|i| b.at() + *from as u64 + i * 4096)),
            Some(Lent::Device(at, _)) => v.extend((0..pages).map(|i| (at + i * 4096) | paging::DEVICE)),
            None => v.extend(o.frames[..pages as usize].iter().map(Frame::at)),
        }
        o.refs = o.refs.checked_add(1).ok_or(Errno::NoMem)?;
        Ok(v)
    })
}

/// How many mappings there are of the object, with what the kernel holds of it.
pub fn holders(id: u32) -> u32 { without_interrupts(|| OBJECTS.lock().iter().find(|o| o.id == id).map_or(0, |o| o.refs)) }
/// Whether the object is still there: somebody has it mapped, or the kernel holds it.
pub fn there(id: u32) -> bool { without_interrupts(|| OBJECTS.lock().iter().any(|o| o.id == id)) }

/// Records that a mapping wrote to entry `id`.
pub fn mark_dirty(id: u32) {
    without_interrupts(|| { if let Some(o) = OBJECTS.lock().iter_mut().find(|o| o.id == id) { o.dirty = true; } })
}
/// Drops a reference (a mapping's, or the kernel's own); frees the object if it was unlinked and unused.
pub fn detach(id: u32) {
    without_interrupts(|| {
        let mut all = OBJECTS.lock();
        let Some(i) = all.iter().position(|o| o.id == id) else { return };
        all[i].refs = all[i].refs.saturating_sub(1);
        if all[i].refs == 0 && all[i].unlinked {
            let o = all.swap_remove(i);
            // The last mapping of a file that was mapped writable: the kernel task writes it back.
            if o.file.is_some() && o.writer.is_some() && !o.cut && o.dirty {
                // Only bytes within EOF belong to a file. A failed disk write retains the newest
                // valid data, not ephemeral writes into the unused tail of its last mapped page.
                for (k, f) in o.frames.iter().enumerate() {
                    let keep = (o.flen as usize).saturating_sub(k * 4096).min(4096);
                    if keep < 4096 { paging::write_frame(f.at(), keep, &[0u8; 4096][..4096 - keep]); }
                }
                PENDING.lock().push(o);
            }
            else if crate::TEST_SERIAL && o.file.is_some() && o.writer.is_some() && !o.cut {
                // This path can run under memory pressure too. Keep the test
                // diagnostic but never allocate a string on last detach.
                let path = o.file.as_deref().unwrap_or("");
                let prefix = b"pcache: ";
                let suffix = b" unchanged, not written back";
                let mut line = [0u8; 256];
                let mut n = path.len().min(line.len() - prefix.len() - suffix.len());
                while !path.is_char_boundary(n) { n -= 1; }
                line[..prefix.len()].copy_from_slice(prefix);
                line[prefix.len()..prefix.len() + n].copy_from_slice(&path.as_bytes()[..n]);
                let at = prefix.len() + n;
                line[at..at + suffix.len()].copy_from_slice(suffix);
                if let Ok(text) = core::str::from_utf8(&line[..at + suffix.len()]) { crate::serial::write_line(text); }
            }
        }
    })
}

fn live(o: &Obj, path: &str) -> bool { !o.cut && o.file.as_deref() == Some(path) }
fn bytes(o: &Obj) -> aurafs::Result<Vec<u8>> {
    let n = usize::try_from(o.flen).map_err(|_| aurafs::FsError::TooLarge)?;
    if n > o.frames.len().checked_mul(4096).ok_or(aurafs::FsError::TooLarge)? { return Err(aurafs::FsError::Corrupt); }
    let mut v = Vec::new();
    v.try_reserve_exact(n).map_err(|_| aurafs::FsError::NoMemory)?;
    for (k, f) in o.frames.iter().enumerate() {
        let take = n.saturating_sub(k * 4096).min(4096);
        if take == 0 { break; }
        let at = v.len();
        v.resize(at + take, 0);
        paging::read_frame(f.at(), 0, &mut v[at..]);
    }
    Ok(v)
}

/// Whether the page cache holds the file at `path` (normalised absolute path).
pub fn file_shared(path: &str) -> bool { without_interrupts(|| OBJECTS.lock().iter().any(|o| live(o, path)) || PENDING.lock().iter().any(|o| live(o, path))) }

/// A shared writeback must also refer to a still-live cache entry, not one cut by a later file growth.
pub fn file_mapping_live(id: u32, path: &str) -> bool {
    without_interrupts(|| OBJECTS.lock().iter().any(|o| o.id == id && live(o, path)))
}

/// The page-cache entry of the file at `path` (normalised), made from `data` if there is none yet: its id and up
/// to `pages` of its frames, with a mapping reference taken. Every process mapping the file shares these pages.
/// `writer` is the user of a writable mapping (checked for write access by the caller).
pub fn attach_file(writer: Option<u32>, path: &str, data: &[u8], pages: u64) -> Result<(u32, Vec<u64>), Errno> {
    if pages == 0 { return Err(Errno::Inval); }
    fn view(o: &Obj, pages: u64) -> Result<Vec<u64>, Errno> {
        let n = pages.min(o.frames.len() as u64) as usize;
        let mut v = Vec::new();
        v.try_reserve_exact(n).map_err(|_| Errno::NoMem)?;
        v.extend(o.frames[..n].iter().map(Frame::at));
        Ok(v)
    }
    without_interrupts(|| {
        let mut all = OBJECTS.lock();
        if let Some(o) = all.iter_mut().find(|o| live(o, path)) {
            let v = view(o, pages)?;
            o.refs = o.refs.checked_add(1).ok_or(Errno::NoMem)?;
            if writer.is_some() { o.writer = writer; }
            return Ok((o.id, v));
        }
        let mut pend = PENDING.lock();
        if let Some(k) = pend.iter().position(|o| live(o, path)) {
            // Finish every fallible allocation before removing the only
            // authoritative cached copy from the retry queue.
            all.try_reserve(1).map_err(|_| Errno::NoMem)?;
            let v = view(&pend[k], pages)?;
            let mut o = pend.swap_remove(k);
            o.refs = 1;
            if writer.is_some() { o.writer = writer; }
            let id = o.id;
            all.push(o);
            return Ok((id, v));
        }
        let live_files = all.iter().filter(|o| o.file.is_some()).count();
        // Failed writebacks still own their pages and count against the cache limit.
        if live_files + pend.len() >= sysabi::SHM_MAX_OBJECTS { return Err(Errno::NoMem); }
        all.try_reserve(1).map_err(|_| Errno::NoMem)?;
        // Reserve space for every live file object's eventual last detach.
        // detach can run under SCHED with no memory left; it must not allocate.
        pend.try_reserve_exact(live_files + 1).map_err(|_| Errno::NoMem)?;
        let name = copied_name(path)?;
        let need = (data.len() as u64).div_ceil(4096).max(1) as usize;
        let mut frames = Vec::new();
        frames.try_reserve_exact(need).map_err(|_| Errno::NoMem)?;
        for k in 0..need {
            let f = Frame::new().ok_or(Errno::NoMem)?;
            let chunk = &data[(k * 4096).min(data.len())..((k + 1) * 4096).min(data.len())];
            paging::write_frame(f.at(), 0, chunk);
            frames.push(f);
        }
        let id = next_id()?;
        let o = Obj { guest: None, only: None, lent: None, id, uid: 0, name: [0; 24], len: 0, frames, refs: 1, unlinked: true,
            file: Some(name), flen: data.len() as u64, writer, cut: false, dirty: false };
        let v = view(&o, pages)?;
        all.push(o);
        Ok((id, v))
    })
}

/// Outstanding writebacks, including those whose last disk operation failed. Only the kernel
/// task takes snapshots and acknowledges them; a retry never drops the newest cached contents.
pub struct PendingIds {
    ids: [u32; sysabi::SHM_MAX_OBJECTS],
    len: usize,
}
impl PendingIds {
    pub fn is_empty(&self) -> bool { self.len == 0 }
}
impl IntoIterator for PendingIds {
    type Item = u32;
    type IntoIter = core::iter::Take<core::array::IntoIter<u32, { sysabi::SHM_MAX_OBJECTS }>>;
    fn into_iter(self) -> Self::IntoIter { self.ids.into_iter().take(self.len) }
}

pub fn pending_writebacks() -> PendingIds {
    without_interrupts(|| {
        let mut snapshot = PendingIds { ids: [0; sysabi::SHM_MAX_OBJECTS], len: 0 };
        for o in PENDING.lock().iter().filter(|o| !o.cut) {
            if snapshot.len == snapshot.ids.len() { break; }
            snapshot.ids[snapshot.len] = o.id;
            snapshot.len += 1;
        }
        snapshot
    })
}

pub fn writeback(id: u32) -> Option<(String, u32, Vec<u8>)> {
    without_interrupts(|| {
        let all = PENDING.lock();
        let o = all.iter().find(|o| o.id == id && !o.cut)?;
        Some((copied_name(o.file.as_ref()?).ok()?, o.writer?, bytes(o).ok()?))
    })
}

/// Frees a pending entry only after successful persistence, or an explicit invalidation.
pub fn finish_writeback(id: u32) {
    without_interrupts(|| {
        let mut all = PENDING.lock();
        if let Some(i) = all.iter().position(|o| o.id == id) { all.swap_remove(i); }
    });
}

/// The page cache as the file system sees it (`vfs::PageCache`).
pub struct Cache;
pub static CACHE: Cache = Cache;
fn with_entry<R>(path: &str, f: impl FnOnce(&mut Obj) -> R) -> Option<R> {
    without_interrupts(|| {
        let mut all = OBJECTS.lock();
        if let Some(o) = all.iter_mut().find(|o| live(o, path)) { return Some(f(o)); }
        let mut pend = PENDING.lock();
        pend.iter_mut().find(|o| live(o, path)).map(f)
    })
}
fn writable_file_matches(matches: impl Fn(&str) -> bool) -> bool {
    let hit = |o: &Obj| !o.cut && o.file.as_deref().is_some_and(|f| matches(f));
    // Last detach moves an object to PENDING while holding OBJECTS.
    // Use that same lock order and retain both guards for this snapshot
    // so the writable admission check cannot miss an in-flight transfer.
    without_interrupts(|| {
        let all = OBJECTS.lock();
        let pend = PENDING.lock();
        all.iter().any(|o| o.writer.is_some() && hit(o)) || pend.iter().any(hit)
    })
}
impl vfs::PageCache for Cache {
    fn holds(&self, path: &str) -> bool { file_shared(path) }
    fn holds_tree(&self, path: &str) -> bool {
        let hit = |o: &Obj| !o.cut && o.file.as_deref().is_some_and(|f| under(f, path));
        without_interrupts(|| OBJECTS.lock().iter().any(hit) || PENDING.lock().iter().any(hit))
    }
    fn writable_holds_tree(&self, path: &str) -> bool {
        writable_file_matches(|f| under(f, path))
    }
    fn writable_holds_media(&self, name: &str) -> bool {
        writable_file_matches(|f| vfs::media_lock_domain(f).is_some_and(|n| n.eq_ignore_ascii_case(name)))
    }
    fn read(&self, path: &str) -> aurafs::Result<Option<Vec<u8>>> {
        with_entry(path, |o| bytes(o)).transpose()
    }
    fn wrote(&self, path: &str, data: &[u8], append: bool) {
        with_entry(path, |o| {
            let start = if append { o.flen as usize } else { 0 };
            let Some(end) = start.checked_add(data.len()) else { o.cut = true; return };
            let cap = o.frames.len() * 4096;
            // Bytes past the new end (a shorter file) read as zero in the mappings.
            let clear_to = if append { end } else { (o.flen as usize).max(end) };
            for (k, f) in o.frames.iter().enumerate() {
                let (lo, hi) = (k * 4096, (k + 1) * 4096);
                let (from, split, to) = (lo.max(start), hi.min(end), hi.min(clear_to));
                if from < split { paging::write_frame(f.at(), from - lo, &data[from - start..split - start]); }
                let zeros = from.max(split.min(to));
                if zeros < to { paging::write_frame(f.at(), zeros - lo, &[0u8; 4096][..to - zeros]); }
            }
            o.flen = end as u64;
            // A file that outgrew its pages is read from disk from now on; its mappings keep what they have.
            if end > cap { o.cut = true; }
        });
        // A cut entry waiting for write-back must not overwrite the newer file.
        without_interrupts(|| { let mut pend = PENDING.lock(); let mut k = 0; while k < pend.len() { if pend[k].cut { pend.swap_remove(k); } else { k += 1; } } });
    }
    fn gone(&self, path: &str) {
        let hit = |o: &Obj| o.file.as_deref().is_some_and(|f| under(f, path));
        without_interrupts(|| {
            for o in OBJECTS.lock().iter_mut() { if hit(o) { o.cut = true; } }
            let mut pend = PENDING.lock();
            let mut k = 0;
            while k < pend.len() { if hit(&pend[k]) { pend.swap_remove(k); } else { k += 1; } }
        });
    }
}

/// Pages held by all objects.
pub fn total_pages() -> u64 { without_interrupts(|| OBJECTS.lock().iter().chain(PENDING.lock().iter()).map(|o| o.frames.len() as u64).sum()) }
