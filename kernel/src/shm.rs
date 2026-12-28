//! Named shared-memory objects. An object belongs to one user: only that user (or a process of the
//! same uid) can open it by name, and names are scoped by uid, so two users can reuse a name without
//! seeing each other. Pages are zeroed 4 KiB frames; an object lives until it is unlinked and the
//! last mapping of it is gone.
//!
//! Two kinds have no name and can be mapped by one more user, the guest: streams of sound (`stream`), and the part of a
//! driver's DMA memory that is lent (`lend`). Both live until the kernel (`soundport`) and every mapping let go of them.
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
/// `guest`: who may map it besides its user. `only`: no one but these two processes may map it, whoever they run for. `lent`: its pages are these of a driver's block (and `frames` is empty).
struct Obj { guest: Option<u32>, only: Option<(u32, u32)>, lent: Option<(Arc<Block>, usize, usize)>, id: u32, uid: u32, name: [u8; 24], len: u8, frames: Vec<Frame>, refs: u32, unlinked: bool, file: Option<String>, flen: u64, writer: Option<u32>, cut: bool, dirty: bool }
static OBJECTS: Mutex<Vec<Obj>> = Mutex::new(Vec::new());
/// Cache entries whose last mapping is gone, waiting for the kernel task to write them back.
static PENDING: Mutex<Vec<Obj>> = Mutex::new(Vec::new());
static NEXT: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(1);

fn same(o: &Obj, uid: u32, name: &[u8]) -> bool { !o.unlinked && o.uid == uid && &o.name[..o.len as usize] == name }

/// Opens or creates the object `name` for `uid`. Returns its id.
pub fn open(uid: u32, name: &[u8], pages: u64, flags: u64) -> Result<u32, Errno> {
    if name.is_empty() || name.len() > sysabi::SHM_NAME_MAX as usize || !name.iter().all(|c| c.is_ascii_alphanumeric() || *c == b'-' || *c == b'_' || *c == b'.') { return Err(Errno::Inval); }
    without_interrupts(|| {
        let mut all = OBJECTS.lock();
        if let Some(o) = all.iter().find(|o| same(o, uid, name) || (uid == 0 && !o.unlinked && &o.name[..o.len as usize] == name)) {
            if flags & sysabi::SHM_EXCL != 0 && flags & sysabi::SHM_CREATE != 0 { return Err(Errno::Exist); }
            if pages != 0 && pages > o.frames.len() as u64 { return Err(Errno::Inval); }
            return Ok(o.id);
        }
        if flags & sysabi::SHM_CREATE == 0 { return Err(Errno::NoEnt); }
        if pages == 0 || pages > sysabi::SHM_MAX_PAGES { return Err(Errno::Inval); }
        if all.iter().filter(|o| o.file.is_none() && o.guest.is_none()).count() >= sysabi::SHM_MAX_OBJECTS || all.iter().filter(|o| o.uid == uid && !o.unlinked).count() >= 8 { return Err(Errno::NoMem); }
        let frames = zeroed(pages)?;
        let id = NEXT.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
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
pub fn stream(uid: u32, pages: u64, guest: u32) -> Result<u32, Errno> { Ok(nameless(uid, zeroed(pages)?, None, guest, None)) }
/// The same for two processes, and for no other of the same accounts.
pub fn between(uid: u32, a: u32, b: u32, pages: u64) -> Result<u32, Errno> { Ok(nameless(uid, zeroed(pages)?, None, uid, Some((a, b)))) }
/// The same with `pages` pages of a driver's block, from the byte `from` on, which only `guest` may map.
pub fn lend(block: Arc<Block>, from: usize, pages: usize, guest: u32) -> Option<u32> {
    if from % 4096 != 0 || from.checked_add(pages.checked_mul(4096)?)? > block.size() { return None; }
    Some(nameless(guest, Vec::new(), Some((block, from, pages)), guest, None))
}
fn nameless(uid: u32, frames: Vec<Frame>, lent: Option<(Arc<Block>, usize, usize)>, guest: u32, only: Option<(u32, u32)>) -> u32 {
    let id = NEXT.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
    let o = Obj { guest: Some(guest), only, lent, id, uid, name: [0; 24], len: 0, frames, refs: 1, unlinked: true, file: None, flen: 0, writer: None, cut: false, dirty: false };
    without_interrupts(|| OBJECTS.lock().push(o));
    id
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
/// mapping reference taken. `group`: the process that maps it.
pub fn attach(id: u32, uid: u32, group: u32, pages: u64) -> Result<Vec<u64>, Errno> {
    without_interrupts(|| {
        let mut all = OBJECTS.lock();
        let Some(o) = all.iter_mut().find(|o| o.id == id && o.file.is_none()) else { return Err(Errno::NoEnt) };
        let may = match o.only { Some((a, b)) => group == a || group == b, None => uid == 0 || o.uid == uid || o.guest == Some(uid) };
        if !may { return Err(Errno::Acces); }
        let there = o.lent.as_ref().map_or(o.frames.len(), |l| l.2);
        if pages == 0 || pages > there as u64 { return Err(Errno::Inval); }
        let mut v = Vec::new();
        v.try_reserve_exact(pages as usize).map_err(|_| Errno::NoMem)?;
        match &o.lent {
            Some((b, from, _)) => v.extend((0..pages).map(|i| b.at() + *from as u64 + i * 4096)),
            None => v.extend(o.frames[..pages as usize].iter().map(Frame::at)),
        }
        o.refs += 1;
        Ok(v)
    })
}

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
            if o.file.is_some() && o.writer.is_some() && !o.cut && o.dirty { PENDING.lock().push(o); }
            else if o.file.is_some() && o.writer.is_some() && !o.cut { crate::serial::write_line(&alloc::format!("pcache: {} unchanged, not written back", o.file.as_deref().unwrap_or(""))); }
        }
    })
}

fn live(o: &Obj, path: &str) -> bool { !o.cut && o.file.as_deref() == Some(path) }
fn bytes(o: &Obj) -> Vec<u8> {
    let n = (o.flen as usize).min(o.frames.len() * 4096);
    let mut v = Vec::with_capacity(n);
    for (k, f) in o.frames.iter().enumerate() {
        let take = n.saturating_sub(k * 4096).min(4096);
        if take == 0 { break; }
        let at = v.len();
        v.resize(at + take, 0);
        paging::read_frame(f.at(), 0, &mut v[at..]);
    }
    v
}

/// Whether the page cache holds the file at `path` (normalised absolute path).
pub fn file_shared(path: &str) -> bool { without_interrupts(|| OBJECTS.lock().iter().any(|o| live(o, path)) || PENDING.lock().iter().any(|o| live(o, path))) }

/// The page-cache entry of the file at `path` (normalised), made from `data` if there is none yet: its id and up
/// to `pages` of its frames, with a mapping reference taken. Every process mapping the file shares these pages.
/// `writer` is the user of a writable mapping (checked for write access by the caller).
pub fn attach_file(writer: Option<u32>, path: &str, data: &[u8], pages: u64) -> Result<(u32, Vec<u64>), Errno> {
    without_interrupts(|| {
        let mut all = OBJECTS.lock();
        let i = match all.iter().position(|o| live(o, path)) {
            Some(i) => i,
            None => {
                // Unmapped a moment ago and not written back yet: it is still the newest copy.
                let mut pend = PENDING.lock();
                if let Some(k) = pend.iter().position(|o| live(o, path)) {
                    all.push(pend.swap_remove(k));
                } else {
                    if all.iter().filter(|o| o.file.is_some()).count() >= sysabi::SHM_MAX_OBJECTS { return Err(Errno::NoMem); }
                    let need = (data.len() as u64).div_ceil(4096).max(1);
                    let mut frames = Vec::new();
                    frames.try_reserve_exact(need as usize).map_err(|_| Errno::NoMem)?;
                    for k in 0..need as usize {
                        let f = Frame::new().ok_or(Errno::NoMem)?;
                        let chunk = &data[(k * 4096).min(data.len())..((k + 1) * 4096).min(data.len())];
                        paging::write_frame(f.at(), 0, chunk); // a new frame is zeroed
                        frames.push(f);
                    }
                    let id = NEXT.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
                    all.push(Obj { guest: None, lent: None, only: None, id, uid: 0, name: [0; 24], len: 0, frames, refs: 0, unlinked: true, file: Some(String::from(path)), flen: data.len() as u64, writer: None, cut: false, dirty: false });
                }
                all.len() - 1
            }
        };
        let o = &mut all[i];
        let n = pages.min(o.frames.len() as u64);
        let mut v = Vec::new();
        v.try_reserve_exact(n as usize).map_err(|_| Errno::NoMem)?;
        v.extend(o.frames[..n as usize].iter().map(Frame::at));
        o.refs += 1;
        if writer.is_some() { o.writer = writer; }
        Ok((o.id, v))
    })
}

/// Entries to write back: (path, user, contents). Their frames are freed.
pub fn take_writebacks() -> Vec<(String, u32, Vec<u8>)> {
    let done: Vec<Obj> = without_interrupts(|| core::mem::take(&mut *PENDING.lock()));
    done.into_iter().map(|o| { let v = bytes(&o); (o.file.unwrap_or_default(), o.writer.unwrap_or(0), v) }).collect()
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
impl vfs::PageCache for Cache {
    fn holds(&self, path: &str) -> bool { file_shared(path) }
    fn read(&self, path: &str) -> Option<Vec<u8>> {
        with_entry(path, |o| if o.flen <= o.frames.len() as u64 * 4096 { Some(bytes(o)) } else { None }).flatten()
    }
    fn wrote(&self, path: &str, data: &[u8], append: bool) {
        with_entry(path, |o| {
            let start = if append { o.flen as usize } else { 0 };
            let end = start + data.len();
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
        let under = alloc::format!("{}/", path);
        let hit = |o: &Obj| o.file.as_deref().is_some_and(|f| f == path || f.starts_with(&under));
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
