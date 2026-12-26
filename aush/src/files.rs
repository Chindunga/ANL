//! Byte-stream file access for programs (ABI 1.11 `CALL_OPEN`, `CALL_FREAD`, `CALL_FWRITE`, `CALL_CLOSE`).
//!
//! The kernel moves bytes and never interprets them: archives, digests and every other format are handled by
//! the program that asked. A file opened for reading stays what it was then, whatever is done to it meanwhile: a
//! short one is read at once, a long one is held by the file system (`aurafs::held`) and read in the parts that are
//! asked for. What is written shows when the file is closed, all of it at once, after the checks are made again. Until
//! then a short file waits in memory; a long one goes to the disk as it comes, where nobody sees it (`aurafs::fresh`).
//!
//! Mandatory labels follow the data, not only the call: a process that opened a file for reading at some level
//! may not then store into a file of a lower level (its read level only goes up until it ends). This is what
//! the `dup`, `move` and `unpack` calls check for one call, kept across a program's whole life. It holds whichever way
//! the bytes come and go: open files, the calls `read`, `put` and their like, mapped files; and for all threads together.
use crate::{err_code, sysabi, Session};
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use aurafs::{BlockDevice, Cred, FsError, NodeKind};
use sysabi::Errno;

/// What an open file reads from, or will hold.
pub enum Data {
    Whole(Vec<u8>),
    Held(vfs::Held),
    /// What is written goes to the disk in parts: so many bytes so far.
    Coming(vfs::Coming, usize),
    /// Writing it failed, and what there was of it is gone.
    Failed(FsError),
}
impl Data {
    fn len(&self) -> usize { match self { Data::Whole(d) => d.len(), Data::Held(h) => h.size as usize, Data::Coming(_, n) => *n, Data::Failed(_) => 0 } }
}

pub struct Open {
    pub pid: u32,
    pub id: u32,
    pub path: String,
    /// None for a read; Some(append) for a write.
    pub write: Option<bool>,
    pub data: Data,
}

#[derive(Default)]
pub struct Files {
    pub open: Vec<Open>,
    /// The highest label of what each process has read.
    pub level: BTreeMap<u32, u8>,
    /// Files that a process has mapped to be written: what it stores there shows at once. (Kept until it ends.)
    pub mapped: Vec<(u32, String)>,
    /// The process a thread belongs to.
    process: Option<fn(u32) -> u32>,
    next: u32,
}

impl Files {
    /// The shell begins another command: what the one before it read is on the screen and no longer in its hands.
    pub fn next_command(&mut self, shell: u32) { if !self.open.iter().any(|o| o.pid == shell) { self.level.remove(&shell); } }
    /// `process`: the process that a thread belongs to.
    pub fn new(process: fn(u32) -> u32) -> Files { Files { process: Some(process), ..Files::default() } }
    /// Bytes held for open files, all processes together.
    pub fn held(&self) -> usize { self.open.iter().map(|o| match &o.data { Data::Whole(d) => d.capacity(), _ => 0 }).sum() }
    fn of(&self, pid: u32) -> u32 { self.process.map_or(pid, |f| f(pid)) }
    fn find(&mut self, pid: u32, id: &str) -> Option<usize> {
        let id: u32 = id.parse().ok()?;
        self.open.iter().position(|o| o.pid == pid && o.id == id)
    }
}

/// Bytes of open files the kernel holds for everyone at once.
pub const HELD_MAX: usize = 48 << 20;
/// Files at least this long are read in parts where the file system can. Reading a shorter one takes no longer than
/// it takes to ask, and all of it is checked at once.
pub const IN_PARTS_FROM: u64 = 256 << 10;

fn fs_errno(e: FsError) -> Errno {
    match e { FsError::NotFound => Errno::NoEnt, FsError::Denied | FsError::ReadOnly => Errno::Acces, FsError::NoSpace | FsError::Quota => Errno::NoSpc, FsError::TooLarge => Errno::TooBig, FsError::NoMemory => Errno::NoMem, _ => Errno::Inval }
}
/// What a program is told when a file it has open can be used no longer.
fn gone(e: FsError, what: &str) -> String {
    if e == FsError::NotFound { err_code(Errno::Pipe, what) } else { err_code(fs_errno(e), e.as_str()) }
}
const NOT_READ: &str = "the file can no longer be read: it was destroyed, or its volume or its key is gone";
const NOT_WRITTEN: &str = "the file can no longer be written: its volume or its key is gone";

impl<D: BlockDevice, H: crate::Host> Session<D, H> {
    /// Forgets the files of processes for which `alive` is false (their writes are dropped).
    pub fn files_reap(&mut self, files: &mut Files, alive: impl Fn(u32) -> bool) {
        for i in (0..files.open.len()).rev() {
            if !alive(files.open[i].pid) {
                match files.open.swap_remove(i).data { Data::Held(h) => self.fs.release(h), Data::Coming(w, _) => self.fs.abandon(w), _ => {} }
            }
        }
        files.level.retain(|p, _| alive(*p));
        files.mapped.retain(|(p, _)| alive(*p));
    }

    /// `CALL_OPEN` for process `pid`, signed in as `self.me`. Ok is the answer line.
    pub fn file_open(&mut self, files: &mut Files, pid: u32, path: &str, mode: &str) -> Result<String, String> {
        let c = self.cred();
        let p = self.abs(path);
        let write = match mode { "r" => None, "w" => Some(false), "a" => Some(true), _ => return Err(err_code(Errno::Inval, "mode is r, w or a")) };
        if files.open.iter().filter(|o| o.pid == pid).count() >= sysabi::FILE_OPEN_MAX { return Err(err_code(Errno::Again, "too many open files")); }
        if let Some(m) = self.mac_check(&c, if write.is_some() { crate::calls::PUT } else { crate::calls::READ }, &[p.as_str()]) {
            self.audit_denial(None, &format!("{} refused: {}", if write.is_some() { "write" } else { "read" }, m));
            return Err(err_code(Errno::Acces, &m));
        }
        let data = match write {
            None => {
                let st = self.fs.stat(&c, &p).map_err(|e| err_code(fs_errno(e), e.as_str()))?;
                if st.kind == NodeKind::Dir { return Err(err_code(Errno::Inval, "is a folder")); }
                let held = if st.size < IN_PARTS_FROM { Err(FsError::Unsupported) } else { self.fs.hold(&c, &p) };
                let d = match held {
                    Ok(h) => Data::Held(h),
                    Err(FsError::Unsupported) => {
                        if st.size as usize > sysabi::FILE_BYTES_MAX { return Err(err_code(Errno::TooBig, "file is larger than 32 MiB, and its volume reads files only whole")); }
                        if files.held() + st.size as usize > HELD_MAX { return Err(err_code(Errno::Again, "too many bytes held for open files; try again")); }
                        match self.fs.read_file(&c, &p) {
                            // The size of a symbolic link is its own, and says nothing of what it leads to.
                            Ok(d) if files.held() + d.len() > HELD_MAX => return Err(err_code(Errno::Again, "too many bytes held for open files; try again")),
                            Err(FsError::TooLarge) => Data::Held(self.fs.hold(&c, &p).map_err(|e| err_code(fs_errno(e), e.as_str()))?),
                            r => Data::Whole(r.map_err(|e| err_code(fs_errno(e), e.as_str()))?),
                        }
                    }
                    Err(e) => return Err(err_code(fs_errno(e), e.as_str())),
                };
                if let Err(why) = self.may_read(files, pid, &p) {
                    if let Data::Held(h) = d { self.fs.release(h); }
                    return Err(err_code(Errno::Acces, &why));
                }
                d
            }
            Some(_) => {
                self.store_check(files, pid, &c, &p)?;
                Data::Whole(Vec::new())
            }
        };
        files.next = files.next.wrapping_add(1).max(1);
        let id = files.next;
        let size = data.len();
        files.open.push(Open { pid, id, path: p, write, data });
        Ok(format!("ok {} {}", id, size))
    }

    /// What is in `p` is given to `pid`, and is from then on part of what its process holds. Err: it is not to have it.
    pub fn may_read(&mut self, files: &mut Files, pid: u32, p: &str) -> Result<(), String> {
        let (l, who) = (self.label_of(p), files.of(pid));
        if l <= files.level.get(&who).copied().unwrap_or(0) { return Ok(()); }
        for i in 0..files.mapped.len() {
            if files.mapped[i].0 != who { continue; }
            let to = self.label_of(&files.mapped[i].1);
            if to < l {
                let m = format!("this process has mapped {}, which is {}, to write to it; it may not read {} data", files.mapped[i].1, crate::mac::name(to), crate::mac::name(l));
                self.audit_denial(None, &format!("read refused: {}", m));
                return Err(m);
            }
        }
        files.level.insert(who, l);
        Ok(())
    }
    /// Whether what the process of `pid` has read may be stored in `p`.
    pub fn may_store(&mut self, files: &Files, pid: u32, p: &str) -> Result<(), String> {
        let read = files.level.get(&files.of(pid)).copied().unwrap_or(0);
        if read == 0 { return Ok(()); }
        let l = self.label_of(p);
        if l >= read { return Ok(()); }
        let m = format!("this process read {} data; it may not store it in {}, which is {}", crate::mac::name(read), p, crate::mac::name(l));
        self.audit_denial(None, &format!("write refused: {}", m));
        Err(m)
    }
    /// `pid` maps `p` to write to it.
    pub fn maps(&mut self, files: &mut Files, pid: u32, p: &str) -> Result<(), String> {
        self.may_read(files, pid, p)?;
        self.may_store(files, pid, p)?;
        let e = (files.of(pid), String::from(p));
        if !files.mapped.contains(&e) { files.mapped.push(e); }
        Ok(())
    }
    /// What `app` writes to its log is stored too.
    pub fn log_flow(&mut self, files: &Files, pid: u32, app: &str) -> Result<(), String> { let p = self.applog_path(app); self.may_store(files, pid, &p) }
    /// The calls that move contents by themselves: `read`, `sum` and `tag` give a program what is in a file, `put`, `add` and `tag`
    /// store what it hands over. Err: why this one may not. What a person types in the Terminal (`typed`) is not what the shell program has read.
    pub fn call_flow(&mut self, files: &mut Files, pid: u32, id: u8, a: &[&str], typed: bool) -> Result<(), String> {
        use crate::calls::{ADD, PUT, READ, SUM, TAG};
        let c = self.cred();
        let read = match (id, a.len()) { (READ, 1..) | (TAG, 1 | 2) => 1, (SUM, n) => n, _ => 0 };
        for p in &a[..read] {
            let p = self.abs(p);
            // (What the call will refuse anyway is not read.)
            if self.mac_allows(&c, &p, false) && self.fs.stat(&c, &p).is_ok() { self.may_read(files, pid, &p)?; }
        }
        match (id, a.first()) {
            (PUT | ADD | TAG, Some(p)) if read == 0 && !typed => { let p = self.abs(p); self.may_store(files, pid, &p) }
            _ => Ok(()),
        }
    }

    /// Whether `pid` may store into `p` now: sealed folders, labels (its read level), and write access.
    fn store_check(&mut self, files: &Files, pid: u32, c: &Cred, p: &str) -> Result<(), String> {
        if apppkg::system_integrity(p) { return Err(err_code(Errno::Perm, "/System is sealed by System Integrity")); }
        self.may_store(files, pid, p).map_err(|why| err_code(Errno::Acces, &why))?;
        match self.fs.stat(c, p) {
            Ok(st) if st.kind == NodeKind::Dir => Err(err_code(Errno::Inval, "is a folder")),
            Ok(_) => self.fs.check_write(c, p).map_err(|e| err_code(fs_errno(e), e.as_str())),
            Err(FsError::NotFound) => {
                let parent = p.rsplit_once('/').map(|(a, _)| if a.is_empty() { "/" } else { a }).unwrap_or("/");
                match self.fs.stat(c, parent) {
                    Ok(st) if st.kind == NodeKind::Dir => Ok(()),
                    Ok(_) => Err(err_code(Errno::Inval, "the folder above is a file")),
                    Err(e) => Err(err_code(fs_errno(e), e.as_str())),
                }
            }
            Err(e) => Err(err_code(fs_errno(e), e.as_str())),
        }
    }

    /// `CALL_FREAD`: the answer line, then the bytes.
    pub fn file_read(&mut self, files: &mut Files, pid: u32, id: &str, off: &str, len: &str) -> Result<(String, Vec<u8>), String> {
        let i = files.find(pid, id).ok_or_else(|| err_code(Errno::BadF, "no such open file"))?;
        let o = &files.open[i];
        if o.write.is_some() { return Err(err_code(Errno::BadF, "opened for writing")); }
        let (Ok(off), Ok(len)) = (off.parse::<usize>(), len.parse::<usize>()) else { return Err(err_code(Errno::Inval, "offset and length are numbers")) };
        let start = off.min(o.data.len());
        let len = len.min(sysabi::FILE_CHUNK_MAX).min(o.data.len() - start);
        let bytes = match &o.data {
            Data::Whole(d) => d[start..start + len].to_vec(),
            Data::Held(h) => self.fs.held_read(h, start as u64, len).map_err(|e| gone(e, NOT_READ))?,
            Data::Coming(..) | Data::Failed(_) => return Err(err_code(Errno::BadF, "opened for writing")),
        };
        Ok((format!("ok {}", bytes.len()), bytes))
    }

    /// `CALL_FWRITE`: adds `bytes` to what the file will hold. After an error of the disk it can only be closed.
    pub fn file_write(&mut self, files: &mut Files, pid: u32, id: &str, bytes: &[u8]) -> Result<String, String> {
        let i = files.find(pid, id).ok_or_else(|| err_code(Errno::BadF, "no such open file"))?;
        let (held, c) = (files.held(), self.cred());
        let o = &mut files.open[i];
        let Some(append) = o.write else { return Err(err_code(Errno::BadF, "opened for reading")) };
        // Long enough: from here on it goes to the disk as it comes. (What is added to a file goes there at once, at the
        // end: others may add to it meanwhile.)
        if let Data::Whole(d) = &mut o.data {
            if !append && d.len() + bytes.len() > self.fs.whole_up_to(&o.path) {
                match self.fs.begin(&c, &o.path, 0) {
                    Ok(w) => {
                        let d = core::mem::take(d);
                        o.data = match self.fs.put(&w, &d) { Ok(()) => Data::Coming(w, d.len()), Err(e) => Data::Failed(e) };
                    }
                    Err(FsError::Unsupported) => {}
                    Err(e) => return Err(err_code(fs_errno(e), e.as_str())),
                }
            }
        }
        match &mut o.data {
            Data::Whole(d) => {
                let n = d.len() + bytes.len();
                if n > sysabi::FILE_BYTES_MAX { return Err(err_code(Errno::TooBig, if append { "at most 32 MiB can be added to a file at once" } else { "a file on this volume can be written only whole, and hold at most 32 MiB" })); }
                if n > d.capacity() {
                    // A little ahead, and no more: the memory is the kernel's.
                    let more = (n + (n / 4).max(64 << 10)).min(sysabi::FILE_BYTES_MAX) - d.len();
                    if held + d.len() + more - d.capacity() > HELD_MAX { return Err(err_code(Errno::Again, "too many bytes held for open files; try again")); }
                    if d.try_reserve_exact(more).is_err() { return Err(err_code(Errno::NoMem, "out of memory")); }
                }
                d.extend_from_slice(bytes);
            }
            Data::Coming(w, n) => match self.fs.put(w, bytes) { Ok(()) => *n += bytes.len(), Err(e) => o.data = Data::Failed(e) },
            _ => {}
        }
        match &o.data { Data::Failed(e) => Err(gone(*e, NOT_WRITTEN)), d => Ok(format!("ok {}", d.len())) }
    }

    /// `CALL_LIST` (ABI 1.12): a folder's entries as `view` records, checked as `look`. Ok is the answer line.
    pub fn file_list(&mut self, path: &str) -> Result<(String, Vec<u8>), String> {
        let c = self.cred();
        let p = self.abs(path);
        if let Some(m) = self.mac_check(&c, crate::calls::LOOK, &[p.as_str()]) {
            self.audit_denial(None, &format!("list refused: {}", m));
            return Err(err_code(Errno::Acces, &m));
        }
        let items = self.fs.list(&c, &p).map_err(|e| err_code(fs_errno(e), e.as_str()))?;
        let rows: Vec<crate::view::Entry> = items.into_iter().map(|it| crate::view::Entry {
            kind: match it.kind { NodeKind::Dir => 'd', NodeKind::App => 'a', _ => 'f' },
            sphere: String::from(it.sphere.as_str()), owner: self.owner_name(it.owner), size: it.size, name: it.name,
        }).collect();
        Ok((format!("ok {}", rows.len()), crate::view::encode_entries(&rows)))
    }

    /// `CALL_STAT` (ABI 1.12): one node's facts as `view` records, checked as `info`.
    pub fn file_stat(&mut self, path: &str) -> Result<(String, Vec<u8>), String> {
        let c = self.cred();
        let p = self.abs(path);
        if let Some(m) = self.mac_check(&c, crate::calls::INFO, &[p.as_str()]) {
            self.audit_denial(None, &format!("stat refused: {}", m));
            return Err(err_code(Errno::Acces, &m));
        }
        let st = self.fs.stat(&c, &p).map_err(|e| err_code(fs_errno(e), e.as_str()))?;
        let mut f = crate::view::Facts {
            kind: String::from(match st.kind { NodeKind::Dir => "folder", NodeKind::App => "app", _ => "file" }),
            sphere: String::from(st.sphere.as_str()), owner: self.owner_name(st.owner), uid: st.owner,
            size: st.size, blocks: st.blocks, extents: st.extents as u64, ino: st.ino as u64, mtime: st.mtime,
            modified: if st.mtime == 0 { String::new() } else { crate::backup::when(st.mtime, self.host.zone()) },
            ..Default::default()
        };
        if let Ok(at) = self.fs.attrs(&c, &p) {
            f.allowed = at.acl.iter().map(|(uid, r)| (self.owner_name(*uid), r & aurafs::ACL_WRITE != 0)).collect();
            f.tags = at.xattrs.len();
        }
        Ok((String::from("ok"), crate::view::encode_facts(&f)))
    }

    /// `CALL_CLOSE`: what was written takes its place now, as one piece (or with `discard`, is dropped).
    pub fn file_close(&mut self, files: &mut Files, pid: u32, id: &str, discard: bool) -> Result<String, String> {
        let i = files.find(pid, id).ok_or_else(|| err_code(Errno::BadF, "no such open file"))?;
        let o = files.open.remove(i);
        let c = self.cred();
        let data = match o.data {
            Data::Whole(d) => d,
            Data::Held(h) => { self.fs.release(h); return Ok(String::from("ok")); }
            Data::Coming(w, _) if discard => { self.fs.abandon(w); return Ok(String::from("ok")); }
            Data::Coming(w, _) => {
                if let Err(e) = self.store_check(files, pid, &c, &o.path) { self.fs.abandon(w); return Err(e); }
                self.fs.finish(&c, w).map_err(|e| gone(e, NOT_WRITTEN))?;
                self.mounts_changed();
                return Ok(String::from("ok"));
            }
            Data::Failed(_) if discard => return Ok(String::from("ok")),
            Data::Failed(e) => return Err(gone(e, NOT_WRITTEN)),
        };
        let Some(append) = o.write.filter(|_| !discard) else { return Ok(String::from("ok")) };
        self.store_check(files, pid, &c, &o.path)?;
        if self.fs.stat(&c, &o.path).is_err() { self.fs.touch(&c, &o.path).map_err(|e| err_code(fs_errno(e), e.as_str()))?; }
        let mut r = self.fs.write_file(&c, &o.path, &data, append);
        if append && r == Err(FsError::Corrupt) && o.path.starts_with("/var/log/") { r = self.fs.root.log(&o.path, &data); }
        r.map_err(|e| err_code(fs_errno(e), e.as_str()))?;
        self.mounts_changed();
        Ok(String::from("ok"))
    }
}
