//! exFAT: read and write. Written for AuroraOS from Microsoft's published
//! "exFAT file system specification" (2019).
//!
//! * The allocation bitmap is cached in memory and written back on sync.
//! * Files are allocated contiguously when possible (`NoFatChain`, as
//!   Windows does); otherwise a FAT chain is written.
//! * Every entry set gets its SetChecksum and NameHash (using the volume's
//!   own up-case table), so `fsck.exfat` and other systems accept them.
//! * As with FAT, new data goes to new clusters before the directory entry
//!   points at it; the old clusters are freed afterwards. What is added to a
//!   file goes behind it.
//! * A file that comes in parts (`parts.rs`) goes to free clusters, which are
//!   marked as used only when all of it is there. Clusters of files held open
//!   are not used again until those are released.
//! * The boot sectors are read from their copy when they are damaged.
use crate::fat::{epoch_of, fat_time, from_wall, to_wall};
use crate::parts::{Body, Parts, Units};
use crate::util::{FILE_MAX, held, le16, le32, le64, parts, put16, put32, put64, read_at, same_name, split, utf16le, valid_name, write_at};
use crate::{Entry, FsError, Result, Sectors, Volume};
use alloc::collections::BTreeSet;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

mod repair;

const EOC: u32 = 0xFFFF_FFFF;
const ATTR_DIR: u16 = 0x10;
const ATTR_ARCHIVE: u16 = 0x20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Chain { first: u32, len: u64, nofat: bool }

/// When a file was made, as its entry says it: kept as it is when the file is written again.
struct Created { time: [u8; 4], hundredths: u8, ahead: u8 }
impl Created {
    fn of(entry: &[u8]) -> Created { Created { time: [entry[8], entry[9], entry[10], entry[11]], hundredths: entry[20], ahead: entry[22] } }
}

#[derive(Clone, Debug)]
struct Node { name: String, attr: u16, chain: Chain, valid: u64, mtime: u64, slot: usize, count: usize }
impl Node { fn dir(&self) -> bool { self.attr & ATTR_DIR != 0 } }

pub struct ExFat<S: Sectors> {
    dev: S,
    bps: u64,
    spc: u64,
    fat_off: u64,
    heap: u64,
    clusters: u32,
    root: u32,
    serial: u32,
    label: String,
    bitmap: Vec<u8>,
    bitmap_chain: Chain,
    dirty: BTreeSet<usize>,
    upcase: Vec<u16>,
    free: u32,
    clock: u64,
    /// Minutes the clocks on the wall are ahead of UTC.
    zone: i32,
    ro: bool,
    parts: Parts,
    /// The piece of the FAT that was read last, and where it is on the disk.
    near: (u64, Vec<u8>),
}

/// Rotating checksum used for entry sets (skipping bytes 2-3) and names.
fn set_checksum(set: &[u8]) -> u16 {
    let mut c: u16 = 0;
    for (i, &b) in set.iter().enumerate() {
        if i == 2 || i == 3 { continue; }
        c = ((if c & 1 != 0 { 0x8000u16 } else { 0 }) + (c >> 1)).wrapping_add(b as u16);
    }
    c
}

/// What [`ExFat::tables`] finds, each with where in the root its entry is.
struct Tables { bitmap: Option<(usize, Chain)>, capitals: Option<(usize, Vec<u16>)> }

/// The checksum of the table of capital letters that nearly every volume has, the one the specification recommends.
const CAPITALS: u32 = 0xE619_D30D;
fn capitals_sum(t: &[u8]) -> u32 { t.iter().fold(0, |c: u32, &x| c.rotate_right(1).wrapping_add(x as u32)) }
/// The volume's table of capital letters (0xFFFF n: the next n letters are their own), if the letters and digits of
/// ASCII have the ones that the format demands. With others, all names could be one.
fn capitals(raw: &[u8]) -> Option<Vec<u16>> {
    let mut map: Vec<u16> = (0..=0xFFFFu32).map(|c| c as u16).collect();
    let (mut i, mut ch) = (0usize, 0usize);
    while i + 1 < raw.len() && ch < 0x10000 {
        let v = le16(raw, i);
        i += 2;
        if v == 0xFFFF && i + 1 < raw.len() { ch += le16(raw, i) as usize; i += 2; continue; }
        map[ch] = v;
        ch += 1;
    }
    (0..128u8).all(|c| map[c as usize] == c.to_ascii_uppercase() as u16).then_some(map)
}

impl<S: Sectors> ExFat<S> {
    /// The twelve boot sectors at `off`, if they are what the checksum in the last says.
    fn region(dev: &mut S, off: u64) -> Option<Vec<u8>> {
        let shift = read_at(dev, off, 512).ok().filter(|b| &b[3..11] == b"EXFAT   " && (9..=12).contains(&b[108]))?[108];
        let r = read_at(dev, off, 12 << shift).ok()?;
        let mut c: u32 = 0;
        for (i, &x) in r[..11 << shift].iter().enumerate() {
            // The volume's flags and how full it is may change.
            if i == 106 || i == 107 || i == 112 { continue; }
            c = c.rotate_right(1).wrapping_add(x as u32);
        }
        (le32(&r, 11 << shift) == c).then_some(r)
    }

    pub fn mount(mut dev: S, ro: bool) -> Result<Self> {
        let b = read_at(&mut dev, 0, 512)?;
        if &b[3..11] != b"EXFAT   " { return Err(FsError::BadMagic); }
        // The copy lies right after the first twelve sectors, whatever their size is.
        let b = Self::region(&mut dev, 0).or_else(|| (9..=12).find_map(|shift| Self::region(&mut dev, 12 << shift).filter(|r| r[108] == shift))).ok_or(FsError::Corrupt)?;
        let (bs_shift, spc_shift) = (b[108] as u32, b[109] as u32);
        if !(9..=12).contains(&bs_shift) || bs_shift + spc_shift > 25 { return Err(FsError::Corrupt); }
        let bps = 1u64 << bs_shift;
        let spc = 1u64 << spc_shift;
        let mut fs = ExFat {
            dev, bps, spc, fat_off: le32(&b, 80) as u64 * bps, heap: le32(&b, 88) as u64 * bps, clusters: le32(&b, 92), root: le32(&b, 96),
            serial: le32(&b, 100), label: String::new(), bitmap: Vec::new(), bitmap_chain: Chain { first: 0, len: 0, nofat: false },
            dirty: BTreeSet::new(), upcase: Vec::new(), free: 0, clock: 0, zone: 0, ro,
            parts: Parts::default(), near: (0, Vec::new()),
        };
        if fs.root < 2 || fs.root >= fs.clusters + 2 { return Err(FsError::Corrupt); }
        let clusters = fs.root_clusters()?;
        let data = fs.read_clusters(&clusters)?;
        if let Some(e) = data.chunks_exact(32).take_while(|e| e[0] != 0).find(|e| e[0] == 0x83) { fs.label = utf16le(&e[2..2 + (e[1] as usize).min(11) * 2]); }
        let own = fs.tables(&data);
        let mut needed = clusters;
        for at in [own.bitmap.map(|b| b.0), own.capitals.as_ref().map(|c| c.0)].into_iter().flatten() {
            let ch = Chain { first: le32(&data, at * 32 + 20), len: le64(&data, at * 32 + 24), nofat: true };
            // In a row, as every program that makes volumes has them, and where the chain says.
            for nofat in [true, false] { if let Ok(cl) = fs.clusters_of(Chain { nofat, ..ch }) { needed.extend(cl); } }
        }
        fs.parts.needed(needed.into_iter().map(|c| (c.into(), 1)));
        fs.bitmap_chain = own.bitmap.ok_or(FsError::Corrupt)?.1;
        let mut bm = fs.read_chain(fs.bitmap_chain)?;
        let bytes = fs.clusters.div_ceil(8) as usize;
        if bm.len() < bytes { return Err(FsError::Corrupt); }
        bm.truncate(bytes);
        fs.bitmap = bm;
        fs.free = (0..fs.clusters).filter(|&i| fs.bitmap[(i / 8) as usize] & (1 << (i % 8)) == 0).count() as u32;
        fs.upcase = own.capitals.map(|(_, map)| map).unwrap_or_else(|| (0..=0xFFFFu32).map(|c| {
            let mut up = char::from_u32(c).into_iter().flat_map(char::to_uppercase);
            match (up.next(), up.next()) { (Some(u), None) => u16::try_from(u as u32).unwrap_or(c as u16), _ => c as u16 }
        }).collect());
        Ok(fs)
    }

    /// The clusters of the root, up to where its chain breaks or comes back to itself.
    fn root_clusters(&mut self) -> Result<Vec<u32>> {
        let (mut v, mut had, mut c) = (Vec::new(), BTreeSet::new(), self.root);
        while self.valid(c) && had.insert(c) { v.push(c); c = self.fat_get(c)?; }
        Ok(v)
    }

    /// The bitmap and the table of capital letters that the root names: of each the first that can be one, as damage
    /// makes other entries look like theirs.
    fn tables(&mut self, root: &[u8]) -> Tables {
        let mut own = Tables { bitmap: None, capitals: None };
        // A damaged entry may look like the folder's end, so what comes after one is looked at too.
        for (at, e) in root.chunks_exact(32).enumerate() {
            let ch = Chain { first: le32(e, 20), len: le64(e, 24), nofat: false };
            if e[0] == 0x81 && e[1] & 1 == 0 && own.bitmap.is_none() && self.valid(ch.first) && ch.len == self.clusters.div_ceil(8) as u64 { own.bitmap = Some((at, ch)); }
            // The table lies in one piece, so if its chain is broken it can still be read.
            if e[0] == 0x82 && own.capitals.is_none() && ch.len <= 128 << 10 {
                own.capitals = [false, true].into_iter().find_map(|nofat| {
                    let raw = self.read_chain(Chain { nofat, ..ch }).ok()?;
                    let sum = capitals_sum(&raw);
                    if sum == le32(e, 4) || sum == CAPITALS { capitals(&raw) } else { None }
                }).map(|map| (at, map));
            }
        }
        own
    }

    fn csize(&self) -> u64 { self.bps * self.spc }
    fn coff(&self, c: u32) -> u64 { self.heap + (c as u64 - 2) * self.csize() }
    fn valid(&self, c: u32) -> bool { c >= 2 && c < self.clusters + 2 }

    fn fat_get(&mut self, c: u32) -> Result<u32> {
        let at = self.fat_off + c as u64 * 4;
        if self.near.1.is_empty() || at < self.near.0 || at + 4 > self.near.0 + self.near.1.len() as u64 {
            let from = at / 4096 * 4096;
            // (The end of a small disk may be nearer.)
            let len = (self.dev.sector_count() * crate::SECTOR as u64).saturating_sub(from).min(4096) as usize;
            self.near = (from, read_at(&mut self.dev, from, len)?);
            if at + 4 > from + len as u64 { return Err(FsError::Io); }
        }
        Ok(le32(&self.near.1, (at - self.near.0) as usize))
    }
    fn fat_set(&mut self, c: u32, v: u32) -> Result<()> { self.fat_put(c, &v.to_le_bytes()) }
    /// Writes entries of the FAT from that of `c` on.
    fn fat_put(&mut self, c: u32, entries: &[u8]) -> Result<()> {
        if self.ro { return Err(FsError::ReadOnly); }
        self.near.1.clear();
        write_at(&mut self.dev, self.fat_off + c as u64 * 4, entries)
    }
    /// Makes clusters a chain in the FAT, which goes on with `next` behind them.
    fn link(&mut self, runs: &[(u64, u64)], next: u32) -> Result<()> {
        for (i, &(first, count)) in runs.iter().enumerate() {
            let (end, after) = (first + count, runs.get(i + 1).map_or(next, |r| r.0 as u32));
            for from in (first..end).step_by(1 << 14) {
                let entries: Vec<u8> = (from..end.min(from + (1 << 14))).flat_map(|c| if c + 1 < end { c as u32 + 1 } else { after }.to_le_bytes()).collect();
                self.fat_put(from as u32, &entries)?;
            }
        }
        Ok(())
    }

    fn clusters_of(&mut self, ch: Chain) -> Result<Vec<u32>> {
        if ch.first == 0 { return Ok(Vec::new()); }
        if !self.valid(ch.first) { return Err(FsError::Corrupt); }
        if ch.nofat {
            let n = ((ch.len + self.csize() - 1) / self.csize()) as u32;
            if ch.first as u64 + n as u64 > self.clusters as u64 + 2 { return Err(FsError::Corrupt); }
            return Ok((ch.first..ch.first + n).collect());
        }
        let mut v = Vec::new();
        let mut c = ch.first;
        while self.valid(c) {
            v.push(c);
            if v.len() > self.clusters as usize { return Err(FsError::Corrupt); }
            c = self.fat_get(c)?;
        }
        Ok(v)
    }

    fn read_chain(&mut self, ch: Chain) -> Result<Vec<u8>> {
        let cl = self.clusters_of(ch)?;
        let mut out = self.read_clusters(&cl)?;
        if ch.len > 0 { out.truncate(ch.len as usize); }
        Ok(out)
    }

    fn read_clusters(&mut self, cl: &[u32]) -> Result<Vec<u8>> {
        let cs = self.csize();
        let mut out = Vec::with_capacity(held(&self.dev, cl.len() as u64 * cs)?);
        // Read runs of consecutive clusters in one go.
        let mut i = 0;
        while i < cl.len() {
            let mut j = i + 1;
            while j < cl.len() && cl[j] == cl[j - 1] + 1 && j - i < 256 { j += 1; }
            let off = self.coff(cl[i]);
            out.extend(read_at(&mut self.dev, off, ((j - i) as u64 * cs) as usize)?);
            i = j;
        }
        Ok(out)
    }

    fn hash(&self, name: &[u16]) -> u16 {
        let mut h: u16 = 0;
        for &c in name {
            let u = self.upcase[c as usize];
            for b in [u as u8, (u >> 8) as u8] { h = ((if h & 1 != 0 { 0x8000u16 } else { 0 }) + (h >> 1)).wrapping_add(b as u16); }
        }
        h
    }

    fn parse(&self, data: &[u8]) -> Vec<Node> {
        let n = data.len() / 32;
        let mut out = Vec::new();
        let mut i = 0;
        while i < n {
            let e = &data[i * 32..i * 32 + 32];
            if e[0] == 0 { break; }
            if e[0] != 0x85 { i += 1; continue; }
            let sc = e[1] as usize;
            if sc < 2 || i + sc >= n { i += 1; continue; }
            let s = &data[(i + 1) * 32..(i + 2) * 32];
            if s[0] != 0xC0 { i += 1; continue; }
            let nl = s[3] as usize;
            let mut units: Vec<u16> = Vec::new();
            for k in 0..sc - 1 {
                let f = &data[(i + 2 + k) * 32..(i + 3 + k) * 32];
                if f[0] != 0xC1 { continue; }
                for j in 0..15 { units.push(le16(f, 2 + j * 2)); }
            }
            units.truncate(nl);
            let name: String = char::decode_utf16(units).map(|r| r.unwrap_or('\u{FFFD}')).collect();
            let ts = le32(e, 12);
            // The writer's distance from UTC in quarters of an hour, in 7 bits, if it knew it.
            let zone = if e[23] & 0x80 != 0 { i32::from((e[23] << 1) as i8 >> 1) * 15 } else { self.zone };
            out.push(Node {
                name, attr: le16(e, 4), valid: le64(s, 8), mtime: from_wall(epoch_of(ts as u16, (ts >> 16) as u16), zone),
                chain: Chain { first: le32(s, 20), len: le64(s, 24), nofat: s[1] & 2 != 0 },
                slot: i, count: sc + 1,
            });
            i += sc + 1;
        }
        out
    }

    /// (chain of the folder, its entries). Root has no length.
    fn open_dir(&mut self, path: &str) -> Result<(Chain, Vec<u8>, Vec<Node>)> {
        let mut ch = Chain { first: self.root, len: 0, nofat: false };
        for p in parts(path) {
            let data = self.read_chain(ch)?;
            let nodes = self.parse(&data);
            let n = nodes.into_iter().find(|n| same_name(&n.name, p)).ok_or(FsError::NotFound)?;
            if !n.dir() { return Err(FsError::NotDir); }
            ch = n.chain;
        }
        let data = self.read_chain(ch)?;
        let nodes = self.parse(&data);
        Ok((ch, data, nodes))
    }

    fn locate(&mut self, path: &str) -> Result<(Chain, Node)> {
        let (parent, leaf) = split(path);
        let (ch, _, nodes) = self.open_dir(&parent)?;
        let n = nodes.into_iter().find(|n| same_name(&n.name, &leaf)).ok_or(FsError::NotFound)?;
        Ok((ch, n))
    }

    // ---- allocation
    fn bit(&self, c: u32) -> bool { let i = c - 2; self.bitmap[(i / 8) as usize] & (1 << (i % 8)) != 0 }
    fn set_bit(&mut self, c: u32, on: bool) {
        let i = c - 2;
        let (byte, m) = ((i / 8) as usize, 1u8 << (i % 8));
        let was = self.bitmap[byte] & m != 0;
        if on { self.bitmap[byte] |= m; } else { self.bitmap[byte] &= !m; }
        if was != on { if on { self.free -= 1; } else { self.free += 1; } }
        self.dirty.insert(byte / self.bps as usize);
    }

    /// Allocates `n` clusters: contiguous if possible (Chain.nofat), else
    /// a FAT chain. The clusters are zeroed only if `zero`.
    fn alloc(&mut self, n: u32, zero: bool) -> Result<Chain> {
        if n == 0 { return Ok(Chain { first: 0, len: 0, nofat: false }); }
        let room = self.room(n.into());
        let runs = self.find(n.into(), if room.1 >= n.into() { room.0 } else { 2 })?;
        let ch = self.take(&runs)?;
        if zero {
            let z = vec![0u8; self.csize() as usize];
            for c in self.clusters_of(Chain { len: n as u64 * self.csize(), ..ch })? { let off = self.coff(c); write_at(&mut self.dev, off, &z)?; }
        }
        Ok(ch)
    }

    /// Whether nothing may be put in this cluster.
    fn used(&self, c: u32) -> bool { self.bit(c) || self.parts.keeps(c.into()) }

    /// The first row of at least `n` free clusters, or else the longest: where it is and how long, up to `n`.
    fn room(&self, n: u64) -> (u64, u64) {
        let (mut best, mut run) = ((2, 0), 0);
        for c in 2..self.clusters + 2 {
            if self.used(c) { run = 0; continue; }
            run += 1;
            if run > best.1 { best = (u64::from(c) + 1 - run, run); }
            if run >= n { break; }
        }
        best
    }

    /// Free clusters get used: a chain, unless they are in a row.
    fn take(&mut self, runs: &[(u64, u64)]) -> Result<Chain> {
        for c in runs.iter().flat_map(|r| r.0..r.0 + r.1) { self.set_bit(c as u32, true); }
        if runs.len() > 1 { self.link(runs, EOC)?; }
        Ok(Chain { first: runs.first().map_or(0, |r| r.0 as u32), len: 0, nofat: runs.len() == 1 })
    }

    /// Everything written so far is on the disk once this returns, and the bitmap as it is now: before an entry that
    /// has new clusters is written.
    fn settle(&mut self) -> Result<()> { self.put_bitmap()?; self.dev.flush() }

    /// Clusters are free only once the entry that had them is changed, on the disk too.
    fn free_old(&mut self, ch: Chain) -> Result<()> {
        if ch.first == 0 { return Ok(()); }
        self.dev.flush()?;
        self.free_chain(ch)
    }

    fn free_chain(&mut self, ch: Chain) -> Result<()> {
        if ch.first == 0 { return Ok(()); }
        let cl = self.clusters_of(ch)?;
        for run in cl.chunk_by(|a, b| a + 1 == *b) {
            for &c in run { self.set_bit(c, false); }
            if !ch.nofat { for some in run.chunks(1 << 14) { self.fat_put(some[0], &vec![0; some.len() * 4])?; } }
        }
        Ok(())
    }

    fn write_data(&mut self, data: &[u8]) -> Result<Chain> {
        let cs = self.csize();
        let n = ((data.len() as u64 + cs - 1) / cs) as u32;
        let mut ch = self.alloc(n, false)?;
        ch.len = data.len() as u64;
        let cl = self.clusters_of(Chain { len: n as u64 * cs, ..ch })?;
        let mut i = 0usize;
        while i < cl.len() {
            let mut j = i + 1;
            while j < cl.len() && cl[j] == cl[j - 1] + 1 && j - i < 256 { j += 1; }
            let s = i * cs as usize;
            let e = (j * cs as usize).min(data.len());
            let mut chunk = data[s..e].to_vec();
            chunk.resize((j - i) * cs as usize, 0);
            let off = self.coff(cl[i]);
            if let Err(er) = write_at(&mut self.dev, off, &chunk) { let _ = self.free_chain(ch); return Err(er); }
            i = j;
        }
        Ok(ch)
    }

    /// Adds `data` behind the file `o`, whose entry is `raw`: fills its last cluster up and hangs new ones on, and then
    /// changes its entry. What it has is not touched.
    fn add(&mut self, dch: Chain, o: &Node, raw: &[u8], data: &[u8]) -> Result<()> {
        let (cs, size) = (self.csize(), o.chain.len);
        // (A damaged chain may be longer. What it has more may be another file's, so it is left to the repair.)
        let mut cl = self.clusters_of(o.chain)?;
        cl.truncate(size.div_ceil(cs) as usize);
        let last = cl.last().copied().filter(|_| cl.len() as u64 == size.div_ceil(cs)).ok_or(FsError::Corrupt)?;
        let (fits, more) = data.split_at(((size.next_multiple_of(cs) - size) as usize).min(data.len()));
        let mut new = o.chain;
        new.len = size + data.len() as u64;
        if !fits.is_empty() { let at = self.coff(last) + size % cs; write_at(&mut self.dev, at, fits)?; }
        let mut runs = Vec::new();
        if !more.is_empty() {
            runs = self.find((more.len() as u64).div_ceil(cs), u64::from(last) + 1)?;
            let mut done = 0;
            for &(first, count) in &runs {
                let n = (more.len() - done).min((count * cs) as usize);
                self.store(first, 0, &more[done..done + n])?;
                done += n;
            }
            for c in runs.iter().flat_map(|r| r.0..r.0 + r.1) { self.set_bit(c as u32, true); }
            // As long as they are in a row it needs no chain.
            new.nofat = o.chain.nofat && runs.len() == 1 && runs[0].0 == u64::from(last) + 1;
        }
        let r = (|| {
            if !runs.is_empty() && !new.nofat {
                self.link(&runs, EOC)?;
                if o.chain.nofat {
                    // Not read before the entry says so.
                    let had: Vec<(u64, u64)> = cl.chunk_by(|a, b| a + 1 == *b).map(|r| (r[0].into(), r.len() as u64)).collect();
                    self.link(&had, runs[0].0 as u32)?;
                }
            }
            self.settle()?;
            if !runs.is_empty() && !o.chain.nofat { self.fat_set(last, runs[0].0 as u32)?; self.dev.flush()?; }
            let set = self.entry_set(&o.name, o.attr | ATTR_ARCHIVE, new, new.len, Some(Created::of(raw)))?;
            if set.len() / 32 != o.count { return Err(FsError::Corrupt); }
            self.put_entries(dch, o.slot, &set)
        })();
        if r.is_err() {
            for c in runs.iter().flat_map(|r| r.0..r.0 + r.1) { self.set_bit(c as u32, false); }
            if !runs.is_empty() && !o.chain.nofat { let _ = self.fat_set(last, EOC); }
        }
        r
    }

    /// Where a file that is written goes: its folder, its name, and the file that has it now.
    fn place_for(&mut self, path: &str) -> Result<(String, String, Chain, Option<Node>)> {
        if self.ro { return Err(FsError::ReadOnly); }
        let (parent, leaf) = split(path);
        valid_name(&leaf)?;
        let (dch, _, nodes) = self.open_dir(&parent)?;
        let old = nodes.into_iter().find(|n| same_name(&n.name, &leaf));
        if old.as_ref().is_some_and(|n| n.dir()) { return Err(FsError::IsDir); }
        Ok((parent, leaf, dch, old))
    }

    /// `ch`, which is new, becomes the contents of the file `leaf` in `dch`, the folder `parent`, and what `old` had is free.
    fn point(&mut self, parent: &str, leaf: &str, dch: Chain, old: Option<Node>, ch: Chain) -> Result<()> {
        if ch.first != 0 { self.settle()?; }
        let r = (|| {
            let Some(o) = &old else { let set = self.entry_set(leaf, ATTR_ARCHIVE, ch, ch.len, None)?; return self.insert(parent, &set) };
            let raw = self.read_chain(dch)?;
            let set = self.entry_set(&o.name, o.attr | ATTR_ARCHIVE, ch, ch.len, Some(Created::of(&raw[o.slot * 32..])))?;
            if set.len() / 32 != o.count { return Err(FsError::Corrupt); }
            self.put_entries(dch, o.slot, &set)?;
            self.free_old(o.chain)
        })();
        if r.is_err() { let _ = self.free_chain(ch); }
        r
    }

    // ---- entry sets
    fn entry_set(&self, name: &str, attr: u16, ch: Chain, valid: u64, created: Option<Created>) -> Result<Vec<u8>> {
        let units: Vec<u16> = name.encode_utf16().collect();
        if units.is_empty() || units.len() > 255 { return Err(FsError::InvalidName); }
        if name.chars().any(|c| (c as u32) < 0x20 || "\"*/:<>?\\|".contains(c)) { return Err(FsError::InvalidName); }
        let names = (units.len() + 14) / 15;
        let mut set = vec![0u8; 32 * (2 + names)];
        // Only quarters of an hour can be said; for any other zone it is the time in UTC.
        let zone = if self.zone % 15 == 0 && self.zone.abs() <= 16 * 60 { self.zone } else { 0 };
        let (t, d) = fat_time(to_wall(self.clock, zone));
        let ahead = 0x80 | (zone / 15) as u8 & 0x7F;
        let ts = (d as u32) << 16 | t as u32;
        set[0] = 0x85;
        set[1] = (1 + names) as u8;
        put16(&mut set, 4, attr);
        put32(&mut set, 12, ts);
        put32(&mut set, 16, ts);
        for at in [22, 23, 24] { set[at] = ahead; }
        match created { Some(c) => { set[8..12].copy_from_slice(&c.time); (set[20], set[22]) = (c.hundredths, c.ahead); } None => put32(&mut set, 8, ts) }
        let s = &mut set[32..64];
        s[0] = 0xC0;
        s[1] = 1 | if ch.nofat && ch.first != 0 { 2 } else { 0 };
        s[3] = units.len() as u8;
        put16(s, 4, self.hash(&units));
        put64(s, 8, valid);
        put32(s, 20, ch.first);
        put64(s, 24, ch.len);
        for k in 0..names {
            let f = &mut set[64 + k * 32..96 + k * 32];
            f[0] = 0xC1;
            for j in 0..15 { if let Some(&u) = units.get(k * 15 + j) { put16(f, 2 + j * 2, u); } }
        }
        let c = set_checksum(&set);
        put16(&mut set, 2, c);
        Ok(set)
    }

    /// Byte offset on disk of entry slot `i` of a folder.
    fn slot_off(&mut self, dir: Chain, i: usize) -> Result<u64> {
        let cl = self.clusters_of(dir)?;
        let per = (self.csize() / 32) as usize;
        let c = *cl.get(i / per).ok_or(FsError::Corrupt)?;
        Ok(self.coff(c) + (i % per) as u64 * 32)
    }
    fn put_entries(&mut self, dir: Chain, slot: usize, set: &[u8]) -> Result<()> {
        if self.ro { return Err(FsError::ReadOnly); }
        let per = (self.csize() / 32) as usize;
        let mut k = 0;
        while k < set.len() / 32 {
            // Entries in one cluster are contiguous on disk.
            let i = slot + k;
            let n = (per - i % per).min(set.len() / 32 - k);
            let off = self.slot_off(dir, i)?;
            write_at(&mut self.dev, off, &set[k * 32..(k + n) * 32])?;
            k += n;
        }
        Ok(())
    }

    /// Adds an entry set to folder `path`, growing it if needed.
    fn insert(&mut self, path: &str, set: &[u8]) -> Result<()> {
        let need = set.len() / 32;
        let (ch, data, _) = self.open_dir(path)?;
        let n = data.len() / 32;
        let (mut run, mut at, mut ended) = (0, None, false);
        for i in 0..n {
            let t = data[i * 32];
            // Whatever lies behind the end does not count, and what is put there would not be seen.
            ended |= t == 0;
            if ended || t & 0x80 == 0 { run += 1; if run == need { at = Some(i + 1 - need); break; } } else { run = 0; }
        }
        let ch = match at {
            Some(_) => ch,
            None => self.grow_dir(path, ch, data.len() as u64)?,
        };
        let slot = match at { Some(s) => s, None => n - run };
        self.put_entries(ch, slot, set)
    }

    /// Adds one zeroed cluster to a folder; returns its new chain.
    fn grow_dir(&mut self, path: &str, ch: Chain, len: u64) -> Result<Chain> {
        let cs = self.csize();
        let mut cl = self.clusters_of(Chain { len: len.max(cs), ..ch })?;
        let last = *cl.last().ok_or(FsError::Corrupt)?;
        let z = vec![0u8; cs as usize];
        let mut new = ch;
        if ch.nofat && self.valid(last + 1) && !self.used(last + 1) {
            self.set_bit(last + 1, true);
            let off = self.coff(last + 1);
            write_at(&mut self.dev, off, &z)?;
        } else {
            let c = self.alloc(1, true)?.first;
            if ch.nofat { for w in cl.windows(2) { self.fat_set(w[0], w[1])?; } }
            self.fat_set(c, EOC)?;
            self.settle()?;
            self.fat_set(last, c)?;
            cl.push(c);
            new.nofat = false;
        }
        new.len = len + cs;
        if parts(path).is_empty() { return Ok(Chain { first: self.root, len: 0, nofat: false }); }
        // Update the folder's own stream entry in its parent.
        let (pch, node) = self.locate(path)?;
        let pdata = self.read_chain(pch)?;
        let mut set = pdata[node.slot * 32..(node.slot + node.count) * 32].to_vec();
        set[32 + 1] = 1 | if new.nofat { 2 } else { 0 };
        put64(&mut set, 32 + 8, new.len);
        put64(&mut set, 32 + 24, new.len);
        let c = set_checksum(&set);
        put16(&mut set, 2, c);
        self.settle()?;
        self.put_entries(pch, node.slot, &set)?;
        Ok(new)
    }

    fn delete_set(&mut self, dir: Chain, n: &Node) -> Result<()> {
        let data = self.read_chain(dir)?;
        let mut set = data[n.slot * 32..(n.slot + n.count) * 32].to_vec();
        for k in 0..n.count { set[k * 32] &= 0x7F; }
        self.put_entries(dir, n.slot, &set)
    }
}

impl<S: Sectors> Units for ExFat<S> {
    fn parts(&mut self) -> &mut Parts { &mut self.parts }
    fn unit(&self) -> u64 { self.csize() }
    fn fetch(&mut self, first: u64, n: u64) -> Result<Vec<u8>> {
        let (at, len) = (self.coff(first as u32), held(&self.dev, n * self.csize())?);
        read_at(&mut self.dev, at, len)
    }
    fn find(&mut self, n: u64, goal: u64) -> Result<Vec<(u64, u64)>> {
        if n > self.free.into() { return Err(FsError::NoSpace); }
        let end = self.clusters + 2;
        let from = u32::try_from(goal).ok().filter(|c| self.valid(*c)).unwrap_or(2);
        let (mut runs, mut need): (Vec<(u64, u64)>, _) = (Vec::new(), n);
        for c in (from..end).chain(2..from) {
            if need == 0 { break; }
            if self.used(c) { continue; }
            match runs.last_mut() { Some(r) if r.0 + r.1 == u64::from(c) => r.1 += 1, _ => runs.push((c.into(), 1)) }
            need -= 1;
        }
        if need > 0 { Err(FsError::NoSpace) } else { Ok(runs) }
    }
    fn store(&mut self, first: u64, skip: u64, data: &[u8]) -> Result<()> {
        if self.ro { return Err(FsError::ReadOnly); }
        let at = self.coff(first as u32) + skip;
        write_at(&mut self.dev, at, data)
    }
}

impl<S: Sectors> Volume for ExFat<S> {
    fn fs_name(&self) -> &'static str { "exFAT" }
    fn label(&self) -> String { self.label.clone() }
    fn serial(&self) -> u32 { self.serial }
    fn capacity(&self) -> (u64, u64) { (self.clusters as u64 * self.csize(), (self.free as u64).saturating_sub(self.parts.coming()) * self.csize()) }
    fn read_only(&self) -> bool { self.ro }
    fn set_clock(&mut self, epoch: u64, zone: i32) { (self.clock, self.zone) = (epoch, zone); }
    fn list(&mut self, path: &str) -> Result<Vec<Entry>> {
        let (_, _, nodes) = self.open_dir(path)?;
        Ok(nodes.into_iter().map(|n| Entry { dir: n.dir(), size: if n.dir() { 0 } else { n.chain.len }, mtime: n.mtime, name: n.name }).collect())
    }
    fn stat(&mut self, path: &str) -> Result<Entry> {
        if parts(path).is_empty() { return Ok(Entry { name: String::new(), dir: true, size: 0, mtime: 0 }); }
        let (_, n) = self.locate(path)?;
        Ok(Entry { dir: n.dir(), size: if n.dir() { 0 } else { n.chain.len }, mtime: n.mtime, name: n.name })
    }
    fn read(&mut self, path: &str) -> Result<Vec<u8>> {
        let (_, n) = self.locate(path)?;
        if n.dir() { return Err(FsError::IsDir); }
        if n.chain.len > FILE_MAX { return Err(FsError::TooLarge); }
        let mut d = self.read_chain(n.chain)?;
        d.resize(n.chain.len as usize, 0);
        for x in &mut d[(n.valid.min(n.chain.len)) as usize..] { *x = 0; }
        Ok(d)
    }
    fn hold(&mut self, path: &str) -> Result<(u32, u64)> {
        let (_, n) = self.locate(path)?;
        if n.dir() { return Err(FsError::IsDir); }
        let mut b = Body::new(n.chain.len, n.valid);
        let need = n.chain.len.div_ceil(self.csize());
        if n.chain.nofat && n.chain.first != 0 {
            if !self.valid(n.chain.first) || (n.chain.first as u64).saturating_add(need) > self.clusters as u64 + 2 { return Err(FsError::Corrupt); }
            b.push(Some(n.chain.first.into()), need)?;
        }
        let mut c = n.chain.first;
        // What a chain that breaks off lacks is zeros, as for `read`.
        while b.units() < need.min(self.clusters.into()) && self.valid(c) {
            b.push(Some(c.into()), 1)?;
            c = self.fat_get(c)?;
        }
        Ok(self.parts.hold(b))
    }
    fn held_read(&mut self, id: u32, off: u64, len: usize) -> Result<Vec<u8>> { self.held_part(id, off, len) }
    fn release(&mut self, id: u32) { self.parts.release(id); }

    fn begin(&mut self, path: &str, size: u64) -> Result<u32> {
        self.place_for(path)?;
        let n = size.div_ceil(self.csize());
        if n > u64::from(self.free).saturating_sub(self.parts.coming()) { return Err(FsError::NoSpace); }
        // In a row if it can be. How long it gets may not be known: then where the most room is.
        let goal = self.room(if n == 0 { u64::MAX } else { n }).0;
        Ok(self.parts.begin(goal))
    }
    fn put(&mut self, id: u32, data: &[u8]) -> Result<()> { self.come(id, data) }
    fn finish(&mut self, id: u32, path: &str) -> Result<()> {
        let f = self.all_come(id)?;
        let r = self.place_for(path).and_then(|(parent, leaf, dch, old)| {
            let ch = self.take(&f.runs)?;
            self.point(&parent, &leaf, dch, old, Chain { len: f.size, ..ch })
        });
        self.parts.keep_again();
        r
    }
    fn abandon(&mut self, id: u32) { self.parts.abandon(id); }
    fn write(&mut self, path: &str, data: &[u8], append: bool) -> Result<()> {
        let (parent, leaf, dch, old) = self.place_for(path)?;
        if let (Some(o), true) = (&old, append) {
            if data.is_empty() { return Ok(()); }
            // Where its last bytes were never written they would have to be zeros first.
            if o.chain.len > 0 && o.valid >= o.chain.len && o.chain.first != 0 {
                let raw = self.read_chain(dch)?;
                return self.add(dch, o, &raw[o.slot * 32..], data);
            }
        }
        let body = match (&old, append) { (Some(_), true) => { let mut v = self.read(path)?; v.extend_from_slice(data); v } _ => data.to_vec() };
        let ch = self.write_data(&body)?;
        self.point(&parent, &leaf, dch, old, ch)
    }
    fn make_dir(&mut self, path: &str) -> Result<()> {
        if self.ro { return Err(FsError::ReadOnly); }
        let (parent, leaf) = split(path);
        valid_name(&leaf)?;
        let (_, _, nodes) = self.open_dir(&parent)?;
        if nodes.iter().any(|n| same_name(&n.name, &leaf)) { return Err(FsError::Exists); }
        let mut ch = self.alloc(1, true)?;
        ch.len = self.csize();
        self.settle()?;
        let set = self.entry_set(&leaf, ATTR_DIR, ch, ch.len, None)?;
        let r = self.insert(&parent, &set);
        if r.is_err() { let _ = self.free_chain(ch); }
        r
    }
    fn remove(&mut self, path: &str) -> Result<()> {
        if self.ro { return Err(FsError::ReadOnly); }
        let (dch, n) = self.locate(path)?;
        if n.dir() { let d = self.read_chain(n.chain)?; if !self.parse(&d).is_empty() { return Err(FsError::NotEmpty); } }
        self.delete_set(dch, &n)?;
        self.free_old(n.chain)
    }
    fn rename(&mut self, from: &str, to: &str) -> Result<()> {
        if self.ro { return Err(FsError::ReadOnly); }
        let (tp, tl) = split(to);
        valid_name(&tl)?;
        let (sch, n) = self.locate(from)?;
        let (_, _, tnodes) = self.open_dir(&tp)?;
        let fnorm = crate::normalize("/", from);
        let tnorm = crate::normalize("/", to);
        if n.dir() && (tnorm.to_lowercase() + "/").starts_with(&(fnorm.to_lowercase() + "/")) && fnorm.to_lowercase() != tnorm.to_lowercase() { return Err(FsError::Busy); }
        if let Some(x) = tnodes.iter().find(|x| same_name(&x.name, &tl)) { if !(fnorm.to_lowercase() == tnorm.to_lowercase() && x.slot == n.slot) { return Err(FsError::Exists); } }
        let raw = self.read_chain(sch)?;
        let set = self.entry_set(&tl, n.attr, n.chain, n.valid, Some(Created::of(&raw[n.slot * 32..])))?;
        // It has both names for a moment, so that a power cut leaves it at least one; unless there is no room for both.
        if !same_name(&n.name, &tl) || fnorm.to_lowercase() != tnorm.to_lowercase() {
            match self.insert(&tp, &set) {
                Ok(()) => { self.settle()?; let (sch, n) = self.locate(from)?; return self.delete_set(sch, &n); }
                Err(FsError::NoSpace) => {}
                Err(e) => return Err(e),
            }
        }
        self.delete_set(sch, &n)?;
        if let Err(e) = self.insert(&tp, &set) {
            let mut back = raw[n.slot * 32..(n.slot + n.count) * 32].to_vec();
            for k in 0..n.count { back[k * 32] |= 0x80; }
            let _ = self.put_entries(sch, n.slot, &back);
            return Err(e);
        }
        Ok(())
    }
    fn sync(&mut self) -> Result<()> {
        if self.ro { return Ok(()); }
        self.settle()
    }
    fn restart(&mut self) -> bool { self.dev.restart() }
    fn check(&mut self) -> Result<Vec<String>> { self.verify() }
    fn repair(&mut self) -> Result<Vec<String>> { ExFat::repair(self) }
}
impl<S: Sectors> ExFat<S> {
    fn put_bitmap(&mut self) -> Result<()> {
        let dirty = core::mem::take(&mut self.dirty);
        let r = self.put_bits(&dirty);
        // (All of them are to be written yet: which were, is not known.)
        if r.is_err() { self.dirty.extend(dirty); }
        r
    }
    fn put_bits(&mut self, secs: &BTreeSet<usize>) -> Result<()> {
        let cl = self.clusters_of(Chain { len: self.bitmap_chain.len, ..self.bitmap_chain })?;
        let per = (self.csize() / self.bps) as usize;
        for &s in secs {
            let start = s * self.bps as usize;
            if start >= self.bitmap.len() { continue; }
            let mut chunk = self.bitmap[start..(start + self.bps as usize).min(self.bitmap.len())].to_vec();
            chunk.resize(self.bps as usize, 0);
            let c = *cl.get(s / per).ok_or(FsError::Corrupt)?;
            let off = self.coff(c) + (s % per) as u64 * self.bps;
            // Keep padding bits beyond the last cluster as they were.
            if start + self.bps as usize > self.bitmap.len() {
                let old = read_at(&mut self.dev, off, self.bps as usize)?;
                let tail = self.bitmap.len() - start;
                chunk[tail..].copy_from_slice(&old[tail..]);
            }
            write_at(&mut self.dev, off, &chunk)?;
        }
        Ok(())
    }
}
