//! A mount-local mutation fence for asynchronous cross-volume moves. It must
//! live below VFS path routing: e.g. backups may write directly to Mount.vol.
//!
//! This tracks *attempts* to change a volume rather than relying on foreign
//! timestamps, stable inode IDs, or a backend returning success after I/O.
//! What the newest attempts were about is remembered (`aurafs::touched`), so
//! that an unrelated write is no conflict where every file has one name.
//! Other false conflicts are safe. Wrap every mounted volume and do not expose
//! a mutable reference to the inner Volume.

use alloc::{boxed::Box, string::String, vec::Vec};
use core::cell::Cell;
use core::sync::atomic::{AtomicU64, Ordering};
use crate::{aura, Entry, FsError, Result, Volume};
use aurafs::{fde, touched::Touched};
use aurora_crypto::kdf::Cost;

static NEXT_MOUNT: AtomicU64 = AtomicU64::new(1);

pub(super) struct TrackedVolume {
    inner: Box<dyn Volume>,
    incarnation: Cell<Option<u64>>,
    revision: Cell<Option<u64>>,
    backend: Cell<Option<u64>>,
    touched: Touched,
}
/// File systems where a file is reached by one name only (but for capital and small letters, and FAT's short names). Not
/// ext, with its links.
fn one_name(fs: &str) -> bool { matches!(fs, "FAT12" | "FAT16" | "FAT32" | "exFAT" | "AuraFS" | "AuraFS encrypted") }

impl TrackedVolume {
    pub(super) fn wrap(inner: Box<dyn Volume>) -> Box<dyn Volume> {
        let backend = inner.move_backend_epoch();
        Box::new(Self {
            inner,
            // No reuse, even across distinct VFS instances. On exhaustion
            // new mounts remain usable but cannot be moved from asynchronously.
            incarnation: Cell::new(NEXT_MOUNT.try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1)).ok()),
            revision: Cell::new(Some(0)),
            backend: Cell::new(backend),
            touched: Touched::new(true),
        })
    }

    fn checked<T>(&self, result: Result<T>) -> Result<T> {
        if matches!(&result, Err(FsError::Io)) { self.revision.set(None); }
        result
    }

    fn invalidate(&self) {
        self.revision.set(self.revision.get().and_then(|r| r.checked_add(1)));
    }
    /// The attempt that follows is about `paths` only.
    fn about(&mut self, paths: &[&str]) {
        let before = self.revision.get();
        self.invalidate();
        if let (Some(a), Some(b)) = (before, self.revision.get()) { self.touched.note(a, b, paths); }
    }
}

impl Volume for TrackedVolume {
    fn fs_name(&self) -> &'static str { self.inner.fs_name() }
    fn label(&self) -> String { self.inner.label() }
    fn serial(&self) -> u32 { self.inner.serial() }
    fn capacity(&self) -> (u64, u64) { self.inner.capacity() }
    fn read_only(&self) -> bool { self.inner.read_only() }
    fn move_revision(&self) -> Option<(u64, u64)> {
        let epoch = self.inner.move_backend_epoch()?;
        if self.backend.replace(Some(epoch)) != Some(epoch) {
            self.incarnation.set(NEXT_MOUNT.try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1)).ok());
            self.invalidate();
        }
        Some((self.incarnation.get()?, self.revision.get()?))
    }
    fn untouched_since(&self, revision: (u64, u64), path: &str) -> bool {
        one_name(self.inner.fs_name()) && self.move_revision().is_some_and(|(mount, now)| mount == revision.0 && self.touched.untouched(revision.1, now, path))
    }
    fn move_backend_epoch(&self) -> Option<u64> { self.inner.move_backend_epoch() }
    fn transfer_fence(&mut self, on: bool) { self.inner.transfer_fence(on); }
    fn set_clock(&mut self, epoch: u64, zone: i32) { self.inner.set_clock(epoch, zone); }
    fn list(&mut self, path: &str) -> Result<Vec<Entry>> { self.inner.list(path) }
    fn stat(&mut self, path: &str) -> Result<Entry> { self.inner.stat(path) }
    fn native_mapping(&self) -> bool { self.inner.native_mapping() }
    fn mapping_identity(&mut self, path: &str) -> Result<(u32, u64)> { self.inner.mapping_identity(path) }
    fn read(&mut self, path: &str) -> Result<Vec<u8>> { self.inner.read(path) }
    fn hold(&mut self, path: &str) -> Result<(u32, u64)> { self.inner.hold(path) }
    fn held_read(&mut self, id: u32, off: u64, len: usize) -> Result<Vec<u8>> { self.inner.held_read(id, off, len) }
    fn release(&mut self, id: u32) { self.inner.release(id); }
    fn begin(&mut self, path: &str, size: u64) -> Result<u32> {
        self.about(&[]);
        let result = self.inner.begin(path, size);
        self.checked(result)
    }
    fn put(&mut self, id: u32, data: &[u8]) -> Result<()> {
        self.about(&[]);
        let result = self.inner.put(id, data);
        self.checked(result)
    }
    fn finish(&mut self, id: u32, path: &str) -> Result<()> {
        self.about(&[path]);
        let result = self.inner.finish(id, path);
        self.checked(result)
    }
    fn abandon(&mut self, id: u32) {
        self.about(&[]);
        self.inner.abandon(id);
    }
    fn whole_up_to(&self) -> usize { self.inner.whole_up_to() }
    fn write(&mut self, path: &str, data: &[u8], append: bool) -> Result<()> {
        self.about(&[path]);
        let result = self.inner.write(path, data, append);
        self.checked(result)
    }
    fn make_dir(&mut self, path: &str) -> Result<()> {
        self.about(&[path]);
        let result = self.inner.make_dir(path);
        self.checked(result)
    }
    fn remove(&mut self, path: &str) -> Result<()> {
        self.about(&[path]);
        let result = self.inner.remove(path);
        self.checked(result)
    }
    fn rename(&mut self, from: &str, to: &str) -> Result<()> {
        self.about(&[from, to]);
        let result = self.inner.rename(from, to);
        self.checked(result)
    }
    // These flush already tracked logical changes; a normal sync/keep does
    // not modify the live namespace or file data. Failed flushes are uncertain.
    fn sync(&mut self) -> Result<()> {
        let result = self.inner.sync();
        if result.is_err() { self.revision.set(None); }
        result
    }
    fn keep(&mut self) -> Result<()> {
        let result = self.inner.keep();
        if result.is_err() { self.revision.set(None); }
        result
    }
    fn restart(&mut self) -> bool {
        self.invalidate();
        self.inner.restart()
    }
    fn check(&mut self) -> Result<Vec<String>> {
        self.invalidate();
        let result = self.inner.check();
        self.checked(result)
    }
    fn repair(&mut self) -> Result<Vec<String>> {
        self.invalidate();
        let result = self.inner.repair();
        self.checked(result)
    }
    fn trim(&mut self) -> Result<(u64, u64)> {
        self.invalidate();
        let result = self.inner.trim();
        self.checked(result)
    }
    fn maintain(&mut self) -> bool {
        // The sole background mutator today is AuraFS FDE rotation.
        // Check before stepping; the return value also indicates attempted
        // work (including the final step), not an idle poll.
        let active = self.inner.crypto().is_some_and(|c| c.info().rekey.is_some());
        if active { self.invalidate(); }
        let worked = self.inner.maintain();
        if worked && !active { self.invalidate(); }
        worked
    }
    fn crypto(&mut self) -> Option<&mut dyn aura::Crypto> {
        if self.inner.crypto().is_some() { Some(self) } else { None }
    }
    fn relock(self: Box<Self>) -> Option<Box<dyn aura::Lockbox>> { self.inner.relock() }
}

// Proxy the capability rather than leaking the backend's mutable reference.
// Querying encryption status is harmless; management operations invalidate.
impl aura::Crypto for TrackedVolume {
    fn info(&mut self) -> fde::Info {
        self.inner.crypto().map(|c| c.info()).unwrap_or(fde::Info { slots: 0, generation: 0, serial: 0, blocks: 0, rekey: None })
    }
    fn add_passphrase(&mut self, pass: &[u8], cost: Cost) -> Result<usize> {
        self.invalidate();
        self.inner.crypto().ok_or(FsError::Unsupported)?.add_passphrase(pass, cost)
    }
    fn remove_passphrase(&mut self, pass: &[u8]) -> Result<usize> {
        self.invalidate();
        self.inner.crypto().ok_or(FsError::Unsupported)?.remove_passphrase(pass)
    }
    fn rekey(&mut self) -> Result<()> {
        self.invalidate();
        self.inner.crypto().ok_or(FsError::Unsupported)?.rekey()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{fat::{floppy_image, Fat}, MemDisk};

    fn disk() -> Box<dyn Volume> {
        Box::new(Fat::mount(MemDisk(floppy_image("MOVE", 42)), false).unwrap())
    }

    #[test]
    fn revision_fences_direct_volume_mutations_not_readers() {
        let mut v = TrackedVolume::wrap(disk());
        let before = v.move_revision().unwrap();
        assert_eq!(v.list("/").unwrap().len(), 0);
        v.set_clock(1000, 0);
        assert!(!v.maintain());
        assert!(v.crypto().is_none());
        v.sync().unwrap();
        v.keep().unwrap();
        assert_eq!(v.move_revision(), Some(before));

        v.write("/A.TXT", b"one", false).unwrap();
        let written = v.move_revision().unwrap();
        assert_eq!(written, (before.0, before.1 + 1));
        assert_eq!(v.stat("/A.TXT").unwrap().size, 3);
        assert_eq!(v.read("/A.TXT").unwrap(), b"one");
        let (id, _) = v.hold("/A.TXT").unwrap();
        assert_eq!(v.held_read(id, 0, 3).unwrap(), b"one");
        v.release(id);
        assert_eq!(v.move_revision(), Some(written));

        assert!(v.remove("/NOFILE.TXT").is_err());
        assert_eq!(v.move_revision(), Some((written.0, written.1 + 1)));
        let old = v.move_revision().unwrap();
        v.write("/A.TXT", b"one", false).unwrap();
        assert_ne!(v.move_revision(), Some(old));
    }

    #[test]
    fn unique_mount_identity_and_fail_closed_untracked_and_exhausted() {
        assert!(disk().move_revision().is_none());
        let a = TrackedVolume::wrap(disk());
        let b = TrackedVolume::wrap(disk());
        assert_ne!(a.move_revision().unwrap().0, b.move_revision().unwrap().0);

        let exhausted = TrackedVolume { inner: disk(), incarnation: Cell::new(Some(7)), revision: Cell::new(Some(u64::MAX)), backend: Cell::new(Some(0)), touched: Touched::new(true) };
        exhausted.invalidate();
        assert_eq!(exhausted.move_revision(), None);
        exhausted.invalidate();
        assert_eq!(exhausted.move_revision(), None);
    }

    #[test]
    fn staged_writes_and_namespace_changes_are_tracked() {
        let mut v = TrackedVolume::wrap(disk());
        let start = v.move_revision().unwrap();
        let id = v.begin("/A.TXT", 3).unwrap();
        v.put(id, b"one").unwrap();
        v.finish(id, "/A.TXT").unwrap();
        v.rename("/A.TXT", "/B.TXT").unwrap();
        v.make_dir("/DIR").unwrap();
        v.remove("/B.TXT").unwrap();
        let id = v.begin("/C.TXT", 4).unwrap();
        v.abandon(id);
        assert_eq!(v.move_revision(), Some((start.0, start.1 + 8)));
    }
}
