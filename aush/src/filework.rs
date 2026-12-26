//! What Files (the app) has done with files: the same calls as the shell's, with the same rights and labels, but Files
//! does not wait for the end of long ones. It asks how far they are.
use crate::*;

/// Work that goes on for Files, or how it ended until Files has asked.
pub(crate) struct Asked { job: u32, who: u32, of: u64, ended: Option<Result<(), String>> }

impl<D: BlockDevice, H: Host> Session<D, H> {
    /// True: it goes on (`file_work`).
    pub fn file_do(&mut self, what: FileDo, path: &str, to: &str) -> Result<bool, String> {
        let (c, p, t) = (self.cred(), self.abs(path), self.abs(to));
        if what != FileDo::Folder && self.filework.as_ref().is_some_and(|w| w.who == c.uid && w.ended.is_none()) { return Err(String::from("something else is being copied or deleted")); }
        // The calls would put it into a folder of that name. (Another way to write its own name is none.)
        if matches!(what, FileDo::Copy | FileDo::Move) && p.to_lowercase() != t.to_lowercase() && self.fs.exists(&c, &t) { return Err(String::from("there is something with that name already")); }
        let (id, args) = match what {
            FileDo::Folder => (NEST, [p.as_str(), ""]),
            FileDo::Copy => (DUP, [p.as_str(), t.as_str()]),
            FileDo::Move => (MOVE, [p.as_str(), t.as_str()]),
            FileDo::Remove => (DROP, [p.as_str(), "all"]),
        };
        let of = match self.fs.stat(&c, &p) { Ok(s) if s.kind != NodeKind::Dir && what != FileDo::Remove => s.size, _ => 0 };
        let r = self.call(id, if what == FileDo::Folder { &args[..1] } else { &args });
        if let Some(job) = r.later {
            self.filework = Some(Asked { job, who: c.uid, of, ended: None });
            return Ok(true);
        }
        why(&r.lines).map_or(Ok(false), Err)
    }

    pub fn file_work(&mut self) -> Result<Option<FileWork>, String> {
        let me = self.me.uid;
        let Some(w) = self.filework.as_ref().filter(|w| w.who == me) else { return Ok(None) };
        if w.ended.is_some() { return self.filework.take().and_then(|w| w.ended).unwrap_or(Ok(())).map(|()| None); }
        let Some(k) = self.job_copying(w.job) else { return Ok(None) };
        // The name on its own: where it is, the person knows.
        Ok(Some(FileWork { files: k.files, bytes: k.bytes, of: w.of, at: aurafs::split(&k.at).1 }))
    }

    pub fn file_stop(&mut self) {
        let me = self.me.uid;
        if let Some(n) = self.filework.as_ref().filter(|w| w.who == me && w.ended.is_none()).map(|w| w.job) { self.job_stop(n); }
    }

    /// Work `job` has ended with these lines. If it was for Files, they are for it alone: they name a person's files.
    pub(crate) fn filework_ended(&mut self, job: u32, lines: &mut Vec<String>) {
        let Some(w) = self.filework.as_mut().filter(|w| w.job == job) else { return };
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
        // The home itself is not hers to delete, and stays whole.
        assert_eq!(s.file_do(FileDo::Remove, "/home/alice", ""), Err("access denied by sphere".into()));
        assert!(there(&mut s, &at("C.txt")));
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
