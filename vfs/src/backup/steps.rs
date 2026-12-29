//! The work on a backup store in small steps: a folder, a file or one piece of a long one at a time. Whoever drives
//! it can do something else in between; what is needed for the next step stands in the `struct`.
use super::*;
use alloc::vec;
use aurafs::{normalize, Listing, NodeKind};

/// Files whose time lies within this many seconds of the last snapshot are read again.
const SETTLE: u64 = 120;
const KERNEL: &Cred = &Cred::KERNEL;

/// A backup being made, and the thinning after it.
pub struct Making {
    // Native read handles are local to the source mount, even when the
    // source is allowed to change as a backup proceeds.
    mount: u64,
    now: u64,
    skip: Vec<String>,
    prev: BTreeMap<String, Item>,
    settled: u64,
    /// Folders not looked into yet, and what was found, each with the next one at the end.
    folders: Vec<(String, Listing)>,
    files: Vec<(String, Listing)>,
    sorted: bool,
    been: BTreeSet<u32>,
    items: Vec<Item>,
    /// Objects that belong to it: no snapshot names them yet.
    used: BTreeSet<[u8; 32]>,
    long: Option<Long>,
    thin: Option<Thinning>,
    room: Room,
    trial: Option<Trial>,
    saved: bool,
    pub report: Report,
}
/// A long file being read. `had`: its last version in the store.
struct Long { from: From, found: Listing, item: Item, had: Option<Item>, at: u64, list: Vec<u8>, new: bool }
enum From { Held(u32), Whole(Vec<u8>) }
/// How far the search for room on a full disk is.
#[derive(Clone, Copy, PartialEq)]
enum Room { Untouched, Tidied, Counted }
/// Going through what is left without storing any of it, to see how much it needs; then again from where that began.
/// `room`: how much old snapshots hold that neither the newest one (`live`) nor this backup does.
struct Trial { need: u64, room: u64, live: BTreeSet<[u8; 32]>, files: Vec<(String, Listing)>, items: usize, report: Report }

impl Making {
    /// A backup of everything on `src` except paths under `skip`, as snapshot `now` (or the next free second).
    pub fn begin<D: BlockDevice>(store: &Store, src: &mut AuraFs<D>, vol: &mut dyn Volume, now: u64, skip: &[&str]) -> Result<Making> {
        let mount = src.move_incarnation().ok_or(FsError::Busy)?;
        let times = store.snapshots(vol)?;
        // The newest that opens: after a damaged one it goes on from the one before.
        let mut last = None;
        for &t in times.iter().rev() {
            match store.load_all(vol, t) { Ok((items, dated)) => { last = Some((t, items, dated)); break; } Err(FsError::Corrupt) => {} Err(e) => return Err(e) }
        }
        // File times move in steps, so a file changed soon after the last snapshot can keep its size and time: those
        // are read again rather than trusted. So are all if that snapshot was made when they stood still.
        let (settled, prev) = match last { Some((t, items, dated)) => (if dated { t.saturating_sub(SETTLE) } else { 0 }, items), None => (0, Vec::new()) };
        let st = src.stat(KERNEL, "/")?;
        let root = Listing { name: String::new(), ino: st.ino, kind: NodeKind::Dir, sphere: st.sphere, owner: st.owner, size: 0, mtime: st.mtime, attrs: true };
        Ok(Making {
            mount, now, settled, prev: prev.into_iter().map(|i| (i.path.clone(), i)).collect(), skip: skip.iter().map(|s| s.to_string()).collect(),
            folders: vec![(String::from("/"), root)], files: Vec::new(), sorted: false, been: BTreeSet::new(), items: Vec::new(), used: BTreeSet::new(),
            long: None, thin: None, room: Room::Untouched, trial: None, saved: false,
            report: Report { time: times.last().map_or(now, |&l| now.max(l + 1)), ..Report::default() },
        })
    }

    /// The snapshot is in the store; what is left is thinning.
    pub fn saved(&self) -> bool { self.saved }
    /// Files done, and files found so far.
    pub fn progress(&self) -> (usize, usize) { (self.report.files as usize, self.report.files as usize + self.files.len() + self.long.is_some() as usize) }

    /// Does one step; true when all is done. After an error it is over, and needs `stop`.
    pub fn step<D: BlockDevice>(&mut self, store: &Store, src: &mut AuraFs<D>, vol: &mut dyn Volume) -> Result<bool> {
        if src.move_incarnation() != Some(self.mount) { return Err(FsError::Busy); }
        if let Some(t) = &mut self.thin {
            let r = t.step(store, vol);
            if r == Ok(false) { return Ok(false); }
            let t = self.thin.take().unwrap();
            if t.count_only {
                r.map_err(full)?;
                self.room = Room::Counted;
                // Nothing old goes for a backup that would not fit without it either. Not all that is to come needs
                // room: it can be a file that has moved, or have changed in one piece.
                if t.bytes < self.to_come() {
                    if let Some(f) = self.long.take() {
                        if let From::Held(h) = f.from { src.release(h); }
                        self.files.push((f.item.path, f.found));
                    }
                    self.trial = Some(Trial { need: 0, room: t.bytes, live: t.live, files: self.files.clone(), items: self.items.len(), report: self.report.clone() });
                }
                return Ok(false);
            }
            if self.saved { self.report.thinned += t.gone; } else if self.room == Room::Counted { self.report.for_room += t.gone; } else { self.report.thinned += t.gone; self.room = Room::Tidied; }
            self.report.dropped += t.dropped;
            // The backup is made, whatever became of the thinning.
            if self.saved { return Ok(true); }
            return r.map(|_| false).map_err(full);
        }
        match self.part(store, src, vol) { Err(FsError::NoSpace) if self.trial.is_none() => self.make_room(store, vol).map(|()| false), r => r.map(|()| false) }
    }

    /// Lets go of what it holds. The store keeps no snapshot of it; what it has already is used by the next one.
    pub fn stop<D: BlockDevice>(&mut self, src: &mut AuraFs<D>) {
        if src.move_incarnation() != Some(self.mount) { return; }
        if let Some(Long { from: From::Held(h), .. }) = self.long.take() { src.release(h); }
    }

    fn part<D: BlockDevice>(&mut self, store: &Store, src: &mut AuraFs<D>, vol: &mut dyn Volume) -> Result<()> {
        if let Some((path, l)) = self.folders.pop() { self.look(src, path, l); return Ok(()); }
        if !self.sorted { self.files.reverse(); self.sorted = true; }
        if self.long.is_some() { return self.piece(store, src, vol); }
        if let Some((path, l)) = self.files.last().cloned() { return self.file(store, src, vol, path, l); }
        if let Some(t) = self.trial.take() {
            (self.files, self.report) = (t.files, t.report);
            self.items.truncate(t.items);
            return Ok(());
        }
        // Objects first, then the snapshot that names them: a backup cut short leaves no snapshot behind.
        vol.sync()?;
        store.save(vol, self.report.time, &self.items, DATED)?;
        vol.sync()?;
        self.saved = true;
        self.thin = Some(Thinning::by_age(store.snapshots(vol).unwrap_or_default(), self.now));
        Ok(())
    }

    /// Looks into a folder: what is in it is still to do, itself is done.
    fn look<D: BlockDevice>(&mut self, src: &mut AuraFs<D>, path: String, l: Listing) {
        if odd(&path) { self.report.unreadable += 1; return; }
        let below = match src.list(KERNEL, &path) { Err(FsError::NotFound) => return, r => r.unwrap_or_default() };
        let attrs = if l.attrs { src.attrs(KERNEL, &path).unwrap_or_default() } else { Attrs::default() };
        // (The main folder needs no line but for what it has of its own.)
        if path != "/" { self.report.folders += 1; }
        // A damaged folder may have another twice.
        if self.been.insert(l.ino) || src.has_snapshots() {
            let at = self.folders.len();
            for it in below {
                let p = normalize(&path, &it.name);
                if self.skip.iter().any(|s| p == *s) { continue; }
                if it.kind == NodeKind::Dir { self.folders.push((p, it)); } else { self.files.push((p, it)); }
            }
            self.folders[at..].reverse();
        }
        if path != "/" || !attrs.is_empty() {
            self.items.push(Item { path, dir: true, owner: l.owner, sphere: l.sphere, size: 0, mtime: l.mtime, id: [0; 32], long: false, attrs });
        }
    }

    fn unchanged(&self, path: &str, l: &Listing) -> Option<&Item> {
        self.prev.get(path).filter(|o| !o.dir && o.size == l.size && o.mtime == l.mtime && l.mtime < self.settled && o.owner == l.owner && o.sphere == l.sphere)
    }

    fn file<D: BlockDevice>(&mut self, store: &Store, src: &mut AuraFs<D>, vol: &mut dyn Volume, path: String, l: Listing) -> Result<()> {
        if odd(&path) { self.report.unreadable += 1; self.files.pop(); return Ok(()); }
        if let Some(o) = self.unchanged(&path, &l) {
            let mut o = o.clone();
            o.attrs = if l.attrs { src.attrs(KERNEL, &path).unwrap_or(o.attrs) } else { Attrs::default() };
            self.report.reused += 1;
            self.done(o);
            return Ok(());
        }
        let had = self.prev.get(&path).filter(|o| !o.dir).cloned();
        // As it is now: it may be another one than when its folder was looked at.
        let st = match src.stat(KERNEL, &path) {
            Ok(st) if st.kind != NodeKind::Dir => st,
            Ok(_) | Err(FsError::NotFound) => { self.files.pop(); return Ok(()); }
            Err(e) => { self.unread(had, e); return Ok(()); }
        };
        let attrs = src.attrs(KERNEL, &path).unwrap_or_default();
        let item = Item { path, dir: false, owner: st.owner, sphere: st.sphere, size: st.size, mtime: st.mtime, id: [0; 32], long: false, attrs };
        let long = |from, size| Some(Long { from, found: l.clone(), item: Item { size, long: true, ..item.clone() }, had: had.clone(), at: 0, list: Vec::new(), new: false });
        let whole = if st.size <= PIECE as u64 { src.read_file(KERNEL, &item.path) } else {
            match src.hold(KERNEL, &item.path) {
                Ok((h, size)) => { self.long = long(From::Held(h), size); self.files.pop(); return Ok(()); }
                // (A form of file from before parts.)
                Err(FsError::Unsupported) => src.read_file(KERNEL, &item.path),
                Err(e) => Err(e),
            }
        };
        match whole {
            Ok(d) if d.len() > PIECE => { let n = d.len() as u64; self.long = long(From::Whole(d), n); self.files.pop(); }
            Ok(d) => {
                let (id, new) = self.put(store, vol, &d)?;
                if !new { self.report.reused += 1; }
                self.done(Item { id, ..item });
            }
            Err(e) => self.unread(had, e),
        }
        Ok(())
    }

    /// The next piece of the long file, or the list of them after the last one.
    fn piece<D: BlockDevice>(&mut self, store: &Store, src: &mut AuraFs<D>, vol: &mut dyn Volume) -> Result<()> {
        let mut f = self.long.take().unwrap();
        if f.at < f.item.size {
            let part = match &f.from {
                From::Held(h) => src.held_read(*h, f.at, PIECE),
                From::Whole(d) => Ok(d[f.at as usize..d.len().min(f.at as usize + PIECE)].to_vec()),
            };
            match part {
                Ok(d) if !d.is_empty() => {
                    let r = self.put(store, vol, &d);
                    if let Ok((id, new)) = &r { f.list.extend_from_slice(id); f.at += d.len() as u64; f.new |= new; }
                    // (Without room it is tried again.)
                    self.long = Some(f);
                    return r.map(|_| ());
                }
                // `NotFound`: its owner's key went in the meantime.
                r => {
                    if let From::Held(h) = f.from { src.release(h); }
                    self.unread_long(f.had, match r { Err(FsError::NotFound) => FsError::Locked, Err(e) => e, Ok(_) => FsError::Corrupt });
                    return Ok(());
                }
            }
        }
        let (id, new) = match self.put(store, vol, &f.list) { Ok(x) => x, Err(e) => { self.long = Some(f); return Err(e); } };
        if let From::Held(h) = f.from { src.release(h); }
        if !(f.new | new) { self.report.reused += 1; }
        self.report.files += 1;
        self.items.push(Item { id, ..f.item });
        Ok(())
    }

    fn done(&mut self, i: Item) { self.files.pop(); self.report.files += 1; self.items.push(i); }
    /// The file cannot be read now: its last version stays.
    fn unread(&mut self, had: Option<Item>, e: FsError) { self.files.pop(); self.unread_long(had, e); }
    fn unread_long(&mut self, had: Option<Item>, e: FsError) {
        match (e == FsError::Locked, had.is_some()) { (true, true) => self.report.locked_kept += 1, (true, false) => self.report.locked_missing += 1, _ => self.report.unreadable += 1 }
        if let Some(o) = had { self.report.files += 1; self.items.push(o); }
    }

    /// Stores `data` unless the store has it: its id, and whether it is new.
    fn put(&mut self, store: &Store, vol: &mut dyn Volume, data: &[u8]) -> Result<([u8; 32], bool)> {
        let id = store.id_of(data);
        let at = store.object_path(&id);
        let new = !vol.stat(&at).is_ok_and(|e| e.size == (data.len() + aead::OVERHEAD) as u64);
        if let Some(t) = &mut self.trial {
            if !t.live.contains(&id) && !self.used.contains(&id) { t.need += data.len() as u64; }
            if t.need > t.room { return Err(FsError::NoSpace); }
        } else if new {
            ensure_dir(vol, &at[..at.rfind('/').unwrap()])?;
            vol.write(&at, &aead::seal(&store.enc, &id, data), false)?;
            self.report.new_objects += 1;
            self.report.new_bytes += data.len() as u64;
        }
        self.used.insert(id);
        Ok((id, new))
    }

    /// How much more there is to store, at most.
    pub fn to_come(&self) -> u64 {
        self.files.iter().filter(|(p, l)| self.unchanged(p, l).is_none()).map(|(_, l)| l.size).sum::<u64>() + self.long.as_ref().map_or(0, |f| f.item.size - f.at)
    }

    /// The disk is full. First goes what is due anyway and what nobody names; then the oldest snapshots, one by one, if
    /// that makes room enough. The newest one always stays.
    fn make_room(&mut self, store: &Store, vol: &mut dyn Volume) -> Result<()> {
        let times = store.snapshots(vol)?;
        self.thin = Some(match self.room {
            Room::Untouched => Thinning { live: self.used.clone(), ..Thinning::by_age(times, self.now) },
            _ if times.len() < 2 => return Err(FsError::NoSpace),
            Room::Tidied => Thinning { count_only: true, live: self.used.clone(), ..Thinning::new(Vec::new(), times[times.len() - 1..].to_vec()) },
            Room::Counted => Thinning { live: self.used.clone(), ..Thinning::new(times[..1].to_vec(), times[1..].to_vec()) },
        });
        Ok(())
    }
}

/// A disk that is full stays so when nothing can go because a snapshot does not open: that is not known to be of no use.
fn full(e: FsError) -> FsError { if e == FsError::Corrupt { FsError::NoSpace } else { e } }
/// A line break in a name from before they were refused would make two lines of one.
fn odd(path: &str) -> bool { path.contains(['\n', '\r']) }

/// Removing snapshots, and then every object that the others do not name.
pub struct Thinning {
    drop: Vec<u64>,
    load: Vec<u64>,
    lists: Vec<[u8; 32]>,
    known: BTreeSet<[u8; 32]>,
    live: BTreeSet<[u8; 32]>,
    dirs: Option<Vec<String>>,
    old: Vec<String>,
    /// Nothing is removed; `bytes` says how much would be.
    count_only: bool,
    pub gone: u32,
    pub dropped: u32,
    pub bytes: u64,
}
impl Thinning {
    fn new(drop: Vec<u64>, load: Vec<u64>) -> Thinning {
        Thinning { drop, load, lists: Vec::new(), known: BTreeSet::new(), live: BTreeSet::new(), dirs: None, old: Vec::new(), count_only: false, gone: 0, dropped: 0, bytes: 0 }
    }
    /// By the rule of [`Store::keep`].
    pub fn by_age(times: Vec<u64>, now: u64) -> Thinning {
        let keep = Store::keep(&times, now);
        Self::new(times.into_iter().filter(|t| !keep.contains(t)).collect(), keep.into_iter().collect())
    }
    /// True when all is done. An error ends it: before all is known that the others name, no object is removed.
    pub fn step(&mut self, store: &Store, vol: &mut dyn Volume) -> Result<bool> {
        if let Some(t) = self.drop.pop() {
            vol.remove(&store.snap_path(t))?;
            self.gone += 1;
            // Gone for good before its objects are.
            if self.drop.is_empty() { vol.sync()?; }
        } else if let Some(t) = self.load.pop() {
            for i in store.load(vol, t)?.iter().filter(|i| !i.dir) {
                self.live.insert(i.id);
                if i.long && self.known.insert(i.id) { self.lists.push(i.id); }
            }
        } else if let Some(id) = self.lists.pop() {
            self.live.extend(store.pieces(vol, &id)?);
        } else if let Some(f) = self.old.pop() {
            vol.remove(&f)?;
            self.dropped += 1;
        } else {
            let objects = format!("{}/objects", store.folder);
            if self.dirs.is_none() { self.dirs = Some(vol.list(&objects)?.into_iter().filter(|d| d.dir).map(|d| d.name).collect()); }
            let Some(d) = self.dirs.as_mut().and_then(|d| d.pop()) else { vol.sync()?; return Ok(true) };
            let dir = format!("{}/{}", objects, d);
            for f in vol.list(&dir)? {
                if unhex_n(&f.name).is_some_and(|id| self.live.contains(&id)) { continue; }
                self.bytes += f.size;
                if !self.count_only { self.old.push(format!("{}/{}", dir, f.name)); }
            }
        }
        Ok(false)
    }
}

/// Files and folders being put back.
pub struct Restoring {
    /// What, and where to; the next one is at the end.
    left: Vec<(Item, String)>,
    /// A folder that is there already becomes the one in the backup.
    onto: bool,
    long: Option<Filling>,
    // Retain handle ownership even if a mutation invalidates the revision.
    // A one-file restore binds when its first step is admitted.
    mount: Option<u64>,
    revision: Revision,
    caller: Cred,
    /// All it puts back is here or below.
    top: String,
    pub files: u32,
}
/// A path or inode identity alone cannot exclude unlink/reuse, including
/// same-second ABA. The native volume counts its mutations, and knows what the newest were about.
#[derive(Clone, Copy)]
enum Revision { Unstarted, Known((u64, u64)), Lost }
/// A long file being put back: the pieces to come, the next at the end. `fresh`: it shows when it is complete;
/// a volume that cannot do that has it grow.
struct Filling { to: String, pieces: Vec<[u8; 32]>, fresh: Option<u32> }

impl Restoring {
    /// `path` from `snap`, and all under it, to `to`; the rules are those of [`Store::restore`].
    pub fn begin<D: BlockDevice>(snap: &[Item], path: &str, dst: &mut AuraFs<D>, to: &str, c: &Cred) -> Result<Restoring> {
        if dst.move_revision().is_none() { return Err(FsError::Busy); }
        let path = normalize("/", path);
        let base = path.trim_end_matches('/');
        let mut left: Vec<(Item, String)> = snap.iter().filter(|i| i.path != "/" && (i.path == path || i.path.strip_prefix(base).is_some_and(|r| r.starts_with('/'))))
            .map(|i| (i.clone(), format!("{}{}", to, &i.path[base.len()..]))).collect();
        if left.is_empty() { return Err(FsError::NotFound); }
        // The effective destination subtree must be the one checked by the
        // caller. A malformed snapshot path must not escape it via '..'.
        if left.iter().any(|(i, _)| normalize("/", &i.path) != i.path) { return Err(FsError::Corrupt); }
        if !c.admin && left.iter().any(|(i, _)| i.owner != c.uid || i.sphere == Sphere::System) { return Err(FsError::Denied); }
        // Privileged provisioning preserves snapshot metadata but must never
        // let a caller create an entry in a directory where normal DAC denies it.
        restore_target(dst, c, to)?;
        if base.is_empty() { dst.provision_dir(to, c.uid, Sphere::Private)?; }
        left.reverse();
        let revision = dst.move_revision().ok_or(FsError::Busy)?;
        Ok(Restoring { left, onto: false, long: None, mount: Some(revision.0), revision: Revision::Known(revision), caller: *c, top: normalize("/", to), files: 0 })
    }
    /// One thing alone, onto a disk that is made anew from a backup: a folder the system has made there already becomes the
    /// one in the backup. (A restore for a person never changes what is there.)
    pub fn one(item: &Item, to: &str) -> Restoring {
        Restoring { left: vec![(item.clone(), to.to_string())], onto: true, long: None, mount: None, revision: Revision::Unstarted, caller: *KERNEL, top: normalize("/", to), files: 0 }
    }

    /// Whether nothing was changed between slices where this puts things, below it or above it.
    pub fn revision_matches<D: BlockDevice>(&self, dst: &AuraFs<D>) -> bool {
        match self.revision {
            Revision::Known(revision) => dst.untouched_since(revision, &self.top),
            Revision::Unstarted => dst.move_revision().is_some(),
            Revision::Lost => false,
        }
    }

    /// Path that the next step may change, including an unfinished file
    /// which would be removed during ordinary cancellation.
    pub fn next_path(&self) -> Option<&str> {
        self.long.as_ref().map(|f| f.to.as_str()).or_else(|| self.left.last().map(|(_, p)| p.as_str()))
    }

    /// Releases unpublished staging without unlinking the visible partial
    /// file. This is the only safe cleanup when the destination became locked.
    /// Returns whether a partial pathname may remain.
    pub fn abandon_partial<D: BlockDevice>(&mut self, dst: &mut AuraFs<D>) -> bool {
        // Leave the job's staging available for cleanup on its own mount.
        if self.mount != dst.move_incarnation() { return self.long.is_some(); }
        let Some(f) = self.long.take() else { return false };
        if let Some(w) = f.fresh { dst.abandon(w); }
        true
    }

    /// Does one step; true when all is back. After an error it is over, and needs `stop`; what is back stays.
    pub fn step<D: BlockDevice>(&mut self, store: &Store, vol: &mut dyn Volume, dst: &mut AuraFs<D>) -> Result<bool> {
        if self.mount.is_some() && self.mount != dst.move_incarnation() { return Err(FsError::Busy); }
        if !self.revision_matches(dst) {
            self.revision = Revision::Lost;
            return Err(FsError::Busy);
        }
        self.mount = dst.move_incarnation();
        let r = self.part(store, vol, dst);
        // This step can legitimately create a folder or change staged data.
        // Capture its own resulting revision even on error so cancellation
        // can only clean up a pathname that has not since changed.
        self.revision = dst.move_revision().map_or(Revision::Lost, Revision::Known);
        if r == Ok(false) && matches!(self.revision, Revision::Lost) { return Err(FsError::Busy); }
        r
    }

    fn part<D: BlockDevice>(&mut self, store: &Store, vol: &mut dyn Volume, dst: &mut AuraFs<D>) -> Result<bool> {
        if let Some(f) = &mut self.long {
            if let Some(id) = f.pieces.pop() {
                let d = store.object(vol, &id)?;
                match f.fresh { Some(w) => dst.put(w, &d)?, None => dst.write_file(KERNEL, &f.to, &d, true)? }
                return Ok(false);
            }
            if let Some(w) = f.fresh { dst.finish(KERNEL, w, &f.to)?; }
            self.long = None;
            self.files += 1;
            return Ok(false);
        }
        let Some((i, to)) = self.left.pop() else { return Ok(true) };
        if let Some(there) = dst.stat(KERNEL, &to).ok().filter(|s| self.onto && i.dir && s.kind == NodeKind::Dir) {
            if to != "/" && there.owner != i.owner { dst.chown(KERNEL, &to, i.owner)?; }
            if to != "/" && there.sphere != i.sphere { dst.set_sphere(KERNEL, &to, i.sphere)?; }
            return give(dst, &to, &i.attrs).map(|()| false);
        }
        restore_target(dst, &self.caller, &to)?;
        if i.dir {
            // A snapshot must not change attributes on a directory that
            // already exists, including duplicated directory entries.
            dst.provision_dir(&to, i.owner, i.sphere)?;
            return give(dst, &to, &i.attrs).map(|()| false);
        }
        let data = store.object(vol, &i.id)?;
        if !i.long && i.attrs.is_empty() {
            dst.provision_file(&to, i.owner, i.sphere, NodeKind::File, &data)?;
            self.files += 1;
            return Ok(false);
        }
        // Who may read it, and its label, are settled before its contents are there.
        dst.provision_file(&to, i.owner, i.sphere, NodeKind::File, &[])?;
        self.long = Some(Filling { to, pieces: Vec::new(), fresh: None });
        let f = self.long.as_mut().unwrap();
        give(dst, &f.to, &i.attrs)?;
        if i.long {
            f.pieces = store.pieces(vol, &i.id)?;
            f.pieces.reverse();
            f.fresh = match dst.begin(KERNEL, &f.to, i.size) { Ok(w) => Some(w), Err(FsError::Unsupported) => None, Err(e) => return Err(e) };
        } else { dst.write_file(KERNEL, &f.to, &data, false)?; }
        Ok(false)
    }

    /// Removes the unfinished file only while its pathname can be proved
    /// unchanged. Returns whether a partial or replacement pathname was left.
    pub fn stop<D: BlockDevice>(&mut self, dst: &mut AuraFs<D>) -> bool {
        if !self.revision_matches(dst) { return self.abandon_partial(dst); }
        let Some(f) = self.long.take() else { return false };
        if let Some(w) = f.fresh { dst.abandon(w); }
        dst.remove(KERNEL, &f.to).is_err()
    }
}

// Preserve the no-overwrite contract for an existing name the caller is
// allowed to see (even where its parent is not writable). Do not resolve with
// kernel credentials: an unreadable target is not evidence of permission.
fn restore_target<D: BlockDevice>(dst: &mut AuraFs<D>, c: &Cred, to: &str) -> Result<()> {
    match dst.resolve(c, to) {
        Ok(_) => Err(FsError::Exists),
        Err(FsError::NotFound) => dst.may_create(c, to),
        Err(e) => Err(e),
    }
}

fn give<D: BlockDevice>(dst: &mut AuraFs<D>, to: &str, a: &Attrs) -> Result<()> {
    for (uid, rights) in &a.acl { dst.set_acl(KERNEL, to, *uid, *rights)?; }
    for (k, v) in &a.xattrs { dst.xattr_set(KERNEL, to, k, Some(v))?; }
    Ok(())
}

/// Whether every snapshot opens, and every object it names is there, opens and matches its id.
pub struct Checking {
    times: Vec<u64>,
    t: u64,
    items: Vec<Item>,
    pieces: Vec<[u8; 32]>,
    path: String,
    checked: BTreeSet<[u8; 32]>,
    lists: BTreeSet<[u8; 32]>,
    pub wrong: Vec<String>,
}
impl Checking {
    pub fn begin(store: &Store, vol: &mut dyn Volume) -> Result<Checking> {
        let mut times = store.snapshots(vol)?;
        times.reverse();
        Ok(Checking { times, t: 0, items: Vec::new(), pieces: Vec::new(), path: String::new(), checked: BTreeSet::new(), lists: BTreeSet::new(), wrong: Vec::new() })
    }
    /// True when all is checked, or enough is wrong.
    pub fn step(&mut self, store: &Store, vol: &mut dyn Volume) -> bool {
        let r = if let Some(id) = self.pieces.pop() {
            if self.checked.insert(id) { store.object(vol, &id).map(|_| ()) } else { Ok(()) }
        } else if let Some(i) = self.items.pop() {
            self.path = i.path;
            if i.long {
                if self.lists.insert(i.id) { store.pieces(vol, &i.id).map(|p| self.pieces = p) } else { Ok(()) }
            } else if self.checked.insert(i.id) { store.object(vol, &i.id).map(|_| ()) } else { Ok(()) }
        } else if let Some(t) = self.times.pop() {
            self.t = t;
            match store.load(vol, t) {
                Ok(i) => self.items = i.into_iter().filter(|i| !i.dir).rev().collect(),
                Err(_) => self.wrong.push(format!("snapshot {} does not open", t)),
            }
            Ok(())
        } else { return true };
        if let Err(e) = r {
            // One line for a file.
            self.pieces.clear();
            self.wrong.push(format!("{} (snapshot {}): {}", self.path, self.t, match e {
                FsError::NotFound => "its contents are missing from the store",
                FsError::Corrupt => "its contents are damaged (they do not authenticate)",
                e => e.as_str(),
            }));
        }
        self.wrong.len() >= 50
    }
}
