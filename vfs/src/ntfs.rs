//! NTFS, read-only. Written for AuroraOS from the on-disk format as
//! documented by the Linux-NTFS project ("NTFS Documentation", Richard
//! Russon and Yuval Fledel).
//!
//! * MFT records with update-sequence fixups; a fragmented $MFT is followed
//!   through its own runlist.
//! * Resident and non-resident data, sparse runs, files whose attributes
//!   spill into extension records ($ATTRIBUTE_LIST).
//! * Folders from $INDEX_ROOT and $INDEX_ALLOCATION ($I30), DOS 8.3
//!   duplicates hidden, metadata files ($MFT, $Bitmap, ...) hidden.
//! * Not supported (reported as such): compressed and encrypted files.
//!   Writing is not supported; NTFS volumes are mounted read-only.
use crate::parts::{Body, Parts, Units};
use crate::util::{filetime, held, le16, le32, le64, parts, read_at, same_name, times, FILE_MAX, TABLE_MAX, utf16le};
use crate::{Entry, FsError, Result, Sectors, Volume};
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

const ROOT: u64 = 5;
const T_STD: u32 = 0x10;
const T_LIST: u32 = 0x20;
const T_NAME: u32 = 0x30;
const T_VOLNAME: u32 = 0x60;
const T_DATA: u32 = 0x80;
const T_IROOT: u32 = 0x90;
const T_IALLOC: u32 = 0xA0;
const T_BITMAP: u32 = 0xB0;

#[derive(Clone, Debug)]
struct Attr { ty: u32, name: String, flags: u16, value: Vec<u8>, nonres: bool, start_vcn: u64, runs: Vec<(u64, Option<u64>)>, size: u64, init: u64 }

#[derive(Clone, Debug)]
struct Child { rec: u64, name: String, dir: bool }

pub struct Ntfs<S: Sectors> {
    dev: S,
    cluster: u64,
    rsize: usize,
    mft: Vec<(u64, Option<u64>)>,
    serial: u32,
    label: String,
    total: u64,
    free: u64,
    parts: Parts,
}

/// Applies the update-sequence fixups of a multi-sector record.
fn fixup(b: &mut [u8]) -> Result<()> {
    let (ofs, n) = (le16(b, 4) as usize, le16(b, 6) as usize);
    if n == 0 || ofs + n * 2 > b.len() { return Err(FsError::Corrupt); }
    let usn = [b[ofs], b[ofs + 1]];
    for i in 1..n {
        let at = i * 512 - 2;
        if at + 2 > b.len() { break; }
        if b[at..at + 2] != usn { return Err(FsError::Corrupt); }
        b[at] = b[ofs + i * 2];
        b[at + 1] = b[ofs + i * 2 + 1];
    }
    Ok(())
}

fn runlist(b: &[u8]) -> Vec<(u64, Option<u64>)> {
    let mut out = Vec::new();
    let (mut i, mut lcn) = (0usize, 0i64);
    while i < b.len() && b[i] != 0 {
        let (ls, os) = ((b[i] & 0xF) as usize, (b[i] >> 4) as usize);
        i += 1;
        if ls == 0 || ls > 8 || os > 8 || i + ls + os > b.len() { break; }
        let mut len = 0u64;
        for k in 0..ls { len |= (b[i + k] as u64) << (8 * k); }
        i += ls;
        if os == 0 { out.push((len, None)); continue; }
        let mut off = 0i64;
        for k in 0..os { off |= (b[i + k] as i64) << (8 * k); }
        if b[i + os - 1] & 0x80 != 0 && os < 8 { off -= 1i64 << (8 * os); }
        i += os;
        lcn = lcn.wrapping_add(off);
        out.push((len, Some(lcn as u64)));
    }
    out
}

fn parse_attrs(rec: &[u8]) -> Vec<Attr> {
    let mut v = Vec::new();
    let mut o = le16(rec, 20) as usize;
    let used = (le32(rec, 24) as usize).min(rec.len());
    while o + 16 <= used {
        let ty = le32(rec, o);
        if ty == 0xFFFF_FFFF { break; }
        let len = le32(rec, o + 4) as usize;
        if len < 16 || o.saturating_add(len) > used { break; }
        let a = &rec[o..o + len];
        let (nonres, nl, no, flags) = (a[8] != 0, a[9] as usize, le16(a, 10) as usize, le16(a, 12));
        let name = if nl > 0 && no.saturating_add(nl * 2) <= len { utf16le(&a[no..no + nl * 2]) } else { String::new() };
        if !nonres && len >= 24 {
            let (vl, vo) = (le32(a, 16) as usize, le16(a, 20) as usize);
            let value = if vo.saturating_add(vl) <= len { a[vo..vo + vl].to_vec() } else { Vec::new() };
            let size = value.len() as u64;
            v.push(Attr { ty, name, flags, value, nonres, start_vcn: 0, runs: Vec::new(), size, init: size });
        } else if len >= 64 {
            let ro = le16(a, 32) as usize;
            let runs = if ro < len { runlist(&a[ro..]) } else { Vec::new() };
            v.push(Attr { ty, name, flags, value: Vec::new(), nonres, start_vcn: le64(a, 16), runs, size: le64(a, 48), init: le64(a, 56) });
        }
        o += len;
    }
    v
}

impl<S: Sectors> Ntfs<S> {
    pub fn mount(mut dev: S) -> Result<Self> {
        let b = read_at(&mut dev, 0, 512)?;
        if &b[3..11] != b"NTFS    " { return Err(FsError::BadMagic); }
        let bps = le16(&b, 11) as u64;
        let spc_raw = b[13];
        let spc = if spc_raw > 0x80 { 1u64.checked_shl(256 - spc_raw as u32).unwrap_or(0) } else { spc_raw as u64 };
        if !matches!(bps, 256..=4096) || spc == 0 || bps.saturating_mul(spc) > 2 << 20 { return Err(FsError::Corrupt); }
        let cluster = bps * spc;
        let cpr = b[64] as i8;
        let rsize = if cpr > 0 { cpr as usize * cluster as usize } else { 1usize.checked_shl(cpr.unsigned_abs() as u32).unwrap_or(0) };
        if !(256..=65536).contains(&rsize) { return Err(FsError::Corrupt); }
        let total = times(le64(&b, 40), bps)?;
        let mft_lcn = le64(&b, 48);
        let mut fs = Ntfs { dev, cluster, rsize, mft: vec![(u64::MAX, Some(mft_lcn))], serial: le32(&b, 72), label: String::new(), total, free: 0, parts: Parts::default() };
        // Record 0 ($MFT) describes where the rest of the MFT lives.
        let mut r0 = read_at(&mut fs.dev, times(mft_lcn, cluster)?, rsize)?;
        if &r0[0..4] != b"FILE" { return Err(FsError::Corrupt); }
        fixup(&mut r0)?;
        let data = parse_attrs(&r0).into_iter().find(|a| a.ty == T_DATA && a.name.is_empty() && a.nonres).ok_or(FsError::Corrupt)?;
        fs.mft = data.runs;
        // A very fragmented $MFT continues in extension records.
        if let Ok(all) = fs.attrs(0) {
            let mut pieces: Vec<Attr> = all.into_iter().filter(|a| a.ty == T_DATA && a.name.is_empty() && a.nonres).collect();
            pieces.sort_by_key(|a| a.start_vcn);
            let runs: Vec<_> = pieces.into_iter().flat_map(|a| a.runs).collect();
            if !runs.is_empty() { fs.mft = runs; }
        }
        if let Ok(a) = fs.attrs(3) { if let Some(n) = a.iter().find(|a| a.ty == T_VOLNAME) { fs.label = utf16le(&n.value); } }
        // Free space from $Bitmap (record 6), if it is reasonably small.
        if let Ok(a) = fs.attrs(6) {
            if let Some(d) = a.into_iter().find(|a| a.ty == T_DATA && a.name.is_empty()) {
                if d.size <= 16 << 20 {
                    if let Ok(bits) = fs.attr_data(&d, &[]) {
                        let clusters = total / cluster;
                        let used: u64 = bits.iter().map(|b| b.count_ones() as u64).sum();
                        fs.free = clusters.saturating_sub(used) * cluster;
                    }
                }
            }
        }
        Ok(fs)
    }

    fn read_runs(&mut self, runs: &[(u64, Option<u64>)], start: u64, len: usize) -> Result<Vec<u8>> {
        // Bytes [start, start+len) of a non-resident stream.
        let mut out = vec![0u8; len];
        let (mut vpos, end) = (0u64, start.checked_add(len as u64).ok_or(FsError::Corrupt)?);
        for &(n, lcn) in runs {
            let to = vpos.checked_add(n).ok_or(FsError::Corrupt)?;
            let (rs, re) = (times(vpos, self.cluster)?, times(to, self.cluster)?);
            vpos = to;
            if re <= start || rs >= end { continue; }
            let Some(l) = lcn else { continue };
            let (a, b) = (rs.max(start), re.min(end));
            let disk = times(l, self.cluster)?.checked_add(a - rs).ok_or(FsError::Corrupt)?;
            let chunk = read_at(&mut self.dev, disk, (b - a) as usize)?;
            out[(a - start) as usize..(b - start) as usize].copy_from_slice(&chunk);
        }
        Ok(out)
    }

    fn record(&mut self, n: u64) -> Result<Vec<u8>> {
        let mft = self.mft.clone();
        let mut r = self.read_runs(&mft, times(n, self.rsize as u64)?, self.rsize)?;
        if &r[0..4] != b"FILE" { return Err(FsError::NotFound); }
        fixup(&mut r)?;
        if le16(&r, 22) & 1 == 0 { return Err(FsError::NotFound); }
        Ok(r)
    }

    /// Every attribute of record `n`, including ones in extension records.
    fn attrs(&mut self, n: u64) -> Result<Vec<Attr>> {
        let r = self.record(n)?;
        let mut v = parse_attrs(&r);
        if let Some(list) = v.iter().find(|a| a.ty == T_LIST).cloned() {
            let data = if list.nonres {
                if list.size > TABLE_MAX { return Err(FsError::TooLarge); }
                self.read_runs(&list.runs, 0, list.size as usize)?
            } else { list.value.clone() };
            let mut exts: Vec<u64> = Vec::new();
            let mut o = 0;
            while o + 26 <= data.len() {
                let len = le16(&data, o + 4) as usize;
                if len < 26 { break; }
                let base = le64(&data, o + 16) & 0xFFFF_FFFF_FFFF;
                if base != n && !exts.contains(&base) { exts.push(base); }
                o += len;
            }
            for e in exts { if let Ok(r) = self.record(e) { v.extend(parse_attrs(&r)); } }
        }
        Ok(v)
    }

    /// Where the clusters of a stream are that is not in its record.
    fn runs_of(a: &Attr, more: &[Attr]) -> Vec<(u64, Option<u64>)> {
        let mut pieces: Vec<&Attr> = core::iter::once(a).chain(more.iter()).collect();
        pieces.sort_by_key(|p| p.start_vcn);
        pieces.iter().flat_map(|p| p.runs.iter().cloned()).collect()
    }
    fn plain(a: &Attr) -> Result<()> {
        if a.flags & 0x4000 != 0 { return Err(FsError::Unsupported); } // encrypted
        if a.flags & 0x00FF != 0 { return Err(FsError::Unsupported); } // compressed
        Ok(())
    }
    /// The pieces of what a file holds, in order.
    fn contents(&mut self, path: &str) -> Result<Vec<Attr>> {
        let n = self.walk(path)?;
        let a = self.attrs(n)?;
        if self.record(n).map(|r| le16(&r, 22) & 2 != 0).unwrap_or(false) { return Err(FsError::IsDir); }
        let mut datas: Vec<Attr> = a.into_iter().filter(|a| a.ty == T_DATA && a.name.is_empty()).collect();
        datas.sort_by_key(|a| a.start_vcn);
        Ok(datas)
    }

    fn attr_data(&mut self, a: &Attr, more: &[Attr]) -> Result<Vec<u8>> {
        Self::plain(a)?;
        if !a.nonres { return Ok(a.value.clone()); }
        let runs = Self::runs_of(a, more);
        if a.size > FILE_MAX { return Err(FsError::TooLarge); }
        let mut d = self.read_runs(&runs, 0, a.size as usize)?;
        for x in &mut d[(a.init.min(a.size)) as usize..] { *x = 0; }
        Ok(d)
    }

    /// (is folder, size, mtime) of record `n`.
    fn info(&mut self, n: u64) -> Result<(bool, u64, u64)> {
        let r = self.record(n)?;
        let dir = le16(&r, 22) & 2 != 0;
        let a = self.attrs(n)?;
        let mtime = a.iter().find(|a| a.ty == T_STD && a.value.len() >= 16).map(|s| filetime(le64(&s.value, 8))).unwrap_or(0);
        let size = a.iter().filter(|a| a.ty == T_DATA && a.name.is_empty()).min_by_key(|a| a.start_vcn).map(|d| d.size).unwrap_or(0);
        Ok((dir, if dir { 0 } else { size }, mtime))
    }

    fn children(&mut self, n: u64) -> Result<Vec<Child>> {
        let a = self.attrs(n)?;
        let root = a.iter().find(|x| x.ty == T_IROOT && x.name == "$I30").ok_or(FsError::NotDir)?.clone();
        let mut out: Vec<Child> = Vec::new();
        let take = |buf: &[u8], start: usize, end: usize, out: &mut Vec<Child>| {
            let mut o = start;
            while o + 16 <= end.min(buf.len()) {
                let (len, klen, fl) = (le16(buf, o + 8) as usize, le16(buf, o + 10) as usize, le16(buf, o + 12));
                if len < 16 { break; }
                if fl & 2 != 0 { break; }
                if klen >= 66 && o + 16 + klen <= buf.len() {
                    let k = &buf[o + 16..o + 16 + klen];
                    let (nl, ns) = (k[64] as usize, k[65]);
                    if ns != 2 && 66 + nl * 2 <= k.len() {
                        let rec = le64(buf, o) & 0xFFFF_FFFF_FFFF;
                        let name = utf16le(&k[66..66 + nl * 2]);
                        let dir = le32(k, 56) & 0x1000_0000 != 0;
                        if !out.iter().any(|c| c.rec == rec && c.name == name) { out.push(Child { rec, name, dir }); }
                    }
                }
                o += len;
            }
        };
        let v = &root.value;
        if v.len() >= 32 {
            let h = 16;
            take(v, h + le32(v, h) as usize, h + le32(v, h + 4) as usize, &mut out);
        }
        let ibs = if v.len() >= 12 { le32(v, 8) as usize } else { 0 };
        if let Some(alloc) = a.iter().find(|x| x.ty == T_IALLOC && x.name == "$I30").cloned() {
            let more: Vec<Attr> = a.iter().filter(|x| x.ty == T_IALLOC && x.name == "$I30" && x.start_vcn != alloc.start_vcn).cloned().collect();
            if alloc.size > TABLE_MAX { return Err(FsError::TooLarge); }
            let data = self.attr_data(&alloc, &more)?;
            let bitmap = a.iter().find(|x| x.ty == T_BITMAP && x.name == "$I30").map(|b| b.value.clone()).unwrap_or_default();
            if ibs >= 512 {
                for (i, blk) in data.chunks(ibs).enumerate() {
                    if !bitmap.is_empty() && (i / 8 >= bitmap.len() || bitmap[i / 8] & (1 << (i % 8)) == 0) { continue; }
                    if blk.len() < ibs || &blk[0..4] != b"INDX" { continue; }
                    let mut b = blk.to_vec();
                    if fixup(&mut b).is_err() { continue; }
                    take(&b, 24 + le32(&b, 24) as usize, 24 + le32(&b, 28) as usize, &mut out);
                }
            }
        }
        // Keep the Win32 name when a POSIX one duplicates it.
        Ok(out)
    }

    /// Read-only consistency check (like `chkdsk` without `/f`): every record reachable from the root reads with
    /// valid fixups, index entries agree with the records they name, data runs stay on the volume and are
    /// marked in $Bitmap, and $MFTMirr matches the first records of $MFT.
    pub fn verify(&mut self) -> Result<Vec<String>> {
        let mut p: Vec<String> = Vec::new();
        let clusters = self.total / self.cluster;
        // $MFTMirr holds copies of the first records of $MFT.
        if let Ok(m) = self.attrs(1) {
            if let Some(d) = m.iter().find(|a| a.ty == T_DATA && a.name.is_empty() && a.nonres).cloned() {
                let n = ((d.size as usize) / self.rsize).clamp(1, 4);
                let mft = self.mft.clone();
                let a = self.read_runs(&mft, 0, n * self.rsize)?;
                let b = self.read_runs(&d.runs, 0, n * self.rsize)?;
                for i in 0..n {
                    let r = i * self.rsize..(i + 1) * self.rsize;
                    if a[r.clone()] != b[r] { p.push(format!("$MFTMirr record {} differs from $MFT", i)); }
                }
            }
        } else { p.push(String::from("$MFTMirr unreadable")); }
        let bits: Option<Vec<u8>> = self.attrs(6).ok()
            .and_then(|a| a.into_iter().find(|a| a.ty == T_DATA && a.name.is_empty()))
            .filter(|d| d.size <= 16 << 20)
            .and_then(|d| self.attr_data(&d, &[]).ok());
        let mut seen = alloc::collections::BTreeSet::new();
        let mut stack: Vec<(u64, String)> = vec![(ROOT, String::from("/"))];
        while let Some((rec, path)) = stack.pop() {
            if p.len() >= 50 { p.push(String::from("stopped after 50 problems")); break; }
            if !seen.insert(rec) { continue; }
            let raw = match self.record(rec) { Ok(r) => r, Err(_) => { p.push(format!("{}: record {} unreadable or not in use", path, rec)); continue; } };
            let dir = le16(&raw, 22) & 2 != 0;
            let attrs = self.attrs(rec)?;
            if rec != ROOT && !attrs.iter().any(|a| a.ty == T_NAME) { p.push(format!("{}: record {} has no file name", path, rec)); }
            for a in attrs.iter().filter(|a| a.nonres) {
                for &(n, lcn) in &a.runs {
                    let Some(l) = lcn else { continue };
                    if l.saturating_add(n) > clusters { p.push(format!("{}: data run {}+{} past the end of the volume", path, l, n)); continue; }
                    if let Some(b) = &bits {
                        if let Some(c) = (l..l + n).find(|&c| (c / 8) as usize >= b.len() || b[(c / 8) as usize] & (1 << (c % 8)) == 0) {
                            p.push(format!("{}: cluster {} in use but free in $Bitmap", path, c));
                        }
                    }
                }
            }
            if !dir { continue; }
            let kids = match self.children(rec) { Ok(k) => k, Err(_) => { p.push(format!("{}: folder index unreadable", path)); continue; } };
            for c in kids {
                if rec == ROOT && c.rec < 24 { continue; }
                let child = if path == "/" { format!("/{}", c.name) } else { format!("{}/{}", path, c.name) };
                match self.record(c.rec) {
                    Ok(r) => {
                        let is_dir = le16(&r, 22) & 2 != 0;
                        if is_dir != c.dir { p.push(format!("{}: the folder index and the record disagree on whether it is a folder", child)); }
                        stack.push((c.rec, child));
                    }
                    Err(_) => p.push(format!("{}: index entry names record {}, which is unreadable or not in use", child, c.rec)),
                }
            }
        }
        Ok(p)
    }

    fn hidden(parent: u64, c: &Child) -> bool {
        parent == ROOT && (c.rec < 24 || c.name.starts_with('$') || c.name == "System Volume Information")
    }

    fn walk(&mut self, path: &str) -> Result<u64> {
        let mut cur = ROOT;
        for p in parts(path) {
            let kids = self.children(cur)?;
            let c = kids.iter().find(|c| c.name == p).or_else(|| kids.iter().find(|c| same_name(&c.name, p))).ok_or(FsError::NotFound)?;
            cur = c.rec;
        }
        Ok(cur)
    }
}

impl<S: Sectors> Units for Ntfs<S> {
    fn parts(&mut self) -> &mut Parts { &mut self.parts }
    fn unit(&self) -> u64 { self.cluster }
    fn fetch(&mut self, first: u64, n: u64) -> Result<Vec<u8>> {
        let (at, len) = (times(first, self.cluster)?, held(&self.dev, times(n, self.cluster)?)?);
        read_at(&mut self.dev, at, len)
    }
}

impl<S: Sectors> Volume for Ntfs<S> {
    fn fs_name(&self) -> &'static str { "NTFS" }
    fn label(&self) -> String { self.label.clone() }
    fn serial(&self) -> u32 { self.serial }
    fn capacity(&self) -> (u64, u64) { (self.total, self.free) }
    fn read_only(&self) -> bool { true }
    fn list(&mut self, path: &str) -> Result<Vec<Entry>> {
        let d = self.walk(path)?;
        let kids = self.children(d)?;
        let mut out = Vec::new();
        for c in kids {
            if Self::hidden(d, &c) { continue; }
            let (dir, size, mtime) = self.info(c.rec).unwrap_or((c.dir, 0, 0));
            out.push(Entry { name: c.name, dir, size, mtime });
        }
        Ok(out)
    }
    fn stat(&mut self, path: &str) -> Result<Entry> {
        let n = self.walk(path)?;
        let (dir, size, mtime) = self.info(n)?;
        Ok(Entry { name: parts(path).last().map(|s| String::from(*s)).unwrap_or_default(), dir, size, mtime })
    }
    fn read(&mut self, path: &str) -> Result<Vec<u8>> {
        let datas = self.contents(path)?;
        let Some((first, more)) = datas.split_first() else { return Ok(Vec::new()) };
        self.attr_data(first, more)
    }
    fn hold(&mut self, path: &str) -> Result<(u32, u64)> {
        let datas = self.contents(path)?;
        let (first, more) = datas.split_first().filter(|(a, _)| a.nonres).ok_or(FsError::Unsupported)?;
        Self::plain(first)?;
        let mut b = Body::new(first.size, first.init);
        for (n, lcn) in Self::runs_of(first, more) { b.push(lcn, n)?; }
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

#[allow(dead_code)]
const _NAME: u32 = T_NAME;
