//! After a repair of the system disk (`check repair`, or at the start when the mount found damage).
//!
//! A repair gives to the administrator whatever it cannot tell the owner of. Of the folders that come with the system, of
//! people's homes and of the list of accounts it is known whose they are and who may see them, so they get that back. What
//! was done is written down where only the administrator reads it, as it names other people's files.
use crate::*;

pub const LOG: &str = "/var/log/repair.log";
/// On the report while no administrator has been told of it.
const NEWS: &str = "system.news";
/// Where the system keeps files of its own.
const OWN: [&str; 7] = ["/bin/", "/etc/", "/var/", "/System/", "/Library/", "/boot/", "/opt/"];
/// A report that has become longer than this begins anew.
const LOG_MAX: u64 = 256 << 10;

/// To be called after each repair of the system disk. `lines`: what it said. `when`: date, time and how it came to it.
/// `tell`: an administrator has yet to hear of it. Answers whether files of the system are among what lost its rights: the
/// next start writes those anew.
pub fn settle<D: BlockDevice>(fs: &mut AuraFs<D>, lines: &[String], when: &str, tell: bool) -> Result<bool, FsError> {
    let k = Cred::KERNEL;
    let given = fs.take_given();
    let mut anew = false;
    if !given.is_empty() {
        let back = |fs: &mut AuraFs<D>, p: &str, kind: NodeKind, owner: u32, s: Sphere| if fs.stat(&k, p).is_ok_and(|n| n.kind == kind && given.contains(&n.ino)) {
            let _ = fs.set_sphere(&k, p, s).and_then(|()| fs.chown(&k, p, owner));
        };
        for (p, s) in seed::folders() { back(fs, &p, NodeKind::Dir, 0, s); }
        if let Ok(b) = fs.read_file(&k, seed::USERS) {
            for a in users::parse_users(&String::from_utf8_lossy(&b)) { back(fs, &a.home, NodeKind::Dir, a.uid, Sphere::Private); }
        }
        // Files where the system keeps its own are the system's. (The administrator's would be encrypted when that person next
        // signs in, and the system could not read its settings at the start.) Whether everybody could read one is lost, and
        // what is in it may be from elsewhere: only the administrator sees it.
        let mut own = Vec::new();
        fs.walk(&k, "/", &mut |p, l| if l.kind == NodeKind::File && given.contains(&l.ino) && OWN.iter().any(|d| p.starts_with(d)) { own.push(String::from(p)); })?;
        for p in own {
            anew |= p.starts_with("/bin/") || p.starts_with("/System/");
            back(fs, &p, NodeKind::File, aurafs::SYSTEM_UID, Sphere::Private);
        }
    }
    if lines.is_empty() { fs.sync()?; return Ok(anew); }
    let mut body = format!("{}\n", when);
    for l in lines { body.push_str("  "); body.push_str(l); body.push('\n'); }
    match fs.stat(&k, LOG) {
        // Not one that somebody else may read.
        Ok(n) if n.kind == NodeKind::File && n.sphere == Sphere::Private && n.owner == aurafs::SYSTEM_UID => fs.write_file(&k, LOG, body.as_bytes(), n.size < LOG_MAX)?,
        Ok(_) => return Err(FsError::Exists),
        Err(_) => fs.provision_file(LOG, aurafs::SYSTEM_UID, Sphere::Private, NodeKind::File, body.as_bytes())?,
    }
    // (Volumes from before version 3 have no attributes: there nobody is told but by the log.)
    if tell { let _ = fs.xattr_set(&k, LOG, NEWS, Some(b"1")); }
    fs.sync()?;
    Ok(anew)
}

/// What [`at_start`] saw and did. Nothing in it names a file.
#[derive(Default, Debug)]
pub struct Start {
    pub said: Vec<String>,
    /// Lines of the repair, if there was one that went through.
    pub repairs: usize,
    /// The disk does not give all of its tables: it is failing, and was left as it is.
    pub failing: bool,
}

/// Looks at the system disk before anybody uses it, and repairs it if files or folders are damaged. A disk that cannot be
/// read everywhere is written to as little as possible, so it is repaired only if the system cannot do without.
pub fn at_start<D: BlockDevice>(fs: &mut AuraFs<D>, when: &str) -> Start {
    let k = Cred::KERNEL;
    let mut out = Start { said: fs.found().to_vec(), ..Start::default() };
    let failing = fs.unreadable() > 0;
    let users = fs.read_file(&k, seed::USERS);
    let mut need: Vec<String> = seed::folders().map(|f| f.0).collect();
    if let Ok(b) = &users { need.extend(users::parse_users(&String::from_utf8_lossy(b)).into_iter().map(|a| a.home)); }
    // One that is not there is made (`ensure_layout`), but the accounts and the folders of a new disk always are.
    let gone = need.iter().filter(|p| fs.list(&k, p).is_err_and(|e| e != FsError::NotFound || seed::always(p))).count() + users.is_err() as usize;
    if gone > 0 { out.said.push(format!("{gone} of the folders and files that the system needs cannot be read")); }
    if gone == 0 && (failing || fs.hurt() == 0) { out.failing = failing; return out; }
    match fs.repair(&k) {
        Ok(lines) => {
            out.repairs = lines.len();
            let not = lines.iter().filter(|l| l.starts_with("NOT REPAIRED")).count();
            out.said.push(format!("repaired: {} line(s) in {}{}", lines.len(), LOG, if not > 0 { format!(", {not} of them could not be") } else { String::new() }));
            if let Err(e) = settle(fs, &lines, when, true) { out.said.push(format!("{} could not be written: {}", LOG, e.as_str())); }
        }
        Err(e) => out.said.push(format!("the repair stopped: {}", e.as_str())),
    }
    out.failing = fs.unreadable() > 0;
    out
}

/// Whether an administrator has yet to be told of a repair.
pub fn news<D: BlockDevice>(fs: &mut AuraFs<D>) -> bool { fs.xattr_get(&Cred::KERNEL, LOG, NEWS).is_ok() }
pub fn told<D: BlockDevice>(fs: &mut AuraFs<D>) { let _ = fs.xattr_set(&Cred::KERNEL, LOG, NEWS, None).and_then(|()| fs.sync()); }

impl<D: BlockDevice, H: Host> Session<D, H> {
    /// `owner <path> [<user>]`: whose a file or folder is; the administrator gives it to somebody. What a repair could not
    /// tell the owner of belongs to the administrator.
    pub fn owner_call(&mut self, c: &Cred, a: &[&str], out: &mut Vec<String>) {
        let n = "owner";
        let Some(p) = a.first().map(|p| self.abs(p)) else { out.push(err(n, "usage: owner <path> [<user>]")); return };
        let had = match self.fs.stat(c, &p) { Ok(s) => s, Err(e) => { out.push(err(n, e.as_str())); return; } };
        let Some(who) = a.get(1) else { out.push(format!("{}  {}", self.pretty(&p), self.owner_name(had.owner))); return };
        if !c.admin { out.push(err(n, "only the admin gives files to somebody else")); return; }
        let Some(uid) = self.uid_named(who) else { out.push(err(n, format!("no account named {}", who))); return };
        if had.owner == aurafs::SYSTEM_UID || had.sphere == Sphere::System { out.push(err(n, "this belongs to the system")); return; }
        match self.fs.give(c, &p, uid) {
            Ok(many) => {
                self.index_dirty = true;
                let msg = format!("{} belongs to {} now{}", self.pretty(&p), who, if many > 1 { format!(", with {} in it", many - 1) } else { String::new() });
                self.audit(None, &msg);
                out.push(format!("{}{}", style::OK, msg));
            }
            Err(FsError::Locked) => out.push(err(n, format!("the files of {} are encrypted and locked; the admin has to unlock them first (`unlock`)", who))),
            Err(e) => out.push(err(n, e.as_str())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::MockHost;
    use aurafs::RamDisk;
    extern crate std;

    const ALICE: Cred = Cred { uid: 1000, admin: false };

    /// The disk of a machine with accounts, and where records are on it.
    fn disk() -> Vec<u8> {
        users::set_cost(aurora_crypto::kdf::Cost { m_kib: 64, t: 1, p: 1 });
        let mut fs = AuraFs::format(RamDisk::new(4096), "Aurora Disk", 1, 1).unwrap();
        seed::populate_fixture(&mut fs).unwrap();
        for p in ["/bin/tool", "/System/Library/Packages/a.aap"] { seed::put_file(&mut fs, p, b"program").unwrap(); }
        fs.sync().unwrap();
        fs.into_device().into_bytes()
    }
    /// Damages the records of `paths` beyond what a checksum puts right: whose they are, and when they were written.
    fn harm(d: Vec<u8>, paths: &[&str]) -> Vec<u8> {
        let mut fs = AuraFs::mount(RamDisk::from_bytes(d), 2).unwrap();
        let inos: Vec<u32> = paths.iter().map(|p| fs.stat(&Cred::KERNEL, p).unwrap().ino).collect();
        let mut d = fs.into_device().into_bytes();
        let table = u32::from_le_bytes(d[36..40].try_into().unwrap()) as usize * aurafs::BLOCK;
        for i in inos { let at = table + i as usize * 128; for b in [5, 18, 26] { d[at + b] ^= 0x55; } }
        d
    }
    fn mount(d: Vec<u8>) -> AuraFs<RamDisk> { AuraFs::mount(RamDisk::from_bytes(d), 3).unwrap() }
    fn text(o: &Run) -> String { o.lines.join("\n") }

    #[test]
    fn a_machine_whose_accounts_are_damaged_repairs_itself_at_the_start() {
        // Nothing wrong: nothing is done, and nobody is told.
        let mut fs = mount(disk());
        let s = at_start(&mut fs, "now");
        assert!(s.said.is_empty() && s.repairs == 0 && !s.failing && !news(&mut fs), "{s:?}");
        assert!(fs.stat(&Cred::KERNEL, LOG).is_err());

        let had = mount(disk()).read_file(&Cred::KERNEL, seed::USERS).unwrap().len();
        for harmed in [&[seed::USERS][..], &["/etc/aura"], &["/etc"], &["/etc", "/etc/aura", seed::USERS], &["/home", "/home/alice"]] {
            let d = harm(disk(), harmed);
            if harmed.iter().any(|p| p.starts_with("/etc")) { assert!(Session::new_locked(mount(d.clone()), MockHost).accounts.is_empty(), "{harmed:?}: it is needed for something"); }
            let mut fs = mount(d);
            let s = at_start(&mut fs, "2026-12-26 10:00 UTC  at the start");
            assert!(s.repairs > 0 && !s.failing && s.said.iter().any(|l| l.starts_with("repaired: ")), "{harmed:?}: {s:?}");
            assert!(s.said.iter().all(|l| !l.contains("alice") && !l.contains("users")), "{s:?}");
            assert!(news(&mut fs));
            // Everything is whose it was, and nobody reads more than before.
            for (p, owner, sphere) in [(seed::USERS, aurafs::SYSTEM_UID, Sphere::Private), ("/etc", 0, Sphere::System), ("/etc/aura", 0, Sphere::System), ("/home", 0, Sphere::System), ("/home/alice", 1000, Sphere::Private)] {
                let n = fs.stat(&Cred::KERNEL, p).unwrap();
                assert_eq!((n.owner, n.sphere), (owner, sphere), "{harmed:?}: {p}");
            }
            assert_eq!(fs.read_file(&Cred::KERNEL, seed::USERS).unwrap().len(), had);
            assert_eq!(fs.read_file(&ALICE, seed::USERS), Err(FsError::Denied));
            assert_eq!(fs.read_file(&ALICE, LOG), Err(FsError::Denied));
            let log = String::from_utf8(fs.read_file(&Cred::KERNEL, LOG).unwrap()).unwrap();
            assert!(log.starts_with("2026-12-26 10:00 UTC  at the start\n  /"), "{log}");
            // The next start finds nothing, and the news stays until it is told.
            let mut fs = mount(fs.into_device().into_bytes());
            assert!(at_start(&mut fs, "later").said.is_empty() && news(&mut fs));
            told(&mut fs);
            assert!(!news(&mut fs));
            let mut s = Session::new_locked(fs, MockHost);
            s.strict_surface = false;
            Provider::sign_in(&mut s, "alice", "1111").unwrap();
            assert!(text(&s.exec("read /home/alice/diary.txt")).contains("no such") && text(&s.exec("read /home/alice/todo.txt")).contains("review"), "{harmed:?}");
        }
    }

    #[test]
    fn what_the_system_keeps_stays_the_systems() {
        let mut fs = mount(harm(disk(), &["/etc/hostname", "/bin/tool", "/System/Library/Packages/a.aap", "/home/alice/todo.txt", "/var/log"]));
        let s = at_start(&mut fs, "now");
        assert!(s.repairs >= 5, "{s:?}");
        for p in ["/etc/hostname", "/bin/tool"] { let n = fs.stat(&Cred::KERNEL, p).unwrap(); assert_eq!((n.owner, n.sphere), (aurafs::SYSTEM_UID, Sphere::Private), "{p}"); }
        assert_eq!(fs.stat(&Cred::KERNEL, "/var/log").unwrap().sphere, Sphere::System);
        // What comes with the system is written anew, for everybody.
        for p in ["/bin/tool", "/System/Library/Packages/a.aap"] {
            seed::put_file(&mut fs, p, b"program two").unwrap();
            assert_eq!(fs.read_file(&ALICE, p).unwrap(), b"program two");
        }
        // An encrypted file is of the one whose key opens it.
        let mut s = Session::new_locked(fs, MockHost);
        (s.strict_surface, s.fixtures) = (false, true);
        Provider::sign_in(&mut s, "admin", "0000").unwrap();
        assert!(text(&s.exec("owner /home/alice/todo.txt")).contains('#'));
        assert!(text(&s.exec("owner /home/alice/todo.txt bob")).contains("encrypted"));
        assert!(text(&s.exec("owner /home/alice/todo.txt alice")).contains("belongs to alice now"));
        Provider::sign_in(&mut s, "alice", "1111").unwrap();
        assert!(text(&s.exec("read /home/alice/todo.txt")).contains("review"));
        // In a running system the administrator is told that this takes a restart.
        let mut s = Session::new(mount(harm(disk(), &["/bin/tool", "/home/bob/diary.txt"])), MockHost, "alice");
        s.strict_surface = false;
        let t = text(&s.exec("check"));
        assert!(t.contains("only the admin sees where") && !t.contains("/bin") && !t.contains("diary") && !t.contains("bob"), "{t}");
        assert!(text(&s.exec("check repair")).contains("only the admin"));
        let mut s = Session::new(s.fs.root, MockHost, "admin");
        s.strict_surface = false;
        let t = text(&s.exec("check"));
        assert!(t.contains("/bin/tool") && t.contains("/home/bob/diary.txt"), "{t}");
        let t = text(&s.exec("check repair"));
        assert!(t.contains("/bin/tool") && t.contains("restart the computer") && !t.contains("NOT REPAIRED"), "{t}");
        assert!(text(&s.exec("check")).contains("clean: no errors") && text(&s.exec("check repair")).contains("/: nothing to repair"));
        assert!(text(&s.exec("read /var/log/repair.log")).contains("check repair\n  /"));
    }

    #[test]
    fn the_administrator_gives_files_back() {
        let mut s = Session::new_locked(mount(disk()), MockHost);
        (s.strict_surface, s.fixtures) = (false, true);
        Provider::sign_in(&mut s, "admin", "0000").unwrap();
        for (p, d) in [("/root/found/letter.txt", "dear alice"), ("/root/found/in/more.txt", "and more"), ("/root/one.txt", "one")] {
            for f in ["/root/found", "/root/found/in"] { let _ = s.exec(&format!("nest {f}")); }
            s.exec(&format!("put {p} \"{d}\""));
        }
        assert!(text(&s.exec("owner /root/one.txt")).ends_with("admin"));
        assert!(text(&s.exec("owner /etc/hostname alice")).contains("belongs to the system") && text(&s.exec("chown /root/one.txt carol")).contains("no account named carol"));
        assert!(s.fs.root.read_raw(&Cred::KERNEL, "/root/one.txt").unwrap().0, "it is encrypted, with the administrator's key");
        s.exec("move /root/found /home/alice/found");
        s.exec("move /root/one.txt /home/alice/one.txt");
        assert!(text(&s.exec("owner /home/alice/found alice")).contains("with 3 in it") && text(&s.exec("chown /home/alice/one.txt alice")).contains("belongs to alice now"));
        // Encrypted with her key, so she reads it with the administrator gone.
        assert!(s.fs.root.read_raw(&Cred::KERNEL, "/home/alice/one.txt").unwrap().0);
        Provider::sign_in(&mut s, "alice", "1111").unwrap();
        assert!(text(&s.exec("read /home/alice/found/in/more.txt")).contains("and more") && text(&s.exec("read /home/alice/one.txt")).contains("one"));
        assert!(text(&s.exec("owner /home/alice/one.txt bob")).contains("only the admin") && text(&s.exec("owner /home/bob/diary.txt")).contains("owner: "));
        assert!(text(&s.exec("owner /home/alice/one.txt")).ends_with("alice"));
        // Somebody whose files are locked cannot be given what is encrypted, and it stays what it was.
        let mut s = Session::new_locked(s.fs.root, MockHost);
        s.strict_surface = false;
        Provider::sign_in(&mut s, "alice", "1111").unwrap();
        let was = s.fs.root.read_raw(&Cred::KERNEL, "/home/alice/one.txt").unwrap();
        assert_eq!(s.fs.give(&Cred::KERNEL, "/home/alice/one.txt", 1001), Err(FsError::Locked));
        assert_eq!((s.fs.root.read_raw(&Cred::KERNEL, "/home/alice/one.txt").unwrap(), s.fs.stat(&Cred::KERNEL, "/home/alice/one.txt").unwrap().owner), (was, 1000));
    }
}
