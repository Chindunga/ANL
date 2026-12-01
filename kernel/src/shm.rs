//! Named shared-memory objects. An object belongs to one user: only that user (or a process of the
//! same uid) can open it by name, and names are scoped by uid, so two users can reuse a name without
//! seeing each other. Pages are zeroed 4 KiB frames; an object lives until it is unlinked and the
//! last mapping of it is gone.
use crate::paging;
use crate::proc::sysabi::{self, Errno};
use alloc::vec::Vec;
use spin::Mutex;
use x86_64::instructions::interrupts::without_interrupts;

struct Obj { id: u32, uid: u32, name: [u8; 24], len: u8, frames: Vec<u64>, refs: u32, unlinked: bool }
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
        if all.len() >= sysabi::SHM_MAX_OBJECTS || all.iter().filter(|o| o.uid == uid && !o.unlinked).count() >= 8 { return Err(Errno::NoMem); }
        let mut frames = Vec::new();
        frames.try_reserve_exact(pages as usize).map_err(|_| Errno::NoMem)?;
        for _ in 0..pages {
            match paging::try_frame_pub() { Some(f) => frames.push(f), None => { for f in frames { paging::free_frame(f); } return Err(Errno::NoMem); } }
        }
        let id = NEXT.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
        let mut n = [0u8; 24];
        n[..name.len()].copy_from_slice(name);
        all.push(Obj { id, uid, name: n, len: name.len() as u8, frames, refs: 0, unlinked: false });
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
        let Some(o) = all.iter_mut().find(|o| o.id == id) else { return Err(Errno::NoEnt) };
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

/// Pages held by all objects.
pub fn total_pages() -> u64 { without_interrupts(|| OBJECTS.lock().iter().map(|o| o.frames.len() as u64).sum()) }
