//! Long work in small steps: copies, moves to another volume, deleting folders, backups, restoring and checking them. The call that asks
//! for it does the first of them and, if that was not all, answers with `Run::later`; the rest is done by `jobs_pass`,
//! which the host calls again and again, and which gives the call's lines at the end. So a long copy holds up the
//! program that waits for it and nobody else.
use crate::*;
use alloc::boxed::Box;

/// How long one pass goes on. (The time comes in steps of 10 ms.)
const SLICE_MS: u64 = 20;

pub(crate) enum Work { Copy(vfs::Copying), Backup(Box<backup::Running>), Restore(Box<backup::Restore>), Verify(Box<backup::Verify>) }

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
            if let Some(d) = self.job_once(self.jobs.len() - 1) { r.lines = d.lines; return; }
            if self.host.uptime_ms() >= until { r.later = Some(n); return; }
        }
    }
    pub(crate) fn job_audit(&mut self, n: u32, who: String, what: String) { if let Some(j) = self.jobs.iter_mut().find(|j| j.n == n) { j.audit = Some((who, what)); } }

    /// Some of the work that is going on, all of it in turns. What ended.
    pub fn jobs_pass(&mut self) -> Vec<Done> {
        let mut done = Vec::new();
        let until = self.host.uptime_ms() + SLICE_MS;
        let mut i = 0;
        while !self.jobs.is_empty() {
            i %= self.jobs.len();
            match self.job_once(i) { Some(d) => done.push(d), None => i += 1 }
            if self.host.uptime_ms() >= until { break; }
        }
        done
    }
    /// All of work `n` that is left.
    pub(crate) fn job_through(&mut self, n: u32) -> Vec<String> {
        while let Some(i) = self.jobs.iter().position(|j| j.n == n) { if let Some(d) = self.job_once(i) { return d.lines; } }
        Vec::new()
    }
    /// Ends it as soon as what is there of it is removed.
    pub fn job_stop(&mut self, n: u32) { if let Some(j) = self.jobs.iter_mut().find(|j| j.n == n) { j.stop.get_or_insert(String::from("stopped")); } }
    pub fn jobs_running(&self) -> usize { self.jobs.len() }

    /// How far copying, moving or deleting is.
    pub(crate) fn job_copying(&self, n: u32) -> Option<&vfs::Copying> { self.jobs.iter().find(|j| j.n == n).and_then(|j| match &j.work { Work::Copy(k) => Some(k), _ => None }) }

    /// One step of the job in place `i`.
    fn job_once(&mut self, i: usize) -> Option<Done> {
        let mut j = self.jobs.remove(i);
        let end = match &mut j.work {
            Work::Copy(k) => self.copy_step(&j.c, k, &mut j.stop),
            Work::Backup(b) => self.backup_step(b, j.stop.as_deref()),
            Work::Restore(b) => self.restore_step(b, j.stop.as_deref()),
            Work::Verify(b) => self.verify_step(b, j.stop.as_deref()),
        };
        let Some(end) = end else { self.jobs.insert(i, j); return None };
        match end { Ok(Some(l)) => j.lines.push(format!("{}{}", style::OK, l)), Ok(None) => {} Err(all) => for l in all { j.lines.push(err(&j.name, l)); } }
        if let Some((who, what)) = &j.audit { self.audit_done(who, what, &j.lines); }
        self.filework_ended(j.n, &mut j.lines);
        Some(Done { job: j.n, name: j.name, lines: j.lines })
    }

    fn copy_step(&mut self, c: &Cred, k: &mut vfs::Copying, stop: &mut Option<String>) -> Option<Result<Option<String>, Vec<String>>> {
        // Of a folder each file: it can have a label of its own. (Deleting one takes the clearance only.)
        if stop.is_none() { if let Some((f, t)) = k.next().or(k.removes().map(|p| (p, p))).map(|(f, t)| (String::from(f), String::from(t))) { *stop = self.mac_carry(c, &f, &t); } }
        if stop.is_some() { k.fail(&mut self.fs, FsError::Denied); }
        let r = k.step(&mut self.fs);
        if r == Ok(false) { return None; }
        self.index_dirty = true;
        Some(match r {
            Err(e) => Err(alloc::vec![match stop.take() { Some(why) => why, None if k.many() => format!("{}: {}", self.pretty(&k.at), e.as_str()), None => String::from(e.as_str()) }]),
            _ => Ok(None),
        })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use aurafs::RamDisk;
    use vfs::{fat::Fat, MemDisk};
    extern crate std;

    /// Its clock goes on so fast that no more than one step fits into a pass.
    pub(crate) struct Quick { ms: std::cell::Cell<u64>, epoch: u64 }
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
    fn text(l: &[String]) -> String { l.iter().map(|l| style::strip(l)).collect::<Vec<_>>().join("\n") }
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
        // Another call in between, and a second copy; both are done, each with its own answer.
        assert_eq!(text(&s.call(READ, &["/home/alice/Trip/a.txt"]).lines), "one");
        let m = s.call(DUP, &["/home/alice/Trip/in", "/home/alice/other"]).later.unwrap();
        let mut done = Vec::new();
        while s.jobs_running() > 0 { done.extend(s.jobs_pass()); }
        assert!(done.len() == 2 && done.iter().all(|d| d.lines.is_empty() && (d.job == n || d.job == m)));
        assert_eq!((text(&s.exec("read /media/vault/Trip/in/b.txt").lines), text(&s.exec("read ~/other/b.txt").lines)), ("two".into(), "two".into()));
        // Stopped: nothing of it stays, and it says so.
        let n = s.call(MOVE, &["/home/alice/Trip", "/media/vault/again"]).later.unwrap();
        for _ in 0..2 { assert!(s.jobs_pass().is_empty()); }
        assert!(s.fs.exists(&Cred::KERNEL, "/media/vault/again"));
        s.job_stop(n);
        let d = loop { if let Some(d) = s.jobs_pass().pop() { break d; } };
        assert_eq!(text(&d.lines), "move: stopped");
        assert!(!s.fs.exists(&Cred::KERNEL, "/media/vault/again") && s.fs.exists(&Cred::KERNEL, "/home/alice/Trip/in/b.txt"));
        // What fails deeper in a folder is named.
        s.fs.root.provision_file("/home/alice/Trip/in/b2.txt", 0, Sphere::System, NodeKind::File, b"").unwrap();
        let (passes, t) = call(&mut s, MOVE, &["/home/alice/Trip", "/media/vault/again"]);
        assert!(passes > 5 && t.contains("b2.txt: access denied") && s.fs.exists(&Cred::KERNEL, "/media/vault/again/in/b.txt"), "{t}");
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

    #[test]
    fn backups_run_in_steps_beside_everything_else() {
        let mut s = quick("admin", Access::Admin);
        // The rest of the call's lines come with the end of it.
        let (passes, t) = call(&mut s, BACKUP, &["to", "vault", "correct-horse-battery"]);
        assert!(passes > 10 && t.contains("new backups on /media/vault") && t.lines().last().unwrap().contains("files ("), "{passes}: {t}");
        let n = s.call(BACKUP, &["now"]).later.unwrap();
        while !text(&s.backup_view("")).contains(" files so far") { assert!(s.jobs_pass().is_empty()); }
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
