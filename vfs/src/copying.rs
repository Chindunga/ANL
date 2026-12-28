//! Copying, moving and removing files and folders with all in them, on one volume or between any two, in small steps: a
//! folder, a file or one part of a long file at a time. Whoever drives it can do something else in between.
use super::*;

/// A file or a folder with all in it being copied, moved to another volume, or removed.
pub struct Copying {
    c: Cred,
    from: String,
    to: String,
    /// What is still to copy, and to where; the next at the end.
    left: Vec<(String, String)>,
    long: Option<(Held, Coming, u64)>,
    /// Something is there already, which goes again if the rest fails.
    made: bool,
    moves: bool,
    /// Nothing is copied: `from` is removed.
    only: bool,
    /// Being removed (with those looked into already marked): the original once all is copied, or the copy that failed.
    remove: Vec<(String, bool)>,
    copied: bool,
    failed: Option<FsError>,
    visited: usize,
    /// The file it is at, or was when it failed.
    pub at: String,
    /// Copied so far, or removed.
    pub files: usize,
    pub bytes: u64,
}

impl Copying {
    /// Copies `from` to `to`, or into the folder `to` under its own name. Nothing is overwritten.
    pub fn copy<D: BlockDevice>(fs: &mut Vfs<D>, c: &Cred, from: &str, to: &str) -> Result<Copying> { Self::begin(fs, c, from, to, false) }
    /// The same, and then removes the original.
    pub(crate) fn moving<D: BlockDevice>(fs: &mut Vfs<D>, c: &Cred, from: &str, to: &str) -> Result<Copying> { Self::begin(fs, c, from, to, true) }

    fn begin<D: BlockDevice>(fs: &mut Vfs<D>, c: &Cred, from: &str, to: &str, moves: bool) -> Result<Copying> {
        let (from, mut to) = (normalize("/", from), normalize("/", to));
        let folder = fs.stat(c, &from)?.kind == NodeKind::Dir;
        if fs.stat(c, &to).is_ok_and(|t| t.kind == NodeKind::Dir) { to = normalize(&to, &aurafs::split(&from).1); }
        if fs.exists(c, &to) { return Err(FsError::Exists); }
        if folder && format!("{}/", to).starts_with(&format!("{}/", from.trim_end_matches('/'))) { return Err(FsError::Busy); }
        if moves { fs.may_remove(c, &from)?; }
        Ok(Copying {
            c: *c, at: from.clone(), left: vec![(from.clone(), to.clone())], from, to, long: None, made: false, moves, only: false,
            remove: Vec::new(), copied: false, failed: None, visited: 0, files: 0, bytes: 0,
        })
    }

    /// Removes `path`, and of a folder first all in it. What cannot be removed ends it; the rest is left as it is then.
    pub fn removing<D: BlockDevice>(fs: &mut Vfs<D>, c: &Cred, path: &str) -> Result<Copying> {
        let path = normalize("/", path);
        fs.may_remove(c, &path)?;
        // The folders the system is made of, by which the administrator would end it.
        let st = fs.stat(c, &path)?;
        if st.kind == NodeKind::Dir && st.sphere == Sphere::System && aurafs::split(&path).0 == "/" { return Err(FsError::Denied); }
        Ok(Copying {
            c: *c, at: path.clone(), left: Vec::new(), from: path.clone(), to: String::new(), long: None, made: false, moves: false, only: true,
            remove: vec![(path, false)], copied: true, failed: None, visited: 0, files: 0, bytes: 0,
        })
    }

    /// The file or folder that the next step begins with, and where it goes.
    pub fn next(&self) -> Option<(&str, &str)> { if self.long.is_none() && self.failed.is_none() { self.left.last().map(|(f, t)| (f.as_str(), t.as_str())) } else { None } }
    /// What the next step looks into or deletes from the source, including post-copy move deletion.
    /// Failure cleanup of the destination is not a source deletion.
    pub fn removes(&self) -> Option<&str> { if self.copied && self.failed.is_none() { self.remove.last().map(|(p, _)| p.as_str()) } else { None } }
    /// Whether it is a folder with more than one thing to name.
    pub fn many(&self) -> bool { self.at != self.from }

    /// Does one step; true when all is done. What fails removes what it had made, in more steps, and then says why; after
    /// that error it is over.
    pub fn step<D: BlockDevice>(&mut self, fs: &mut Vfs<D>) -> Result<bool> {
        if let Some(e) = self.failed {
            // (What cannot be removed stays.)
            if self.remove.is_empty() { return Err(e); }
            let _ = self.remove_one(fs);
            if self.visited >= TREE_VISITS_MAX { self.remove.clear(); }
            return Ok(false);
        }
        if self.copied {
            if self.remove.is_empty() { return Ok(true); }
            // All of it is there: an original that cannot go leaves the copy as it is.
            let n = self.remove.len();
            self.remove_one(fs)?;
            if self.only && self.remove.len() < n { self.files += 1; }
            return Ok(false);
        }
        if let Err(e) = self.part(fs) { self.fail(fs, e); }
        Ok(false)
    }

    /// Ends it with this error. Before a copy completes, its partial destination is cleaned up.
    /// After a move has copied everything, stop source deletion and preserve the complete destination.
    pub fn fail<D: BlockDevice>(&mut self, fs: &mut Vfs<D>, e: FsError) {
        if self.failed.is_some() { return; }
        if self.copied {
            if self.only || (self.moves && !self.remove.is_empty()) {
                self.remove.clear();
                self.failed = Some(e);
            }
            return;
        }
        if let Some((h, w, _)) = self.long.take() { fs.abandon(w); fs.release(h); }
        self.left.clear();
        self.visited = 0;
        if self.made { self.remove.push((self.to.clone(), false)); }
        self.failed = Some(e);
    }

    fn part<D: BlockDevice>(&mut self, fs: &mut Vfs<D>) -> Result<()> {
        if let Some((h, w, at)) = &mut self.long {
            if *at < h.size {
                let b = fs.held_read(h, *at, PART)?;
                if b.is_empty() || b.len() as u64 > h.size - *at { return Err(FsError::Corrupt); }
                let bytes = self.bytes.checked_add(b.len() as u64).ok_or(FsError::TooLarge)?;
                fs.put(w, &b)?;
                *at += b.len() as u64;
                self.bytes = bytes;
                return Ok(());
            }
            let (h, w, _) = self.long.take().unwrap();
            let r = fs.finish(&self.c, w);
            fs.release(h);
            r?;
            return Ok(self.one_more());
        }
        let Some((f, t)) = self.left.pop() else {
            self.copied = true;
            self.visited = 0;
            if self.moves { self.remove.push((self.from.clone(), false)); }
            return Ok(());
        };
        self.visited += 1;
        if self.visited > TREE_VISITS_MAX { return Err(FsError::TooLarge); }
        self.at = f.clone();
        let st = match fs.stat(&self.c, &f) {
            // Removed since its folder was looked into.
            Err(FsError::NotFound) if self.made => return Ok(()),
            r => r?,
        };
        if st.kind == NodeKind::Dir {
            let below = fs.list(&self.c, &f)?;
            tree_reserve(&mut self.left, below.len())?;
            for it in below.into_iter().rev() { self.left.push((tree_child(&f, &it.name)?, tree_child(&t, &it.name)?)); }
            fs.make_dir(&self.c, &t)?;
            self.made = true;
            return Ok(());
        }
        if st.size > fs.whole_up_to(&t) as u64 && self.in_parts(fs, &f, &t)? { return Ok(()); }
        let data = match fs.read_file(&self.c, &f) { Err(FsError::TooLarge) if self.in_parts(fs, &f, &t)? => return Ok(()), r => r? };
        let bytes = self.bytes.checked_add(data.len() as u64).ok_or(FsError::TooLarge)?;
        fs.write_file(&self.c, &t, &data, false)?;
        self.bytes = bytes;
        Ok(self.one_more())
    }
    fn one_more(&mut self) { self.made = true; self.files += 1; }

    /// Begins with a long file. False: one of the two volumes, or this form of file, takes it as a whole only.
    fn in_parts<D: BlockDevice>(&mut self, fs: &mut Vfs<D>, f: &str, t: &str) -> Result<bool> {
        let h = match fs.hold(&self.c, f) { Err(FsError::Unsupported) => return Ok(false), r => r? };
        match fs.begin(&self.c, t, h.size) {
            Ok(w) => { self.long = Some((h, w, 0)); Ok(true) }
            Err(e) => { fs.release(h); if e == FsError::Unsupported { Ok(false) } else { Err(e) } }
        }
    }

    fn remove_one<D: BlockDevice>(&mut self, fs: &mut Vfs<D>) -> Result<()> {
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
        match fs.remove(&self.c, &p) { Err(FsError::NotFound) => Ok(()), r => r }
    }
}

impl<D: BlockDevice> Vfs<D> {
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
    fn folders_are_copied_and_moved_in_steps() {
        let mut v = with_folder(1_200_000);
        let was = all(&mut v, "/home/alice/Trip");
        assert_eq!(was.len(), 5);
        // Into the stick, under its own name; every step leaves the volumes usable.
        let mut j = Copying::copy(&mut v, &ALICE, "/home/alice/Trip", "/media/stick").unwrap();
        let mut steps = 0;
        while !j.step(&mut v).unwrap() {
            steps += 1;
            v.write_file(&ALICE, "/home/alice/other", &[steps as u8; 40], false).unwrap();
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
        // Moved back: what was there is gone, and a file that went in the meantime is no reason to give up.
        let mut j = v.moving(&ALICE, "/media/stick/Trip", "/home/alice/back").unwrap().unwrap();
        while j.next() != Some(("/media/stick/Trip/z.txt", "/home/alice/back/z.txt")) { assert_eq!(j.step(&mut v), Ok(false)); }
        v.remove(&ALICE, "/media/stick/Trip/z.txt").unwrap();
        while !j.step(&mut v).unwrap() {}
        assert!(!v.exists(&ALICE, "/media/stick/Trip"));
        assert_eq!(all(&mut v, "/home/alice/back"), was.iter().filter(|w| w.0 != "z.txt").cloned().collect::<Vec<_>>());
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
        assert_eq!(j.removes(), Some(source));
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
}
