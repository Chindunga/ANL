//! Byte-stream file access for programs (ABI 1.11 `CALL_OPEN`, `CALL_FREAD`, `CALL_FWRITE`, `CALL_CLOSE`).
//!
//! The kernel moves bytes and never interprets them: archives, digests and every other format are handled by
//! the program that asked. A file opened for reading stays what it was then, whatever is done to it meanwhile: a
//! short one is read at once, a long one is held by the file system (`aurafs::held`) and read in the parts that are
//! asked for. A write collects the bytes and stores them in one piece when the file is closed, after the checks are
//! made again.
//!
//! Mandatory labels follow the data, not only the call: a process that opened a file for reading at some level
//! may not then store into a file of a lower level (its read level only goes up until it ends). This is what
//! the `dup`, `move` and `unpack` calls check for one call, kept across a program's whole life.
use crate::{err_code, sysabi, Session};
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use aurafs::{BlockDevice, Cred, FsError, NodeKind};
use sysabi::Errno;

/// What an open file reads from, or will hold.
pub enum Data { Whole(Vec<u8>), Held(vfs::Held) }
impl Data {
    fn len(&self) -> usize { match self { Data::Whole(d) => d.len(), Data::Held(h) => h.size as usize } }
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
    /// The highest label each process has read through an open file.
    pub level: BTreeMap<u32, u8>,
    next: u32,
}

impl Files {
    /// Bytes held for open files, all processes together.
    pub fn held(&self) -> usize { self.open.iter().map(|o| match &o.data { Data::Whole(d) => d.capacity(), Data::Held(_) => 0 }).sum() }
    fn find(&mut self, pid: u32, id: &str) -> Option<usize> {
        let id: u32 = id.parse().ok()?;
        self.open.iter().position(|o| o.pid == pid && o.id == id)
    }
}

/// Bytes of open files the kernel holds for everyone at once.
pub const HELD_MAX: usize = 64 << 20;
/// Files at least this long are read in parts where the file system can. Reading a shorter one takes no longer than
/// it takes to ask, and all of it is checked at once.
pub const IN_PARTS_FROM: u64 = 256 << 10;

fn fs_errno(e: FsError) -> Errno {
    match e { FsError::NotFound => Errno::NoEnt, FsError::Denied | FsError::ReadOnly => Errno::Acces, FsError::NoSpace | FsError::Quota => Errno::NoSpc, FsError::TooLarge => Errno::TooBig, _ => Errno::Inval }
}

impl<D: BlockDevice, H: crate::Host> Session<D, H> {
    /// Forgets the files of processes for which `alive` is false (their writes are dropped).
    pub fn files_reap(&mut self, files: &mut Files, alive: impl Fn(u32) -> bool) {
        for i in (0..files.open.len()).rev() {
            if !alive(files.open[i].pid) { if let Data::Held(h) = files.open.swap_remove(i).data { self.fs.release(h); } }
        }
        files.level.retain(|p, _| alive(*p));
    }

    /// `CALL_OPEN` for process `pid`, signed in as `self.me`. Ok is the answer line.
    pub fn file_open(&mut self, files: &mut Files, pid: u32, path: &str, mode: &str) -> Result<String, String> {
        let c = self.cred();
        let p = self.abs(path);
        let write = match mode { "r" => None, "w" => Some(false), "a" => Some(true), _ => return Err(err_code(Errno::Inval, "mode is r, w or a")) };
        if files.open.iter().filter(|o| o.pid == pid).count() >= sysabi::FILE_OPEN_MAX { return Err(err_code(Errno::Again, "too many open files")); }
        if !self.mac_allows(&c, &p, write.is_some()) {
            self.audit_denial(None, &format!("open refused: {} is above this account's clearance", p));
            return Err(err_code(Errno::Acces, "above your clearance"));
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
                        Data::Whole(self.fs.read_file(&c, &p).map_err(|e| err_code(fs_errno(e), e.as_str()))?)
                    }
                    Err(e) => return Err(err_code(fs_errno(e), e.as_str())),
                };
                let l = self.label_of(&p);
                let e = files.level.entry(pid).or_insert(0);
                *e = (*e).max(l);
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

    /// Whether `pid` may store into `p` now: sealed folders, labels (its read level), and write access.
    fn store_check(&mut self, files: &Files, pid: u32, c: &Cred, p: &str) -> Result<(), String> {
        if apppkg::system_integrity(p) { return Err(err_code(Errno::Perm, "/System is sealed by System Integrity")); }
        let read = files.level.get(&pid).copied().unwrap_or(0);
        let l = self.label_of(p);
        if l < read {
            let m = format!("this process read {} data; it may not store it in {}, which is {}", crate::mac::name(read), p, crate::mac::name(l));
            self.audit_denial(None, &format!("write refused: {}", m));
            return Err(err_code(Errno::Acces, &m));
        }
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
            Data::Held(h) => self.fs.held_read(h, start as u64, len).map_err(|e| match e {
                FsError::NotFound => err_code(Errno::Pipe, "the file can no longer be read: it was destroyed, or its volume or its key is gone"),
                e => err_code(fs_errno(e), e.as_str()),
            })?,
        };
        Ok((format!("ok {}", bytes.len()), bytes))
    }

    /// `CALL_FWRITE`: adds `bytes` to what the file will hold.
    pub fn file_write(&mut self, files: &mut Files, pid: u32, id: &str, bytes: &[u8]) -> Result<String, String> {
        let i = files.find(pid, id).ok_or_else(|| err_code(Errno::BadF, "no such open file"))?;
        let held = files.held();
        let o = &mut files.open[i];
        let (Some(_), Data::Whole(d)) = (o.write, &mut o.data) else { return Err(err_code(Errno::BadF, "opened for reading")) };
        if d.len() + bytes.len() > sysabi::FILE_BYTES_MAX { return Err(err_code(Errno::TooBig, "a file written this way holds at most 32 MiB")); }
        if held + bytes.len() > HELD_MAX { return Err(err_code(Errno::Again, "too many bytes held for open files; try again")); }
        if d.try_reserve(bytes.len()).is_err() { return Err(err_code(Errno::NoMem, "out of memory")); }
        d.extend_from_slice(bytes);
        Ok(format!("ok {}", d.len()))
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

    /// `CALL_CLOSE`: a write is stored now, as one piece (or with `discard`, dropped unstored).
    pub fn file_close(&mut self, files: &mut Files, pid: u32, id: &str, discard: bool) -> Result<String, String> {
        let i = files.find(pid, id).ok_or_else(|| err_code(Errno::BadF, "no such open file"))?;
        let o = files.open.remove(i);
        let data = match o.data { Data::Whole(d) => d, Data::Held(h) => { self.fs.release(h); return Ok(String::from("ok")); } };
        let Some(append) = o.write.filter(|_| !discard) else { return Ok(String::from("ok")) };
        let c = self.cred();
        self.store_check(files, pid, &c, &o.path)?;
        if self.fs.stat(&c, &o.path).is_err() { self.fs.touch(&c, &o.path).map_err(|e| err_code(fs_errno(e), e.as_str()))?; }
        self.fs.write_file(&c, &o.path, &data, append).map_err(|e| err_code(fs_errno(e), e.as_str()))?;
        self.mounts_changed();
        Ok(String::from("ok"))
    }
}
