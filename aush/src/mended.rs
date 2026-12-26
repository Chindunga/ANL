//! After a repair of the system disk (`check repair`, or at the start when the mount found damage).
//!
//! A repair gives to the administrator whatever it cannot tell the owner of. Of the folders that come with the system, of
//! people's homes and of the list of accounts it is known whose they are and who may see them, so they get that back. What
//! was done is written down where only the administrator reads it, as it names other people's files.
use crate::*;

pub const LOG: &str = "/var/log/repair.log";
/// On the report while no administrator has been told of it.
const NEWS: &str = "system.news";
/// What there is to tell: the disk was repaired; files on it are damaged.
pub const REPAIRED: u8 = 1;
pub const DAMAGED: u8 = 2;
/// Where the system keeps files of its own.
const OWN: [&str; 7] = ["/bin/", "/etc/", "/var/", "/System/", "/Library/", "/boot/", "/opt/"];
/// A report that has become longer than this begins anew.
const LOG_MAX: u64 = 256 << 10;

/// To be called after each repair of the system disk. `lines`: what it said; what is done here is added. `when`: date, time and how it came to it.
/// `tell`: an administrator has yet to hear of it. Answers whether files of the system are among what lost its rights: the
/// next start writes those anew.
pub fn settle<D: BlockDevice>(fs: &mut AuraFs<D>, lines: &mut Vec<String>, when: &str, tell: bool) -> Result<bool, FsError> {
    let k = Cred::KERNEL;
    let given = fs.take_given();
    let mut anew = false;
    if !given.is_empty() {
        let mut back = |fs: &mut AuraFs<D>, p: &str, kind: NodeKind, owner: u32, s: Sphere| if fs.stat(&k, p).is_ok_and(|n| n.kind == kind && given.contains(&n.ino)) {
            // (In this order: a private file of the administrator would be encrypted.)
            let r = fs.chown(&k, p, owner).and_then(|()| fs.set_sphere(&k, p, s));
            lines.push(match r { Ok(()) => format!("{p}: whose it is was known all the same; given back"), Err(e) => format!("NOT REPAIRED: {p} could not be given back ({})", e.as_str()) });
        };
        for (p, s) in seed::folders() { back(fs, &p, NodeKind::Dir, 0, s); }
        for (home, uid) in homes(fs) { back(fs, &home, NodeKind::Dir, uid, Sphere::Private); }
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
    report(fs, when, lines, if tell { REPAIRED } else { 0 })?;
    Ok(anew)
}

/// Adds to the report that only the administrator reads. `tell`: what that person has yet to hear of.
pub(crate) fn report<D: BlockDevice>(fs: &mut AuraFs<D>, when: &str, lines: &[String], tell: u8) -> Result<(), FsError> {
    let k = Cred::KERNEL;
    let mut body = format!("{}\n", when);
    for l in lines { body.push_str("  "); body.push_str(l); body.push('\n'); }
    match fs.stat(&k, LOG) {
        // Not one that somebody else may read.
        Ok(n) if n.kind == NodeKind::File && n.sphere == Sphere::Private && n.owner == aurafs::SYSTEM_UID => fs.write_file(&k, LOG, body.as_bytes(), n.size < LOG_MAX)?,
        Ok(_) => return Err(FsError::Exists),
        Err(_) => fs.provision_file(LOG, aurafs::SYSTEM_UID, Sphere::Private, NodeKind::File, body.as_bytes())?,
    }
    // (Volumes from before version 3 have no attributes: there nobody is told but by the log.)
    if tell != 0 { let all = tell | news(fs); let _ = fs.xattr_set(&k, LOG, NEWS, Some(&[b'0' + all])); }
    fs.sync()
}

/// A second list of accounts: without the first nobody can sign in. Its first line has when the first list was written, and
/// the digest of what follows.
pub const COPY: &str = "/etc/aura/users.copy";
const COPY_HEAD: &str = "aurora-accounts-copy-v1 ";

/// Writes a file that only the system and the administrator read.
pub(crate) fn put_own<D: BlockDevice>(fs: &mut AuraFs<D>, path: &str, body: &[u8]) -> Result<(), FsError> {
    let k = Cred::KERNEL;
    match fs.stat(&k, path) {
        Ok(n) if n.kind == NodeKind::File && n.sphere == Sphere::Private && n.owner == aurafs::SYSTEM_UID => return fs.write_file(&k, path, body, false),
        Ok(n) if n.kind == NodeKind::File => fs.remove(&k, path)?,
        _ => {}
    }
    fs.provision_file(path, aurafs::SYSTEM_UID, Sphere::Private, NodeKind::File, body)
}

/// Writes the copy of the list of accounts, `body`, that was just written.
pub fn copy_accounts<D: BlockDevice>(fs: &mut AuraFs<D>, body: &str) -> Result<(), FsError> {
    let at = fs.stat(&Cred::KERNEL, seed::USERS)?.mtime;
    let text = zeroize::Zeroizing::new(format!("{}{} {}\n{}", COPY_HEAD, at, aurora_crypto::hex(&Sha256::digest(body.as_bytes())), body));
    put_own(fs, COPY, text.as_bytes())
}
/// What the copy says, if it is whole: when the list was written, and the list.
fn copy<D: BlockDevice>(fs: &mut AuraFs<D>) -> Option<(u64, String)> {
    let n = fs.stat(&Cred::KERNEL, COPY).ok()?;
    if n.kind != NodeKind::File || n.sphere != Sphere::Private || n.owner != aurafs::SYSTEM_UID { return None; }
    let text = String::from_utf8(fs.read_file(&Cred::KERNEL, COPY).ok()?).ok()?;
    let (head, body) = text.split_once('\n')?;
    let (at, sum) = head.strip_prefix(COPY_HEAD)?.split_once(' ')?;
    if aurora_crypto::hex(&Sha256::digest(body.as_bytes())) != sum { return None; }
    users::parse_whole(body)?;
    Some((at.parse().ok()?, String::from(body)))
}

/// Whether the copy says what the list does.
pub(crate) fn copied<D: BlockDevice>(fs: &mut AuraFs<D>) -> bool {
    let list = fs.read_file(&Cred::KERNEL, seed::USERS).ok();
    list.is_some() && list == copy(fs).map(|(_, c)| c.into_bytes())
}

/// Looks whether the list of accounts and its copy are whole, and renews one from the other. Answers whether the copy had to
/// serve. A list that says something else than its copy was written after it, unless both are from the same time: then the
/// disk gave back something else than was written.
fn look_after_accounts<D: BlockDevice>(fs: &mut AuraFs<D>) -> Result<bool, FsError> {
    let k = Cred::KERNEL;
    let list = fs.read_file(&k, seed::USERS).ok().and_then(|b| String::from_utf8(b).ok());
    let written = fs.stat(&k, seed::USERS).map_or(0, |n| n.mtime);
    // Before the first account there is nothing to copy; and nothing that was before may let somebody set the machine up again.
    if list.as_deref().is_some_and(|l| PendingEnrollment::parse(l).is_some()) { return Ok(false); }
    let whole = list.filter(|l| users::parse_whole(l).is_some());
    match (whole, copy(fs)) {
        (Some(l), Some((_, c))) if l == c => Ok(false),
        (Some(_), Some((at, c))) if at == written => { put_own(fs, seed::USERS, c.as_bytes())?; copy_accounts(fs, &c)?; Ok(true) }
        (Some(l), _) => copy_accounts(fs, &l).map(|()| false),
        (None, Some((_, c))) => { put_own(fs, seed::USERS, c.as_bytes())?; copy_accounts(fs, &c)?; Ok(true) }
        (None, None) => Ok(false),
    }
}

/// The homes of all accounts, and whose they are.
fn homes<D: BlockDevice>(fs: &mut AuraFs<D>) -> Vec<(String, u32)> {
    let list = fs.read_file(&Cred::KERNEL, seed::USERS).ok().and_then(|b| users::parse_whole(&String::from_utf8_lossy(&b)));
    list.or_else(|| copy(fs).and_then(|(_, c)| users::parse_whole(&c))).unwrap_or_default().into_iter().map(|a| (a.home, a.uid)).collect()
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
    let mut need: Vec<String> = seed::folders().map(|f| f.0).collect();
    need.extend(homes(fs).into_iter().map(|h| h.0));
    // One that is not there is made (`ensure_layout`), but the accounts and the folders of a new disk always are.
    let gone = need.iter().filter(|p| fs.list(&k, p).is_err_and(|e| e != FsError::NotFound || seed::always(p))).count() + fs.read_file(&k, seed::USERS).is_err() as usize;
    if gone > 0 { out.said.push(format!("{gone} of the folders and files that the system needs cannot be read")); }
    let mut lines = Vec::new();
    if gone > 0 || (!failing && fs.hurt() > 0) {
        match fs.repair(&k) { Ok(l) => lines = l, Err(e) => out.said.push(format!("the repair stopped: {}", e.as_str())) }
    }
    match look_after_accounts(fs) {
        Ok(true) => {
            out.said.push(String::from("the list of accounts was damaged; its copy is in use"));
            lines.push(format!("{}: it was damaged; made anew from its copy", seed::USERS));
        }
        Ok(false) => {}
        // (A full disk; the list itself is whole.)
        Err(e) => out.said.push(format!("the list of accounts could not be copied: {}", e.as_str())),
    }
    out.failing = fs.unreadable() > 0;
    if lines.is_empty() { return out; }
    if let Err(e) = settle(fs, &mut lines, when, true) { out.said.push(format!("{} could not be written: {}", LOG, e.as_str())); }
    out.repairs = lines.len();
    let not = lines.iter().filter(|l| l.starts_with("NOT REPAIRED")).count();
    out.said.push(format!("repaired: {} line(s) in {}{}", lines.len(), LOG, if not > 0 { format!(", {not} of them could not be") } else { String::new() }));
    out
}

/// What an administrator has yet to be told of ([`REPAIRED`], [`DAMAGED`]).
pub fn news<D: BlockDevice>(fs: &mut AuraFs<D>) -> u8 { fs.xattr_get(&Cred::KERNEL, LOG, NEWS).ok().and_then(|v| Some(v.first()?.wrapping_sub(b'0') & 3)).unwrap_or(0) }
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
    fn disk() -> Vec<u8> { filled(AuraFs::format(RamDisk::new(4096), "Aurora Disk", 1, 1).unwrap()) }
    /// One of a format in which files have no checksums.
    fn plain() -> Vec<u8> { filled(AuraFs::format_plain(RamDisk::new(4096), "Aurora Disk", 1, 1, aurafs::Compression::None).unwrap()) }
    fn filled(mut fs: AuraFs<RamDisk>) -> Vec<u8> {
        users::set_cost(aurora_crypto::kdf::Cost { m_kib: 64, t: 1, p: 1 });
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
        assert!(s.said.is_empty() && s.repairs == 0 && !s.failing && news(&mut fs) == 0, "{s:?}");
        assert!(fs.stat(&Cred::KERNEL, LOG).is_err());

        let had = mount(disk()).read_file(&Cred::KERNEL, seed::USERS).unwrap().len();
        for harmed in [&[seed::USERS][..], &["/etc/aura"], &["/etc"], &["/etc", "/etc/aura", seed::USERS], &["/home", "/home/alice"]] {
            let d = harm(disk(), harmed);
            if harmed.iter().any(|p| p.starts_with("/etc")) { assert!(Session::new_locked(mount(d.clone()), MockHost).accounts.is_empty(), "{harmed:?}: it is needed for something"); }
            let mut fs = mount(d);
            let s = at_start(&mut fs, "2026-12-26 10:00 UTC  at the start");
            assert!(s.repairs > 0 && !s.failing && s.said.iter().any(|l| l.starts_with("repaired: ")), "{harmed:?}: {s:?}");
            assert!(s.said.iter().all(|l| !l.contains("alice") && !l.contains("users")), "{s:?}");
            assert_eq!(news(&mut fs), REPAIRED);
            // Everything is whose it was, and nobody reads more than before.
            assert!(harmed == [seed::USERS] || s.repairs > harmed.len(), "it says what it gave back: {s:?}");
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
            assert!(at_start(&mut fs, "later").said.is_empty() && news(&mut fs) == REPAIRED);
            told(&mut fs);
            assert_eq!(news(&mut fs), 0);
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
        // (With the administrator's key at hand, as in a session.)
        let mut s = Session::new_locked(mount(harm(s.fs.root.into_device().into_bytes(), &[seed::USERS])), MockHost);
        assert!(s.accounts.is_empty());
        s.accounts = users::parse_whole(&String::from_utf8(mount(disk()).read_file(&Cred::KERNEL, seed::USERS).unwrap()).unwrap()).unwrap();
        for u in [0, 1000, 1001] { s.fs.root.require_encryption(u); }
        (s.strict_surface, s.fixtures) = (false, true);
        Provider::sign_in(&mut s, "admin", "0000").unwrap();
        let t = text(&s.exec("check"));
        assert!(t.contains("/bin/tool") && t.contains("/home/bob/diary.txt"), "{t}");
        let t = text(&s.exec("check repair"));
        assert!(t.contains("/bin/tool") && t.contains("restart the computer") && !t.contains("NOT REPAIRED"), "{t}");
        assert!(text(&s.exec("check")).contains("clean: no errors") && text(&s.exec("check repair")).contains("/: nothing to repair"));
        assert!(text(&s.exec("read /var/log/repair.log")).contains("check repair\n  /"));
        for p in ["/bin/tool", seed::USERS] {
            let n = s.fs.root.stat(&Cred::KERNEL, p).unwrap();
            assert_eq!((n.owner, n.sphere, s.fs.root.read_raw(&Cred::KERNEL, p).unwrap().0), (aurafs::SYSTEM_UID, Sphere::Private, false), "{p}");
        }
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

    #[test]
    fn the_list_of_accounts_has_a_copy() { for d in [plain(), disk()] { a_copy_of(d); } }
    fn a_copy_of(disk: Vec<u8>) {
        let k = Cred::KERNEL;
        let body = |fs: &mut AuraFs<RamDisk>, p: &str| fs.read_file(&k, p).map(|b| String::from_utf8(b).unwrap());
        // The first start after an update makes it, and nobody is told of that.
        let mut fs = mount(disk);
        assert!(at_start(&mut fs, "now").said.is_empty() && news(&mut fs) == 0);
        let list = body(&mut fs, seed::USERS).unwrap();
        assert!(body(&mut fs, COPY).unwrap().ends_with(&list));
        let n = fs.stat(&k, COPY).unwrap();
        assert_eq!((n.owner, n.sphere), (aurafs::SYSTEM_UID, Sphere::Private));
        assert_eq!(fs.read_file(&ALICE, COPY), Err(FsError::Denied));
        let good = fs.into_device().into_bytes();

        // Where the list's text is on the disk.
        let at_disk = |d: &[u8]| { let line = list.lines().next().unwrap().as_bytes(); let all: Vec<usize> = (0..d.len() - line.len()).step_by(aurafs::BLOCK).filter(|&i| d[i..].starts_with(line)).collect(); all };
        let restored = |mut fs: AuraFs<RamDisk>, what: &str| {
            let s = at_start(&mut fs, "now");
            assert!(s.said.iter().any(|l| l.contains("its copy is in use")) && s.repairs >= 1, "{what}: {s:?}");
            assert_eq!(body(&mut fs, seed::USERS).unwrap(), list, "{what}");
            assert_eq!((fs.stat(&k, seed::USERS).unwrap().owner, fs.stat(&k, seed::USERS).unwrap().sphere), (aurafs::SYSTEM_UID, Sphere::Private));
            assert!(news(&mut fs) == REPAIRED && body(&mut fs, LOG).unwrap().contains("made anew from its copy"));
            let mut fs = mount(fs.into_device().into_bytes());
            assert!(at_start(&mut fs, "later").said.is_empty(), "{what}");
            let mut s = Session::new_locked(fs, MockHost);
            Provider::sign_in(&mut s, "alice", "1111").unwrap();
        };
        // One wrong letter in it, which without checksums only the copy tells. (Of two bits: one is put right with them.)
        let mut d = good.clone();
        for at in at_disk(&d) { d[at + list.find("$").unwrap() + 40] ^= 5; }
        restored(mount(d), "a wrong letter");
        // The whole block gone, or the record, or the entry.
        let mut d = good.clone();
        for at in at_disk(&d) { d[at..at + aurafs::BLOCK].fill(0xEE); }
        restored(mount(d), "a block");
        let ino = mount(good.clone()).stat(&k, seed::USERS).unwrap().ino;
        let mut d = good.clone();
        let at = u32::from_le_bytes(d[36..40].try_into().unwrap()) as usize * aurafs::BLOCK + ino as usize * 128;
        d[at..at + 128].fill(0x5A);
        restored(mount(d), "the record");
        let mut fs = mount(good.clone());
        fs.remove(&k, seed::USERS).unwrap();
        restored(fs, "the entry");

        // A list that was written after the copy is the one that counts, and so is one whose copy is damaged.
        let newer = list.replace(":bob:", ":rob:");
        let mut fs = mount(good.clone());
        fs.set_clock(500);
        fs.write_file(&k, seed::USERS, newer.as_bytes(), false).unwrap();
        assert!(at_start(&mut fs, "now").said.is_empty());
        assert_eq!(body(&mut fs, seed::USERS).unwrap(), newer);
        assert!(body(&mut fs, COPY).unwrap().ends_with(&newer));
        let mut fs = mount(good.clone());
        let mut c = body(&mut fs, COPY).unwrap().replace(":alice:", ":malic:");
        fs.write_file(&k, COPY, c.as_bytes(), false).unwrap();
        assert!(at_start(&mut fs, "now").said.is_empty() && body(&mut fs, COPY).unwrap().ends_with(&list) && body(&mut fs, seed::USERS).unwrap() == list);
        // Neither one that is damaged itself nor one that somebody else could have written serves for a list that is gone.
        for other in [false, true] {
            let mut fs = mount(good.clone());
            fs.remove(&k, seed::USERS).unwrap();
            if other { c = body(&mut fs, COPY).unwrap(); fs.remove(&k, COPY).unwrap(); fs.provision_file(COPY, 1000, Sphere::Private, NodeKind::File, c.as_bytes()).unwrap(); }
            else { fs.write_file(&k, COPY, c.as_bytes(), false).unwrap(); }
            at_start(&mut fs, "now");
            assert!(fs.stat(&k, seed::USERS).is_err() && Session::new_locked(fs, MockHost).accounts.is_empty());
        }
        // A list that is lost while the computer runs is written anew from what is known there, and nobody else can read it.
        let mut s = Session::new_locked(mount(good.clone()), MockHost);
        (s.strict_surface, s.fixtures) = (false, true);
        Provider::sign_in(&mut s, "admin", "0000").unwrap();
        for lost in [false, true] {
            if lost { s.fs.root.remove(&k, seed::USERS).unwrap(); } else { s.fs.root.write_file(&k, seed::USERS, b"noise", false).unwrap(); }
            s.fs.root.remove(&k, COPY).unwrap();
            // (Something else for the repair to do.)
            let mut d = s.fs.root.device().data.clone();
            d = harm(d, &["/home/alice/todo.txt"]);
            let mut fs = mount(d);
            for (u, key) in [(0, [1; 32])] { fs.unlock(u, key); }
            s.fs.root = fs;
            let t = text(&s.exec("check repair"));
            assert!(t.contains("written anew"), "{t}");
            assert_eq!(body(&mut s.fs.root, seed::USERS).unwrap(), format_users(&s.accounts));
            assert!(body(&mut s.fs.root, COPY).is_ok() && s.fs.root.read_file(&ALICE, seed::USERS) == Err(FsError::Denied));
        }
        // Every change of the accounts renews it.
        let mut s = Session::new_locked(mount(good), MockHost);
        (s.strict_surface, s.fixtures) = (false, true);
        Provider::sign_in(&mut s, "alice", "1111").unwrap();
        s.exec("repin 1111 4321");
        let now = body(&mut s.fs.root, seed::USERS).unwrap();
        assert!(now != list && body(&mut s.fs.root, COPY).unwrap().ends_with(&now));
    }

    #[test]
    fn a_machine_that_is_not_set_up_has_no_copy_of_its_code() {
        let mut fs = AuraFs::format(RamDisk::new(4096), "Aurora Disk", 1, 1).unwrap();
        seed::populate(&mut fs, PendingEnrollment::from_verifiers([7; 32], None)).unwrap();
        assert!(at_start(&mut fs, "now").said.is_empty());
        assert!(fs.stat(&Cred::KERNEL, COPY).is_err());
        assert!(!Session::new_locked(fs, MockHost).enrollment.is_none());
    }
}
