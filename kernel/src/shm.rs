//! Named shared-memory objects. An object belongs to one user: only that user (or a process of the
//! same uid) can open it by name, and names are scoped by uid, so two users can reuse a name without
//! seeing each other. Pages are zeroed 4 KiB frames; an object lives until it is unlinked and the
//! last mapping of it is gone.
use crate::paging;
use crate::proc::sysabi::{self, Errno};
use alloc::vec::Vec;
use spin::Mutex;
use x86_64::instructions::interrupts::without_interrupts;

/// `file` is set for the shared copy of a mapped file (`MAP_SHARED`): it has no name, cannot be attached by id,
/// and is freed with its last mapping.
struct Obj { id: u32, uid: u32, name: [u8; 24], len: u8, frames: Vec<u64>, refs: u32, unlinked: bool, file: Option<alloc::string::String> }
static OBJECTS: Mutex<Vec<Obj>> = Mutex::new(Vec::new());
static NEXT: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(1);

fn same(o: &Obj, uid: u32, name: &[u8]) -> bool { !o.unlinked && o.uid == uid && &o.name[..o.len as usize] == name }
fn free(o: Obj) { for f in o.frames { paging::free_frame(f); } }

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
        if all.iter().filter(|o| o.file.is_none()).count() >= sysabi::SHM_MAX_OBJECTS || all.iter().filter(|o| o.uid == uid && !o.unlinked).count() >= 8 { return Err(Errno::NoMem); }
        let mut frames = Vec::new();
        frames.try_reserve_exact(pages as usize).map_err(|_| Errno::NoMem)?;
        for _ in 0..pages {
            match paging::try_frame_pub() { Some(f) => frames.push(f), None => { for f in frames { paging::free_frame(f); } return Err(Errno::NoMem); } }
        }
        let id = NEXT.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
        let mut n = [0u8; 24];
        n[..name.len()].copy_from_slice(name);
        all.push(Obj { id, uid, name: n, len: name.len() as u8, frames, refs: 0, unlinked: false, file: None });
        Ok(id)
    })
}

pub fn unlink(uid: u32, name: &[u8]) -> Result<(), Errno> {
    without_interrupts(|| {
        let mut all = OBJECTS.lock();
        let Some(i) = all.iter().position(|o| same(o, uid, name)) else { return Err(Errno::NoEnt) };
        all[i].unlinked = true;
        if all[i].refs == 0 { free(all.swap_remove(i)); }
        Ok(())
    })
}

/// The frames of object `id` if `uid` owns it (the admin may map any object by id), with a mapping reference taken.
pub fn attach(id: u32, uid: u32, pages: u64) -> Result<Vec<u64>, Errno> {
    without_interrupts(|| {
        let mut all = OBJECTS.lock();
        let Some(o) = all.iter_mut().find(|o| o.id == id && o.file.is_none()) else { return Err(Errno::NoEnt) };
        if uid != 0 && o.uid != uid { return Err(Errno::Acces); }
        if pages == 0 || pages > o.frames.len() as u64 { return Err(Errno::Inval); }
        let mut v = Vec::new();
        v.try_reserve_exact(pages as usize).map_err(|_| Errno::NoMem)?;
        v.extend_from_slice(&o.frames[..pages as usize]);
        o.refs += 1;
        Ok(v)
    })
}

/// Drops a mapping reference; frees the object if it was unlinked and unused.
pub fn detach(id: u32) {
    without_interrupts(|| {
        let mut all = OBJECTS.lock();
        let Some(i) = all.iter().position(|o| o.id == id) else { return };
        all[i].refs = all[i].refs.saturating_sub(1);
        if all[i].refs == 0 && all[i].unlinked { free(all.swap_remove(i)); }
    })
}

/// Whether `uid` already has a shared copy of the file at `path`.
pub fn file_shared(uid: u32, path: &str) -> bool { without_interrupts(|| OBJECTS.lock().iter().any(|o| o.uid == uid && o.file.as_deref() == Some(path))) }

/// The shared copy of the file at `path` for `uid` (one per user and path), made from `data` if there is none
/// yet: its id and up to `pages` of its frames, with a mapping reference taken. Every process of the user that
/// maps the file shares these pages, so a write by one is seen by the others at once.
pub fn attach_file(uid: u32, path: &str, data: &[u8], pages: u64) -> Result<(u32, Vec<u64>), Errno> {
    without_interrupts(|| {
        let mut all = OBJECTS.lock();
        let i = match all.iter().position(|o| o.uid == uid && o.file.as_deref() == Some(path)) {
            Some(i) => i,
            None => {
                if all.iter().filter(|o| o.file.is_some()).count() >= sysabi::SHM_MAX_OBJECTS { return Err(Errno::NoMem); }
                let need = (data.len() as u64).div_ceil(4096).max(1);
                let mut frames = Vec::new();
                frames.try_reserve_exact(need as usize).map_err(|_| Errno::NoMem)?;
                for k in 0..need as usize {
                    let Some(f) = paging::try_frame_pub() else { for f in frames { paging::free_frame(f); } return Err(Errno::NoMem) };
                    let chunk = &data[(k * 4096).min(data.len())..((k + 1) * 4096).min(data.len())];
                    unsafe { core::ptr::copy_nonoverlapping(chunk.as_ptr(), f as *mut u8, chunk.len()); core::ptr::write_bytes((f as *mut u8).add(chunk.len()), 0, 4096 - chunk.len()); }
                    frames.push(f);
                }
                let id = NEXT.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
                all.push(Obj { id, uid, name: [0; 24], len: 0, frames, refs: 0, unlinked: true, file: Some(alloc::string::String::from(path)) });
                all.len() - 1
            }
        };
        let o = &mut all[i];
        let n = pages.min(o.frames.len() as u64);
        let mut v = Vec::new();
        v.try_reserve_exact(n as usize).map_err(|_| Errno::NoMem)?;
        v.extend_from_slice(&o.frames[..n as usize]);
        o.refs += 1;
        Ok((o.id, v))
    })
}

/// Pages held by all objects.
pub fn total_pages() -> u64 { without_interrupts(|| OBJECTS.lock().iter().map(|o| o.frames.len() as u64).sum()) }
