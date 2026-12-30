//! Long work in small steps: copies, moves to another volume, deleting folders, backups, restoring and checking them,
//! reading all files, and giving old ones their checksums. The call that asks
//! for it does the first of them and, if that was not all, answers with `Run::later`; the rest is done by `jobs_pass`,
//! which the host calls again and again, and which gives the call's lines at the end. So a long copy holds up the
//! program that waits for it and nobody else.
use crate::*;
use alloc::boxed::Box;

/// How long one pass goes on. (The time comes in steps of 10 ms.)
const SLICE_MS: u64 = 20;

pub(crate) enum Work { Copy(vfs::Copying), Backup(Box<backup::Running>), Restore(Box<backup::Restore>), Verify(Box<backup::Verify>), Read(Box<Reading>), Upgrade(aurafs::Summing), Salvage(aurafs::Salvage, String, (u32, u64)) }

/// `check files`: what is read, and how many blocks had been put right before.
pub(crate) struct Reading { all: vfs::Reading, healed: u32 }

pub(crate) struct Job {
    n: u32,
    name: String,
    c: Cred,
    pub(crate) work: Work,
    lines: Vec<String>,
    /// Who did what, for the audit log once it is known how it ended.
    audit: Option<(String, String)>,
    /// Why it is ending before it is done.
    pub(crate) stop: Option<String>,
}

/// Work that has ended, and what there is to say.
pub struct Done { pub job: u32, pub name: String, pub lines: Vec<String> }

impl<D: BlockDevice, H: Host> Session<D, H> {
    pub(crate) fn job_start(&mut self, name: &str, work: jobs::Work, r: &mut Run) {
        self.job_no = self.job_no.wrapping_add(1).max(1);
        let n = self.job_no;
        self.jobs.push(Job { n, name: String::from(name), c: self.cred(), work, lines: core::mem::take(&mut r.lines), audit: None, stop: None });
        let until = self.host.uptime_ms() + SLICE_MS;
        loop {
            if let Some(d) = self.job_once(self.jobs.len() - 1, &mut |_, _| None) { r.lines = d.lines; return; }
            if self.host.uptime_ms() >= until { r.later = Some(n); return; }
        }
    }
    pub(crate) fn job_audit(&mut self, n: u32, who: String, what: String) { if let Some(j) = self.jobs.iter_mut().find(|j| j.n == n) { j.audit = Some((who, what)); } }

    /// Some of the work that is going on, all of it in turns. What ended.
    pub fn jobs_pass(&mut self) -> Vec<Done> { self.jobs_pass_checked(&mut |_, _| None) }

    /// Kernel file-service jobs may have acquired new exclusive locks since
    /// the preceding slice. Ask the host for the actual job/path before writes.
    /// The first slice is covered by the kernel's synchronous preflight.
    pub fn jobs_pass_checked(&mut self, blocked: &mut dyn FnMut(u32, &str) -> Option<String>) -> Vec<Done> {
        let mut done = Vec::new();
        let until = self.host.uptime_ms() + SLICE_MS;
        let mut i = 0;
        while !self.jobs.is_empty() {
            i %= self.jobs.len();
            match self.job_once(i, blocked) { Some(d) => done.push(d), None => i += 1 }
            if self.host.uptime_ms() >= until { break; }
        }
        done
    }
    /// All of work `n` that is left.
    pub(crate) fn job_through(&mut self, n: u32) -> Vec<String> {
        while let Some(i) = self.jobs.iter().position(|j| j.n == n) { if let Some(d) = self.job_once(i, &mut |_, _| None) { return d.lines; } }
        Vec::new()
    }
    /// Ends it as soon as what is there of it is removed.
    pub fn job_stop(&mut self, n: u32) { if let Some(j) = self.jobs.iter_mut().find(|j| j.n == n) { j.stop.get_or_insert(String::from("stopped")); } }
    /// Ends all of person `uid`, and waits until what is there of it is removed. (Not a backup: it is everybody's.)
    pub fn end_work_of(&mut self, uid: u32) {
        while let Some(j) = self.jobs.iter_mut().find(|j| j.c.uid == uid && !matches!(j.work, Work::Backup(_))) {
            j.stop.get_or_insert(String::from("signed out"));
            let n = j.n;
            self.job_through(n);
        }
        self.filework.retain(|w| w.who != uid);
    }
    pub fn jobs_running(&self) -> usize { self.jobs.len() }

    /// How far copying, moving or deleting is.
    pub(crate) fn job_copying(&self, n: u32) -> Option<&vfs::Copying> { self.jobs.iter().find(|j| j.n == n).and_then(|j| match &j.work { Work::Copy(k) => Some(k), _ => None }) }

    /// One step of the job in place `i`.
    fn job_once(&mut self, i: usize, blocked: &mut dyn FnMut(u32, &str) -> Option<String>) -> Option<Done> {
        let mut j = self.jobs.remove(i);
        let n = j.n;
        let end = match &mut j.work {
            Work::Copy(k) => self.copy_step(&j.c, k, &mut j.stop, &mut |p| blocked(n, p)),
            Work::Backup(b) => self.backup_step(b, j.stop.as_deref(), &mut |p| blocked(n, p)),
            Work::Restore(b) => self.restore_step(b, j.stop.as_deref(), &mut |p| blocked(n, p)),
            Work::Verify(b) => self.verify_step(b, j.stop.as_deref()),
            Work::Read(k) => self.read_step(&j.c, k, j.stop.as_deref()),
            Work::Upgrade(k) => {
                let conflict = blocked(n, "/");
                self.upgrade_step(k, conflict.as_deref().or(j.stop.as_deref()))
            }
            Work::Salvage(k, path, origin) => self.salvage_step(k, path, *origin, &j.c, j.stop.as_deref(), &mut |p| blocked(n, p)),
        };
        let Some(end) = end else { self.jobs.insert(i, j); return None };
        match end { Ok(Some(l)) => j.lines.push(format!("{}{}", style::OK, l)), Ok(None) => {} Err(all) => for l in all { j.lines.push(err(&j.name, l)); } }
        if let Some((who, what)) = &j.audit { self.audit_done(who, what, &j.lines); }
        self.filework_ended(j.n, &mut j.lines);
        Some(Done { job: j.n, name: j.name, lines: j.lines })
    }

    fn copy_step(&mut self, c: &Cred, k: &mut vfs::Copying, stop: &mut Option<String>, blocked: &mut dyn FnMut(&str) -> Option<String>) -> Option<Result<Option<String>, Vec<String>>> {
        // Of a folder each file: it can have a label of its own. (Deleting one takes the clearance only.)
        if stop.is_none() { if let Some((f, t)) = k.next().or(k.removes().map(|p| (p, p))).map(|(f, t)| (String::from(f), String::from(t))) { *stop = self.mac_carry(c, &f, &t); } }
        if stop.is_some() { k.fail(&mut self.fs, FsError::Denied); }
        let r = k.step_checked(&mut self.fs, &mut |path| match blocked(path) {
            Some(why) => { stop.get_or_insert(why); Err(FsError::Busy) }
            None => Ok(()),
        });
        if r == Ok(false) { return None; }
        self.index_dirty = true;
        Some(match r {
            Err(e) => Err(alloc::vec![match stop.take() { Some(why) => why, None if k.conflicted() => String::from("source or destination changed; retry after inspecting retained copies"), None if k.many() => format!("{}: {}", self.pretty(&k.at), e.as_str()), None => String::from(e.as_str()) }]),
            _ => Ok(None),
        })
    }

    /// `check files [folder]`: reads all the caller may read there, and says what is damaged.
    pub(crate) fn check_files(&mut self, name: &str, path: &str, r: &mut Run) {
        let (c, p) = (self.cred(), self.abs(path));
        let all = match vfs::Reading::below(&mut self.fs, &c, &p) { Ok(k) => k, Err(e) => { r.lines.push(err(name, e.as_str())); return; } };
        // From the disk, not from memory. (Everybody's next reads take longer for it.)
        if c.admin && self.fs.sync_all().is_ok() { self.fs.root.device_as_it_is().drop_cache(); }
        let healed = self.fs.root.healed();
        self.job_start(name, Work::Read(Box::new(Reading { all, healed })), r);
    }
    fn read_step(&mut self, c: &Cred, k: &mut Reading, stop: Option<&str>) -> Option<Result<Option<String>, Vec<String>>> {
        // (What is above the caller's clearance is not named either.)
        if let Some(p) = k.all.next().map(String::from) { if !self.mac_allows(c, &p, false) { k.all.skip(); } }
        if stop.is_none() && !k.all.step(&mut self.fs) { return None; }
        k.all.stop(&mut self.fs);
        let (all, mut lines) = (&k.all, Vec::new());
        const SHOWN: usize = 20;
        for (p, e) in all.bad.iter().take(SHOWN) { lines.push(format!("{}: {}", self.pretty(p), e.as_str())); }
        if all.bad.len() > SHOWN { lines.push(format!("and {} more", all.bad.len() - SHOWN)); }
        if !all.bad.is_empty() { installed::forget(&mut self.fs.root); }
        if !all.bad.is_empty() && self.backup.configured() { lines.push(String::from("a backup may have them as they were: `backup restore <file>`")); }
        if all.bad.iter().any(|(_, e)| *e == FsError::Corrupt) { lines.push(String::from("`check salvage <file>` makes one readable, with zeros for what is lost")); }
        let mut read = format!("{} file(s) read, {}", all.files, human(all.bytes));
        if all.locked > 0 { read.push_str(&format!("; {} encrypted one(s) of people who are not signed in were not", all.locked)); }
        let healed = self.fs.root.healed().saturating_sub(k.healed);
        if healed > 0 { read.push_str(&format!("; {healed} block(s) with one wrong bit put right")); }
        let older = self.fs.root.without_sums();
        if older > 0 { read.push_str(&format!("; {older} file(s) from before have no checksums (`disk upgrade` adds them)")); }
        else if !self.fs.root.sums_files() { read.push_str("; this disk has no checksums for what is in files (`disk upgrade` adds them)"); }
        if let Some(why) = stop { lines.push(format!("{why} after {read}")); }
        else if !lines.is_empty() { lines.push(read); }
        else { return Some(Ok(Some(if all.files > 0 { format!("{read}; nothing is damaged") } else { read }))); }
        Some(Err(lines))
    }

    /// `check salvage <file>`: a damaged file can be read again, with zeros for what is lost.
    pub(crate) fn check_salvage(&mut self, name: &str, path: &str, r: &mut Run) {
        let (c, p) = (self.cred(), self.abs(path));
        if !self.mac_allows(&c, &p, true) { r.lines.push(err(name, "above your clearance")); return; }
        if self.fs.mount_of(&p).is_some() { r.lines.push(err(name, "only files on the system disk can be salvaged, and not those sealed as one before `disk upgrade`")); return; }
        if self.fs.writable_mapping_tree(&p) { r.lines.push(err(name, "the file is mapped")); return; }
        let origin = match self.fs.stat(&c, &p) {
            Ok(st) => (st.ino, st.ctime),
            Err(e) => { r.lines.push(err(name, e.as_str())); return; }
        };
        match self.fs.salvage(&c, &p, 0) {
            Ok(k) => self.job_start(name, Work::Salvage(k, p, origin), r),
            Err(FsError::Unsupported) => r.lines.push(err(name, "only files on the system disk can be salvaged, and not those sealed as one before `disk upgrade`")),
            Err(e) => r.lines.push(err(name, e.as_str())),
        }
    }
    fn salvage_step(&mut self, k: &mut aurafs::Salvage, path: &str, origin: (u32, u64), c: &Cred, stop: Option<&str>, blocked: &mut dyn FnMut(&str) -> Option<String>) -> Option<Result<Option<String>, Vec<String>>> {
        // AuraFS publishes salvage to the original inode. Recheck that the
        // pathname still reaches that file rather than a renamed replacement.
        let conflict = blocked(path).or_else(|| {
            (!k.still_there(&mut self.fs.root)).then(|| String::from("the file was changed meanwhile"))
        }).or_else(|| {
            (!self.fs.stat(c, path).is_ok_and(|st| (st.ino, st.ctime) == origin)
                || self.fs.mount_of(path).is_some() || !self.mac_allows(c, path, true))
                .then(|| String::from("the target changed or is no longer accessible"))
        }).or_else(|| {
            (self.fs.writable_mapping_tree(path) || self.fs.cache.is_some_and(|pc| pc.holds(path)))
                .then(|| String::from("the target is mapped"))
        });
        if let Some(why) = conflict.as_deref().or(stop) { self.fs.root.salvage_stop(k); return Some(Err(alloc::vec![format!("{why}; the file is as it was")])); }
        match self.fs.root.salvage_step(k) {
            Ok(false) => None,
            Ok(true) if k.lost == 0 => Some(Ok(Some(String::from("nothing in it is damaged; it stays as it is")))),
            Ok(true) => Some(Ok(Some(format!("it can be read again; {} of {} bytes were lost and are zeros now", k.lost, k.size)))),
            Err(e) => Some(Err(alloc::vec![String::from(e.as_str())])),
        }
    }

    /// `disk upgrade`: the system disk gets the newer format, and all its files their checksums.
    pub(crate) fn disk_upgrade(&mut self, name: &str, r: &mut Run) {
        let c = self.cred();
        if self.fs.root.sums_files() && self.fs.root.without_sums() == 0 { r.lines.push(format!("{}this disk has the newest format, and all files have their checksums", style::OK)); return; }
        if self.jobs.iter().any(|j| matches!(j.work, Work::Upgrade(_))) { r.lines.push(err(name, "the disk is being upgraded already")); return; }
        if !c.admin { r.lines.push(err(name, "only the admin can upgrade the disk")); return; }
        if self.fs.writable_mapping_tree("/") || self.fs.cache.is_some_and(|pc| pc.holds_tree("/")) || self.fs.root.held().0 != 0 || self.fs.root.being_written() != 0 {
            r.lines.push(err(name, "the disk has mapped, held or staged files; retry when they are released")); return;
        }
        let was = self.fs.root.version();
        match self.fs.root.upgrade(&c) {
            Ok(()) => {
                if self.fs.root.version() != was {
                    self.audit(None, &format!("the system disk was upgraded from format {} to {}", was, self.fs.root.version()));
                    r.lines.push(format!("{}  older systems cannot open this disk from now on", style::DIM));
                }
                self.job_start(name, Work::Upgrade(Default::default()), r);
            }
            Err(FsError::Denied) => r.lines.push(err(name, "only the admin can upgrade the disk")),
            Err(FsError::Unsupported) => r.lines.push(err(name, &format!("a disk of format {was} cannot be upgraded"))),
            Err(e) => r.lines.push(err(name, e.as_str())),
        }
    }
    fn upgrade_step(&mut self, k: &mut aurafs::Summing, stop: Option<&str>) -> Option<Result<Option<String>, Vec<String>>> {
        // Mapping admission may have occurred between checksum rewrite slices.
        // The job's own held snapshot is not itself a reason to stop.
        let mapped = self.fs.writable_mapping_tree("/") || self.fs.cache.is_some_and(|pc| pc.holds_tree("/"));
        if let Some(why) = stop.or(mapped.then_some("the disk has mapped files")) {
            self.fs.root.sum_stop(k);
            return Some(Err(alloc::vec![format!("{} after {} file(s); `disk upgrade` goes on with the rest", why, k.done)]));
        }
        match self.fs.root.sum_step(k) {
            Ok(false) => None,
            Ok(true) if k.left == 0 => Some(Ok(Some(format!("upgraded; {} file(s) have checksums now", k.done)))),
            Ok(true) => Some(Err(alloc::vec![format!("{} file(s) have checksums now; {} not, being damaged or too long for the free space", k.done, k.left)])),
            Err(e) => Some(Err(alloc::vec![String::from(e.as_str())])),
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use aurafs::RamDisk;
    use vfs::{fat::Fat, MemDisk};
    extern crate std;

    /// Its clock goes on so fast that no more than one step fits into a pass.
    pub(crate) struct Quick { ms: std::cell::Cell<u64>, pub(crate) epoch: u64 }
    impl Quick { pub(crate) fn at(epoch: u64) -> Quick { Quick { ms: std::cell::Cell::new(0), epoch } } }
    impl Host for Quick {
        fn uptime_ms(&self) -> u64 { self.ms.set(self.ms.get() + SLICE_MS); self.ms.get() }
        fn epoch(&self) -> u64 { self.epoch }
        fn clock_text(&self) -> String { String::new() }
        fn mem(&self) -> MemInfo { MemInfo { heap_used: 0, heap_total: 0, phys: 0 } }
        fn sys(&self) -> Vec<(String, String)> { Vec::new() }
        fn boot_log(&self) -> Vec<String> { Vec::new() }
    }
    pub(crate) fn quick(user: &str, stick: Access) -> Session<RamDisk, Quick> {
        users::set_cost(aurora_crypto::kdf::Cost { m_kib: 64, t: 1, p: 1 });
        let mut fs = AuraFs::format(RamDisk::new(4096), "Aurora Disk", 1, 1).unwrap();
        seed::populate_fixture(&mut fs).unwrap();
        let mut s = Session::new(fs, Quick { ms: std::cell::Cell::new(0), epoch: 1_800_000_000 }, user);
        s.strict_surface = false;
        s.fixtures = true;
        let v = Fat::mount(MemDisk(vfs::fat::floppy_image("VAULT", 0xBACC_0002)), false).unwrap();
        assert_eq!(s.fs.mount(Box::new(v), "usb0", false, stick), "vault");
        s.mounts_changed();
        s
    }
    pub(crate) fn text(l: &[String]) -> String { l.iter().map(|l| style::strip(l)).collect::<Vec<_>>().join("\n") }
    pub(crate) fn done_well(l: &[String]) { assert!(!l.iter().any(|l| l.starts_with(style::ERR)), "{}", text(l)); }
    /// The call as a program makes it, and all passes until it is answered.
    fn call(s: &mut Session<RamDisk, Quick>, id: u8, a: &[&str]) -> (usize, String) {
        let r = s.call(id, a);
        let Some(n) = r.later else { return (0, text(&r.lines)) };
        assert!(r.lines.is_empty());
        for passes in 1.. {
            if let Some(d) = s.jobs_pass().into_iter().find(|d| d.job == n) { return (passes, text(&d.lines)); }
        }
        unreachable!()
    }

    #[test]
    fn long_calls_go_on_while_others_are_answered() {
        let mut s = quick("admin", Access::User(1000));
        for l in ["become alice 1111", "nest ~/Trip", "nest ~/Trip/in", "put ~/Trip/a.txt one", "put ~/Trip/in/b.txt two"] { done_well(&s.exec(l).lines); }
        let r = s.call(DUP, &["/home/alice/Trip", "/media/vault"]);
        let n = r.later.expect("it goes on");
        assert!(r.lines.is_empty() && s.jobs_running() == 1);
        // Another call in between, a second copy, and a line in a log; all is done, each with its own answer.
        assert_eq!(text(&s.call(READ, &["/home/alice/Trip/a.txt"]).lines), "one");
        let m = s.call(DUP, &["/home/alice/Trip/in", "/home/alice/other"]).later.unwrap();
        let mut done = Vec::new();
        while s.jobs_running() > 0 { s.fs.root.log("/var/log/some.log", b"a line\n").unwrap(); done.extend(s.jobs_pass()); }
        assert!(done.len() == 2 && done.iter().all(|d| d.lines.is_empty() && (d.job == n || d.job == m)), "{:?}", done.iter().map(|d| text(&d.lines)).collect::<Vec<_>>());
        assert_eq!((text(&s.exec("read /media/vault/Trip/in/b.txt").lines), text(&s.exec("read ~/other/b.txt").lines)), ("two".into(), "two".into()));
        // Stopped: nothing of it stays, and it says so.
        let n = s.call(MOVE, &["/home/alice/Trip", "/media/vault/again"]).later.unwrap();
        for _ in 0..2 { assert!(s.jobs_pass().is_empty()); }
        assert!(s.fs.exists(&Cred::KERNEL, "/media/vault/again"));
        s.job_stop(n);
        let d = loop { if let Some(d) = s.jobs_pass().pop() { break d; } };
        assert_eq!(text(&d.lines), "move: stopped");
        assert!(!s.fs.exists(&Cred::KERNEL, "/media/vault/again") && s.fs.exists(&Cred::KERNEL, "/home/alice/Trip/in/b.txt"));
        // Who signs out: theirs ends at once, others' goes on.
        let mine = s.call(DUP, &["/home/alice/Trip", "/media/vault/half"]).later.unwrap();
        done_well(&s.exec("become admin 0000").lines);
        let other = s.call(DUP, &["/home/alice/Trip", "/public/whole"]).later.unwrap();
        s.end_work_of(1000);
        assert!(s.jobs_running() == 1 && !s.fs.exists(&Cred::KERNEL, "/media/vault/half") && mine != other);
        let d = loop { if let Some(d) = s.jobs_pass().pop() { break d; } };
        assert_eq!((d.job, text(&d.lines), text(&s.exec("read /public/whole/in/b.txt").lines)), (other, String::new(), "two".into()));
        done_well(&s.exec("become alice 1111").lines);
        // What fails deeper in a folder is named.
        s.fs.root.provision_file("/home/alice/Trip/in/b2.txt", 0, Sphere::System, NodeKind::File, b"").unwrap();
        let (passes, t) = call(&mut s, MOVE, &["/home/alice/Trip", "/media/vault/again"]);
        assert!(passes > 5 && t.contains("b2.txt: access denied") && s.fs.exists(&Cred::KERNEL, "/media/vault/again/in/b.txt"), "{t}");
    }


    #[test]
    fn move_rechecks_source_clearance_after_copy_before_removing() {
        let mut s = quick("admin", Access::User(1000));
        done_well(&s.exec("become alice 1111").lines);
        let c = s.cred();
        let source = "/home/alice/move-clearance.txt";
        let target = "/media/vault/move-clearance.txt";
        s.fs.write_file(&c, source, b"original", false).unwrap();
        assert_eq!(s.clearance(&c), 0);
        let n = s.call(MOVE, &[source, target]).later.expect("move proceeds in steps");
        for _ in 0..8 {
            if s.job_copying(n).and_then(|j| j.removes()) == Some(source) { break; }
            assert!(s.jobs_pass().is_empty(), "move ended before checking its source removal");
        }
        assert_eq!(s.job_copying(n).and_then(|j| j.removes()), Some(source));
        assert_eq!(s.fs.read_file(&c, target).unwrap(), b"original");
        // An administrative change between copying and source deletion.
        s.fs.root.xattr_set(&Cred::KERNEL, source, crate::mac::LABEL, Some(b"secret")).unwrap();
        assert_eq!(s.label_of(source), 3);
        let done = s.jobs_pass().into_iter().find(|d| d.job == n).expect("move stops at denial");
        assert!(text(&done.lines).contains("your clearance is public"), "{}", text(&done.lines));
        assert_eq!(s.fs.read_file(&Cred::KERNEL, source).unwrap(), b"original");
        assert_eq!(s.fs.read_file(&c, target).unwrap(), b"original");
    }

    #[test]
    fn resumed_move_rechecks_job_owners_locks_before_source_deletion() {
        let mut s = quick("admin", Access::User(1000));
        done_well(&s.exec("become alice 1111").lines);
        let c = s.cred();
        let source = "/home/alice/move-locked.txt";
        let target = "/media/vault/move-locked.txt";
        s.fs.write_file(&c, source, b"original", false).unwrap();
        let n = s.call(MOVE, &[source, target]).later.expect("move proceeds in steps");
        for _ in 0..8 {
            if s.job_copying(n).and_then(|j| j.removes()) == Some(source) { break; }
            assert!(s.jobs_pass().is_empty());
        }
        assert_eq!(s.job_copying(n).and_then(|j| j.removes()), Some(source));
        let done = s.jobs_pass_checked(&mut |job, path| {
            assert_eq!(job, n);
            (path == source).then(|| String::from("locked by process 99"))
        }).into_iter().find(|d| d.job == n).expect("move stops at lock");
        assert!(text(&done.lines).contains("locked by process 99"), "{}", text(&done.lines));
        assert_eq!(s.fs.read_file(&c, source).unwrap(), b"original");
        assert_eq!(s.fs.read_file(&c, target).unwrap(), b"original");
    }

    /// Every file is read, those that are damaged are named, and only to people who may read them.
    #[test]
    fn damaged_files_are_found_and_named() {
        let mut s = quick("admin", Access::Everyone);
        let long: Vec<u8> = (0..1_500_000u32).map(|i| (i / 5) as u8 ^ (i >> 11) as u8).collect();
        for (p, b) in [("/public/long", &long[..]), ("/public/short", b"a short file with some words in it"), ("/public/more", b"another one of a few words")] { s.fs.root.provision_file(p, 1000, Sphere::Public, NodeKind::File, b).unwrap(); }
        s.exec("backup to vault correct-horse-battery");
        s.exec("become alice 1111");
        s.exec("put ~/own only the one who wrote this reads it");
        s.exec("become admin 0000");
        let (passes, t) = call(&mut s, CHECK, &["files"]);
        assert!(passes > 10 && t.contains("file(s) read, ") && t.ends_with("; nothing is damaged") && !t.contains("sign"), "{t}");
        // One bit of one file, and more of two others.
        let find = |s: &mut Session<RamDisk, Quick>, what: &[u8]| s.fs.root.device().data.windows(what.len()).rposition(|w| w == what).unwrap();
        let (a, b, c) = (find(&mut s, b"some words"), find(&mut s, &long[900_000..900_040]), find(&mut s, b"another one"));
        let d = &mut s.fs.root.device().data;
        d[a] ^= 8;
        d[b..b + 30].fill(0);
        d[c..c + 5].fill(0);
        let (_, t) = call(&mut s, CHECK, &["files"]);
        assert!(["/public/long: damaged: it is not what was written there", "/public/more: damaged", "a backup may have them as they were", "; 1 block(s) with one wrong bit put right"].iter().all(|w| t.contains(w)), "{t}");
        assert!(!t.contains("/public/short") && text(&s.exec("read /public/short").lines).contains("some words"));
        // One folder only, and another disk only when it is named.
        let (t, u) = (call(&mut s, CHECK, &["files", "/public"]).1, call(&mut s, CHECK, &["files", "/home"]).1);
        assert!(t.lines().count() == 5 && u.contains("nothing is damaged"), "{t}\n{u}");
        assert!(call(&mut s, CHECK, &["files", "/media/vault"]).1.contains("nothing is damaged") && call(&mut s, CHECK, &["files", "/nowhere"]).1.contains("no such file"));
        // Someone else learns of what they may read, and what they are not cleared for is not named.
        s.exec("become bob 2222");
        let t = call(&mut s, CHECK, &["files"]).1;
        assert!(t.contains("/public/long: damaged") && !t.contains("alice"), "{t}");
        s.exec("become admin 0000");
        s.exec("label /public/long secret");
        s.exec("become bob 2222");
        let t = call(&mut s, CHECK, &["files"]).1;
        assert!(t.contains("/public/more: damaged") && !t.contains("/public/long"), "{t}");
        // One of them made readable: by whom it belongs to, or the administrator.
        assert!(call(&mut s, CHECK, &["salvage", "/public/more"]).1.contains("access denied") && call(&mut s, CHECK, &["salvage", "/public/long"]).1.contains("clearance"));
        s.exec("become admin 0000");
        // A lock acquired after the initial slice aborts salvage without
        // publishing the new version or leaking the held/staged data.
        let n = s.call(CHECK, &["salvage", "/public/long"]).later.unwrap();
        let d = s.jobs_pass_checked(&mut |job, path| {
            assert_eq!(job, n);
            assert_eq!(path, "/public/long");
            Some(String::from("locked by process 99"))
        }).into_iter().find(|d| d.job == n).expect("salvage stops at lock");
        assert!(text(&d.lines).contains("locked by process 99"));
        assert_eq!(s.fs.read_file(&Cred::KERNEL, "/public/long"), Err(FsError::Corrupt));
        assert_eq!(s.fs.root.held(), (0, 0));

        // Renamed away and back it is the file that it was, and it goes on.
        let n = s.call(CHECK, &["salvage", "/public/long"]).later.unwrap();
        let before = s.fs.stat(&Cred::KERNEL, "/public/long").unwrap();
        s.fs.rename(&Cred::KERNEL, "/public/long", "/public/long-away").unwrap();
        s.fs.rename(&Cred::KERNEL, "/public/long-away", "/public/long").unwrap();
        let after = s.fs.stat(&Cred::KERNEL, "/public/long").unwrap();
        assert_eq!((before.ino, before.ctime), (after.ino, after.ctime));
        s.fs.write_file(&Cred::KERNEL, "/public/unrelated", b"new", false).unwrap();
        assert!(s.jobs_pass().is_empty());
        // Under another name it is not what was asked for.
        s.fs.rename(&Cred::KERNEL, "/public/long", "/public/long-away").unwrap();
        let d = s.jobs_pass().into_iter().find(|d| d.job == n).expect("salvage stops when the file is moved");
        assert!(text(&d.lines).contains("the target changed or is no longer accessible"));
        s.fs.rename(&Cred::KERNEL, "/public/long-away", "/public/long").unwrap();
        assert_eq!(s.fs.read_file(&Cred::KERNEL, "/public/long"), Err(FsError::Corrupt));
        assert_eq!(s.fs.root.held(), (0, 0));

        let n = s.call(CHECK, &["salvage", "/public/long"]).later.unwrap();
        s.job_stop(n);
        let d = loop { if let Some(d) = s.jobs_pass().pop() { break d; } };
        assert!(text(&d.lines).contains("stopped; the file is as it was") && s.fs.read_file(&Cred::KERNEL, "/public/long") == Err(FsError::Corrupt));
        assert_eq!(call(&mut s, CHECK, &["salvage", "/public/long"]).1, "it can be read again; 4088 of 1500000 bytes were lost and are zeros now");
        assert_eq!(call(&mut s, CHECK, &["salvage", "/public/long"]).1, "nothing in it is damaged; it stays as it is");
        // Written anew meanwhile, with as much and within the same second: that stays.
        s.fs.write_file(&Cred::KERNEL, "/public/again", &long, false).unwrap();
        let n = s.call(CHECK, &["salvage", "/public/again"]).later.unwrap();
        let before = s.fs.stat(&Cred::KERNEL, "/public/again").unwrap();
        let other: Vec<u8> = long.iter().map(|b| !b).collect();
        s.fs.write_file(&Cred::KERNEL, "/public/again", &other, false).unwrap();
        let after = s.fs.stat(&Cred::KERNEL, "/public/again").unwrap();
        assert_eq!((before.ino, before.ctime, before.size), (after.ino, after.ctime, after.size));
        let d = s.jobs_pass().into_iter().find(|d| d.job == n).expect("salvage stops when the file is written");
        assert!(text(&d.lines).contains("the file was changed meanwhile") && s.fs.read_file(&Cred::KERNEL, "/public/again").unwrap() == other);
        assert_eq!(s.fs.root.held(), (0, 0));
        let now = s.fs.read_file(&Cred::KERNEL, "/public/long").unwrap();
        assert!(now.len() == long.len() && now.chunks(4088).zip(long.chunks(4088)).filter(|(a, b)| a != b).count() == 1);
        assert!(call(&mut s, CHECK, &["salvage", "/media/vault/none"]).1.contains("only files on the system disk"));
        // Stopped half way.
        let n = s.call(CHECK, &["files"]).later.unwrap();
        s.job_stop(n);
        let d = loop { if let Some(d) = s.jobs_pass().pop() { break d; } };
        assert!(text(&d.lines).starts_with("check: stopped after ") && s.fs.root.held() == (0, 0));
        // Encrypted files of people who are not signed in cannot be read, damaged or not.
        let mut s = Session::new(AuraFs::mount(s.fs.root.into_device(), 2).unwrap(), Quick { ms: std::cell::Cell::new(0), epoch: 1_800_000_000 }, "admin");
        let t = call(&mut s, CHECK, &["files", "/home/alice"]).1;
        assert_eq!(t, "0 file(s) read, 0 B; 8 encrypted one(s) of people who are not signed in were not");
    }

    /// A disk from before gets the newer format when its administrator says so, beside all other work.
    #[test]
    fn an_older_disk_is_upgraded() {
        let mut fs = AuraFs::format_plain(RamDisk::new(4096), "Aurora Disk", 1, 1, aurafs::Compression::None).unwrap();
        seed::populate_fixture(&mut fs).unwrap();
        fs.provision_file("/public/long", 1000, Sphere::Public, NodeKind::File, &alloc::vec![7u8; 3_000_000]).unwrap();
        let mut s = Session::new(fs, Quick { ms: std::cell::Cell::new(0), epoch: 1_800_000_000 }, "admin");
        s.strict_surface = false;
        s.fixtures = true;
        assert!(text(&s.exec("disk").lines).contains("(AuraFS v3, ") && text(&s.exec("disk").lines).contains("no checksums (`disk upgrade`"));
        assert!(call(&mut s, CHECK, &["files"]).1.contains("this disk has no checksums for what is in files"));
        s.exec("become alice 1111");
        assert!(text(&s.exec("disk upgrade").lines).contains("only the admin can upgrade"));
        s.exec("become admin 0000");
        // Stopped, it goes on where it was.
        let n = s.call(DISK, &["upgrade"]).later.unwrap();
        for _ in 0..4 { assert!(s.jobs_pass().is_empty()); }
        assert!(text(&s.call(DISK, &["upgrade"]).lines).contains("being upgraded already"));
        s.job_stop(n);
        let t = loop { if let Some(d) = s.jobs_pass().pop() { break text(&d.lines); } };
        assert!(t.contains("older systems cannot open this disk") && t.contains("stopped after 4 file(s)") || t.contains("stopped after 5 file(s)"), "{t}");
        let t = text(&s.exec("disk").lines);
        assert!(t.contains("(AuraFS v5, ") && t.contains("file(s) from before (`disk upgrade`)"), "{t}");
        assert!(call(&mut s, CHECK, &["files"]).1.contains("file(s) from before have no checksums"));
        let (passes, t) = call(&mut s, DISK, &["upgrade"]);
        assert!(passes > 5 && t.contains("upgraded; ") && !t.contains("older systems"), "{t}");
        assert!(text(&s.exec("disk").lines).contains("every file has checksums") && text(&s.exec("disk upgrade").lines).contains("has the newest format"));
        assert!(call(&mut s, CHECK, &["files"]).1.ends_with("nothing is damaged") && s.fs.read_file(&Cred::KERNEL, "/public/long").unwrap() == alloc::vec![7u8; 3_000_000]);
        assert!(text(&s.exec("audit").lines).contains("upgraded from format 3 to 5"));
    }

    #[test]
    fn disk_upgrade_stops_on_a_new_volume_lock() {
        let mut fs = AuraFs::format_plain(RamDisk::new(4096), "Aurora Disk", 1, 1, aurafs::Compression::None).unwrap();
        seed::populate_fixture(&mut fs).unwrap();
        fs.provision_file("/public/long", 0, Sphere::Public, NodeKind::File, &alloc::vec![7u8; 3_000_000]).unwrap();
        let mut s = Session::new(fs, Quick { ms: std::cell::Cell::new(0), epoch: 1_800_000_000 }, "admin");
        s.strict_surface = false;
        s.fixtures = true;
        let n = s.call(DISK, &["upgrade"]).later.unwrap();
        let done = s.jobs_pass_checked(&mut |job, path| {
            assert_eq!(job, n);
            assert_eq!(path, "/");
            Some(String::from("a file is locked by process 99"))
        });
        let d = done.into_iter().find(|d| d.job == n).expect("upgrade stopped");
        assert!(text(&d.lines).contains("a file is locked by process 99"));
        assert_eq!(s.jobs_running(), 0);
        assert_eq!(s.fs.root.held(), (0, 0));
        assert_eq!(s.fs.read_file(&Cred::KERNEL, "/public/long").unwrap(), alloc::vec![7u8; 3_000_000]);
    }

    /// A label deeper in a folder holds when the folder is copied, and what has one comes back from a backup with it.
    #[test]
    fn labels_in_a_folder_go_with_it_or_hold_it_back() {
        let mut s = quick("admin", Access::Everyone);
        for l in ["nest /public/kit", "put /public/kit/a.txt one", "put /public/kit/codes.txt 1234", "put /public/kit/z.txt two", "backup to vault correct-horse-battery"] { done_well(&s.exec(l).lines); }
        assert!(text(&s.exec("label /public/kit/codes.txt secret").lines).contains("labelled secret"));
        for (id, to) in [(DUP, "/public/copy"), (DUP, "/media/vault/kit"), (MOVE, "/media/vault/kit")] {
            let (_, t) = call(&mut s, id, &["/public/kit", to]);
            assert!(t.contains("codes.txt is secret; it may not be copied or moved to") && !s.fs.exists(&Cred::KERNEL, to), "{t}");
        }
        assert!(s.fs.exists(&Cred::KERNEL, "/public/kit/z.txt"));
        // Not labelled in the first snapshot, and now: it comes back with the label it has.
        let (passes, t) = call(&mut s, BACKUP, &["restore", "/public/kit", "1", "to", "/public/back"]);
        assert!(passes > 3 && t.contains("3 file(s) from snapshot 1"), "{t}");
        assert_eq!((s.label_of("/public/back/codes.txt"), s.label_of("/public/back/a.txt")), (3, 0));
        // Labelled in the second one, no more after it: the snapshot remembers, also of the folder it was in.
        s.exec("label /public/kit confidential");
        assert!(call(&mut s, BACKUP, &["now"]).1.contains("files ("));
        for f in ["/public/kit", "/public/kit/codes.txt"] { s.exec(&format!("label {f} -")); }
        // Each comes back anywhere, on the level it had: with a label of its own if it had that from the folder.
        for (what, n, to, level) in [("/public/kit/a.txt", "2", "/public/a.txt", 2), ("/public/kit/codes.txt", "2", "/public/c2.txt", 3), ("/public/kit/codes.txt", "1", "/public/c1.txt", 0), ("/public/kit", "2", "/public/kit2", 2)] {
            let t = call(&mut s, BACKUP, &["restore", what, n, "to", to]).1;
            assert!(t.contains("file(s) from snapshot") && s.label_of(to) == level, "{to}: {t}");
        }
        assert_eq!((s.label_of("/public/kit2/codes.txt"), s.label_of("/public/kit2/a.txt")), (3, 2));
        // Where the folder has that level already, there is no label to add.
        s.exec("nest /public/safe"); s.exec("label /public/safe secret");
        call(&mut s, BACKUP, &["restore", "/public/kit/a.txt", "2", "to", "/public/safe/a.txt"]);
        assert!(s.fs.xattr_get(&Cred::KERNEL, "/public/safe/a.txt", crate::mac::LABEL).is_err() && s.label_of("/public/safe/a.txt") == 3);
        // The names of what is above a person's clearance are not shown to them.
        assert!(text(&s.exec("backup show 2 /public/kit").lines).contains("codes.txt"));
        s.exec("become alice 1111");
        assert!(text(&s.exec("backup show 1 /public/kit").lines).contains("a.txt"));
        assert!(text(&s.exec("backup show 2 /public/kit").lines).contains("your clearance is public"));
        assert!(!text(&s.exec("backup show 2 /public").lines).contains("kit"));
        assert!(text(&s.exec("backup restore /public/kit/a.txt 2 to ~/a.txt").lines).contains("your clearance is public"));
    }

    /// What Settings > Backups shows and does: on, how often, off, and on again with the passphrase the disk has.
    #[test]
    fn settings_turn_backups_on_and_off() {
        let mut s = quick("admin", Access::Admin);
        let finish = |s: &mut Session<RamDisk, Quick>| for _ in 0..10_000 { if s.jobs_running() == 0 { break; } s.jobs_pass(); };
        let b = s.backup_state();
        let d = &b.disks[0];
        assert!(!b.on && b.disks.len() == 1 && (d.at.as_str(), d.name.as_str(), d.fs.as_str(), d.has) == ("vault", "VAULT", "FAT12", false) && d.free.ends_with("iB"), "{b:?}");
        // Refused in the words that Settings shows; nothing is made on the disk.
        assert!(text(&s.backup_ask(&["to", "vault", "seven 7"])).contains("at least 8") && text(&s.backup_ask(&["to", "attic", "correct horse"])).contains("no such disk"));
        assert!(!s.backup_state().disks[0].has);
        // A passphrase may have spaces, and quotes that the Terminal would take for its own.
        let pass = "correct \"horse\" ü";
        assert_eq!(s.backup_ask(&["to", "vault", pass]).last().unwrap(), "started");
        assert!(s.backup_view("work backup")[0].contains(' '));
        finish(&mut s);
        let w = s.backup_view("work backup");
        assert!(w[0] == "ended" && w[1].contains(" files (") && w[1].contains("0 unchanged"), "{w:?}");
        let b = s.backup_state();
        assert!(b.on && b.open && b.every == 60 && b.disk == "VAULT" && b.last.starts_with("20") && b.trouble.is_empty() && b.disks.is_empty(), "{b:?}");
        done_well(&s.backup_view("every 1440"));
        assert_eq!((s.backup_state().every, s.backup_view("list").len()), (1440, 2));
        // The audit log names what was done and the disk, and never the passphrase.
        let t = text(&s.exec("audit").lines);
        assert!(t.contains("backup to vault") && t.contains("backup every 1440") && !t.contains("horse") && !t.contains("correct"), "{t}");
        // Someone else sees how it is, and changes nothing.
        s.exec("become alice 1111");
        assert!(s.backup_state().on && [&["off"][..], &["now"], &["every", "60"], &["to", "vault", pass]].iter().all(|a| text(&s.backup_ask(a)).contains("only the admin")));
        s.exec("become admin 0000");
        done_well(&s.backup_view("off"));
        assert!(!s.backup_state().on && s.backup_state().disks[0].has);
        s.exec("become alice 1111");
        assert!(s.backup_state().disks.is_empty(), "the disks are for whoever can choose one");
        s.exec("become admin 0000");
        // Its backups go on, with their own passphrase only.
        assert!(text(&s.backup_ask(&["to", "vault", "another horse"])).contains("under another passphrase") && !s.backup_state().on);
        assert_eq!(s.backup_ask(&["to", "vault", pass]).last().unwrap(), "started");
        finish(&mut s);
        assert_eq!(s.backup_view("list").len(), 3);
        // The disk is taken out: it says so, and that it is still on.
        s.fs.mounts.clear();
        s.mounts_changed();
        assert!(s.backup_state().on && s.backup_state().disk.is_empty());
        assert!(text(&s.backup_view("now")).contains("not connected") && s.backup_view("to vault x").len() == 1);
    }

    #[test]
    fn restore_respects_lock_after_first_slice_and_keeps_partial_file() {
        let mut s = quick("admin", Access::Admin);
        let src = "/public/restore-source";
        let dst = "/public/restore-destination";
        s.fs.root.provision_file(src, 0, Sphere::Public, NodeKind::File, b"backup data").unwrap();
        done_well(&s.exec(&format!("label {} internal", src)).lines);
        done_well(&s.exec("backup to vault correct-horse-battery").lines);
        assert_eq!(s.restore_lock_scope(&["restore", src]), Some(String::from("/public")));
        assert_eq!(s.restore_lock_scope(&["restore", src, "latest", "to", "/public//./restore-destination"]), Some(String::from(dst)));
        assert_eq!(s.restore_lock_scope(&["list"]), None);

        // Its label gives the restore a visible, not-yet-finalized path
        // after one slice. Simulate a process locking that path and then
        // cancellation: the job must not delete or rewrite the pathname.
        let n = s.call(BACKUP, &["restore", src, "to", dst]).later.unwrap();
        assert_eq!(s.fs.read_file(&Cred::KERNEL, dst).unwrap(), b"backup data");
        s.job_stop(n);
        let d = s.jobs_pass_checked(&mut |job, path| {
            assert_eq!(job, n);
            assert_eq!(path, dst);
            Some(String::from("locked by process 99"))
        }).into_iter().find(|d| d.job == n).expect("restore stops at lock");
        assert!(text(&d.lines).contains("locked by process 99") && text(&d.lines).contains("partial or replacement file was retained"));
        assert_eq!(s.fs.read_file(&Cred::KERNEL, dst).unwrap(), b"backup data");
        assert_eq!(s.label_of(dst), 1);
        assert_eq!(s.jobs_running(), 0);

        // Replacing the incomplete pathname between slices (even in the
        // same timestamp tick) must not let the job write or cancel-unlink
        // the replacement. Cover resumed work and ordinary cancellation.
        for (dst, cancel) in [("/public/restore-resumed", false), ("/public/restore-cancelled", true)] {
            let n = s.call(BACKUP, &["restore", src, "to", dst]).later.unwrap();
            s.fs.remove(&Cred::KERNEL, dst).unwrap();
            s.fs.write_file(&Cred::KERNEL, dst, b"replacement", false).unwrap();
            if cancel { s.job_stop(n); }
            let d = s.jobs_pass().into_iter().find(|d| d.job == n).expect("restore stops after replacement");
            assert!(text(&d.lines).contains("restore destination changed") && text(&d.lines).contains("replacement file was retained"));
            assert_eq!(s.fs.read_file(&Cred::KERNEL, dst).unwrap(), b"replacement");
        }
    }

    #[test]
    fn restore_cannot_use_privileged_provisioning_to_bypass_destination_dac() {
        let mut s = quick("admin", Access::Admin);
        let src = "/home/alice/restore-owned";
        s.fs.root.provision_file(src, 1000, Sphere::Public, NodeKind::File, b"owned").unwrap();
        done_well(&s.exec("backup to vault correct-horse-battery").lines);
        s.exec("become alice 1111");
        let dst = "/etc/aura/restored-in-system";
        let r = s.call(BACKUP, &["restore", src, "to", dst]);
        assert!(r.later.is_none() && text(&r.lines).contains("you may restore only your own files"), "{:?}", r.lines);
        assert!(!s.fs.root.exists(&Cred::KERNEL, dst));
        let dst = "/home/bob/restored-in-private";
        let r = s.call(BACKUP, &["restore", src, "to", dst]);
        assert!(r.later.is_none() && text(&r.lines).contains("you may restore only your own files"), "{:?}", r.lines);
        assert!(!s.fs.root.exists(&Cred::KERNEL, dst));
        let dst = "/System/restored-in-system";
        let r = s.call(BACKUP, &["restore", src, "to", dst]);
        assert!(r.later.is_none() && text(&r.lines).contains("System Integrity"), "{:?}", r.lines);
        assert!(!s.fs.root.exists(&Cred::KERNEL, dst));
        let dst = "/home/alice/restored-own";
        assert!(call(&mut s, BACKUP, &["restore", src, "to", dst]).1.contains("restored to"));
        assert_eq!(s.fs.root.read_file(&Cred::KERNEL, dst).unwrap(), b"owned");
    }

    #[test]
    fn backup_write_scope_and_resumed_steps_respect_locks() {
        let mut s = quick("admin", Access::Admin);
        let config = backup::CONFIG;
        let volume = "/media/vault";
        let mut deny_volume = |p: &str| (p == volume).then(|| String::from("destination locked"));
        let mut deny_config = |p: &str| (p == config).then(|| String::from("configuration locked"));
        assert_eq!(s.backup_write_blocked(&["to", "vault", "correct-horse-battery"], &mut deny_volume).as_deref(), Some("destination locked"));
        assert_eq!(s.backup_write_blocked(&["to", "/media/vault", "correct-horse-battery"], &mut deny_config).as_deref(), Some("configuration locked"));
        assert!(s.backup_write_blocked(&["to", "missing", "correct-horse-battery"], &mut deny_volume).is_none());
        done_well(&s.exec("backup to vault correct-horse-battery").lines);
        for args in [&["now"][..], &["every", "5"], &["off"]] {
            assert_eq!(s.backup_write_blocked(args, &mut deny_config).as_deref(), Some("configuration locked"));
        }
        assert_eq!(s.backup_write_blocked(&["now"], &mut deny_volume).as_deref(), Some("destination locked"));
        for args in [&["every", "5"][..], &["off"], &["list"], &["verify"], &["restore", "/public/a"]] {
            assert!(s.backup_write_blocked(args, &mut deny_volume).is_none(), "{args:?}");
        }

        let last = s.backup.last;
        s.host.epoch += 3601;
        // A due scheduled backup must not perform even its first slice if
        // either write scope is locked, and retries once the lock is gone.
        assert!(s.backup_tick_checked(&mut deny_volume).is_none() && s.jobs_running() == 0);
        assert!(s.backup.status.contains("destination locked") && s.backup.last == last);
        assert!(s.backup_tick_checked(&mut deny_config).is_none() && s.jobs_running() == 0);
        assert!(s.backup.status.contains("configuration locked") && s.backup.last == last);
        assert!(s.backup_tick().is_none() && s.jobs_running() == 1);
        // Locks acquired during a job's other slices stop it before further
        // writes and retain the last successful backup timestamp.
        let d = s.jobs_pass_checked(&mut |_, p| deny_volume(p)).pop().expect("backup stops at its destination lock");
        assert_eq!(d.name, "backup");
        assert!(text(&d.lines).contains("destination locked") && s.backup.last == last && s.jobs_running() == 0);
        let job = s.call(BACKUP, &["now"]).later.unwrap();
        let d = s.jobs_pass_checked(&mut |_, p| deny_config(p)).pop().expect("backup stops at its configuration lock");
        assert_eq!(d.job, job);
        assert!(text(&d.lines).contains("configuration locked") && s.backup.last == last && s.jobs_running() == 0);
    }

    #[test]
    fn backups_run_in_steps_beside_everything_else() {
        let mut s = quick("admin", Access::Admin);
        // The rest of the call's lines come with the end of it.
        let (passes, t) = call(&mut s, BACKUP, &["to", "vault", "correct-horse-battery"]);
        assert!(passes > 10 && t.contains("new backups on /media/vault") && t.lines().last().unwrap().contains("files ("), "{passes}: {t}");
        let n = s.call(BACKUP, &["now"]).later.unwrap();
        while !text(&s.exec("backup").lines).contains(" files so far") { assert!(s.jobs_pass().is_empty()); }
        assert!(s.backup_view("work backup").len() == 1 && s.backup_view("work restore") == ["ended", ""]);
        assert!(text(&s.call(BACKUP, &["now"]).lines).contains("being made already"));
        // A file that changes while the backup is made is in the next one, by then at the latest.
        s.exec("put /public/late.txt changed");
        while s.jobs_running() > 0 { for d in s.jobs_pass() { assert!(d.job == n && text(&d.lines).contains("unchanged)")); } }
        s.host.epoch += 3601;
        assert!(s.backup_tick().is_none() && s.jobs_running() == 1);
        assert!(s.backup_tick().is_none() && s.jobs_running() == 1, "one at a time");
        let d = loop { if let Some(d) = s.jobs_pass().pop() { break d; } };
        assert!(d.name == "backup" && text(&d.lines).contains("files ("));
        assert_eq!(s.exec("backup restore /public/late.txt to /public/l2.txt").lines.len(), 1);
        assert_eq!(text(&s.exec("read /public/l2.txt").lines), "changed");
        // Asked for in Settings: that does not wait, and learns later how it went.
        assert_eq!(s.backup_view("restore /public/late.txt to /public/l3.txt"), ["started"]);
        assert!(s.backup_view("work restore")[0].ends_with(" 1") && s.backup_view("work backup")[0] == "ended");
        while s.jobs_running() > 0 { s.jobs_pass(); }
        assert!(s.backup_view("work restore")[1].starts_with("1 file(s) from snapshot 3") && s.fs.exists(&Cred::KERNEL, "/public/l3.txt"));
        // The disk is taken out half way: that one failed, the next is tried when it is due, and the last good one stays the last.
        let last = s.backup.last;
        s.host.epoch += 3601;
        assert!(s.backup_tick().is_none());
        for _ in 0..3 { s.jobs_pass(); }
        let m = s.fs.mounts.pop().unwrap();
        let d = loop { if let Some(d) = s.jobs_pass().pop() { break d; } };
        assert!(text(&d.lines).contains("the backup disk was taken out") && text(&s.exec("backup").lines).contains("result    backup failed"), "{}", text(&d.lines));
        s.fs.mounts.push(m);
        assert!(s.backup_tick().is_none() && s.jobs_running() == 0 && s.backup.last == last);
        s.host.epoch += 3601;
        s.backup_tick();
        assert_eq!(s.jobs_running(), 1);
        // Turned off meanwhile.
        s.exec("backup off");
        let d = loop { if let Some(d) = s.jobs_pass().pop() { break d; } };
        assert!(text(&d.lines).contains("turned off") && text(&s.exec("backup").lines).contains("backups are off"), "{}", text(&d.lines));
    }
}
