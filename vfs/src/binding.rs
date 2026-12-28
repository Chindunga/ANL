//! Writeback names are capabilities for one live pathname incarnation, not permission to
//! write whatever file happens to be there later. No token survives unlink, rename or
//! mount replacement, even when the same pathname and inode number are reused.
use alloc::string::String;
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering::{Acquire, Release}};
use aurafs::{FsError, Result};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Origin { Root(u32, u64), Mount(u32, u32, u64) }

struct Entry { path: String, origin: Origin, live: AtomicBool }

#[derive(Clone)]
pub struct MappingBinding(Arc<Entry>);

impl MappingBinding {
    pub fn path(&self) -> &str { &self.0.path }
    pub fn live(&self) -> bool { self.0.live.load(Acquire) }
    pub(crate) fn revoke(&self) { self.0.live.store(false, Release); }
    pub(crate) fn agrees(&self, origin: Origin) -> bool { self.live() && self.0.origin == origin }
}

pub(crate) struct Bindings(Vec<Weak<Entry>>);

fn under(name: &str, path: &str) -> bool {
    name == path || (path == "/" && name.starts_with('/')) || name.strip_prefix(path).is_some_and(|tail| tail.starts_with('/'))
}

impl Bindings {
    pub const fn new() -> Self { Self(Vec::new()) }

    pub fn get(&mut self, path: &str, origin: Origin) -> Result<MappingBinding> {
        self.0.retain(|w| w.strong_count() != 0);
        for e in self.0.iter().filter_map(Weak::upgrade) {
            if e.live.load(Acquire) && e.path == path {
                if e.origin == origin { return Ok(MappingBinding(e)); }
                e.live.store(false, Release);
            }
        }
        // The registry contains weak references only. Inactive entries cannot keep a file alive.
        self.0.retain(|w| w.upgrade().is_some_and(|e| e.live.load(Acquire)));
        if self.0.len() >= 4096 { return Err(FsError::NoMemory); }
        self.0.try_reserve(1).map_err(|_| FsError::NoMemory)?;
        let mut name = String::new();
        name.try_reserve_exact(path.len()).map_err(|_| FsError::NoMemory)?;
        name.push_str(path);
        let e = Arc::new(Entry { path: name, origin, live: AtomicBool::new(true) });
        self.0.push(Arc::downgrade(&e));
        Ok(MappingBinding(e))
    }

    pub fn holds_where(&self, matches: impl Fn(&str) -> bool) -> bool {
        self.0.iter().filter_map(Weak::upgrade).any(|e| e.live.load(Acquire) && matches(&e.path))
    }

    pub fn holds_tree(&self, path: &str) -> bool {
        self.holds_where(|name| under(name, path))
    }

    pub fn invalidate(&mut self, path: &str) {
        self.0.retain(|w| {
            let Some(e) = w.upgrade() else { return false };
            if under(&e.path, path) { e.live.store(false, Release); false }
            else { e.live.load(Acquire) }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reused_name_cannot_reanimate_a_binding() {
        let mut r = Bindings::new();
        let a = r.get("/home/a/file", Origin::Root(2, 100)).unwrap();
        let b = r.get("/home/a/file", Origin::Root(2, 100)).unwrap();
        let other = r.get("/home/ab/file", Origin::Root(3, 100)).unwrap();
        assert!(r.holds_tree("/"));
        r.invalidate("/home/a");
        assert!(!a.live() && !b.live());
        assert!(other.live());
        let new = r.get("/home/a/file", Origin::Root(2, 100)).unwrap();
        assert!(new.live() && !a.live());
        assert!(r.holds_tree("/home/a"));
        drop(new);
        assert!(!r.holds_tree("/home/a"));
    }

    #[test]
    fn changed_origin_invalidates_existing_bindings() {
        let mut r = Bindings::new();
        let a = r.get("/media/stick/file", Origin::Mount(1, 4, 50)).unwrap();
        let b = r.get("/media/stick/file", Origin::Mount(2, 4, 50)).unwrap();
        assert!(!a.live() && b.agrees(Origin::Mount(2, 4, 50)));
        assert!(!b.agrees(Origin::Mount(1, 4, 50)));
        let c = r.get("/media/stick/file", Origin::Mount(2, 4, 51)).unwrap();
        assert!(!b.live() && c.agrees(Origin::Mount(2, 4, 51)));
        r.invalidate("/media/stick");
        assert!(!c.live());
    }
}
