//! What Files (the app) has done with files: the same calls as the shell's, with the same rights and labels, but Files
//! does not wait for the end of long ones. It asks how far they are.
use crate::*;

/// The tag that says where something in the trash can was.
pub const TRASHED: &str = "aurora.trashed";

/// Work that goes on for a person's Files, or how it ended until Files has asked. There is one for each person: a session in
/// the background has its own.
pub(crate) struct Asked { job: u32, pub(crate) who: u32, of: u64, ended: Option<Result<(), String>> }

impl<D: BlockDevice, H: Host> Session<D, H> {
    /// True: it goes on (`file_work`).
    pub fn file_do(&mut self, what: FileDo, path: &str, to: &str) -> Result<bool, String> {
        self.file_do_checked(what, path, to, &mut |_, _| Ok(()))
    }

    /// Check the desktop's mandatory write policy before the synchronous
    /// operation or first job slice. `tree` includes descendants; a rename
    /// may move a complete directory without visiting each child. The
    /// kernel keeps the lock table serialized with this session. It must
    /// also check later job slices.
    pub fn file_do_checked(&mut self, what: FileDo, path: &str, to: &str, check: &mut dyn FnMut(&str, bool) -> Result<(), String>) -> Result<bool, String> {
        let (c, p, t) = (self.cred(), self.abs(path), self.abs(to));
        if what != FileDo::Folder && self.filework.iter().any(|w| w.who == c.uid && w.ended.is_none()) { return Err(String::from("something else is being copied or deleted")); }
        match what {
            FileDo::Trash => return self.trash_it(&c, &p, check).map(|()| false),
            FileDo::PutBack => return self.put_back(&c, &p, check).map(|()| false),
            _ => {}
        }
        // The calls would put it into a folder of that name. (Another way to write its own name is none.)
        if matches!(what, FileDo::Copy | FileDo::Move) && p.to_lowercase() != t.to_lowercase() && self.fs.exists(&c, &t) { return Err(String::from("there is something with that name already")); }
        match what {
            FileDo::Folder => check(&p, false)?,
            FileDo::Copy => check(&t, true)?,
            FileDo::Move => { check(&p, true)?; check(&t, true)?; }
            FileDo::Remove => check(&p, true)?,
            FileDo::Trash | FileDo::PutBack => unreachable!(),
        }
        let (id, args) = match what {
            FileDo::Folder => (NEST, [p.as_str(), ""]),
            FileDo::Copy => (DUP, [p.as_str(), t.as_str()]),
            FileDo::Move => (MOVE, [p.as_str(), t.as_str()]),
            _ => (DROP, [p.as_str(), "all"]),
        };
        let of = match self.fs.stat(&c, &p) { Ok(s) if s.kind != NodeKind::Dir && what != FileDo::Remove => s.size, _ => 0 };
        let r = self.call(id, if what == FileDo::Folder { &args[..1] } else { &args });
        if let Some(job) = r.later {
            self.filework.retain(|w| w.who != c.uid);
            self.filework.push(Asked { job, who: c.uid, of, ended: None });
            return Ok(true);
        }
        if let Some(e) = why(&r.lines) { return Err(e); }
        // Taken out of the trash can by hand: where it once was is of no use any more.
        if what == FileDo::Move && aurafs::split(&p).0 == self.trash() { let _ = self.fs.xattr_set(&c, &t, TRASHED, None); }
        Ok(false)
    }

    /// The trash can of who is signed in.
    pub fn trash(&self) -> String { self.abs(aurora_gfx::provider::TRASH) }

    /// One of the shell's calls, with its checks.
    fn quietly(&mut self, id: u8, args: &[&str]) -> Result<(), String> { why(&self.call(id, args).lines).map_or(Ok(()), Err) }

    /// `name` in `dir`, or if that is taken "name 2", "name 3"...
    pub(crate) fn free_in(&mut self, c: &Cred, dir: &str, name: &str) -> String {
        let (stem, end) = match name.rfind('.') { Some(i) if i > 0 => name.split_at(i), _ => (name, "") };
        let mut n = 1;
        loop {
            let p = normalize(dir, &if n == 1 { String::from(name) } else { format!("{stem} {n}{end}") });
            if !self.fs.exists(c, &p) { return p; }
            n += 1;
        }
    }

    /// Preflight every directory which mkdirs would create, before creating
    /// any of them. Existing ancestor directories are not changed by mkdirs.
    fn check_mkdirs(&mut self, c: &Cred, path: &str, check: &mut dyn FnMut(&str, bool) -> Result<(), String>) -> Result<(), String> {
        let mut cur = String::new();
        for part in path.split('/').filter(|p| !p.is_empty()) {
            cur.push('/'); cur.push_str(part);
            if self.fs.stat(c, &cur).is_err() { check(&cur, false)?; }
        }
        Ok(())
    }

    /// The trash can is a folder of the person's own, on the system disk: what goes there is moved, not copied, and
    /// remembers where it was. It keeps its owner and access list; as anything else in a home it is encrypted there.
    fn trash_it(&mut self, c: &Cred, p: &str, check: &mut dyn FnMut(&str, bool) -> Result<(), String>) -> Result<(), String> {
        let bin = self.trash();
        if self.fs.mount_of(p).is_some() { return Err(String::from("this disk has no trash can")); }
        if bin == p || bin.starts_with(&format!("{p}/")) { return Err(String::from("the trash can is in it")); }
        let st = self.fs.stat(c, p).map_err(|e| String::from(e.as_str()))?;
        // In somebody's trash can it would be out of reach for whom it belongs to.
        if st.owner != c.uid { return Err(String::from("it belongs to somebody else")); }
        // Pick the actual destination (including a collision suffix), then
        // check every mutation before making directories or tagging the source.
        let to = self.free_in(c, &bin, &aurafs::split(p).1);
        check(p, true)?;
        self.check_mkdirs(c, &bin, check)?;
        check(&to, true)?;
        self.mkdirs(c, &bin).map_err(|e| String::from(e.as_str()))?;
        // A move may not take anything to a lower level, not even there.
        let level = self.label_of(p);
        if self.label_of(&to) < level { return Err(format!("it is {}, and the trash can is not", mac::name(level))); }
        // The tag first: something in the trash can always says where it was. Elsewhere it means nothing.
        self.quietly(TAG, &[p, TRASHED, p])?;
        let r = self.quietly(MOVE, &[p, &to]);
        if r.is_err() { let _ = self.fs.xattr_set(c, p, TRASHED, None); } else { self.went = to; }
        r
    }

    fn put_back(&mut self, c: &Cred, p: &str, check: &mut dyn FnMut(&str, bool) -> Result<(), String>) -> Result<(), String> {
        let was = if aurafs::split(p).0 == self.trash() { self.fs.xattr_get(c, p, TRASHED).ok().and_then(|v| String::from_utf8(v).ok()) } else { None };
        let was = was.ok_or("where it was is not known")?;
        // The trash operation records an absolute native-root path. A
        // modified tag must not redirect this synchronous move to a foreign
        // mount, where quietly(MOVE) could silently leave a pending job.
        if !was.starts_with('/') { return Err(String::from("where it was is not known")); }
        let was = self.abs(&was);
        if self.fs.mount_of(&was).is_some() { return Err(String::from("the original disk has no trash can")); }
        let (dir, name) = aurafs::split(&was);
        let to = self.free_in(c, &dir, &name);
        if self.fs.mount_of(&to).is_some() { return Err(String::from("the original disk has no trash can")); }
        check(p, true)?;
        self.check_mkdirs(c, &dir, check)?;
        check(&to, true)?;
        self.mkdirs(c, &dir).map_err(|e| String::from(e.as_str()))?;
        self.quietly(MOVE, &[p, &to])?;
        let _ = self.fs.xattr_set(c, &to, TRASHED, None);
        self.went = to;
        Ok(())
    }

    /// Where the last thing went that was put into the trash can or back: under that name there may have been something.
    pub fn file_went(&self) -> String { self.went.clone() }

    pub fn file_work(&mut self) -> Result<Option<FileWork>, String> {
        let me = self.me.uid;
        let Some(i) = self.filework.iter().position(|w| w.who == me) else { return Ok(None) };
        let w = &self.filework[i];
        if w.ended.is_some() { return self.filework.remove(i).ended.unwrap_or(Ok(())).map(|()| None); }
        let Some(k) = self.job_copying(w.job) else { return Ok(None) };
        // The name on its own: where it is, the person knows.
        Ok(Some(FileWork { files: k.files, bytes: k.bytes, of: w.of, at: aurafs::split(&k.at).1 }))
    }

    pub fn file_stop(&mut self) {
        let me = self.me.uid;
        if let Some(n) = self.filework.iter().find(|w| w.who == me && w.ended.is_none()).map(|w| w.job) { self.job_stop(n); }
    }

    /// Work `job` has ended with these lines. If it was for Files, they are for it alone: they name a person's files.
    pub(crate) fn filework_ended(&mut self, job: u32, lines: &mut Vec<String>) {
        let Some(w) = self.filework.iter_mut().find(|w| w.job == job) else { return };
        w.ended = Some(why(lines).map_or(Ok(()), Err));
        lines.clear();
    }
}

/// What went wrong, without the name of the call.
fn why(lines: &[String]) -> Option<String> {
    let l = lines.iter().find(|l| l.starts_with(style::ERR))?;
    let l = style::strip(l);
    Some(String::from(l.split_once(": ").map_or(l.as_str(), |(_, w)| w)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jobs::tests::{done_well, quick};

    #[test]
    fn files_has_work_done_and_learns_how_it_went() {
        let mut s = quick("admin", Access::User(1000));
        for l in ["become alice 1111", "nest ~/Trip", "nest ~/Trip/in", "put ~/Trip/a.txt one", "put ~/Trip/in/b.txt two", "put ~/c.txt three"] { done_well(&s.exec(l).lines); }
        let at = |n: &str| format!("/home/alice/{n}");
        let there = |s: &mut Session<_, _>, p: &str| s.fs.exists(&Cred::KERNEL, p);
        assert_eq!((s.file_do(FileDo::Folder, &at("New Folder"), ""), s.file_work()), (Ok(false), Ok(None)));
        assert_eq!(s.file_do(FileDo::Folder, &at("New Folder"), ""), Err("already exists".into()));
        assert_eq!(s.file_do(FileDo::Folder, "/new", ""), Err("access denied by sphere".into()));
        // A name that is taken is not a folder to put it into, but its own name can be written otherwise.
        assert_eq!(s.file_do(FileDo::Move, &at("c.txt"), &at("New Folder")), Err("there is something with that name already".into()));
        assert_eq!(s.file_do(FileDo::Move, &at("c.txt"), &at("C.txt")), Ok(false));
        assert!(there(&mut s, &at("C.txt")));
        // A folder onto a stick: how far it is, and that it is done.
        assert_eq!(s.file_do(FileDo::Copy, &at("Trip"), "/media/vault/Trip"), Ok(true));
        assert_eq!(s.file_do(FileDo::Remove, &at("C.txt"), ""), Err("something else is being copied or deleted".into()));
        let mut seen = Vec::new();
        while let Some(w) = s.file_work().unwrap() { seen.push((w.files, w.at)); for d in s.jobs_pass() { assert!(d.lines.is_empty()); } }
        assert!(seen.iter().any(|w| w == &(1, "b.txt".into())) && there(&mut s, "/media/vault/Trip/in/b.txt"), "{seen:?}");
        // Stopped.
        assert_eq!(s.file_do(FileDo::Move, &at("Trip"), "/media/vault/again"), Ok(true));
        s.jobs_pass();
        s.file_stop();
        let end = |s: &mut Session<_, _>| loop { match s.file_work() { Ok(Some(_)) => { s.jobs_pass(); } r => break r.map(|_| ()) } };
        assert_eq!((end(&mut s), s.file_work().unwrap().is_none()), (Err("stopped".into()), true));
        assert!(!there(&mut s, "/media/vault/again") && there(&mut s, &at("Trip/in/b.txt")));
        // Deleted with all in it; what cannot go is named, and is said to nobody but who asked.
        s.fs.root.provision_file(&at("Trip/in/z"), 0, Sphere::System, NodeKind::File, b"").unwrap();
        assert_eq!(s.file_do(FileDo::Remove, &at("Trip"), ""), Ok(true));
        while s.jobs_running() > 0 { for d in s.jobs_pass() { assert!(d.lines.is_empty()); } }
        s.exec("become bob 2222");
        assert_eq!(s.file_work(), Ok(None));
        s.exec("become alice 1111");
        assert!(end(&mut s).unwrap_err().ends_with("/in/z: access denied by sphere"));
        s.fs.root.remove(&Cred::KERNEL, &at("Trip/in/z")).unwrap();
        s.file_do(FileDo::Remove, &at("Trip"), "").unwrap();
        assert_eq!((end(&mut s), there(&mut s, &at("Trip"))), (Ok(()), false));
        // Hers goes on while somebody else has something copied; each learns how their own went.
        for l in ["nest ~/Two", "put ~/Two/a.txt one", "put ~/Two/b.txt two"] { done_well(&s.exec(l).lines); }
        assert_eq!(s.file_do(FileDo::Copy, &at("Two"), "/media/vault/Two"), Ok(true));
        done_well(&s.exec("become admin 0000").lines);
        assert_eq!(s.file_do(FileDo::Copy, "/public", "/media/vault/public"), Ok(true));
        done_well(&s.exec("become alice 1111").lines);
        assert!(s.file_work().unwrap().is_some(), "hers is not forgotten");
        done_well(&s.exec("become admin 0000").lines);
        s.file_stop();
        assert_eq!(end(&mut s), Err("stopped".into()));
        done_well(&s.exec("become alice 1111").lines);
        assert_eq!((end(&mut s), there(&mut s, "/media/vault/Two/b.txt")), (Ok(()), true));
        // The home itself is not hers to delete, and stays whole.
        assert_eq!(s.file_do(FileDo::Remove, "/home/alice", ""), Err("access denied by sphere".into()));
        assert!(there(&mut s, &at("C.txt")));
    }

    #[test]
    fn what_is_deleted_can_be_put_back() {
        let mut s = quick("admin", Access::User(1000));
        for l in ["put /public/plan.txt ours", "put /public/admins.txt mine", "owner /public/plan.txt alice", "put /public/codes.txt 1234", "owner /public/codes.txt alice", "label /public/codes.txt internal", "clearance alice internal", "become alice 1111",
            "nest ~/Trip", "put ~/Trip/a.txt one", "put ~/a.txt two", "nest ~/Old", "put ~/Old/a.txt three", "tag ~/a.txt user.colour green"] { done_well(&s.exec(l).lines); }
        let at = |n: &str| format!("/home/alice/{n}");
        let bin = |n: &str| at(&format!("Library/Trash/{n}"));
        let text = |s: &mut Session<_, _>, p: &str| s.fs.read_file(&Cred::KERNEL, p).ok().map(|b| String::from_utf8(b).unwrap());
        // Two of one name; a folder goes as it is; the ending stays the ending.
        for p in [at("a.txt"), at("Old/a.txt"), at("Trip"), "/public/plan.txt".into()] { assert_eq!(s.file_do(FileDo::Trash, &p, ""), Ok(false), "{p}"); }
        assert_eq!(s.file_went(), bin("plan.txt"));
        // (Two of one name: it says where each went.)
        let c = s.cred();
        let mut names: Vec<String> = s.fs.list(&c, &bin("")).unwrap().into_iter().map(|e| e.name).collect();
        names.sort();
        assert_eq!(names, ["Trip", "a 2.txt", "a.txt", "plan.txt"]);
        assert!(text(&mut s, &bin("Trip/a.txt")).is_some() && text(&mut s, &at("a.txt")).is_none());
        // What was public is in a home now, so encrypted. It is not found any more.
        let st = s.fs.stat(&c, &bin("plan.txt")).unwrap();
        assert_eq!((st.sphere, st.owner), (Sphere::Private, 1000));
        assert!(Provider::search(&mut s, "plan", 9).iter().all(|f| !f.path.contains("Trash")));
        // Back, where the folder it was in is gone, and where the name is taken by now.
        s.fs.remove(&c, &at("Old")).unwrap();
        done_well(&s.exec("put ~/a.txt new").lines);
        for n in ["a.txt", "a 2.txt", "plan.txt"] { assert_eq!(s.file_do(FileDo::PutBack, &bin(n), ""), Ok(false), "{n}"); if n == "a.txt" { assert_eq!(s.file_went(), at("a 2.txt")); } }
        assert_eq!((text(&mut s, &at("a.txt")), text(&mut s, &at("a 2.txt")), text(&mut s, &at("Old/a.txt"))), (Some("new\n".into()), Some("two\n".into()), Some("three\n".into())));
        assert_eq!(s.fs.stat(&c, "/public/plan.txt").unwrap().sphere, Sphere::Public);
        assert_eq!(s.fs.attrs(&c, &at("a 2.txt")).unwrap().xattrs.iter().map(|x| x.0.as_str()).collect::<Vec<_>>(), ["user.colour"]);
        // Taken out by hand it forgets where it was, and what is not in the trash can is not put back.
        assert_eq!(s.file_do(FileDo::Move, &bin("Trip"), &at("Trip")), Ok(false));
        assert!(s.fs.attrs(&c, &at("Trip")).unwrap().xattrs.is_empty());
        assert_eq!(s.file_do(FileDo::PutBack, &at("Trip"), ""), Err("where it was is not known".into()));
        // What has no place there is left alone.
        done_well(&s.exec("put /media/vault/x.txt y").lines);
        for (p, e) in [("/media/vault/x.txt", "this disk has no trash can"), ("/public/codes.txt", "it is internal, and the trash can is not"), ("/public/admins.txt", "it belongs to somebody else"), ("/home/alice/Library", "the trash can is in it"), ("/home/alice/none", "no such file or folder")] {
            assert_eq!(s.file_do(FileDo::Trash, p, ""), Err(e.into()), "{p}");
        }
        assert_eq!(s.file_do(FileDo::Trash, "/home/alice", ""), Err("the trash can is in it".into()));
        assert!(s.fs.attrs(&c, "/public/admins.txt").unwrap().xattrs.is_empty());
    }

    #[test]
    fn desktop_write_policy_covers_first_slice_and_native_tree_rename() {
        let mut s = quick("admin", Access::User(1000));
        for line in ["become alice 1111", "nest ~/Trip", "put ~/Trip/a.txt one"] { done_well(&s.exec(line).lines); }
        let source = "/home/alice/Trip";
        let child = "/home/alice/Trip/a.txt";
        let deny = String::from("locked");
        // A native subtree rename or removal must respect a locked child,
        // and a foreign copy must not create anything before checking its destination.
        for (what, target, blocked) in [(FileDo::Move, "/home/alice/Other", source), (FileDo::Remove, "", source), (FileDo::Copy, "/media/vault/Trip", "/media/vault/Trip")] {
            assert_eq!(s.file_do_checked(what, source, target, &mut |path, tree|
                if path == blocked && tree { Err(deny.clone()) } else { Ok(()) }), Err(deny.clone()));
            assert!(s.fs.exists(&Cred::KERNEL, child));
            assert!(!s.fs.exists(&Cred::KERNEL, "/home/alice/Other"));
            assert!(!s.fs.exists(&Cred::KERNEL, "/media/vault/Trip"));
            assert_eq!(s.jobs_running(), 0);
        }
    }

    #[test]
    fn desktop_trash_checks_actual_collision_destination_and_tag_before_mutation() {
        let mut s = quick("admin", Access::User(1000));
        for line in ["become alice 1111", "put ~/a.txt one", "nest ~/Old", "put ~/Old/a.txt two"] { done_well(&s.exec(line).lines); }
        assert_eq!(s.file_do(FileDo::Trash, "/home/alice/a.txt", ""), Ok(false));
        let source = "/home/alice/Old/a.txt";
        let target = "/home/alice/Library/Trash/a 2.txt";
        assert_eq!(s.file_do_checked(FileDo::Trash, source, "", &mut |path, tree|
            if path == target && tree { Err("locked".into()) } else { Ok(()) }), Err("locked".into()));
        assert!(s.fs.exists(&Cred::KERNEL, source));
        assert!(!s.fs.exists(&Cred::KERNEL, target));
        assert!(s.fs.xattr_get(&Cred::KERNEL, source, TRASHED).is_err());
    }

    #[test]
    fn desktop_restore_checks_recreated_parent_and_chosen_destination() {
        let mut s = quick("admin", Access::User(1000));
        for line in ["become alice 1111", "nest ~/Old", "put ~/Old/a.txt one"] { done_well(&s.exec(line).lines); }
        let source = "/home/alice/Library/Trash/a.txt";
        let dir = "/home/alice/Old";
        assert_eq!(s.file_do(FileDo::Trash, "/home/alice/Old/a.txt", ""), Ok(false));
        s.fs.remove(&Cred::KERNEL, dir).unwrap();
        assert_eq!(s.file_do_checked(FileDo::PutBack, source, "", &mut |path, tree|
            if path == dir && !tree { Err("locked parent".into()) } else { Ok(()) }), Err("locked parent".into()));
        assert!(!s.fs.exists(&Cred::KERNEL, dir));
        assert!(s.fs.exists(&Cred::KERNEL, source));
        for line in ["nest ~/Old", "put ~/Old/a.txt new"] { done_well(&s.exec(line).lines); }
        let to = "/home/alice/Old/a 2.txt";
        assert_eq!(s.file_do_checked(FileDo::PutBack, source, "", &mut |path, tree|
            if path == to && tree { Err("locked destination".into()) } else { Ok(()) }), Err("locked destination".into()));
        assert!(s.fs.exists(&Cred::KERNEL, source));
        assert!(!s.fs.exists(&Cred::KERNEL, to));
        assert!(s.fs.xattr_get(&Cred::KERNEL, source, TRASHED).is_ok());
    }

    #[test]
    fn modified_trash_origin_cannot_start_untracked_cross_volume_restore() {
        let mut s = quick("admin", Access::User(1000));
        for line in ["become alice 1111", "put ~/a.txt one"] { done_well(&s.exec(line).lines); }
        let source = "/home/alice/Library/Trash/a.txt";
        assert_eq!(s.file_do(FileDo::Trash, "/home/alice/a.txt", ""), Ok(false));
        let c = s.cred();
        s.fs.xattr_set(&c, source, TRASHED, Some(b"/media/vault/a.txt")).unwrap();
        assert!(s.file_do(FileDo::PutBack, source, "").is_err());
        assert!(s.fs.exists(&Cred::KERNEL, source));
        assert!(!s.fs.exists(&Cred::KERNEL, "/media/vault/a.txt"));
        assert_eq!(s.jobs_running(), 0);
    }

    #[test]
    fn labels_hold_when_a_folder_is_deleted() {
        let mut s = quick("admin", Access::Everyone);
        for l in ["nest /public/kit", "put /public/kit/codes.txt 1234", "owner /public/kit alice", "label /public/kit/codes.txt secret", "become alice 1111"] { done_well(&s.exec(l).lines); }
        assert!(style::strip(&s.exec("drop /public/kit").lines[0]).contains("`drop /public/kit all` deletes it with all in it"));
        assert!(style::strip(&s.exec("drop /public/kit now").lines[0]).contains("usage: drop <path> [all]"));
        assert!(style::strip(&s.exec("drop /public/kit all").lines[0]).contains("codes.txt is secret; your clearance is public"));
        assert!(s.fs.exists(&Cred::KERNEL, "/public/kit/codes.txt"));
        s.exec("become admin 0000");
        for l in ["label /public/kit/codes.txt -", "become alice 1111", "drop /public/kit all"] { s.exec(l); }
        assert!(!s.fs.exists(&Cred::KERNEL, "/public/kit"));
    }
}
