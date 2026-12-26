//! APFS, read-only. Written for AuroraOS from Apple's published "Apple File
//! System Reference" (2020).
//!
//! * The newest valid container superblock is taken from the checkpoint
//!   descriptor area (Fletcher-64 checked).
//! * Object maps (container and volume) resolve virtual object ids at the
//!   current transaction; the file-system B-tree is searched by object id
//!   and record type (fixed and variable key/value nodes).
//! * Every volume in the container is offered as its own mount.
//! * Folders (hashed and plain directory records), file data through
//!   extent records with sparse holes, symbolic links (shown as files that
//!   hold their target).
//! * Not supported (reported as such): encrypted volumes (FileVault),
//!   sealed system volumes, and files stored compressed by macOS
//!   (decmpfs). Writing is not supported.
use crate::parts::{Body, Parts, Units};
use crate::util::{held, le16, le32, le64, parts, read_at, same_name, times, FILE_MAX};
use crate::{Entry, FsError, Result, Sectors, Volume};
use alloc::collections::BTreeSet;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

const ROOT_DIR: u64 = 2;
const T_INODE: u8 = 3;
const T_XATTR: u8 = 4;
const T_EXTENT: u8 = 8;
const T_DREC: u8 = 9;
const S_IFMT: u16 = 0o170000;
const S_IFDIR: u16 = 0o040000;
const S_IFREG: u16 = 0o100000;
const S_IFLNK: u16 = 0o120000;
const UF_COMPRESSED: u32 = 0x20;

/// Fletcher-64 as APFS uses it (over the block after the checksum field).
pub(crate) fn fletcher64(b: &[u8]) -> u64 {
    let m = 0xFFFF_FFFFu64;
    let (mut s1, mut s2) = (0u64, 0u64);
    for w in b[8..].chunks_exact(4) { s1 = (s1 + le32(w, 0) as u64) % m; s2 = (s2 + s1) % m; }
    let c1 = m - ((s1 + s2) % m);
    let c2 = m - ((s1 + c1) % m);
    (c2 << 32) | c1
}
fn valid(b: &[u8]) -> bool { le64(b, 0) == fletcher64(b) }

struct Node { data: Vec<u8>, leaf: bool, fixed: bool, n: usize, toc: usize, keys: usize, vend: usize }

impl Node {
    fn parse(data: Vec<u8>, bs: usize) -> Result<Node> {
        let flags = le16(&data, 32);
        let n = le32(&data, 36) as usize;
        let (to, tl) = (le16(&data, 40) as usize, le16(&data, 42) as usize);
        let toc = 56 + to;
        let keys = toc + tl;
        let vend = if flags & 1 != 0 { bs - 40 } else { bs };
        if keys > bs || n > bs { return Err(FsError::Corrupt); }
        Ok(Node { leaf: flags & 2 != 0, fixed: flags & 4 != 0, n, toc, keys, vend, data })
    }
    /// (key, value) of entry i; fixed nodes use 16-byte keys (object maps).
    fn kv(&self, i: usize) -> Option<(&[u8], &[u8])> {
        let d = &self.data;
        let (ko, kl, vo, vl) = if self.fixed {
            let e = self.toc + i * 4;
            (le16(d, e) as usize, 16, le16(d, e + 2) as usize, if self.leaf { 16 } else { 8 })
        } else {
            let e = self.toc + i * 8;
            (le16(d, e) as usize, le16(d, e + 2) as usize, le16(d, e + 4) as usize, le16(d, e + 6) as usize)
        };
        let k = self.keys + ko;
        if vo > self.vend || k + kl > d.len() { return None; }
        let v = self.vend - vo;
        if v + vl > d.len() { return None; }
        Some((&d[k..k + kl], &d[v..v + vl]))
    }
}

#[derive(Clone)]
#[allow(dead_code)]
pub struct Apfs<S: Sectors> {
    dev: S,
    bs: u64,
    xid: u64,
    omap: u64,
    root: u64,
    name: String,
    serial: u32,
    total: u64,
    used: u64,
    hashed_hint: bool,
    parts: Parts,
}

fn key_id(k: &[u8]) -> (u64, u8) { let h = le64(k, 0); (h & 0x0FFF_FFFF_FFFF_FFFF, (h >> 60) as u8) }

/// Opens an APFS container and returns each readable volume. Encrypted or
/// sealed volumes are skipped, with their names, in the second list.
pub fn open<S: Sectors + Clone>(mut dev: S) -> Result<(Vec<Apfs<S>>, Vec<String>)> {
    let b0 = read_at(&mut dev, 0, 4096)?;
    if &b0[32..36] != b"NXSB" { return Err(FsError::BadMagic); }
    let bs = le32(&b0, 36) as u64;
    if !(4096..=65536).contains(&bs) { return Err(FsError::Unsupported); }
    let mut sb = read_at(&mut dev, 0, bs as usize)?;
    // Newest valid superblock in the checkpoint descriptor area.
    let (dblocks, dbase) = (le32(&sb, 104), le64(&sb, 112));
    if dblocks & 0x8000_0000 == 0 && dblocks < 4096 {
        for i in 0..dblocks as u64 {
            let Ok(b) = times(dbase.saturating_add(i), bs).and_then(|at| read_at(&mut dev, at, bs as usize)) else { continue };
            if &b[32..36] == b"NXSB" && le32(&b, 24) & 0xFFFF == 1 && valid(&b) && le64(&b, 16) > le64(&sb, 16) { sb = b; }
        }
    }
    let xid = le64(&sb, 16);
    let total = times(le64(&sb, 40), bs)?;
    let omap_phys = read_at(&mut dev, times(le64(&sb, 160), bs)?, bs as usize)?;
    let c_omap = le64(&omap_phys, 48);
    let maxfs = (le32(&sb, 180) as usize).min(100);
    let mut out = Vec::new();
    let mut skipped = Vec::new();
    for i in 0..maxfs {
        let oid = le64(&sb, 184 + i * 8);
        if oid == 0 { continue; }
        let probe = Apfs { dev: dev.clone(), bs, xid, omap: c_omap, root: 0, name: String::new(), serial: 0, total, used: 0, hashed_hint: true, parts: Parts::default() };
        let mut probe = probe;
        let Ok(pa) = probe.omap_lookup(c_omap, oid) else { continue };
        let v = read_at(&mut dev, times(pa, bs)?, bs as usize)?;
        if &v[32..36] != b"APSB" { continue; }
        let name = String::from_utf8_lossy(&v[704..960]).trim_end_matches('\0').into();
        let incompat = le64(&v, 56);
        let encrypted = le64(&v, 264) & 1 == 0;
        if encrypted || incompat & 0x20 != 0 { skipped.push(name); continue; }
        let vom = read_at(&mut dev, times(le64(&v, 128), bs)?, bs as usize)?;
        let mut a = Apfs { dev: dev.clone(), bs, xid, omap: le64(&vom, 48), root: 0, name, serial: le32(&v, 240), total, used: le64(&v, 88).saturating_mul(bs), hashed_hint: incompat & 0x9 != 0, parts: Parts::default() };
        a.root = a.omap_lookup(a.omap, le64(&v, 136))?;
        out.push(a);
    }
    Ok((out, skipped))
}

impl<S: Sectors> Apfs<S> {
    fn node(&mut self, paddr: u64) -> Result<Node> {
        let b = read_at(&mut self.dev, times(paddr, self.bs)?, self.bs as usize)?;
        if !valid(&b) { return Err(FsError::Corrupt); }
        Node::parse(b, self.bs as usize)
    }

    /// Physical address of virtual object `oid` (newest version <= xid).
    fn omap_lookup(&mut self, tree: u64, oid: u64) -> Result<u64> {
        let mut at = tree;
        for _ in 0..16 {
            let n = self.node(at)?;
            let mut best: Option<usize> = None;
            for i in 0..n.n {
                let (k, _) = n.kv(i).ok_or(FsError::Corrupt)?;
                let (ko, kx) = (le64(k, 0), le64(k, 8));
                if (ko, kx) <= (oid, self.xid) { best = Some(i); } else { break; }
            }
            let i = best.ok_or(FsError::NotFound)?;
            let (k, v) = n.kv(i).ok_or(FsError::Corrupt)?;
            if n.leaf {
                if le64(k, 0) != oid { return Err(FsError::NotFound); }
                return Ok(le64(v, 8));
            }
            at = le64(v, 0);
        }
        Err(FsError::Corrupt)
    }

    /// All file-system records for (object id, type), in key order.
    fn records(&mut self, oid: u64, ty: u8) -> Result<Vec<(Vec<u8>, Vec<u8>)>> {
        let mut out = Vec::new();
        let root = self.root;
        self.scan(root, oid, ty, &mut out, &mut BTreeSet::new())?;
        Ok(out)
    }
    fn scan(&mut self, paddr: u64, oid: u64, ty: u8, out: &mut Vec<(Vec<u8>, Vec<u8>)>, seen: &mut BTreeSet<u64>) -> Result<()> {
        // A node that is reached twice would make a tree without end of a small one.
        if !seen.insert(paddr) { return Err(FsError::Corrupt); }
        let n = self.node(paddr)?;
        let want = (oid, ty);
        if n.leaf {
            for i in 0..n.n {
                let (k, v) = n.kv(i).ok_or(FsError::Corrupt)?;
                if key_id(k) == want { out.push((k.to_vec(), v.to_vec())); }
            }
            return Ok(());
        }
        let mut kids = Vec::new();
        for i in 0..n.n {
            let (k, v) = n.kv(i).ok_or(FsError::Corrupt)?;
            let here = key_id(k);
            let next = if i + 1 < n.n { n.kv(i + 1).map(|(k, _)| key_id(k)) } else { None };
            if here <= want && next.map(|x| x >= want).unwrap_or(true) { kids.push(le64(v, 0)); }
        }
        for c in kids {
            let omap = self.omap;
            let p = self.omap_lookup(omap, c)?;
            self.scan(p, oid, ty, out, seen)?;
        }
        Ok(())
    }

    /// Read-only consistency check: every node of the file-system tree has a valid checksum and resolves
    /// through the object map; every folder entry names an inode; every inode but the root has a folder entry;
    /// every extent lies inside the container.
    pub fn verify(&mut self) -> Result<Vec<String>> {
        let mut p: Vec<String> = Vec::new();
        let mut recs: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
        let root = self.root;
        self.collect(root, &mut BTreeSet::new(), &mut recs, &mut p);
        let blocks = self.total / self.bs;
        let mut inodes = BTreeSet::new();
        let mut named = BTreeSet::new();
        for (k, v) in &recs {
            let (id, ty) = key_id(k);
            match ty {
                T_INODE => { inodes.insert(id); }
                T_DREC if v.len() >= 8 => { named.insert(le64(v, 0)); }
                T_EXTENT if v.len() >= 16 && k.len() >= 16 => {
                    let (len, phys) = (le64(v, 0) & 0x00FF_FFFF_FFFF_FFFF, le64(v, 8));
                    if phys != 0 && phys.saturating_add(len.div_ceil(self.bs)) > blocks {
                        p.push(format!("extent of object {} at block {} runs past the container", id, phys));
                    }
                }
                _ => {}
            }
        }
        for (k, v) in &recs {
            if key_id(k).1 == T_DREC && v.len() >= 8 && !inodes.contains(&le64(v, 0)) {
                p.push(format!("folder {} names inode {}, which does not exist", key_id(k).0, le64(v, 0)));
            }
        }
        for id in &inodes {
            if *id > ROOT_DIR && !named.contains(id) { p.push(format!("inode {} is in no folder", id)); }
        }
        p.truncate(50);
        Ok(p)
    }

    /// Every record of the tree under `paddr`; damaged nodes go into `p`.
    fn collect(&mut self, paddr: u64, seen: &mut BTreeSet<u64>, out: &mut Vec<(Vec<u8>, Vec<u8>)>, p: &mut Vec<String>) {
        if !seen.insert(paddr) { p.push(format!("tree node at block {} is in the tree twice", paddr)); return; }
        let n = match self.node(paddr) { Ok(n) => n, Err(_) => { p.push(format!("tree node at block {} has a bad checksum or layout", paddr)); return; } };
        for i in 0..n.n {
            let Some((k, v)) = n.kv(i) else { p.push(format!("tree node at block {}: entry {} damaged", paddr, i)); continue };
            if n.leaf { out.push((k.to_vec(), v.to_vec())); continue; }
            let omap = self.omap;
            match self.omap_lookup(omap, le64(v, 0)) {
                Ok(c) => self.collect(c, seen, out, p),
                Err(_) => p.push(format!("object {} is missing from the object map", le64(v, 0))),
            }
        }
    }

    fn inode(&mut self, id: u64) -> Result<Vec<u8>> {
        self.records(id, T_INODE)?.into_iter().next().map(|r| r.1).ok_or(FsError::NotFound)
    }

    fn children(&mut self, dir: u64) -> Result<Vec<(String, u64, u16)>> {
        let mut v = Vec::new();
        for (k, val) in self.records(dir, T_DREC)? {
            let hashed = k.len() >= 12 && 12 + (le32(&k, 8) & 0x3FF) as usize == k.len();
            let (nm, ok) = if hashed { (&k[12..], true) } else if k.len() >= 10 { (&k[10..], 10 + le16(&k, 8) as usize == k.len()) } else { (&k[..0], false) };
            if !ok { continue; }
            let name = String::from_utf8_lossy(nm).trim_end_matches('\0').into();
            v.push((name, le64(&val, 0), le16(&val, 16) & 0xF));
        }
        Ok(v)
    }

    fn walk(&mut self, path: &str) -> Result<u64> {
        let mut cur = ROOT_DIR;
        for p in parts(path) {
            let kids = self.children(cur)?;
            let c = kids.iter().find(|c| c.0 == p).or_else(|| kids.iter().find(|c| same_name(&c.0, p))).ok_or(FsError::NotFound)?;
            cur = c.1;
        }
        Ok(cur)
    }

    /// (mode, size, mtime, private id, bsd flags) from an inode value.
    fn meta(v: &[u8]) -> (u16, u64, u64, u64, u32) {
        let mode = le16(v, 80);
        let mut size = 0;
        if v.len() >= 96 {
            let n = le16(v, 92) as usize;
            let mut data = 96 + n * 4;
            for i in 0..n {
                if 96 + i * 4 + 4 > v.len() { break; }
                let (t, sz) = (v[96 + i * 4], le16(v, 96 + i * 4 + 2) as usize);
                if t == 8 && data + 8 <= v.len() { size = le64(v, data); }
                data += (sz + 7) & !7;
            }
        }
        (mode, size, le64(v, 24) / 1_000_000_000, le64(v, 8), le32(v, 68))
    }

    fn symlink(&mut self, id: u64) -> Result<Vec<u8>> {
        for (k, v) in self.records(id, T_XATTR)? {
            let nl = le16(&k, 8) as usize;
            if k.len() >= 10 + nl && &k[10..10 + nl] == b"com.apple.fs.symlink\0" && le16(&v, 0) & 2 != 0 {
                let l = le16(&v, 2) as usize;
                let mut t = v.get(4..(4 + l).min(v.len())).unwrap_or_default().to_vec();
                while t.last() == Some(&0) { t.pop(); }
                return Ok(t);
            }
        }
        Err(FsError::NotFound)
    }

    /// The file at `path`, or where the symbolic link there leads (up to 8 of them, within the volume).
    fn file(&mut self, path: &str) -> Result<u64> {
        let mut p = String::from(path);
        for _ in 0..8 {
            let id = self.walk(&p)?;
            let v = self.inode(id)?;
            if Self::meta(&v).0 & S_IFMT != S_IFLNK { return Ok(id); }
            p = crate::util::link_target(&p, &self.symlink(id)?);
        }
        Err(FsError::NotFound)
    }

    /// The size of a file, and what its extents are kept under.
    fn contents(&mut self, id: u64) -> Result<(u64, u64)> {
        let v = self.inode(id)?;
        let (mode, size, _, private, bsd) = Self::meta(&v);
        if mode & S_IFMT == S_IFDIR { return Err(FsError::IsDir); }
        if bsd & UF_COMPRESSED != 0 { return Err(FsError::Unsupported); }
        Ok((size, private))
    }

    fn read_id(&mut self, id: u64) -> Result<Vec<u8>> {
        let (size, private) = self.contents(id)?;
        if size > FILE_MAX { return Err(FsError::TooLarge); }
        let mut out = vec![0u8; size as usize];
        for (k, val) in self.records(private, T_EXTENT)? {
            let (log, len, phys) = (le64(&k, 8), le64(&val, 0) & 0x00FF_FFFF_FFFF_FFFF, le64(&val, 8));
            if phys == 0 || log >= size { continue; }
            let n = len.min(size - log) as usize;
            let chunk = read_at(&mut self.dev, times(phys, self.bs)?, n)?;
            out[log as usize..log as usize + n].copy_from_slice(&chunk);
        }
        Ok(out)
    }
}

impl<S: Sectors> Units for Apfs<S> {
    fn parts(&mut self) -> &mut Parts { &mut self.parts }
    fn unit(&self) -> u64 { self.bs }
    fn fetch(&mut self, first: u64, n: u64) -> Result<Vec<u8>> {
        let (at, len) = (times(first, self.bs)?, held(&self.dev, times(n, self.bs)?)?);
        read_at(&mut self.dev, at, len)
    }
}

impl<S: Sectors> Volume for Apfs<S> {
    fn fs_name(&self) -> &'static str { "APFS" }
    fn label(&self) -> String { self.name.clone() }
    fn serial(&self) -> u32 { self.serial }
    fn capacity(&self) -> (u64, u64) { (self.total, self.total.saturating_sub(self.used)) }
    fn read_only(&self) -> bool { true }
    fn list(&mut self, path: &str) -> Result<Vec<Entry>> {
        let d = self.walk(path)?;
        let mut out = Vec::new();
        for (name, id, _) in self.children(d)? {
            if d == ROOT_DIR && matches!(name.as_str(), ".fseventsd" | ".Spotlight-V100" | ".Trashes" | ".TemporaryItems" | ".DocumentRevisions-V100") { continue; }
            let Ok(v) = self.inode(id) else { continue };
            let (mode, size, mtime, _, _) = Self::meta(&v);
            let t = mode & S_IFMT;
            if t != S_IFDIR && t != S_IFREG && t != S_IFLNK { continue; }
            let size = if t == S_IFLNK { self.symlink(id).map(|s| s.len() as u64).unwrap_or(0) } else { size };
            out.push(Entry { name, dir: t == S_IFDIR, size: if t == S_IFDIR { 0 } else { size }, mtime });
        }
        Ok(out)
    }
    fn stat(&mut self, path: &str) -> Result<Entry> {
        let id = self.walk(path)?;
        let v = self.inode(id)?;
        let (mode, size, mtime, _, _) = Self::meta(&v);
        let dir = mode & S_IFMT == S_IFDIR;
        Ok(Entry { name: parts(path).last().map(|s| String::from(*s)).unwrap_or_default(), dir, size: if dir { 0 } else { size }, mtime })
    }
    fn read(&mut self, path: &str) -> Result<Vec<u8>> { let id = self.file(path)?; self.read_id(id) }
    fn hold(&mut self, path: &str) -> Result<(u32, u64)> {
        let id = self.file(path)?;
        let (size, private) = self.contents(id)?;
        let mut b = Body::new(size, size);
        for (k, val) in self.records(private, T_EXTENT)? {
            let (log, len, phys) = (le64(&k, 8), le64(&val, 0) & 0x00FF_FFFF_FFFF_FFFF, le64(&val, 8));
            if log % self.bs != 0 { return Err(FsError::Corrupt); }
            b.gap(log / self.bs)?;
            b.push((phys != 0).then_some(phys), len.div_ceil(self.bs))?;
        }
        Ok(self.parts.hold(b))
    }
    fn held_read(&mut self, id: u32, off: u64, len: usize) -> Result<Vec<u8>> { self.held_part(id, off, len) }
    fn release(&mut self, id: u32) { self.parts.release(id); }
    fn write(&mut self, _: &str, _: &[u8], _: bool) -> Result<()> { Err(FsError::ReadOnly) }
    fn make_dir(&mut self, _: &str) -> Result<()> { Err(FsError::ReadOnly) }
    fn remove(&mut self, _: &str) -> Result<()> { Err(FsError::ReadOnly) }
    fn rename(&mut self, _: &str, _: &str) -> Result<()> { Err(FsError::ReadOnly) }
    fn sync(&mut self) -> Result<()> { Ok(()) }
    fn restart(&mut self) -> bool { self.dev.restart() }
    fn check(&mut self) -> Result<Vec<String>> { self.verify() }
}
