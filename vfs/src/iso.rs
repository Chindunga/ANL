//! ISO 9660 (CD/DVD images) with the Joliet and Rock Ridge name extensions.
//! Read-only, as the format is. Written from ECMA-119, the Joliet
//! specification (Microsoft, 1995) and IEEE P1282 / SUSP 1.12.
//!
//! * Rock Ridge names (`NM`) are preferred, then Joliet (UCS-2), then the
//!   plain 8.3-style names with the `;1` version suffix removed.
//! * Multi-extent files (larger than 4 GiB) are joined.
use crate::parts::{Body, Parts, Units};
use crate::util::{held, le16, le32, parts, read_at, same_name, TABLE_MAX, utf16be};
use crate::{Entry, FsError, Result, Sectors, Volume};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

const BLOCK: u64 = 2048;

#[derive(Clone, Debug)]
struct Rec { name: String, dir: bool, extents: Vec<(u32, u32)>, mtime: u64 }

impl Rec { fn size(&self) -> u64 { self.extents.iter().map(|e| e.1 as u64).sum() } }

pub struct Iso<S: Sectors> {
    dev: S,
    root: Rec,
    joliet: bool,
    rock: bool,
    label: String,
    serial: u32,
    blocks: u64,
    parts: Parts,
}

fn date7(b: &[u8]) -> u64 {
    if b[0] == 0 && b[1] == 0 { return 0; }
    let t = crate::util::epoch(1900 + b[0] as i64, b[1] as u32, b[2] as u32, b[3] as u32, b[4] as u32, b[5] as u32);
    (t as i64 - b[6] as i8 as i64 * 15 * 60).max(0) as u64
}

/// Rock Ridge alternate name from a System Use area, if any.
fn rr_name(su: &[u8]) -> Option<String> {
    let mut i = 0;
    let mut name: Option<String> = None;
    while i + 4 <= su.len() {
        let (sig, len) = (&su[i..i + 2], su[i + 2] as usize);
        if len < 4 || i + len > su.len() { break; }
        if sig == b"NM" && len >= 5 {
            let flags = su[i + 4];
            if flags & 0x6 == 0 {
                let part = String::from_utf8_lossy(&su[i + 5..i + len]).into_owned();
                name = Some(name.unwrap_or_default() + &part);
            }
        }
        if sig == b"ST" { break; }
        i += len;
    }
    name
}

impl<S: Sectors> Iso<S> {
    pub fn mount(mut dev: S) -> Result<Self> {
        let mut pvd: Option<Vec<u8>> = None;
        let mut svd: Option<Vec<u8>> = None;
        for n in 16..64u64 {
            let d = read_at(&mut dev, n * BLOCK, BLOCK as usize)?;
            if &d[1..6] != b"CD001" { return Err(FsError::BadMagic); }
            match d[0] {
                1 if pvd.is_none() => pvd = Some(d),
                2 if &d[88..90] == b"%/" && matches!(d[90], b'@' | b'C' | b'E') => svd = Some(d),
                255 => break,
                _ => {}
            }
        }
        let pvd = pvd.ok_or(FsError::BadMagic)?;
        if le16(&pvd, 128) as u64 != BLOCK { return Err(FsError::Unsupported); }
        let label_p = String::from_utf8_lossy(&pvd[40..72]).trim_end().to_string();
        let blocks = le32(&pvd, 80) as u64;
        let created = &pvd[813..830];
        let serial = created.iter().fold(0x1505u32, |h, &c| h.wrapping_mul(33) ^ c as u32);
        let root_of = |d: &[u8]| Rec { name: String::new(), dir: true, extents: alloc::vec![(le32(d, 156 + 2), le32(d, 156 + 10))], mtime: date7(&d[156 + 18..156 + 25]) };
        let mut fs = Iso { dev, root: root_of(&pvd), joliet: false, rock: false, label: label_p, serial, blocks, parts: Parts::default() };
        // Rock Ridge: the root's "." record carries an SP entry.
        if let Ok(b) = read_at(&mut fs.dev, fs.root.extents[0].0 as u64 * BLOCK, BLOCK as usize) {
            let (len, nl) = (b[0] as usize, b[32] as usize);
            let su = 33 + nl + (nl % 2 == 0) as usize;
            if len > su + 7 && &b[su..su + 2] == b"SP" && b[su + 4] == 0xBE && b[su + 5] == 0xEF { fs.rock = true; }
        }
        if !fs.rock {
            if let Some(s) = svd {
                fs.joliet = true;
                fs.root = root_of(&s);
                let l = utf16be(&s[40..72]).trim_end().to_string();
                if !l.is_empty() { fs.label = l; }
            }
        }
        Ok(fs)
    }

    /// Everything `r` holds. Its parts are separate pieces of the disk, so together they fit on it too.
    fn data(&mut self, r: &Rec) -> Result<Vec<u8>> {
        held(&self.dev, r.size())?;
        let mut out = Vec::new();
        for &(lba, len) in &r.extents { out.extend(read_at(&mut self.dev, lba as u64 * BLOCK, len as usize)?); }
        Ok(out)
    }
    fn folder(&mut self, r: &Rec) -> Result<Vec<u8>> {
        if r.size() > TABLE_MAX { return Err(FsError::TooLarge); }
        self.data(r)
    }

    fn records(&mut self, dir: &Rec) -> Result<Vec<Rec>> {
        let data = self.folder(dir)?;
        let mut out: Vec<Rec> = Vec::new();
        let mut i = 0usize;
        let mut first = true;
        while i < data.len() {
            let len = data[i] as usize;
            if len == 0 { i = (i / BLOCK as usize + 1) * BLOCK as usize; continue; }
            if i + len > data.len() || len < 34 { break; }
            let r = &data[i..i + len];
            let nl = r[32] as usize;
            let raw = &r[33..(33 + nl).min(len)];
            let flags = r[25];
            let skip = first || (nl == 1 && (raw[0] == 0 || raw[0] == 1));
            first = false;
            if !skip {
                let su = 33 + nl + (nl % 2 == 0) as usize;
                let mut name = if self.rock { rr_name(&r[su.min(len)..]) } else { None }.unwrap_or_else(|| {
                    let mut n = if self.joliet { utf16be(raw) } else { String::from_utf8_lossy(raw).into_owned() };
                    if let Some(p) = n.find(';') { n.truncate(p); }
                    if n.ends_with('.') { n.pop(); }
                    n
                });
                if name.is_empty() { name = String::from("_"); }
                let ext = (le32(r, 2), le32(r, 10));
                let dir = flags & 0x02 != 0;
                // A multi-extent file continues in the next record with the same name.
                match out.last_mut() {
                    Some(prev) if prev.name == name && !dir && prev.extents.len() > 0 && prev_multi(&data, i) => prev.extents.push(ext),
                    _ => out.push(Rec { name, dir, extents: alloc::vec![ext], mtime: date7(&r[18..25]) }),
                }
            }
            i += len;
        }
        Ok(out)
    }

    /// Read-only consistency check: the volume fits on the device, every directory record is well formed,
    /// every extent lies inside the volume, and no folder contains itself.
    pub fn verify(&mut self) -> Result<Vec<String>> {
        let mut p: Vec<String> = Vec::new();
        let dev_bytes = self.dev.sector_count() * crate::SECTOR as u64;
        if self.blocks * BLOCK > dev_bytes {
            p.push(format!("the volume says {} KiB but the disk holds {} KiB (a cut-off image?)", self.blocks * BLOCK / 1024, dev_bytes / 1024));
        }
        let mut seen = alloc::collections::BTreeSet::new();
        let mut stack = alloc::vec![(self.root.clone(), String::from("/"))];
        while let Some((dir, path)) = stack.pop() {
            if p.len() >= 50 { break; }
            if !seen.insert(dir.extents[0].0) { p.push(format!("{}: folder appears twice (a loop)", path)); continue; }
            let data = self.folder(&dir)?;
            let mut i = 0usize;
            while i < data.len() {
                let len = data[i] as usize;
                if len == 0 { i = (i / BLOCK as usize + 1) * BLOCK as usize; continue; }
                if len < 34 || i + len > data.len() || (i % BLOCK as usize) + len > BLOCK as usize || 33 + data[i + 32] as usize > len {
                    p.push(format!("{}: damaged directory record at offset {}", path, i));
                    break;
                }
                i += len;
            }
            for r in self.records(&dir)? {
                let child = if path == "/" { format!("/{}", r.name) } else { format!("{}/{}", path, r.name) };
                for &(lba, len) in &r.extents {
                    if lba as u64 + (len as u64).div_ceil(BLOCK) > self.blocks { p.push(format!("{}: data past the end of the volume", child)); }
                }
                if r.dir { stack.push((r, child)); }
            }
        }
        p.truncate(50);
        Ok(p)
    }

    fn locate(&mut self, path: &str) -> Result<Rec> {
        let mut cur = self.root.clone();
        for p in parts(path) {
            if !cur.dir { return Err(FsError::NotDir); }
            let recs = self.records(&cur)?;
            let i = recs.iter().position(|r| r.name == p).or_else(|| recs.iter().position(|r| same_name(&r.name, p))).ok_or(FsError::NotFound)?;
            cur = recs[i].clone();
        }
        Ok(cur)
    }
}

/// Whether the record before offset `i` had the multi-extent flag.
fn prev_multi(data: &[u8], i: usize) -> bool {
    // Walk from the start of this block to find the previous record.
    let start = i / BLOCK as usize * BLOCK as usize;
    let (mut j, mut prev) = (start, None);
    while j < i { let l = data[j] as usize; if l == 0 { break; } prev = Some(j); j += l; }
    match prev { Some(p) => data[p + 25] & 0x80 != 0, None => false }
}

impl<S: Sectors> Units for Iso<S> {
    fn parts(&mut self) -> &mut Parts { &mut self.parts }
    fn unit(&self) -> u64 { BLOCK }
    fn fetch(&mut self, first: u64, n: u64) -> Result<Vec<u8>> { let len = held(&self.dev, n * BLOCK)?; read_at(&mut self.dev, first * BLOCK, len) }
}

impl<S: Sectors> Volume for Iso<S> {
    fn fs_name(&self) -> &'static str { "ISO 9660" }
    fn label(&self) -> String { self.label.clone() }
    fn serial(&self) -> u32 { self.serial }
    fn capacity(&self) -> (u64, u64) { (self.blocks * BLOCK, 0) }
    fn read_only(&self) -> bool { true }
    fn list(&mut self, path: &str) -> Result<Vec<Entry>> {
        let d = self.locate(path)?;
        if !d.dir { return Err(FsError::NotDir); }
        Ok(self.records(&d)?.into_iter().map(|r| Entry { size: if r.dir { 0 } else { r.size() }, dir: r.dir, mtime: r.mtime, name: r.name }).collect())
    }
    fn stat(&mut self, path: &str) -> Result<Entry> {
        let r = self.locate(path)?;
        Ok(Entry { size: if r.dir { 0 } else { r.size() }, dir: r.dir, mtime: r.mtime, name: r.name })
    }
    fn read(&mut self, path: &str) -> Result<Vec<u8>> {
        let r = self.locate(path)?;
        if r.dir { return Err(FsError::IsDir); }
        self.data(&r)
    }
    fn hold(&mut self, path: &str) -> Result<(u32, u64)> {
        let r = self.locate(path)?;
        if r.dir { return Err(FsError::IsDir); }
        // The parts of a file in several are whole blocks, but for the last.
        if r.extents.iter().rev().skip(1).any(|e| e.1 as u64 % BLOCK != 0) { return Err(FsError::Unsupported); }
        let mut b = Body::new(r.size(), r.size());
        for &(lba, len) in &r.extents { b.push(Some(lba.into()), (len as u64).div_ceil(BLOCK))?; }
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
