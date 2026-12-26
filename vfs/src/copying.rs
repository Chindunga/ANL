//! Copying and moving files and folders, on one volume or between any two, in small steps: a folder, a file or one part
//! of a long file at a time. Whoever drives it can do something else in between.
use super::*;

/// A file or a folder with all in it being copied, or moved to another volume.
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
    /// Being removed (with those looked into already marked): the original once all is copied, or the copy that failed.
    remove: Vec<(String, bool)>,
    copied: bool,
    failed: Option<FsError>,
    /// The file it is at, or was when it failed.
    pub at: String,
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
        Ok(Copying {
            c: *c, at: from.clone(), left: vec![(from.clone(), to.clone())], from, to, long: None, made: false, moves,
            remove: Vec::new(), copied: false, failed: None, files: 0, bytes: 0,
        })
    }

    /// The file or folder that the next step begins with, and where it goes.
    pub fn next(&self) -> Option<(&str, &str)> { if self.long.is_none() && self.failed.is_none() { self.left.last().map(|(f, t)| (f.as_str(), t.as_str())) } else { None } }
    /// Whether it is a folder with more than one thing to name.
    pub fn many(&self) -> bool { self.at != self.from }

    /// Does one step; true when all is done. What fails removes what it had made, in more steps, and then says why; after
    /// that error it is over.
    pub fn step<D: BlockDevice>(&mut self, fs: &mut Vfs<D>) -> Result<bool> {
        if let Some(e) = self.failed {
            // (What cannot be removed stays.)
            if self.remove.is_empty() { return Err(e); }
            let _ = self.remove_one(fs);
            return Ok(false);
        }
        if self.copied {
            if self.remove.is_empty() { return Ok(true); }
            // All of it is there: an original that cannot go leaves the copy as it is.
            return self.remove_one(fs).map(|()| false);
        }
        if let Err(e) = self.part(fs) { self.fail(fs, e); }
        Ok(false)
    }

    /// Ends it with this error; the steps that are left remove what is there of it. Once all is copied it goes on.
    pub fn fail<D: BlockDevice>(&mut self, fs: &mut Vfs<D>, e: FsError) {
        if self.copied || self.failed.is_some() { return; }
        if let Some((h, w, _)) = self.long.take() { fs.abandon(w); fs.release(h); }
        self.left.clear();
        if self.made { self.remove.push((self.to.clone(), false)); }
        self.failed = Some(e);
    }

    fn part<D: BlockDevice>(&mut self, fs: &mut Vfs<D>) -> Result<()> {
        if let Some((h, w, at)) = &mut self.long {
            if *at < h.size {
                let b = fs.held_read(h, *at, PART)?;
                if b.is_empty() { return Err(FsError::Corrupt); }
                fs.put(w, &b)?;
                *at += b.len() as u64;
                self.bytes += b.len() as u64;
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
            if self.moves { self.remove.push((self.from.clone(), false)); }
            return Ok(());
        };
        self.at = f.clone();
        let st = match fs.stat(&self.c, &f) {
            // Removed since its folder was looked into.
            Err(FsError::NotFound) if self.made => return Ok(()),
            r => r?,
        };
        if st.kind == NodeKind::Dir {
            let below = fs.list(&self.c, &f)?;
            fs.make_dir(&self.c, &t)?;
            self.made = true;
            self.left.extend(below.iter().rev().map(|it| (normalize(&f, &it.name), normalize(&t, &it.name))));
            return Ok(());
        }
        if st.size > fs.whole_up_to(&t) as u64 && self.in_parts(fs, &f, &t)? { return Ok(()); }
        let data = match fs.read_file(&self.c, &f) { Err(FsError::TooLarge) if self.in_parts(fs, &f, &t)? => return Ok(()), r => r? };
        fs.write_file(&self.c, &t, &data, false)?;
        self.bytes += data.len() as u64;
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
        self.at = p.clone();
        if !seen && fs.stat(&self.c, &p)?.kind == NodeKind::Dir {
            let below = fs.list(&self.c, &p)?;
            self.remove.push((p.clone(), true));
            self.remove.extend(below.iter().map(|it| (normalize(&p, &it.name), false)));
            return Ok(());
        }
        fs.remove(&self.c, &p)
    }
}

impl<D: BlockDevice> Vfs<D> {
    /// Copies a file, or a folder with all in it, at once.
    pub fn copy(&mut self, c: &Cred, from: &str, to: &str) -> Result<()> { let j = Copying::copy(self, c, from, to)?; self.run(j) }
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
                m.vol.keep()?;
            }
            (At::Media, _) | (_, At::Media) => return Err(FsError::Denied),
            (At::Vol(_, a), _) if a == "/" => return Err(FsError::Busy),
            _ => return Copying::moving(self, c, &f, &t).map(Some),
        }
        // Both names: the old one no longer holds this file, the new one no longer holds what it held.
        if let Some(pc) = self.cache { pc.gone(&f); pc.gone(&t); }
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
}
