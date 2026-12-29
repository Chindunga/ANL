//! Incremental copying, moving and removing. Copies record exactly the objects they created;
//! cross-volume moves delete only that manifest, while nothing of what is copied, nor of the copy, was changed by anybody
//! else. What is changed elsewhere on the two volumes is no concern of theirs.
use super::*;

const MANIFEST_ENTRIES: usize = 65_536;
const MANIFEST_PATH_BYTES: usize = 16 * 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Eq)]
struct StorageRevision { mount: Option<u32>, incarnation: u64, revision: u64 }
impl StorageRevision {
    fn same_storage(self, other: Self) -> bool { self.mount == other.mount && self.incarnation == other.incarnation }
}
#[derive(Clone, Copy, PartialEq, Eq)]
struct TransferGuard { source: StorageRevision, target: StorageRevision, mapping: u64 }
impl TransferGuard {
    fn same_storage(self, other: Self) -> bool {
        self.mapping == other.mapping && self.source.same_storage(other.source) && self.target.same_storage(other.target)
    }
}
struct TransferEntry { from: String, to: String, dir: bool, size: u64 }
struct LongCopy { h: Held, w: Coming, at: u64, entry: TransferEntry }

/// A file or a folder with all in it being copied, moved to another volume, or removed.
pub struct Copying {
    c: Cred,
    from: String,
    to: String,
    left: Vec<(String, String)>,
    long: Option<LongCopy>,
    guard: Option<TransferGuard>,
    manifest: Vec<TransferEntry>,
    manifest_bytes: usize,
    moves: bool,
    only: bool,
    remove: Vec<(String, bool)>,
    copied: bool,
    failed: Option<FsError>,
    conflict: bool,
    visited: usize,
    pub at: String,
    pub files: usize,
    pub bytes: u64,
}

impl Copying {
    pub fn copy<D: BlockDevice>(fs: &mut Vfs<D>, c: &Cred, from: &str, to: &str) -> Result<Copying> { Self::begin(fs, c, from, to, false) }
    pub(crate) fn moving<D: BlockDevice>(fs: &mut Vfs<D>, c: &Cred, from: &str, to: &str) -> Result<Copying> { Self::begin(fs, c, from, to, true) }

    fn absent<D: BlockDevice>(fs: &mut Vfs<D>, c: &Cred, path: &str) -> Result<()> {
        match fs.stat(c, path) { Err(FsError::NotFound) => Ok(()), Ok(_) => Err(FsError::Exists), Err(e) => Err(e) }
    }
    fn begin<D: BlockDevice>(fs: &mut Vfs<D>, c: &Cred, from: &str, to: &str, moves: bool) -> Result<Copying> {
        let (from, mut to) = (normalize("/", from), normalize("/", to));
        let folder = fs.stat(c, &from)?.kind == NodeKind::Dir;
        if fs.stat(c, &to).is_ok_and(|t| t.kind == NodeKind::Dir) { to = normalize(&to, &aurafs::split(&from).1); }
        Self::absent(fs, c, &to)?;
        if folder && format!("{}/", to).starts_with(&format!("{}/", from.trim_end_matches('/'))) { return Err(FsError::Busy); }
        if moves { fs.may_remove(c, &from)?; }
        let guard = fs.transfer_guard(&from, &to)?;
        Ok(Copying {
            c: *c, at: from.clone(), left: vec![(from.clone(), to.clone())], from, to, long: None, guard: Some(guard),
            manifest: Vec::new(), manifest_bytes: 0, moves, only: false, remove: Vec::new(), copied: false,
            failed: None, conflict: false, visited: 0, files: 0, bytes: 0,
        })
    }

    /// Explicit recursive removal retains its existing live traversal semantics.
    pub fn removing<D: BlockDevice>(fs: &mut Vfs<D>, c: &Cred, path: &str) -> Result<Copying> {
        let path = normalize("/", path);
        fs.may_remove(c, &path)?;
        let st = fs.stat(c, &path)?;
        if st.kind == NodeKind::Dir && st.sphere == Sphere::System && aurafs::split(&path).0 == "/" { return Err(FsError::Denied); }
        Ok(Copying {
            c: *c, at: path.clone(), left: Vec::new(), from: path.clone(), to: String::new(), long: None,
            guard: None, manifest: Vec::new(), manifest_bytes: 0, moves: false, only: true,
            remove: vec![(path, false)], copied: true, failed: None, conflict: false, visited: 0, files: 0, bytes: 0,
        })
    }

    pub fn next(&self) -> Option<(&str, &str)> { if self.long.is_none() && self.failed.is_none() { self.left.last().map(|(f, t)| (f.as_str(), t.as_str())) } else { None } }
    /// What the next step deletes from the source: the moved thing once its copy is complete. (Clearing away a copy that was
    /// not finished is not among it.)
    pub fn removes(&self) -> Option<&str> {
        if !self.copied || self.failed.is_some() { return None; }
        if self.only { self.remove.last().map(|(p, _)| p.as_str()) }
        else if self.moves { self.manifest.last().map(|e| e.from.as_str()) }
        else { None }
    }
    /// Whether it is a folder with more than one thing to name.
    pub fn many(&self) -> bool { self.at != self.from }
    pub fn conflicted(&self) -> bool { self.conflict }

    fn guard_matches<D: BlockDevice>(&self, fs: &Vfs<D>) -> bool {
        self.guard.is_none_or(|g| fs.transfer_guard(&self.from, &self.to).ok() == Some(g))
    }
    /// Between two slices anybody may have written. True if that was about something else.
    fn unaffected<D: BlockDevice>(&mut self, fs: &Vfs<D>) -> bool {
        let Some(old) = self.guard else { return true };
        let Some(now) = fs.transfer_unaffected(old, &self.from, &self.to) else { return false };
        self.guard = Some(now);
        true
    }
    fn conflict<D: BlockDevice>(&mut self, fs: &mut Vfs<D>) {
        // Handles are storage-local, not pathname-local. Never pass stale handles to a replacement.
        if let (Some(g), Some(l)) = (self.guard, self.long.take()) {
            if fs.storage_for_mount(g.target.mount).is_some_and(|s| s.same_storage(g.target)) { fs.abandon(l.w); }
            if fs.storage_for_mount(g.source.mount).is_some_and(|s| s.same_storage(g.source)) { fs.release(l.h); }
        }
        self.left.clear();
        self.manifest.clear();
        self.remove.clear();
        self.conflict = true;
        self.failed = Some(FsError::Busy);
    }

    /// A slice runs exclusively through &mut Vfs. Check before touching paths and refresh only
    /// after our own operation, never accepting a replacement storage or a mapping transition.
    pub fn step<D: BlockDevice>(&mut self, fs: &mut Vfs<D>) -> Result<bool> {
        self.step_checked(fs, &mut |_| Ok(()))
    }
    /// Like step, but ask the caller about its mandatory write policy for every
    /// destination mutation (including cleanup) and source deletion. Callers
    /// must serialize policy changes with the slice's VFS access.
    pub fn step_checked<D: BlockDevice>(&mut self, fs: &mut Vfs<D>, check: &mut dyn FnMut(&str) -> Result<()>) -> Result<bool> {
        if self.conflict { return Err(FsError::Busy); }
        if !self.unaffected(fs) { self.conflict(fs); return Err(FsError::Busy); }
        if let Some(g) = self.guard { fs.fence_transfer(g, true); }
        let result = self.step_owned(fs, check);
        if let Some(g) = self.guard { fs.fence_transfer(g, false); }
        if self.conflict { return Err(FsError::Busy); }
        if let Some(old) = self.guard {
            match fs.transfer_guard(&self.from, &self.to) {
                Ok(now) if old.same_storage(now) => self.guard = Some(now),
                _ => { self.conflict(fs); return Err(FsError::Busy); }
            }
        }
        result
    }
    fn step_owned<D: BlockDevice>(&mut self, fs: &mut Vfs<D>, check: &mut dyn FnMut(&str) -> Result<()>) -> Result<bool> {
        if let Some(e) = self.failed {
            if let Some(entry) = self.manifest.pop() {
                // Never recurse into a partially copied destination. Unrecorded objects stay.
                if fs.transfer_storage(&entry.to) == self.guard.map(|g| g.target)
                    && Self::matches(fs, &self.c, &entry.to, &entry).is_ok()
                    && self.guard_matches(fs) && check(&entry.to).is_ok() { let _ = fs.remove(&self.c, &entry.to); }
                return Ok(false);
            }
            return Err(e);
        }
        if self.copied {
            if self.only {
                if self.remove.is_empty() { return Ok(true); }
                let n = self.remove.len();
                if let Err(e) = self.remove_one(fs, check) {
                    self.remove.clear();
                    self.failed = Some(e);
                    return Err(e);
                }
                if self.remove.len() < n { self.files += 1; }
                return Ok(false);
            }
            if !self.moves { return Ok(true); }
            let Some(entry) = self.manifest.last() else { return Ok(true) };
            self.at = entry.from.clone();
            let g = self.guard.ok_or(FsError::Busy)?;
            if fs.transfer_storage(&entry.from) != Some(g.source) || fs.transfer_storage(&entry.to) != Some(g.target) {
                self.conflict(fs); return Err(FsError::Busy);
            }
            let checked = Self::matches(fs, &self.c, &entry.from, entry)
                .and_then(|_| Self::matches(fs, &self.c, &entry.to, entry));
            if !self.guard_matches(fs) { self.conflict(fs); return Err(FsError::Busy); }
            let deletion = checked.and_then(|_| check(&entry.from)).and_then(|_| fs.remove(&self.c, &entry.from));
            if let Err(e) = deletion {
                // All copies are complete. Never roll them back after deletion has started.
                self.manifest.clear();
                self.failed = Some(e);
                return Err(e);
            }
            self.manifest.pop();
            return Ok(false);
        }
        if let Err(e) = self.part(fs, check) { self.fail_owned(fs, e); }
        Ok(false)
    }

    /// Ends it with this error. Before a copy completes, its partial destination is cleaned up.
    /// After a move has copied everything, stop source deletion and preserve the complete destination.
    pub fn fail<D: BlockDevice>(&mut self, fs: &mut Vfs<D>, e: FsError) {
        if !self.unaffected(fs) { self.conflict(fs); return; }
        if let Some(g) = self.guard { fs.fence_transfer(g, true); }
        self.fail_owned(fs, e);
        if let Some(g) = self.guard { fs.fence_transfer(g, false); }
        if let Some(old) = self.guard {
            match fs.transfer_guard(&self.from, &self.to) {
                Ok(now) if old.same_storage(now) => self.guard = Some(now),
                _ => self.conflict(fs),
            }
        }
    }
    fn fail_owned<D: BlockDevice>(&mut self, fs: &mut Vfs<D>, e: FsError) {
        if self.failed.is_some() { return; }
        if self.copied {
            if self.only || (self.moves && !self.manifest.is_empty()) {
                self.remove.clear();
                self.manifest.clear();
                self.failed = Some(e);
            }
            return;
        }
        if let Some(l) = self.long.take() {
            // Even during our own slice a backend may have lost its identity (e.g. remount).
            if let Some(g) = self.guard {
                if fs.storage_for_mount(g.target.mount).is_some_and(|s| s.same_storage(g.target)) { fs.abandon(l.w); }
                if fs.storage_for_mount(g.source.mount).is_some_and(|s| s.same_storage(g.source)) { fs.release(l.h); }
            }
        }
        self.left.clear();
        self.failed = Some(e);
    }

    fn matches<D: BlockDevice>(fs: &mut Vfs<D>, c: &Cred, path: &str, entry: &TransferEntry) -> Result<()> {
        let st = fs.stat(c, path)?;
        if (st.kind == NodeKind::Dir) != entry.dir || (!entry.dir && st.size != entry.size) { return Err(FsError::Busy); }
        Ok(())
    }
    fn reserve_entry(&mut self, e: &TransferEntry) -> Result<()> {
        let n = self.manifest_bytes.checked_add(e.from.len()).and_then(|n| n.checked_add(e.to.len())).ok_or(FsError::TooLarge)?;
        if self.manifest.len() >= MANIFEST_ENTRIES || n > MANIFEST_PATH_BYTES { return Err(FsError::TooLarge); }
        self.manifest.try_reserve(1).map_err(|_| FsError::TooLarge)?;
        self.manifest_bytes = n;
        Ok(())
    }
    fn record(&mut self, e: TransferEntry) {
        if !e.dir { self.files += 1; }
        self.manifest.push(e);
    }

    fn part<D: BlockDevice>(&mut self, fs: &mut Vfs<D>, check: &mut dyn FnMut(&str) -> Result<()>) -> Result<()> {
        if let Some(l) = &mut self.long {
            check(&l.entry.to)?;
            if l.at < l.h.size {
                let b = fs.held_read(&l.h, l.at, PART)?;
                if b.is_empty() || b.len() as u64 > l.h.size - l.at { return Err(FsError::Corrupt); }
                let bytes = self.bytes.checked_add(b.len() as u64).ok_or(FsError::TooLarge)?;
                fs.put(&l.w, &b)?;
                l.at += b.len() as u64;
                self.bytes = bytes;
                return Ok(());
            }
            Self::absent(fs, &self.c, &l.entry.to)?;
            if !self.guard_matches(fs) { self.conflict(fs); return Err(FsError::Busy); }
            let l = self.long.take().unwrap();
            let r = fs.finish(&self.c, l.w);
            if self.guard.is_some_and(|g| fs.storage_for_mount(g.source.mount).is_some_and(|s| s.same_storage(g.source))) { fs.release(l.h); }
            r?;
            self.record(l.entry);
            return Ok(());
        }
        let Some((f, t)) = self.left.pop() else {
            // A successful copy is not enough: the destination must be durable
            // before deleting even the first source entry.
            if self.moves {
                let g = self.guard.ok_or(FsError::Busy)?;
                if let Err(e) = fs.sync_transfer_target(g.target) {
                    self.manifest.clear(); // uncertain flush: retain any destination bytes
                    return Err(e);
                }
            }
            self.copied = true;
            if !self.moves { self.manifest.clear(); }
            return Ok(());
        };
        self.visited += 1;
        if self.visited > TREE_VISITS_MAX { return Err(FsError::TooLarge); }
        self.at = f.clone();
        let g = self.guard.ok_or(FsError::Busy)?;
        if fs.transfer_storage(&f) != Some(g.source) || fs.transfer_storage(&t) != Some(g.target) { return Err(FsError::Busy); }
        let st = fs.stat(&self.c, &f)?;
        Self::absent(fs, &self.c, &t)?;
        check(&t)?;
        let entry = TransferEntry { from: f, to: t, dir: st.kind == NodeKind::Dir, size: st.size };
        self.reserve_entry(&entry)?;
        if entry.dir {
            let below = fs.list(&self.c, &entry.from)?;
            tree_reserve(&mut self.left, below.len())?;
            for it in below.into_iter().rev() { self.left.push((tree_child(&entry.from, &it.name)?, tree_child(&entry.to, &it.name)?)); }
            if !self.guard_matches(fs) { self.conflict(fs); return Err(FsError::Busy); }
            fs.make_dir(&self.c, &entry.to)?;
            self.record(entry);
            return Ok(());
        }
        let mut entry = entry;
        if st.size > fs.whole_up_to(&entry.to) as u64 {
            match self.in_parts(fs, entry)? { Some(e) => entry = e, None => return Ok(()) }
        }
        let data = match fs.read_file(&self.c, &entry.from) {
            Err(FsError::TooLarge) => match self.in_parts(fs, entry)? { None => return Ok(()), Some(_) => return Err(FsError::TooLarge) },
            r => r?,
        };
        self.payload_size(&mut entry, data.len() as u64)?;
        let bytes = self.bytes.checked_add(data.len() as u64).ok_or(FsError::TooLarge)?;
        if !self.guard_matches(fs) { self.conflict(fs); return Err(FsError::Busy); }
        fs.write_file(&self.c, &entry.to, &data, false)?;
        self.bytes = bytes;
        self.record(entry);
        Ok(())
    }

    /// Some foreign backends report the size of a symbolic link in stat,
    /// but read/hold return the referenced file's payload. For a non-destructive
    /// copy, record the published payload size (including for rollback). A
    /// move must not delete an object when its reported size and payload differ:
    /// the Volume API cannot distinguish a link from a short/corrupt read.
    fn payload_size(&self, entry: &mut TransferEntry, size: u64) -> Result<()> {
        if entry.size != size {
            if !self.guard.is_some_and(|g| g.source.mount.is_some()) { return Err(FsError::Corrupt); }
            if self.moves { return Err(FsError::Unsupported); }
            entry.size = size;
        }
        Ok(())
    }

    /// Some(entry) means the backend only supports whole-file copies.
    fn in_parts<D: BlockDevice>(&mut self, fs: &mut Vfs<D>, mut entry: TransferEntry) -> Result<Option<TransferEntry>> {
        if !self.guard_matches(fs) { self.conflict(fs); return Err(FsError::Busy); }
        let h = match fs.hold(&self.c, &entry.from) { Err(FsError::Unsupported) => return Ok(Some(entry)), r => r? };
        if let Err(e) = self.payload_size(&mut entry, h.size) { fs.release(h); return Err(e); }
        match fs.begin(&self.c, &entry.to, h.size) {
            Ok(w) => { self.long = Some(LongCopy { h, w, at: 0, entry }); Ok(None) }
            Err(e) => {
                fs.release(h);
                if e == FsError::Unsupported {
                    if let (Some(old), Ok(now)) = (self.guard, fs.transfer_guard(&self.from, &self.to)) {
                        if old.same_storage(now) { self.guard = Some(now); return Ok(Some(entry)); }
                    }
                    self.conflict(fs);
                    Err(FsError::Busy)
                } else { Err(e) }
            }
        }
    }

    fn remove_one<D: BlockDevice>(&mut self, fs: &mut Vfs<D>, check: &mut dyn FnMut(&str) -> Result<()>) -> Result<()> {
        let Some((p, seen)) = self.remove.pop() else { return Ok(()) };
        self.visited += 1;
        if self.visited > TREE_VISITS_MAX { return Err(FsError::TooLarge); }
        self.at = p.clone();
        if !seen {
            let st = match fs.stat(&self.c, &p) { Err(FsError::NotFound) => return Ok(()), r => r? };
            if st.kind == NodeKind::Dir {
                let below = fs.list(&self.c, &p)?;
                tree_reserve(&mut self.remove, below.len().checked_add(1).ok_or(FsError::TooLarge)?)?;
                self.remove.push((p.clone(), true));
                for it in below.into_iter().rev() { self.remove.push((tree_child(&p, &it.name)?, false)); }
                return Ok(());
            }
        }
        // (Somebody else was faster.)
        check(&p)?;
        match fs.remove(&self.c, &p) { Err(FsError::NotFound) => Ok(()), r => r }
    }
}

impl<D: BlockDevice> Vfs<D> {
    fn storage_for_mount(&self, mount: Option<u32>) -> Option<StorageRevision> {
        let (incarnation, revision) = match mount {
            None => self.root.move_revision()?,
            Some(n) => self.mounts.iter().find(|m| m.nr == n)?.vol.move_revision()?,
        };
        Some(StorageRevision { mount, incarnation, revision })
    }
    fn transfer_storage(&self, path: &str) -> Option<StorageRevision> {
        match self.at(path) {
            At::Root => self.storage_for_mount(None),
            At::Vol(i, _) => self.storage_for_mount(Some(self.mounts[i].nr)),
            At::Media => None,
        }
    }
    fn fence_transfer(&mut self, g: TransferGuard, on: bool) {
        for m in &mut self.mounts {
            if Some(m.nr) == g.source.mount || Some(m.nr) == g.target.mount { m.vol.transfer_fence(on); }
        }
    }
    fn sync_transfer_target(&mut self, target: StorageRevision) -> Result<()> {
        match target.mount {
            None => self.root.sync(),
            Some(n) => self.mounts.iter_mut().find(|m| m.nr == n).ok_or(FsError::NotFound)?.vol.sync(),
        }
    }
    fn transfer_guard(&self, from: &str, to: &str) -> Result<TransferGuard> {
        if self.mapped_tree(from) || self.mapped_tree(to) { return Err(FsError::Busy); }
        let mapping = self.move_mapping_revision.ok_or(FsError::Busy)?;
        let source = self.transfer_storage(from).ok_or(FsError::Busy)?;
        let target = self.transfer_storage(to).ok_or(FsError::Busy)?;
        Ok(TransferGuard { source, target, mapping })
    }
    /// The guard as it is now, if all that was changed since `old` has nothing to do with what is transferred.
    fn transfer_unaffected(&self, old: TransferGuard, from: &str, to: &str) -> Option<TransferGuard> {
        let now = self.transfer_guard(from, to).ok()?;
        let still = |was: StorageRevision, is: StorageRevision, path: &str| was == is || was.same_storage(is) && {
            let r = (was.incarnation, was.revision);
            match self.at(path) {
                At::Root => self.root.untouched_since(r, path),
                At::Vol(i, a) => self.mounts[i].vol.untouched_since(r, &a),
                At::Media => false,
            }
        };
        let mapping = old.mapping == now.mapping || [from, to].iter().all(|p| self.mapped.untouched(old.mapping, now.mapping, p));
        (mapping && still(old.source, now.source, from) && still(old.target, now.target, to)).then_some(now)
    }

    /// Copies a file, or a folder with all in it, at once.
    pub fn copy(&mut self, c: &Cred, from: &str, to: &str) -> Result<()> { let j = Copying::copy(self, c, from, to)?; self.run(j) }
    /// Whether `path` itself could be removed: not what may be in it.
    fn may_remove(&mut self, c: &Cred, path: &str) -> Result<()> {
        match self.at(path) {
            At::Root => self.root.may_remove(c, path),
            At::Media => Err(FsError::Denied),
            At::Vol(_, a) if a == "/" => Err(FsError::Busy),
            At::Vol(i, a) => self.vol_for(c, i, true)?.vol.stat(&a).map(|_| ()),
        }
    }
    pub(crate) fn run(&mut self, mut j: Copying) -> Result<()> { while !j.step(self)? {} Ok(()) }

    /// Moves or renames. On one volume that is done when it returns; between two it takes copying, which is returned.
    pub fn moving(&mut self, c: &Cred, from: &str, to: &str) -> Result<Option<Copying>> {
        let (f, t) = (normalize("/", from), normalize("/", to));
        match (self.at(&f), self.at(&t)) {
            (At::Root, At::Root) => self.root.rename(c, &f, &t)?,
            (At::Vol(i, a), At::Vol(j, mut b)) if i == j => {
                if a == "/" { return Err(FsError::Busy); }
                let m = self.vol_for(c, i, true)?;
                // Into a folder, under its own name. (Not for another way to write the same name.)
                if a.to_lowercase() != b.to_lowercase() && m.vol.stat(&b).is_ok_and(|e| e.dir) { b = normalize(&b, &aurafs::split(&a).1); }
                if a == b { return Ok(None); }
                m.vol.rename(&a, &b)?;
                let to = format!("{}{}", m.point(), b);
                self.note_move(i, &f, to);
                self.retire_mappings(&f);
                self.retire_mappings(&t);
                self.mounts[i].vol.keep()?;
                return Ok(None);
            }
            (At::Media, _) | (_, At::Media) => return Err(FsError::Denied),
            (At::Vol(_, a), _) if a == "/" => return Err(FsError::Busy),
            _ => return Copying::moving(self, c, &f, &t).map(Some),
        }
        // Both names: the old one no longer holds this file, the new one no longer holds what it held.
        self.retire_mappings(&f); self.retire_mappings(&t);
        Ok(None)
    }
    pub fn rename(&mut self, c: &Cred, from: &str, to: &str) -> Result<()> { match self.moving(c, from, to)? { Some(j) => self.run(j), None => Ok(()) } }
}

#[cfg(test)]
mod tests {
    use super::*;
    const ALICE: Cred = Cred { uid: 1000, admin: false };

    /// Alice's folder on the system volume, with a long file (parts from 8 MiB on with compression, 1 MiB without) deeper in it, and a FAT stick.
    fn with_folder(long: usize) -> Vfs<aurafs::RamDisk> {
        let mut root = AuraFs::format(aurafs::RamDisk::new(4096), "root", 1, 1).unwrap();
        root.provision_dir("/home", 0, Sphere::System).unwrap();
        root.provision_dir("/home/alice", 1000, Sphere::Private).unwrap();
        let mut v = Vfs::new(root);
        let stick = fat::Fat::mount(MemDisk(fat::floppy_image("STICK", 9)), false).unwrap();
        assert_eq!(v.mount(Box::new(stick), "usb0", false, Access::User(1000)), "stick");
        for d in ["/home/alice/Trip", "/home/alice/Trip/more", "/home/alice/Trip/empty"] { v.make_dir(&ALICE, d).unwrap(); }
        for (f, n) in [("a.txt", 5), ("more/long", long), ("z.txt", 3000)] { v.write_file(&ALICE, &format!("/home/alice/Trip/{f}"), &vec![f.len() as u8; n], false).unwrap(); }
        v
    }
    fn all(v: &mut Vfs<aurafs::RamDisk>, at: &str) -> Vec<(String, u64)> {
        let mut out = Vec::new();
        for it in v.list(&ALICE, at).unwrap() {
            let p = format!("{at}/{}", it.name);
            out.push((it.name, if it.kind == NodeKind::Dir { 0 } else { it.size }));
            if it.kind == NodeKind::Dir { out.extend(all(v, &p).into_iter().map(|(n, s)| (format!("{}/{n}", p.rsplit('/').next().unwrap()), s))); }
        }
        out.sort();
        out
    }

    #[test]
    fn checked_move_preserves_durable_copy_and_source_locked_after_copy() {
        let mut v = with_folder(100_000);
        let source = "/home/alice/Trip/a.txt";
        let target = "/media/stick/locked.txt";
        let mut j = v.moving(&ALICE, source, target).unwrap().unwrap();
        while !j.copied { assert_eq!(j.step(&mut v), Ok(false)); }
        assert_eq!(j.removes(), Some(source));
        assert_eq!(j.step_checked(&mut v, &mut |p| if p == source { Err(FsError::Busy) } else { Ok(()) }), Err(FsError::Busy));
        assert_eq!(v.read_file(&ALICE, source).unwrap(), vec![5; 5]);
        assert_eq!(v.read_file(&ALICE, target).unwrap(), vec![5; 5]);
    }

    #[test]
    fn checked_cleanup_never_removes_locked_destination_entry() {
        let mut v = with_folder(100_000);
        let mut j = Copying::copy(&mut v, &ALICE, "/home/alice/Trip", "/media/stick/partial").unwrap();
        while j.files == 0 { assert_eq!(j.step(&mut v), Ok(false)); }
        let retained = j.manifest.iter().find(|e| !e.dir).unwrap().to.clone();
        let bytes = v.read_file(&ALICE, &retained).unwrap();
        j.fail(&mut v, FsError::Denied);
        let r = loop {
            match j.step_checked(&mut v, &mut |p| if p == retained { Err(FsError::Busy) } else { Ok(()) }) {
                Ok(false) => {}, r => break r,
            }
        };
        assert_eq!(r, Err(FsError::Denied));
        assert_eq!(v.read_file(&ALICE, &retained).unwrap(), bytes);
    }

    #[test]
    fn checked_stream_does_not_publish_after_lock_acquired() {
        let mut v = with_folder(1_200_000);
        let source = "/home/alice/Trip/more/long";
        let target = "/media/stick/long.bin";
        let mut j = v.moving(&ALICE, source, target).unwrap().unwrap();
        while !j.long.as_ref().is_some_and(|l| l.at == l.h.size) { assert_eq!(j.step(&mut v), Ok(false)); }
        let r = loop {
            match j.step_checked(&mut v, &mut |p| if p == target { Err(FsError::Busy) } else { Ok(()) }) {
                Ok(false) => {}, r => break r,
            }
        };
        assert_eq!(r, Err(FsError::Busy));
        assert_eq!(v.read_file(&ALICE, source).unwrap(), vec![9; 1_200_000]);
        assert_eq!(v.stat(&ALICE, target).err(), Some(FsError::NotFound));
        assert_eq!(v.root.held(), (0, 0));
    }

    #[test]
    fn checked_recursive_removal_stops_at_locked_child() {
        let mut v = with_folder(100_000);
        let locked = "/home/alice/Trip/a.txt";
        let mut j = Copying::removing(&mut v, &ALICE, "/home/alice/Trip").unwrap();
        let r = loop {
            match j.step_checked(&mut v, &mut |p| if p == locked { Err(FsError::Busy) } else { Ok(()) }) {
                Ok(false) => {}, r => break r,
            }
        };
        assert_eq!(r, Err(FsError::Busy));
        // A caller cannot resume the aborted deletion with a new policy.
        assert_eq!(j.step(&mut v), Err(FsError::Busy));
        assert_eq!(v.read_file(&ALICE, locked).unwrap(), vec![5; 5]);
        assert_eq!(v.stat(&ALICE, "/home/alice/Trip").unwrap().kind, NodeKind::Dir);
    }

    #[test]
    fn folders_are_copied_and_moved_in_steps() {
        let mut v = with_folder(1_200_000);
        let was = all(&mut v, "/home/alice/Trip");
        assert_eq!(was.len(), 5);
        // Into the stick, under its own name; every step leaves the volumes usable.
        let mut j = Copying::copy(&mut v, &ALICE, "/home/alice/Trip", "/media/stick").unwrap();
        let mut steps = 0;
        while !j.step(&mut v).unwrap() {
            steps += 1;
            assert_eq!(v.read_file(&ALICE, "/home/alice/Trip/a.txt").unwrap(), vec![5; 5]);
        }
        assert!(steps > 8 && (j.files, j.bytes) == (3, 1_203_005), "{steps} steps, {} files, {} bytes", j.files, j.bytes);
        assert_eq!(all(&mut v, "/media/stick/Trip"), was);
        assert_eq!(v.read_file(&ALICE, "/media/stick/Trip/more/long").unwrap(), vec![9; 1_200_000]);
        assert_eq!(v.root.held(), (0, 0));
        // What is there is not overwritten, nor is anything copied into itself.
        assert_eq!(v.copy(&ALICE, "/home/alice/Trip", "/media/stick"), Err(FsError::Exists));
        for to in ["/home/alice/Trip", "/home/alice/Trip/more", "/home/alice/Trip/more/x"] { assert_eq!(v.copy(&ALICE, "/home/alice/Trip", to), Err(FsError::Busy), "{to}"); }
        assert_eq!(v.copy(&Cred::KERNEL, "/", "/home/alice/x"), Err(FsError::Busy));
        // No room for all of it: nothing of it stays.
        assert_eq!(v.copy(&ALICE, "/home/alice/Trip", "/media/stick/again"), Err(FsError::NoSpace));
        assert!(!v.exists(&ALICE, "/media/stick/again"));
        // Stopped half way: the same.
        let mut j = Copying::copy(&mut v, &ALICE, "/media/stick/Trip", "/home/alice/half").unwrap();
        while j.files < 1 || j.long.is_none() { assert_eq!(j.step(&mut v), Ok(false)); }
        assert_eq!(j.next(), None);
        j.fail(&mut v, FsError::Busy);
        let r = loop { match j.step(&mut v) { Ok(false) => {} r => break r } };
        assert!(r == Err(FsError::Busy) && !v.exists(&ALICE, "/home/alice/half") && v.root.being_written() == 0);
        // Ordinary move in the reverse direction: every original file is transferred.
        let mut j = v.moving(&ALICE, "/media/stick/Trip", "/home/alice/back").unwrap().unwrap();
        while !j.step(&mut v).unwrap() {}
        assert!(!v.exists(&ALICE, "/media/stick/Trip"));
        assert_eq!(all(&mut v, "/home/alice/back"), was);
        // On one volume that is one change; into a folder there too, under its own name.
        assert!(v.moving(&ALICE, "/home/alice/back", "/home/alice/Trip/empty").unwrap().is_none() && v.exists(&ALICE, "/home/alice/Trip/empty/back/a.txt"));
        v.make_dir(&ALICE, "/media/stick/in").unwrap();
        v.write_file(&ALICE, "/media/stick/File", b"x", false).unwrap();
        for (from, to, now) in [("File", "in", "in/File"), ("in/File", "", "File"), ("File", "file", "file"), ("in", "IN", "IN")] {
            assert!(v.moving(&ALICE, &format!("/media/stick/{from}"), &format!("/media/stick/{to}")).unwrap().is_none());
            assert!(all(&mut v, "/media/stick").iter().any(|(n, _)| n == now), "{from} to {to}: {:?}", all(&mut v, "/media/stick"));
        }
    }

    #[test]
    fn folders_are_removed_with_all_in_them() {
        let mut v = with_folder(100_000);
        let free = v.root.usage().free_blocks;
        v.copy(&ALICE, "/home/alice/Trip", "/media/stick").unwrap();
        for at in ["/media/stick/Trip", "/home/alice/Trip"] {
            let mut j = Copying::removing(&mut v, &ALICE, at).unwrap();
            let mut seen = Vec::new();
            while let Some(p) = j.removes().map(String::from) { seen.push(p); assert_eq!(j.step(&mut v), Ok(false)); }
            assert_eq!((j.step(&mut v), j.files, seen.len()), (Ok(true), 6, 9), "{seen:?}");
            assert!(!v.exists(&ALICE, at));
        }
        assert!(v.root.usage().free_blocks > free && v.root.check().unwrap().errors.is_empty());
        // What cannot go itself is refused before anything in it does; also what the system is made of.
        for f in ["/home/alice/a", "/home/alice/b"] { v.write_file(&ALICE, f, b"x", false).unwrap(); }
        for (who, at, why) in [(ALICE, "/home/alice", FsError::Denied), (ALICE, "/home", FsError::Denied), (Cred { uid: 0, admin: true }, "/home", FsError::Denied),
            (ALICE, "/", FsError::Denied), (ALICE, "/media/stick", FsError::Busy), (ALICE, "/media", FsError::Denied), (ALICE, "/home/alice/c", FsError::NotFound)] {
            assert_eq!(Copying::removing(&mut v, &who, at).err(), Some(why), "{at}");
        }
        assert_eq!(v.moving(&ALICE, "/home/alice", "/media/stick/all").err(), Some(FsError::Denied));
        assert!(v.exists(&ALICE, "/home/alice/a") && !v.exists(&ALICE, "/media/stick/all"));
        // Stopped, and something in it that cannot go: the rest stays as it is then. What went in between does not matter.
        for d in ["/home/alice/K", "/home/alice/K/k"] { v.make_dir(&ALICE, d).unwrap(); }
        for f in ["1", "2", "3", "k/4"] { v.write_file(&ALICE, &format!("/home/alice/K/{f}"), b"x", false).unwrap(); }
        let mut j = Copying::removing(&mut v, &ALICE, "/home/alice/K").unwrap();
        for _ in 0..3 { assert_eq!(j.step(&mut v), Ok(false)); }
        j.fail(&mut v, FsError::Busy);
        assert_eq!(j.removes(), None);
        assert_eq!(j.step(&mut v), Err(FsError::Busy));
        assert_eq!(all(&mut v, "/home/alice/K").len(), 4);
        v.root.provision_file("/home/alice/K/3x", 0, Sphere::System, NodeKind::File, b"").unwrap();
        let mut j = Copying::removing(&mut v, &ALICE, "/home/alice/K").unwrap();
        assert_eq!(j.step(&mut v), Ok(false));
        v.remove(&ALICE, "/home/alice/K/2").unwrap();
        let r = loop { match j.step(&mut v) { Ok(false) => {} r => break r } };
        assert_eq!((r, j.at.as_str()), (Err(FsError::Denied), "/home/alice/K/3x"));
    }

    #[test]
    fn completed_move_exposes_source_deletion_and_stops_without_losing_copy() {
        for error in [FsError::Busy, FsError::Denied] {
            let mut v = with_folder(100_000);
            let source = "/home/alice/Trip/a.txt";
            let target = "/media/stick/a.txt";
            let mut j = v.moving(&ALICE, source, target).unwrap().unwrap();
            assert_eq!(j.removes(), None);
            while !j.copied { assert_eq!(j.step(&mut v), Ok(false)); }
            assert_eq!(j.removes(), Some(source));
            j.fail(&mut v, error);
            assert_eq!(j.removes(), None);
            assert_eq!(j.step(&mut v), Err(error));
            assert_eq!(v.read_file(&ALICE, source).unwrap(), vec![5; 5]);
            assert_eq!(v.read_file(&ALICE, target).unwrap(), vec![5; 5]);
        }
    }

    #[test]
    fn stopped_move_preserves_complete_destination_after_partial_source_deletion() {
        let mut v = with_folder(100_000);
        let source = "/home/alice/Trip";
        let target = "/media/stick/Trip";
        let was = all(&mut v, source);
        let mut j = v.moving(&ALICE, source, target).unwrap().unwrap();
        while !j.copied { assert_eq!(j.step(&mut v), Ok(false)); }
        assert!(j.removes().is_some());
        let removed = loop {
            let path = j.removes().unwrap().to_string();
            let file = v.stat(&ALICE, &path).unwrap().kind != NodeKind::Dir;
            assert_eq!(j.step(&mut v), Ok(false));
            if file { break path; }
        };
        assert!(!v.exists(&ALICE, &removed));
        assert!(j.removes().is_some());
        j.fail(&mut v, FsError::Busy);
        assert_eq!(j.step(&mut v), Err(FsError::Busy));
        assert_eq!(all(&mut v, target), was);
        assert!(["a.txt", "more/long", "z.txt"].iter().any(|name| v.exists(&ALICE, &format!("{source}/{name}"))));
    }

    fn finish_job(v: &mut Vfs<aurafs::RamDisk>, j: &mut Copying) -> Result<bool> {
        for _ in 0..128 {
            match j.step(v) { Ok(false) => {}, r => return r }
        }
        panic!("copy job did not terminate");
    }

    fn complete_copy(v: &mut Vfs<aurafs::RamDisk>, j: &mut Copying) {
        for _ in 0..128 {
            if j.copied { return; }
            assert_eq!(j.step(v), Ok(false));
        }
        panic!("move never reached source deletion");
    }

    #[test]
    fn moving_does_not_delete_late_source_children() {
        let mut v = with_folder(100_000);
        let source = "/home/alice/Trip";
        let dest = "/media/stick/Trip";
        let mut j = v.moving(&ALICE, source, dest).unwrap().unwrap();
        complete_copy(&mut v, &mut j);
        let late = "/home/alice/Trip/late.txt";
        v.root.write_file(&ALICE, late, b"created after copying", false).unwrap();
        assert_eq!(finish_job(&mut v, &mut j), Err(FsError::Busy));
        assert_eq!(v.read_file(&ALICE, late).unwrap(), b"created after copying");
        assert_eq!(v.read_file(&ALICE, "/home/alice/Trip/a.txt").unwrap(), vec![5; 5]);
        assert_eq!(v.read_file(&ALICE, "/media/stick/Trip/a.txt").unwrap(), vec![5; 5]);
        assert!(!v.exists(&ALICE, "/media/stick/Trip/late.txt"));
    }

    #[test]
    fn moving_does_not_delete_replaced_source_or_same_path_incarnation() {
        for recreated in [false, true] {
            let mut v = with_folder(100_000);
            let source = "/home/alice/Trip/a.txt";
            let dest = "/media/stick/a.txt";
            let mut j = v.moving(&ALICE, source, dest).unwrap().unwrap();
            complete_copy(&mut v, &mut j);
            if recreated { v.root.remove(&ALICE, source).unwrap(); }
            // Same length as the copied file: neither length nor path is proof of identity.
            v.root.write_file(&ALICE, source, b"other", false).unwrap();
            assert_eq!(finish_job(&mut v, &mut j), Err(FsError::Busy));
            assert_eq!(v.read_file(&ALICE, source).unwrap(), b"other");
            assert_eq!(v.read_file(&ALICE, dest).unwrap(), vec![5; 5]);
        }
    }

    #[test]
    fn moving_preserves_source_if_destination_disappears_or_is_replaced() {
        for replaced in [false, true] {
            let mut v = with_folder(100_000);
            let source = "/home/alice/Trip/a.txt";
            let dest = "/media/stick/a.txt";
            let mut j = v.moving(&ALICE, source, dest).unwrap().unwrap();
            complete_copy(&mut v, &mut j);
            v.mounts[0].vol.remove("/a.txt").unwrap();
            if replaced { v.mounts[0].vol.write("/A.TXT", b"other", false).unwrap(); }
            assert_eq!(finish_job(&mut v, &mut j), Err(FsError::Busy));
            assert_eq!(v.read_file(&ALICE, source).unwrap(), vec![5; 5]);
            if replaced { assert_eq!(v.read_file(&ALICE, dest).unwrap(), b"other"); }
            else { assert!(!v.exists(&ALICE, dest)); }
        }
    }

    #[test]
    fn failed_copy_cleanup_does_not_delete_unrelated_destination_children() {
        for during_cleanup in [false, true] {
            let mut v = with_folder(100_000);
            let dest = "/media/stick/Trip";
            let mut j = Copying::copy(&mut v, &ALICE, "/home/alice/Trip", dest).unwrap();
            assert_eq!(j.step(&mut v), Ok(false));
            assert!(v.exists(&ALICE, dest));
            if during_cleanup {
                // Leave at least one owned child behind while cleanup is already running.
                assert_eq!(j.step(&mut v), Ok(false));
                assert_eq!(j.step(&mut v), Ok(false));
                j.fail(&mut v, FsError::Busy);
                assert_eq!(j.step(&mut v), Ok(false));
            }
            let late = "/media/stick/Trip/late.txt";
            v.write_file(&ALICE, late, b"not created by the copy", false).unwrap();
            if !during_cleanup { j.fail(&mut v, FsError::Busy); }
            assert_eq!(finish_job(&mut v, &mut j), Err(FsError::Busy));
            assert_eq!(v.read_file(&ALICE, late).unwrap(), b"not created by the copy");
            assert!(v.exists(&ALICE, "/home/alice/Trip/a.txt"));
        }
    }

    #[test]
    fn copy_never_overwrites_destination_inserted_after_begin() {
        let mut v = with_folder(100_000);
        let source = "/home/alice/Trip/a.txt";
        let dest = "/media/stick/a.txt";
        let mut j = Copying::copy(&mut v, &ALICE, source, dest).unwrap();
        v.mounts[0].vol.write("/A.TXT", b"another writer", false).unwrap();
        assert_eq!(finish_job(&mut v, &mut j), Err(FsError::Busy));
        assert_eq!(v.read_file(&ALICE, dest).unwrap(), b"another writer");
        assert_eq!(v.read_file(&ALICE, source).unwrap(), vec![5; 5]);
    }

    #[test]
    fn moving_detects_removed_child_before_copy_finishes() {
        let mut v = with_folder(100_000);
        let source = "/media/stick/Trip";
        let dest = "/home/alice/back";
        v.copy(&ALICE, "/home/alice/Trip", source).unwrap();
        let mut j = v.moving(&ALICE, source, dest).unwrap().unwrap();
        assert_eq!(j.step(&mut v), Ok(false));
        v.mounts[0].vol.remove("/Trip/z.txt").unwrap();
        assert_eq!(finish_job(&mut v, &mut j), Err(FsError::Busy));
        assert_eq!(v.read_file(&ALICE, "/media/stick/Trip/a.txt").unwrap(), vec![5; 5]);
        assert_eq!(v.read_file(&ALICE, "/media/stick/Trip/more/long").unwrap(), vec![9; 100_000]);
    }

    #[test]
    fn replacing_a_mount_with_same_name_and_serial_does_not_continue_the_move() {
        for source_on_mount in [false, true] {
            let mut v = with_folder(100_000);
            let local = "/home/alice/Trip/a.txt";
            let external = "/media/stick/a.txt";
            let incoming = "/home/alice/incoming";
            let mut j = if source_on_mount {
                v.copy(&ALICE, local, external).unwrap();
                v.moving(&ALICE, external, incoming).unwrap().unwrap()
            } else {
                v.moving(&ALICE, local, external).unwrap().unwrap()
            };
            complete_copy(&mut v, &mut j);
            assert_eq!(v.unplug("usb0"), vec![String::from("stick")]);
            let replacement = fat::Fat::mount(MemDisk(fat::floppy_image("STICK", 9)), false).unwrap();
            assert_eq!(v.mount(Box::new(replacement), "usb1", false, Access::User(1000)), "stick");
            v.write_file(&ALICE, external, b"new mount's file", false).unwrap();
            assert_eq!(finish_job(&mut v, &mut j), Err(FsError::Busy));
            assert_eq!(v.read_file(&ALICE, external).unwrap(), b"new mount's file");
            assert_eq!(v.read_file(&ALICE, if source_on_mount { incoming } else { local }).unwrap(), vec![5; 5]);
        }
    }

    #[test]
    fn long_stream_rechecks_destination_and_releases_held_source() {
        let mut v = with_folder(1_200_000);
        let source = "/home/alice/Trip/more/long";
        let dest = "/media/stick/long.bin";
        let mut j = v.moving(&ALICE, source, dest).unwrap().unwrap();
        for _ in 0..128 {
            if j.long.is_some() { break; }
            assert_eq!(j.step(&mut v), Ok(false));
        }
        assert!(j.long.is_some(), "expected streamed transfer");
        assert_eq!(j.step(&mut v), Ok(false));
        assert!(!v.exists(&ALICE, dest));
        v.mounts[0].vol.write("/LONG.BIN", b"another writer", false).unwrap();
        assert_eq!(finish_job(&mut v, &mut j), Err(FsError::Busy));
        assert_eq!(v.read_file(&ALICE, dest).unwrap(), b"another writer");
        assert_eq!(v.read_file(&ALICE, source).unwrap(), vec![9; 1_200_000]);
        assert_eq!(v.root.held(), (0, 0));
    }

    #[test]
    fn long_stream_rechecks_source_and_does_not_publish_old_bytes() {
        let mut v = with_folder(1_200_000);
        let source = "/home/alice/Trip/more/long";
        let dest = "/media/stick/long.bin";
        let mut j = v.moving(&ALICE, source, dest).unwrap().unwrap();
        for _ in 0..128 {
            if j.long.is_some() { break; }
            assert_eq!(j.step(&mut v), Ok(false));
        }
        assert!(j.long.is_some(), "expected streamed transfer");
        assert_eq!(j.step(&mut v), Ok(false));
        v.root.write_file(&ALICE, source, b"new source", false).unwrap();
        assert_eq!(finish_job(&mut v, &mut j), Err(FsError::Busy));
        assert_eq!(v.read_file(&ALICE, source).unwrap(), b"new source");
        assert!(!v.exists(&ALICE, dest));
        assert_eq!(v.root.held(), (0, 0));
    }

    #[test]
    fn competing_copies_do_not_overwrite_each_others_destination() {
        let mut v = with_folder(100_000);
        let dest = "/media/stick/race.txt";
        let mut first = Copying::copy(&mut v, &ALICE, "/home/alice/Trip/a.txt", dest).unwrap();
        let mut second = Copying::copy(&mut v, &ALICE, "/home/alice/Trip/z.txt", dest).unwrap();
        assert_eq!(finish_job(&mut v, &mut second), Ok(true));
        assert_eq!(finish_job(&mut v, &mut first), Err(FsError::Busy));
        assert_eq!(v.read_file(&ALICE, dest).unwrap(), vec![5; 3000]);
    }

    #[test]
    fn native_destination_inserted_after_begin_is_preserved() {
        let mut v = with_folder(100_000);
        let source = "/media/stick/a.txt";
        let dest = "/home/alice/new.txt";
        v.copy(&ALICE, "/home/alice/Trip/a.txt", source).unwrap();
        let mut j = v.moving(&ALICE, source, dest).unwrap().unwrap();
        v.root.write_file(&ALICE, dest, b"another writer", false).unwrap();
        assert_eq!(finish_job(&mut v, &mut j), Err(FsError::Busy));
        assert_eq!(v.read_file(&ALICE, dest).unwrap(), b"another writer");
        assert_eq!(v.read_file(&ALICE, source).unwrap(), vec![5; 5]);
    }

    #[test]
    fn mutation_after_partial_source_deletion_preserves_remaining_source_and_copied_files() {
        let mut v = with_folder(100_000);
        let source = "/home/alice/Trip";
        let dest = "/media/stick/Trip";
        let mut j = v.moving(&ALICE, source, dest).unwrap().unwrap();
        complete_copy(&mut v, &mut j);
        let removed = loop {
            let path = j.removes().unwrap().to_string();
            let file = v.stat(&ALICE, &path).unwrap().kind != NodeKind::Dir;
            assert_eq!(j.step(&mut v), Ok(false));
            if file { break path; }
        };
        assert!(!v.exists(&ALICE, &removed));
        let remaining = all(&mut v, source);
        let mut copied = all(&mut v, dest);
        let late = "/media/stick/Trip/late.txt";
        v.write_file(&ALICE, late, b"not part of move", false).unwrap();
        copied.push((String::from("late.txt"), b"not part of move".len() as u64));
        copied.sort();
        assert_eq!(finish_job(&mut v, &mut j), Err(FsError::Busy));
        assert_eq!(all(&mut v, source), remaining);
        assert_eq!(all(&mut v, dest), copied);
        assert_eq!(v.read_file(&ALICE, late).unwrap(), b"not part of move");
    }

    /// Logs are written all the time, and people work on other files: none of that has to do with what is copied.
    #[test]
    fn what_changes_elsewhere_does_not_stop_a_copy_or_a_move() {
        for moves in [false, true] {
            let mut v = with_folder(400_000);
            let (source, dest) = ("/home/alice/Trip", "/media/stick/Trip");
            let was = all(&mut v, source);
            let mut j = if moves { v.moving(&ALICE, source, dest).unwrap().unwrap() } else { Copying::copy(&mut v, &ALICE, source, dest).unwrap() };
            // Another copy beside it, the other way round.
            v.write_file(&ALICE, "/media/stick/other.bin", &vec![9; 300_000], false).unwrap();
            let mut k = Copying::copy(&mut v, &ALICE, "/media/stick/other.bin", "/home/alice/other.bin").unwrap();
            let (mut n, mut also) = (0u32, false);
            loop {
                n += 1;
                v.root.log("/log.txt", b"a line\n").unwrap();
                v.write_file(&ALICE, "/media/stick/note.txt", format!("{n}").as_bytes(), false).unwrap();
                v.write_file(&ALICE, "/home/alice/Trip.txt", b"beside it", false).unwrap();
                let _ = v.make_dir(&ALICE, "/home/alice/new");
                v.rename(&ALICE, "/home/alice/new", "/home/alice/newer").unwrap();
                v.remove(&ALICE, "/home/alice/newer").unwrap();
                let id = v.root.begin(&ALICE, "/home/alice/long", 0).unwrap();
                v.root.put(id, &[1; 9000]).unwrap();
                if n % 2 == 0 { v.root.finish(&ALICE, id, "/home/alice/long").unwrap(); } else { v.root.abandon(id); }
                drop(v.bind_writeback(&ALICE, "/home/alice/Trip.txt").unwrap());
                v.root.sync().unwrap();
                if !also { also = k.step(&mut v).unwrap(); }
                if j.step(&mut v).unwrap() { break; }
            }
            while !also { also = k.step(&mut v).unwrap(); }
            assert!(n > 5, "{n}");
            assert_eq!((all(&mut v, dest), v.exists(&ALICE, source)), (was, !moves));
            assert_eq!(v.read_file(&ALICE, "/home/alice/other.bin").unwrap(), vec![9; 300_000]);
            assert_eq!((v.root.held().0, v.root.being_written()), (0, 0));
        }
    }

    /// What does have to do with it: the thing itself, a folder above it, other ways to write its name, and what nobody knows.
    #[test]
    fn what_changes_above_or_by_another_name_stops_it() {
        type Change = fn(&mut Vfs<aurafs::RamDisk>);
        let changes: [(&str, Change); 7] = [
            ("above", |v| v.root.set_sphere(&ALICE, "/home/alice", Sphere::Private).unwrap()),
            ("access", |v| v.root.set_acl(&ALICE, "/home/alice/Trip/a.txt", 1001, aurafs::ACL_READ).unwrap()),
            ("a tag", |v| v.root.xattr_set(&ALICE, "/home/alice/Trip", "colour", Some(b"red")).unwrap()),
            ("the disk", |v| { let _ = v.root.device(); }),
            ("capitals", |v| v.write_file(&ALICE, "/media/stick/TRIP/late.txt", b"x", false).unwrap()),
            ("a short name", |v| { let _ = v.mounts[0].vol.write("/TRIP~1/late.txt", b"x", false); }),
            ("a repair", |v| { v.mounts[0].vol.check().unwrap(); }),
        ];
        for (what, change) in changes {
            let mut v = with_folder(100_000);
            let mut j = v.moving(&ALICE, "/home/alice/Trip", "/media/stick/Trip").unwrap().unwrap();
            for _ in 0..3 { assert_eq!(j.step(&mut v), Ok(false), "{what}"); }
            change(&mut v);
            assert_eq!(finish_job(&mut v, &mut j), Err(FsError::Busy), "{what}");
            assert!(v.exists(&ALICE, "/home/alice/Trip/a.txt"), "{what}");
        }
    }

    #[test]
    fn transient_writeback_binding_invalidates_copy_proof() {
        let mut v = with_folder(100_000);
        let source = "/home/alice/Trip/a.txt";
        let dest = "/media/stick/a.txt";
        let mut j = v.moving(&ALICE, source, dest).unwrap().unwrap();
        complete_copy(&mut v, &mut j);
        let binding = v.bind_writeback(&ALICE, source).unwrap();
        drop(binding);
        assert_eq!(finish_job(&mut v, &mut j), Err(FsError::Busy));
        assert_eq!(v.read_file(&ALICE, source).unwrap(), b"\x05\x05\x05\x05\x05");
        assert_eq!(v.read_file(&ALICE, dest).unwrap(), b"\x05\x05\x05\x05\x05");
    }


    // A foreign link-like object has distinct metadata and payload sizes.
    // The Volume interface does not distinguish that from an inconsistent read.
    struct LinkLike { payload: Vec<u8>, stream: bool }
    impl Volume for LinkLike {
        fn fs_name(&self) -> &'static str { "testfs" }
        fn label(&self) -> String { String::from("links") }
        fn serial(&self) -> u32 { 17 }
        fn capacity(&self) -> (u64, u64) { (2 << 20, 1 << 20) }
        fn list(&mut self, _: &str) -> Result<Vec<Entry>> { Err(FsError::Unsupported) }
        fn stat(&mut self, path: &str) -> Result<Entry> {
            if path != "/link" { return Err(FsError::NotFound); }
            Ok(Entry { name: String::from("link"), dir: false, size: 4, mtime: 0 })
        }
        fn read(&mut self, _: &str) -> Result<Vec<u8>> {
            if self.stream { Err(FsError::TooLarge) } else { Ok(self.payload.clone()) }
        }
        fn hold(&mut self, _: &str) -> Result<(u32, u64)> {
            if self.stream { Ok((1, self.payload.len() as u64)) } else { Err(FsError::Unsupported) }
        }
        fn held_read(&mut self, _: u32, off: u64, len: usize) -> Result<Vec<u8>> {
            let off = usize::try_from(off).map_err(|_| FsError::TooLarge)?;
            Ok(self.payload[off..off.saturating_add(len).min(self.payload.len())].to_vec())
        }
        fn write(&mut self, _: &str, _: &[u8], _: bool) -> Result<()> { Err(FsError::Unsupported) }
        fn make_dir(&mut self, _: &str) -> Result<()> { Err(FsError::Unsupported) }
        fn remove(&mut self, _: &str) -> Result<()> { panic!("unproven source must not be removed") }
        fn rename(&mut self, _: &str, _: &str) -> Result<()> { Err(FsError::Unsupported) }
        fn sync(&mut self) -> Result<()> { Ok(()) }
    }

    #[test]
    fn foreign_link_payload_can_be_copied_but_not_unproven_move_deleted() {
        for stream in [false, true] {
            let mut v = with_folder(100_000);
            let payload = vec![0x5a; if stream { 600_000 } else { 20 }];
            assert_eq!(v.mount(Box::new(LinkLike { payload: payload.clone(), stream }), "linkdev", false, Access::User(1000)), "links");
            let source = "/media/links/link";
            let dest = "/home/alice/link-copy";
            v.copy(&ALICE, source, dest).unwrap();
            assert_eq!(v.read_file(&ALICE, dest).unwrap(), payload);
            let move_dest = "/home/alice/link-move";
            let mut j = v.moving(&ALICE, source, move_dest).unwrap().unwrap();
            assert_eq!(finish_job(&mut v, &mut j), Err(FsError::Unsupported));
            assert!(v.exists(&ALICE, source));
            assert!(!v.exists(&ALICE, move_dest));
            assert_eq!(v.root.being_written(), 0);
        }
    }

    // Model a backend whose successful keep does not substitute for a full
    // durability barrier, and whose daemon incarnation is externally visible.
    struct BarrierVolume {
        file: Option<Vec<u8>>,
        epoch: alloc::rc::Rc<core::cell::Cell<u64>>,
        fenced: alloc::rc::Rc<core::cell::Cell<bool>>,
        fail_sync: bool,
    }
    impl Volume for BarrierVolume {
        fn fs_name(&self) -> &'static str { "barrierfs" }
        fn label(&self) -> String { String::from("barrier") }
        fn serial(&self) -> u32 { 36 }
        fn capacity(&self) -> (u64, u64) { (2 << 20, 1 << 20) }
        fn move_backend_epoch(&self) -> Option<u64> { Some(self.epoch.get()) }
        fn transfer_fence(&mut self, on: bool) { self.fenced.set(on); }
        fn list(&mut self, _: &str) -> Result<Vec<Entry>> { Ok(Vec::new()) }
        fn stat(&mut self, path: &str) -> Result<Entry> {
            match path {
                "/" => Ok(Entry { name: String::from("/"), dir: true, size: 0, mtime: 0 }),
                "/file" => self.file.as_ref().map(|d| Entry { name: String::from("file"), dir: false, size: d.len() as u64, mtime: 0 }).ok_or(FsError::NotFound),
                _ => Err(FsError::NotFound),
            }
        }
        fn read(&mut self, path: &str) -> Result<Vec<u8>> {
            if path == "/file" { self.file.clone().ok_or(FsError::NotFound) } else { Err(FsError::NotFound) }
        }
        fn write(&mut self, path: &str, data: &[u8], _: bool) -> Result<()> {
            assert!(self.fenced.get(), "checked slice must fence backend mutation");
            if path != "/file" { return Err(FsError::NotFound); }
            self.file = Some(data.to_vec());
            Ok(())
        }
        fn make_dir(&mut self, _: &str) -> Result<()> { Err(FsError::Unsupported) }
        fn remove(&mut self, _: &str) -> Result<()> { panic!("uncertain destination must not be removed") }
        fn rename(&mut self, _: &str, _: &str) -> Result<()> { Err(FsError::Unsupported) }
        fn sync(&mut self) -> Result<()> {
            assert!(self.fenced.get(), "destination durability barrier must be fenced");
            if self.fail_sync { Err(FsError::Io) } else { Ok(()) }
        }
        fn keep(&mut self) -> Result<()> { Ok(()) }
    }

    #[test]
    fn move_never_deletes_source_after_destination_barrier_failure() {
        let mut v = with_folder(100_000);
        let epoch = alloc::rc::Rc::new(core::cell::Cell::new(1));
        let fenced = alloc::rc::Rc::new(core::cell::Cell::new(false));
        assert_eq!(v.mount(Box::new(BarrierVolume { file: None, epoch, fenced: fenced.clone(), fail_sync: true }), "barrierdev", false, Access::User(1000)), "barrier");
        let source = "/home/alice/Trip/a.txt";
        let dest = "/media/barrier/file";
        let data = v.read_file(&ALICE, source).unwrap();
        let mut j = v.moving(&ALICE, source, dest).unwrap().unwrap();
        assert_eq!(finish_job(&mut v, &mut j), Err(FsError::Busy));
        assert!(!fenced.get());
        assert_eq!(v.read_file(&ALICE, source).unwrap(), data);
        assert_eq!(v.read_file(&ALICE, dest).unwrap(), data);
    }

    #[test]
    fn move_never_deletes_source_after_backend_incarnation_changes() {
        let mut v = with_folder(100_000);
        let epoch = alloc::rc::Rc::new(core::cell::Cell::new(1));
        let fenced = alloc::rc::Rc::new(core::cell::Cell::new(false));
        assert_eq!(v.mount(Box::new(BarrierVolume { file: None, epoch: epoch.clone(), fenced: fenced.clone(), fail_sync: false }), "barrierdev", false, Access::User(1000)), "barrier");
        let source = "/home/alice/Trip/a.txt";
        let dest = "/media/barrier/file";
        let data = v.read_file(&ALICE, source).unwrap();
        let mut j = v.moving(&ALICE, source, dest).unwrap().unwrap();
        complete_copy(&mut v, &mut j);
        let before = v.mounts[1].vol.move_revision().unwrap();
        epoch.set(2);
        let after = v.mounts[1].vol.move_revision().unwrap();
        assert_ne!(before.0, after.0);
        assert_eq!(finish_job(&mut v, &mut j), Err(FsError::Busy));
        assert!(!fenced.get());
        assert_eq!(v.read_file(&ALICE, source).unwrap(), data);
        assert_eq!(v.read_file(&ALICE, dest).unwrap(), data);
    }

}
