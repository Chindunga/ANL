//! ext2, ext3 and ext4: read, and write on ext4. Written for AuroraOS from
//! the on-disk layout documented in the Linux kernel ("ext4 Data
//! Structures and Algorithms", Documentation/filesystems/ext4).
//!
//! Read: block maps and extent trees of any depth, 32/64-bit group
//! descriptors, flex_bg, meta_bg, hashed (htree) directories (read
//! linearly), fast and slow symlinks, inline data up to 60 bytes.
//!
//! Write (ext4 volumes with extents, the default for `mkfs.ext4`): create,
//! replace and append files, make folders, rename and move, delete. Every
//! metadata checksum is kept (`metadata_csum`: superblock, group
//! descriptors, bitmaps, inodes, directory blocks, extent blocks) or the
//! older `gdt_csum`. New data is written to new blocks before the inode
//! points at it, then the old blocks are freed. Limits, refused cleanly:
//! * The journal is not used for Aurora's own writes (they are ordered,
//!   not journaled), and a volume whose journal needs recovery is mounted
//!   read-only.
//! * Adding a name to a hashed (htree) folder turns that folder back into a
//!   plain linear one first; Linux and `e2fsck` both accept this.
//! * Volumes using bigalloc, quotas, meta_bg, encryption, casefolding or
//!   inline data are read-only. ext2/ext3 volumes (no extents) are read-only.
use crate::util::{crc16, crc32c, le16, le32, parts, put16, put32, read_at, same_name, split, valid_name, write_at};
use crate::{Entry, FsError, Result, Sectors, Volume};
use alloc::collections::BTreeSet;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

const ROOT: u32 = 2;
const S_IFMT: u16 = 0xF000;
const S_IFDIR: u16 = 0x4000;
const S_IFREG: u16 = 0x8000;
const S_IFLNK: u16 = 0xA000;
const FL_INDEX: u32 = 0x1000;
const FL_EXTENTS: u32 = 0x80000;
const FL_HUGE: u32 = 0x40000;
const FL_INLINE: u32 = 0x1000_0000;
const EXT_MAGIC: u16 = 0xF30A;
const MAX_LEN: u64 = 32768;

// feature bits
const C_HAS_JOURNAL: u32 = 0x4;
const I_FILETYPE: u32 = 0x2;
const I_RECOVER: u32 = 0x4;
const I_JOURNAL_DEV: u32 = 0x8;
const I_META_BG: u32 = 0x10;
const I_EXTENTS: u32 = 0x40;
const I_64BIT: u32 = 0x80;
const I_MMP: u32 = 0x100;
const I_FLEX_BG: u32 = 0x200;
const I_EA_INODE: u32 = 0x400;
const I_CSUM_SEED: u32 = 0x2000;
const I_LARGEDIR: u32 = 0x4000;
const I_INLINE: u32 = 0x8000;
const I_ENCRYPT: u32 = 0x10000;
const I_CASEFOLD: u32 = 0x20000;
const R_SPARSE: u32 = 0x1;
const R_LARGE_FILE: u32 = 0x2;
const R_BTREE_DIR: u32 = 0x4;
const R_HUGE_FILE: u32 = 0x8;
const R_GDT_CSUM: u32 = 0x10;
const R_DIR_NLINK: u32 = 0x20;
const R_EXTRA_ISIZE: u32 = 0x40;
const R_METADATA_CSUM: u32 = 0x400;
const READ_INCOMPAT: u32 = I_FILETYPE | I_RECOVER | I_META_BG | I_EXTENTS | I_64BIT | I_MMP | I_FLEX_BG | I_EA_INODE | I_CSUM_SEED | I_LARGEDIR | I_INLINE | I_CASEFOLD;
const WRITE_INCOMPAT: u32 = I_FILETYPE | I_EXTENTS | I_64BIT | I_FLEX_BG | I_CSUM_SEED | I_LARGEDIR;
const WRITE_RO: u32 = R_SPARSE | R_LARGE_FILE | R_BTREE_DIR | R_HUGE_FILE | R_GDT_CSUM | R_DIR_NLINK | R_EXTRA_ISIZE | R_METADATA_CSUM;
// group flags
const BG_INODE_UNINIT: u16 = 0x1;
const BG_BLOCK_UNINIT: u16 = 0x2;

/// Whether `n` is 0, 1 or a power of 3, 5 or 7 (sparse_super backups).
fn sparse_group(n: u32) -> bool {
    if n <= 1 { return true; }
    for b in [3u32, 5, 7] { let mut p = b; while p < n { p = p.saturating_mul(b); } if p == n { return true; } }
    false
}

#[derive(Clone)]
struct Inode { ino: u32, raw: Vec<u8> }

impl Inode {
    fn mode(&self) -> u16 { le16(&self.raw, 0) }
    fn is_dir(&self) -> bool { self.mode() & S_IFMT == S_IFDIR }
    fn size(&self) -> u64 { le32(&self.raw, 4) as u64 | (le32(&self.raw, 0x6C) as u64) << 32 }
    fn set_size(&mut self, s: u64) { put32(&mut self.raw, 4, s as u32); put32(&mut self.raw, 0x6C, (s >> 32) as u32); }
    fn mtime(&self) -> u64 { le32(&self.raw, 0x10) as u64 }
    fn links(&self) -> u16 { le16(&self.raw, 0x1A) }
    fn set_links(&mut self, n: u16) { put16(&mut self.raw, 0x1A, n); }
    fn flags(&self) -> u32 { le32(&self.raw, 0x20) }
    fn generation(&self) -> u32 { le32(&self.raw, 0x64) }
    fn iblock(&self) -> &[u8] { &self.raw[0x28..0x28 + 60] }
}

#[derive(Clone, Debug)]
#[allow(dead_code)]
struct DirEnt { ino: u32, name: String, ftype: u8, block: u64, off: usize, prev: Option<usize> }

#[allow(dead_code)]
pub struct Ext<S: Sectors> {
    dev: S,
    bs: u64,
    sb: Vec<u8>,
    gdt: Vec<u8>,
    groups: u32,
    bpg: u32,
    ipg: u32,
    isz: usize,
    dsz: usize,
    first_data: u64,
    blocks: u64,
    compat: u32,
    incompat: u32,
    ro_compat: u32,
    seed: u32,
    name: &'static str,
    ro: bool,
    why_ro: &'static str,
    clock: u64,
    dirty_groups: BTreeSet<u32>,
    sb_dirty: bool,
}

impl<S: Sectors> Ext<S> {
    pub fn mount(mut dev: S, want_ro: bool) -> Result<Self> {
        let sb = read_at(&mut dev, 1024, 1024)?;
        if le16(&sb, 56) != 0xEF53 { return Err(FsError::BadMagic); }
        let (compat, incompat, ro_compat) = (le32(&sb, 92), le32(&sb, 96), le32(&sb, 100));
        if incompat & !READ_INCOMPAT != 0 || incompat & I_JOURNAL_DEV != 0 { return Err(FsError::Unsupported); }
        let bs = 1024u64 << le32(&sb, 24);
        if bs > 65536 { return Err(FsError::Unsupported); }
        let bpg = le32(&sb, 32);
        let ipg = le32(&sb, 40);
        let rev = le32(&sb, 76);
        let isz = if rev == 0 { 128 } else { le16(&sb, 88) as usize };
        let dsz = if incompat & I_64BIT != 0 { (le16(&sb, 254) as usize).max(32) } else { 32 };
        let blocks = le32(&sb, 4) as u64 | if incompat & I_64BIT != 0 { (le32(&sb, 0x150) as u64) << 32 } else { 0 };
        let first_data = le32(&sb, 20) as u64;
        if bpg == 0 || ipg == 0 || blocks <= first_data { return Err(FsError::Corrupt); }
        // An inode and a group descriptor each fit in a block.
        if isz < 128 || isz as u64 > bs || dsz as u64 > bs { return Err(FsError::Corrupt); }
        if blocks.checked_mul(bs).is_none_or(|n| n > dev.sector_count() * 512) { return Err(FsError::Corrupt); }
        let groups = ((blocks - first_data + bpg as u64 - 1) / bpg as u64) as u32;
        let csum = ro_compat & R_METADATA_CSUM != 0;
        let seed = if incompat & I_CSUM_SEED != 0 { le32(&sb, 0x270) } else { crc32c(!0, &sb[104..120]) };
        if csum && crc32c(!0, &sb[..0x3FC]) != le32(&sb, 0x3FC) { return Err(FsError::Corrupt); }
        let name = if incompat & (I_EXTENTS | I_64BIT | I_FLEX_BG) != 0 || ro_compat & (R_HUGE_FILE | R_METADATA_CSUM | R_EXTRA_ISIZE) != 0 { "ext4" }
            else if compat & C_HAS_JOURNAL != 0 { "ext3" } else { "ext2" };
        let mut fs = Ext { dev, bs, sb, gdt: Vec::new(), groups, bpg, ipg, isz, dsz, first_data, blocks, compat, incompat, ro_compat, seed, name,
            ro: want_ro, why_ro: if want_ro { "mounted read-only" } else { "" }, clock: 0, dirty_groups: BTreeSet::new(), sb_dirty: false };
        // Group descriptor table.
        let per = (bs as usize / dsz) as u32;
        let nblk = (groups + per - 1) / per;
        let first_meta = if incompat & I_META_BG != 0 { le32(&fs.sb, 0x104) } else { u32::MAX };
        let mut gdt = Vec::with_capacity(nblk as usize * bs as usize);
        for i in 0..nblk {
            let at = if i < first_meta { first_data + 1 + i as u64 } else {
                let g = i * per;
                fs.group_first(g) + fs.has_super(g) as u64
            };
            gdt.extend(fs.block(at)?);
        }
        fs.gdt = gdt;
        let why = if fs.ro { fs.why_ro }
            else if incompat & I_RECOVER != 0 { "the journal needs recovery (mount it on Linux once)" }
            else if incompat & I_EXTENTS == 0 { "ext2/ext3 volumes are read-only in AuroraOS" }
            else if incompat & !WRITE_INCOMPAT != 0 { "uses features Aurora does not write (inline data, meta_bg, casefold, MMP)" }
            else if ro_compat & !WRITE_RO != 0 { "uses features Aurora does not write (bigalloc, quota, orphans present)" }
            else { "" };
        if !why.is_empty() { fs.ro = true; fs.why_ro = why; }
        Ok(fs)
    }

    /// Why the volume is read-only ("" if writable).
    pub fn read_only_reason(&self) -> &'static str { self.why_ro }
    fn csum(&self) -> bool { self.ro_compat & R_METADATA_CSUM != 0 }
    fn has_super(&self, g: u32) -> bool { self.ro_compat & R_SPARSE == 0 || sparse_group(g) }
    fn group_first(&self, g: u32) -> u64 { self.first_data + g as u64 * self.bpg as u64 }
    fn group_blocks(&self, g: u32) -> u32 { (self.blocks - self.group_first(g)).min(self.bpg as u64) as u32 }

    fn block(&mut self, b: u64) -> Result<Vec<u8>> {
        if b >= self.blocks { return Err(FsError::Corrupt); }
        read_at(&mut self.dev, b * self.bs, self.bs as usize)
    }
    fn put_block(&mut self, b: u64, data: &[u8]) -> Result<()> {
        if self.ro { return Err(FsError::ReadOnly); }
        if b >= self.blocks || b == 0 && self.first_data == 0 { return Err(FsError::Corrupt); }
        write_at(&mut self.dev, b * self.bs, data)
    }

    // ---- group descriptors
    fn gd(&self, g: u32) -> &[u8] { let o = g as usize * self.dsz; &self.gdt[o..o + self.dsz] }
    fn gd_mut(&mut self, g: u32) -> &mut [u8] { self.dirty_groups.insert(g); let o = g as usize * self.dsz; let d = self.dsz; &mut self.gdt[o..o + d] }
    fn gd64(&self, g: u32, lo: usize, hi: usize) -> u64 {
        let d = self.gd(g);
        le32(d, lo) as u64 | if self.dsz >= 64 { (le32(d, hi) as u64) << 32 } else { 0 }
    }
    fn gd16(&self, g: u32, lo: usize, hi: usize) -> u32 {
        let d = self.gd(g);
        le16(d, lo) as u32 | if self.dsz >= 64 { (le16(d, hi) as u32) << 16 } else { 0 }
    }
    fn set_gd16(&mut self, g: u32, lo: usize, hi: usize, v: u32) {
        let big = self.dsz >= 64;
        let d = self.gd_mut(g);
        put16(d, lo, v as u16);
        if big { put16(d, hi, (v >> 16) as u16); }
    }
    fn block_bitmap(&self, g: u32) -> u64 { self.gd64(g, 0, 0x20) }
    fn inode_bitmap(&self, g: u32) -> u64 { self.gd64(g, 4, 0x24) }
    fn inode_table(&self, g: u32) -> u64 { self.gd64(g, 8, 0x28) }
    fn free_blocks_in(&self, g: u32) -> u32 { self.gd16(g, 0xC, 0x2C) }
    fn free_inodes_in(&self, g: u32) -> u32 { self.gd16(g, 0xE, 0x2E) }
    fn gflags(&self, g: u32) -> u16 { le16(self.gd(g), 0x12) }

    fn gd_checksum(&self, g: u32) -> u16 {
        let d = self.gd(g);
        if self.csum() {
            let mut c = crc32c(self.seed, &g.to_le_bytes());
            c = crc32c(c, &d[..0x1E]);
            c = crc32c(c, &[0, 0]);
            if self.dsz > 0x20 { c = crc32c(c, &d[0x20..self.dsz]); }
            c as u16
        } else {
            let mut c = crc16(!0, &self.sb[104..120]);
            c = crc16(c, &g.to_le_bytes());
            c = crc16(c, &d[..0x1E]);
            if self.incompat & I_64BIT != 0 && self.dsz > 0x20 { c = crc16(c, &d[0x20..self.dsz]); }
            c
        }
    }

    // ---- inodes
    fn inode_loc(&self, ino: u32) -> Result<u64> {
        if ino == 0 || ino > self.ipg * self.groups { return Err(FsError::Corrupt); }
        let (g, i) = ((ino - 1) / self.ipg, (ino - 1) % self.ipg);
        Ok(self.inode_table(g) * self.bs + i as u64 * self.isz as u64)
    }
    fn inode(&mut self, ino: u32) -> Result<Inode> {
        let at = self.inode_loc(ino)?;
        Ok(Inode { ino, raw: read_at(&mut self.dev, at, self.isz)? })
    }
    fn inode_csum(&self, n: &Inode) -> u32 {
        let r = &n.raw;
        let mut c = crc32c(self.seed, &n.ino.to_le_bytes());
        c = crc32c(c, &n.generation().to_le_bytes());
        c = crc32c(c, &r[..0x7C]);
        c = crc32c(c, &[0, 0]);
        c = crc32c(c, &r[0x7E..128]);
        if self.isz > 128 {
            let extra = le16(r, 0x80) as usize;
            if extra >= 4 {
                c = crc32c(c, &r[128..0x82]);
                c = crc32c(c, &[0, 0]);
                c = crc32c(c, &r[0x84..self.isz]);
            } else {
                c = crc32c(c, &r[128..self.isz]);
            }
        }
        c
    }
    fn put_inode(&mut self, n: &mut Inode) -> Result<()> {
        if self.csum() {
            let c = self.inode_csum(n);
            put16(&mut n.raw, 0x7C, c as u16);
            if self.isz > 128 && le16(&n.raw, 0x80) >= 4 { put16(&mut n.raw, 0x82, (c >> 16) as u16); }
        }
        let at = self.inode_loc(n.ino)?;
        if self.ro { return Err(FsError::ReadOnly); }
        write_at(&mut self.dev, at, &n.raw)
    }

    // ---- file block mapping: (logical, physical, count, initialized)
    fn map(&mut self, n: &Inode) -> Result<Vec<(u64, u64, u64, bool)>> {
        let mut out = Vec::new();
        if n.flags() & FL_EXTENTS != 0 {
            let root = n.iblock().to_vec();
            self.walk_extents(&root, &mut out, 0)?;
        } else {
            let ib = n.iblock().to_vec();
            let nblocks = (n.size() + self.bs - 1) / self.bs;
            let mut l = 0u64;
            let mut push = |out: &mut Vec<(u64, u64, u64, bool)>, l: u64, p: u64| {
                if p == 0 { return; }
                if let Some(last) = out.last_mut() { if last.0 + last.2 == l && last.1 + last.2 == p { last.2 += 1; return; } }
                out.push((l, p, 1, true));
            };
            for i in 0..12 { if l >= nblocks { break; } push(&mut out, l, le32(&ib, i * 4) as u64); l += 1; }
            let per = self.bs / 4;
            for (lvl, idx) in [(1u32, 12usize), (2, 13), (3, 14)] {
                if l >= nblocks { break; }
                let top = le32(&ib, idx * 4) as u64;
                let span = per.pow(lvl);
                if top == 0 { l += span; continue; }
                self.indirect(top, lvl, &mut l, nblocks, &mut out, &mut push)?;
            }
        }
        Ok(out)
    }
    fn indirect(&mut self, b: u64, lvl: u32, l: &mut u64, nblocks: u64, out: &mut Vec<(u64, u64, u64, bool)>, push: &mut dyn FnMut(&mut Vec<(u64, u64, u64, bool)>, u64, u64)) -> Result<()> {
        let data = self.block(b)?;
        let per = self.bs / 4;
        for i in 0..per as usize {
            if *l >= nblocks { break; }
            let p = le32(&data, i * 4) as u64;
            if lvl == 1 { push(out, *l, p); *l += 1; }
            else if p == 0 { *l += per.pow(lvl - 1); }
            else { self.indirect(p, lvl - 1, l, nblocks, out, push)?; }
        }
        Ok(())
    }
    fn walk_extents(&mut self, node: &[u8], out: &mut Vec<(u64, u64, u64, bool)>, depth_seen: u32) -> Result<()> {
        if le16(node, 0) != EXT_MAGIC || depth_seen > 8 { return Err(FsError::Corrupt); }
        let (n, depth) = (le16(node, 2) as usize, le16(node, 6));
        for i in 0..n {
            let e = &node[12 + i * 12..24 + i * 12];
            if depth == 0 {
                let len = le16(e, 4) as u64;
                let (len, init) = if len > MAX_LEN { (len - MAX_LEN, false) } else { (len, true) };
                let p = (le16(e, 6) as u64) << 32 | le32(e, 8) as u64;
                out.push((le32(e, 0) as u64, p, len, init));
            } else {
                let child = (le16(e, 8) as u64) << 32 | le32(e, 4) as u64;
                let b = self.block(child)?;
                self.walk_extents(&b, out, depth_seen + 1)?;
            }
        }
        Ok(())
    }
    /// Extent-tree blocks (not data) used by an inode.
    fn tree_blocks(&mut self, n: &Inode) -> Result<Vec<u64>> {
        let mut v = Vec::new();
        if n.flags() & FL_EXTENTS != 0 {
            let root = n.iblock().to_vec();
            self.tree_walk(&root, &mut v, 0)?;
        } else {
            // Indirect blocks of a block-mapped file.
            let ib = n.iblock().to_vec();
            for (lvl, idx) in [(1u32, 12usize), (2, 13), (3, 14)] {
                let top = le32(&ib, idx * 4) as u64;
                if top != 0 { self.ind_walk(top, lvl, &mut v)?; }
            }
        }
        Ok(v)
    }
    fn tree_walk(&mut self, node: &[u8], v: &mut Vec<u64>, d: u32) -> Result<()> {
        if le16(node, 0) != EXT_MAGIC || d > 8 { return Err(FsError::Corrupt); }
        if le16(node, 6) == 0 { return Ok(()); }
        for i in 0..le16(node, 2) as usize {
            let e = &node[12 + i * 12..24 + i * 12];
            let child = (le16(e, 8) as u64) << 32 | le32(e, 4) as u64;
            v.push(child);
            let b = self.block(child)?;
            self.tree_walk(&b, v, d + 1)?;
        }
        Ok(())
    }
    fn ind_walk(&mut self, b: u64, lvl: u32, v: &mut Vec<u64>) -> Result<()> {
        v.push(b);
        if lvl > 1 {
            let data = self.block(b)?;
            for i in 0..(self.bs / 4) as usize { let p = le32(&data, i * 4) as u64; if p != 0 { self.ind_walk(p, lvl - 1, v)?; } }
        }
        Ok(())
    }

    fn read_inode_data(&mut self, n: &Inode) -> Result<Vec<u8>> {
        let size = n.size();
        if size > (1 << 32) { return Err(FsError::TooLarge); }
        if n.flags() & FL_INLINE != 0 {
            if size > 60 { return Err(FsError::Unsupported); }
            return Ok(n.iblock()[..size as usize].to_vec());
        }
        if n.mode() & S_IFMT == S_IFLNK && size < 60 && n.flags() & FL_EXTENTS == 0 && le32(&n.raw, 0x1C) == 0 {
            return Ok(n.iblock()[..size as usize].to_vec());
        }
        let mut out = vec![0u8; size as usize];
        for (l, p, c, init) in self.map(n)? {
            if !init { continue; }
            let start = l * self.bs;
            if start >= size { continue; }
            let len = (c * self.bs).min(size - start) as usize;
            let chunk = read_at(&mut self.dev, p * self.bs, ((len as u64 + self.bs - 1) / self.bs * self.bs) as usize)?;
            out[start as usize..start as usize + len].copy_from_slice(&chunk[..len]);
        }
        Ok(out)
    }

    // ---- directories
    fn dir_entries(&mut self, d: &Inode) -> Result<Vec<DirEnt>> {
        if !d.is_dir() { return Err(FsError::NotDir); }
        let mut out = Vec::new();
        if d.flags() & FL_INLINE != 0 {
            // 4-byte parent inode, then entries, within the 60-byte i_block.
            let ib = d.iblock().to_vec();
            let mut o = 4;
            while o + 8 <= 60 {
                let (ino, rl, nl) = (le32(&ib, o), le16(&ib, o + 4) as usize, ib[o + 6] as usize);
                if rl < 8 || o + rl > 60 { break; }
                if ino != 0 && nl > 0 && o + 8 + nl <= 60 { out.push(DirEnt { ino, name: String::from_utf8_lossy(&ib[o + 8..o + 8 + nl]).into_owned(), ftype: ib[o + 7], block: u64::MAX, off: o, prev: None }); }
                o += rl;
            }
            return Ok(out);
        }
        let bs = self.bs as usize;
        for (l, p, c, _) in self.map(d)? {
            for k in 0..c {
                let _ = l;
                let pb = p + k;
                let b = self.block(pb)?;
                let mut o = 0usize;
                let mut prev = None;
                while o + 8 <= bs {
                    let (ino, rl, nl) = (le32(&b, o), le16(&b, o + 4) as usize, b[o + 6] as usize);
                    if rl < 8 || o + rl > bs || rl % 4 != 0 { break; }
                    if ino != 0 && nl > 0 && o + 8 + nl <= bs {
                        let name = String::from_utf8_lossy(&b[o + 8..o + 8 + nl]).into_owned();
                        out.push(DirEnt { ino, name, ftype: b[o + 7], block: pb, off: o, prev });
                    }
                    prev = Some(o);
                    o += rl;
                }
            }
        }
        Ok(out)
    }

    fn lookup(&mut self, d: &Inode, name: &str) -> Result<Option<DirEnt>> {
        let ents = self.dir_entries(d)?;
        let exact = ents.iter().position(|e| e.name == name);
        let i = exact.or_else(|| ents.iter().position(|e| e.name != "." && e.name != ".." && same_name(&e.name, name)));
        Ok(i.map(|i| ents[i].clone()))
    }

    fn walk(&mut self, path: &str) -> Result<Inode> {
        let mut cur = self.inode(ROOT)?;
        for p in parts(path) {
            if !cur.is_dir() { return Err(FsError::NotDir); }
            let e = self.lookup(&cur, p)?.ok_or(FsError::NotFound)?;
            cur = self.inode(e.ino)?;
        }
        Ok(cur)
    }

    fn entry_of(&self, name: String, n: &Inode) -> Option<Entry> {
        let t = n.mode() & S_IFMT;
        if t != S_IFDIR && t != S_IFREG && t != S_IFLNK { return None; }
        Some(Entry { name, dir: t == S_IFDIR, size: if t == S_IFDIR { 0 } else { n.size() }, mtime: n.mtime() })
    }

    // ---- writing: bitmaps and counters
    fn sb_add(&mut self, off_lo: usize, off_hi: Option<usize>, delta: i64) {
        let cur = le32(&self.sb, off_lo) as u64 | off_hi.map(|h| (le32(&self.sb, h) as u64) << 32).unwrap_or(0);
        let v = (cur as i64 + delta).max(0) as u64;
        put32(&mut self.sb, off_lo, v as u32);
        if let Some(h) = off_hi { put32(&mut self.sb, h, (v >> 32) as u32); }
        self.sb_dirty = true;
    }
    fn free_hi(&self) -> Option<usize> { if self.incompat & I_64BIT != 0 { Some(0x158) } else { None } }

    fn bitmap_csum_set(&mut self, g: u32, bmp: &[u8], inode: bool) {
        if !self.csum() { return; }
        let n = if inode { self.ipg as usize / 8 } else { self.bpg as usize / 8 };
        let c = crc32c(self.seed, &bmp[..n.min(bmp.len())]);
        if inode { self.set_gd16(g, 0x1A, 0x3A, c); } else { self.set_gd16(g, 0x18, 0x38, c); }
    }

    /// Allocates `n` blocks, preferring group `goal`; returns runs (start, len).
    fn alloc_blocks(&mut self, n: u64, goal: u32) -> Result<Vec<(u64, u64)>> {
        let mut runs: Vec<(u64, u64)> = Vec::new();
        let mut need = n;
        let total_free = le32(&self.sb, 12) as u64 | self.free_hi().map(|h| (le32(&self.sb, h) as u64) << 32).unwrap_or(0);
        let reserved = le32(&self.sb, 8) as u64;
        if n + reserved > total_free { return Err(FsError::NoSpace); }
        for k in 0..self.groups {
            if need == 0 { break; }
            let g = (goal + k) % self.groups;
            if self.free_blocks_in(g) == 0 || self.gflags(g) & BG_BLOCK_UNINIT != 0 { continue; }
            let bb = self.block_bitmap(g);
            let mut bmp = self.block(bb)?;
            let count = self.group_blocks(g);
            let mut got = 0u32;
            let mut i = 0u32;
            while i < count && need > 0 {
                if bmp[(i / 8) as usize] & (1 << (i % 8)) == 0 {
                    bmp[(i / 8) as usize] |= 1 << (i % 8);
                    let b = self.group_first(g) + i as u64;
                    match runs.last_mut() { Some(r) if r.0 + r.1 == b => r.1 += 1, _ => runs.push((b, 1)) }
                    need -= 1; got += 1;
                }
                i += 1;
            }
            if got > 0 {
                self.put_block(bb, &bmp)?;
                self.bitmap_csum_set(g, &bmp, false);
                let f = self.free_blocks_in(g) - got;
                self.set_gd16(g, 0xC, 0x2C, f);
                let hi = self.free_hi();
                self.sb_add(12, hi, -(got as i64));
            }
        }
        if need > 0 { let r = runs.clone(); self.free_runs(&r)?; return Err(FsError::NoSpace); }
        Ok(runs)
    }

    fn free_runs(&mut self, runs: &[(u64, u64)]) -> Result<()> {
        let mut by_group: alloc::collections::BTreeMap<u32, Vec<u32>> = alloc::collections::BTreeMap::new();
        for &(s, c) in runs {
            for b in s..s + c {
                if b < self.first_data || b >= self.blocks { continue; }
                let g = ((b - self.first_data) / self.bpg as u64) as u32;
                by_group.entry(g).or_default().push(((b - self.first_data) % self.bpg as u64) as u32);
            }
        }
        for (g, bits) in by_group {
            let bb = self.block_bitmap(g);
            let mut bmp = self.block(bb)?;
            let mut freed = 0u32;
            for i in bits { let m = 1u8 << (i % 8); if bmp[(i / 8) as usize] & m != 0 { bmp[(i / 8) as usize] &= !m; freed += 1; } }
            self.put_block(bb, &bmp)?;
            self.bitmap_csum_set(g, &bmp, false);
            let f = self.free_blocks_in(g) + freed;
            self.set_gd16(g, 0xC, 0x2C, f);
            let hi = self.free_hi();
            self.sb_add(12, hi, freed as i64);
        }
        Ok(())
    }

    fn alloc_inode(&mut self, dir: bool, goal: u32) -> Result<u32> {
        let first_ino = if le32(&self.sb, 76) == 0 { 11 } else { le32(&self.sb, 84) };
        for k in 0..self.groups {
            let g = (goal + k) % self.groups;
            if self.free_inodes_in(g) == 0 || self.gflags(g) & BG_INODE_UNINIT != 0 { continue; }
            let ib = self.inode_bitmap(g);
            let mut bmp = self.block(ib)?;
            for i in 0..self.ipg {
                let ino = g * self.ipg + i + 1;
                if ino < first_ino { continue; }
                if bmp[(i / 8) as usize] & (1 << (i % 8)) != 0 { continue; }
                bmp[(i / 8) as usize] |= 1 << (i % 8);
                self.put_block(ib, &bmp)?;
                self.bitmap_csum_set(g, &bmp, true);
                let f = self.free_inodes_in(g) - 1;
                self.set_gd16(g, 0xE, 0x2E, f);
                if dir { let u = self.gd16(g, 0x10, 0x30) + 1; self.set_gd16(g, 0x10, 0x30, u); }
                if self.ro_compat & (R_GDT_CSUM | R_METADATA_CSUM) != 0 {
                    let unused = self.gd16(g, 0x1C, 0x32);
                    if i + 1 > self.ipg - unused { self.set_gd16(g, 0x1C, 0x32, self.ipg - (i + 1)); }
                }
                self.sb_add(16, None, -1);
                return Ok(ino);
            }
        }
        Err(FsError::NoSpace)
    }

    fn free_inode(&mut self, ino: u32, dir: bool) -> Result<()> {
        let (g, i) = ((ino - 1) / self.ipg, (ino - 1) % self.ipg);
        let ib = self.inode_bitmap(g);
        let mut bmp = self.block(ib)?;
        bmp[(i / 8) as usize] &= !(1 << (i % 8));
        self.put_block(ib, &bmp)?;
        self.bitmap_csum_set(g, &bmp, true);
        let f = self.free_inodes_in(g) + 1;
        self.set_gd16(g, 0xE, 0x2E, f);
        if dir { let u = self.gd16(g, 0x10, 0x30).saturating_sub(1); self.set_gd16(g, 0x10, 0x30, u); }
        self.sb_add(16, None, 1);
        Ok(())
    }

    fn flush_meta(&mut self) -> Result<()> {
        if self.ro { return Ok(()); }
        let groups: Vec<u32> = core::mem::take(&mut self.dirty_groups).into_iter().collect();
        let per = self.bs as usize / self.dsz;
        let mut blocks = BTreeSet::new();
        for g in groups {
            if self.ro_compat & (R_GDT_CSUM | R_METADATA_CSUM) != 0 {
                let c = self.gd_checksum(g);
                let o = g as usize * self.dsz;
                put16(&mut self.gdt, o + 0x1E, c);
            }
            blocks.insert(g as usize / per);
        }
        for i in blocks {
            let at = self.first_data + 1 + i as u64;
            let s = i * self.bs as usize;
            let data = self.gdt[s..s + self.bs as usize].to_vec();
            self.put_block(at, &data)?;
        }
        if self.sb_dirty {
            put32(&mut self.sb, 48, self.clock as u32);
            if self.csum() { let c = crc32c(!0, &self.sb[..0x3FC]); put32(&mut self.sb, 0x3FC, c); }
            let sb = self.sb.clone();
            write_at(&mut self.dev, 1024, &sb)?;
            self.sb_dirty = false;
        }
        Ok(())
    }

    // ---- extents
    fn extent_entries(runs: &[(u64, u64, u64)]) -> Vec<[u8; 12]> {
        // (logical, physical, len) split to 32768-block extents.
        let mut v = Vec::new();
        for &(l, p, c) in runs {
            let mut done = 0;
            while done < c {
                let n = (c - done).min(MAX_LEN);
                let mut e = [0u8; 12];
                put32(&mut e, 0, (l + done) as u32);
                put16(&mut e, 4, n as u16);
                put16(&mut e, 6, ((p + done) >> 32) as u16);
                put32(&mut e, 8, (p + done) as u32);
                v.push(e);
                done += n;
            }
        }
        v
    }

    fn ext_tail(&self, n: &Inode, blk: &mut [u8], max: usize) {
        if !self.csum() { return; }
        let at = 12 + max * 12;
        let mut c = crc32c(self.seed, &n.ino.to_le_bytes());
        c = crc32c(c, &n.generation().to_le_bytes());
        c = crc32c(c, &blk[..at]);
        put32(blk, at, c);
    }

    /// Points inode `n` at `runs` (logical, physical, len); returns the
    /// extent-tree blocks it allocated. i_blocks is set from data + tree.
    fn set_extents(&mut self, n: &mut Inode, runs: &[(u64, u64, u64)]) -> Result<Vec<u64>> {
        let ents = Self::extent_entries(runs);
        let mut ib = [0u8; 60];
        put16(&mut ib, 0, EXT_MAGIC);
        put16(&mut ib, 4, 4);
        let mut tree = Vec::new();
        if ents.len() <= 4 {
            put16(&mut ib, 2, ents.len() as u16);
            for (i, e) in ents.iter().enumerate() { ib[12 + i * 12..24 + i * 12].copy_from_slice(e); }
        } else {
            let max = (self.bs as usize - 12 - if self.csum() { 4 } else { 0 }) / 12;
            let leaves = (ents.len() + max - 1) / max;
            if leaves > 4 { return Err(FsError::TooLarge); }
            let got = self.alloc_blocks(leaves as u64, (n.ino - 1) / self.ipg)?;
            let blocks: Vec<u64> = got.iter().flat_map(|&(s, c)| s..s + c).collect();
            put16(&mut ib, 2, leaves as u16);
            put16(&mut ib, 6, 1);
            for (li, chunk) in ents.chunks(max).enumerate() {
                let mut blk = vec![0u8; self.bs as usize];
                put16(&mut blk, 0, EXT_MAGIC);
                put16(&mut blk, 2, chunk.len() as u16);
                put16(&mut blk, 4, max as u16);
                for (i, e) in chunk.iter().enumerate() { blk[12 + i * 12..24 + i * 12].copy_from_slice(e); }
                self.ext_tail(n, &mut blk, max);
                self.put_block(blocks[li], &blk)?;
                let idx = &mut ib[12 + li * 12..24 + li * 12];
                idx[0..4].copy_from_slice(&chunk[0][0..4]);
                put32(idx, 4, blocks[li] as u32);
                put16(idx, 8, (blocks[li] >> 32) as u16);
            }
            tree = blocks;
        }
        n.raw[0x28..0x28 + 60].copy_from_slice(&ib);
        let fl = (n.flags() | FL_EXTENTS) & !(FL_INLINE | FL_HUGE);
        put32(&mut n.raw, 0x20, fl);
        let data: u64 = runs.iter().map(|r| r.2).sum::<u64>() + tree.len() as u64;
        let sectors = data * (self.bs / 512);
        put32(&mut n.raw, 0x1C, sectors as u32);
        put16(&mut n.raw, 0x74, (sectors >> 32) as u16);
        Ok(tree)
    }

    fn release(&mut self, n: &Inode) -> Result<()> {
        if n.flags() & FL_INLINE != 0 || (n.mode() & S_IFMT == S_IFLNK && le32(&n.raw, 0x1C) == 0) { return Ok(()); }
        let mut runs: Vec<(u64, u64)> = self.map(n)?.into_iter().map(|(_, p, c, _)| (p, c)).collect();
        for b in self.tree_blocks(n)? { runs.push((b, 1)); }
        self.free_runs(&runs)
    }

    fn write_data(&mut self, goal: u32, data: &[u8]) -> Result<Vec<(u64, u64, u64)>> {
        let nb = (data.len() as u64 + self.bs - 1) / self.bs;
        if nb == 0 { return Ok(Vec::new()); }
        let runs = self.alloc_blocks(nb, goal)?;
        let mut l = 0u64;
        let mut out = Vec::new();
        for &(p, c) in &runs {
            let s = (l * self.bs) as usize;
            let e = (((l + c) * self.bs) as usize).min(data.len());
            let mut chunk = data[s..e].to_vec();
            chunk.resize((c * self.bs) as usize, 0);
            if let Err(er) = write_at(&mut self.dev, p * self.bs, &chunk) { let _ = self.free_runs(&runs); return Err(er); }
            out.push((l, p, c));
            l += c;
        }
        Ok(out)
    }

    fn stamp(&self, n: &mut Inode, change_only: bool) {
        let t = self.clock as u32;
        put32(&mut n.raw, 0xC, t);
        if !change_only { put32(&mut n.raw, 0x10, t); }
        if self.isz > 128 && le16(&n.raw, 0x80) >= 12 { put32(&mut n.raw, 0x84, 0); if !change_only { put32(&mut n.raw, 0x88, 0); } }
    }

    fn new_inode(&mut self, ino: u32, mode: u16) -> Inode {
        let mut raw = vec![0u8; self.isz];
        put16(&mut raw, 0, mode);
        let t = self.clock as u32;
        for o in [8usize, 0xC, 0x10] { put32(&mut raw, o, t); }
        put32(&mut raw, 0x64, (self.clock as u32).wrapping_mul(2_654_435_761) ^ ino);
        if self.isz > 128 {
            let want = (le16(&self.sb, 0x15E) as usize).max(32).min(self.isz - 128);
            put16(&mut raw, 0x80, want as u16);
            if want >= 24 { put32(&mut raw, 0x90, t); }
        }
        Inode { ino, raw }
    }

    // ---- writing: directory blocks
    fn dir_tail(&self, dir: &Inode, blk: &mut [u8]) {
        if !self.csum() { return; }
        let bs = blk.len();
        put32(blk, bs - 12, 0);
        put16(blk, bs - 8, 12);
        blk[bs - 6] = 0;
        blk[bs - 5] = 0xDE;
        let mut c = crc32c(self.seed, &dir.ino.to_le_bytes());
        c = crc32c(c, &dir.generation().to_le_bytes());
        c = crc32c(c, &blk[..bs - 12]);
        put32(blk, bs - 4, c);
    }
    fn usable(&self) -> usize { self.bs as usize - if self.csum() { 12 } else { 0 } }

    /// Turns a hashed folder into a linear one (every block a leaf).
    fn unindex(&mut self, dir: &mut Inode) -> Result<()> {
        if dir.flags() & FL_INDEX == 0 { return Ok(()); }
        let u = self.usable();
        let blocks: Vec<u64> = self.map(dir)?.into_iter().flat_map(|(_, p, c, _)| p..p + c).collect();
        for (i, b) in blocks.iter().enumerate() {
            let mut blk = self.block(*b)?;
            if i == 0 {
                // "." (12 bytes) then ".." spanning the rest.
                put16(&mut blk, 4, 12);
                put16(&mut blk, 12 + 4, (u - 12) as u16);
                for x in &mut blk[24..] { *x = 0; }
            } else {
                // dx nodes look like one empty entry covering the block.
                let (ino, rl) = (le32(&blk, 0), le16(&blk, 4) as usize);
                if ino == 0 && rl >= u { for x in blk.iter_mut() { *x = 0; } put16(&mut blk, 4, u as u16); } else { continue; }
            }
            self.dir_tail(dir, &mut blk);
            self.put_block(*b, &blk)?;
        }
        let fl = dir.flags() & !FL_INDEX;
        put32(&mut dir.raw, 0x20, fl);
        self.put_inode(dir)
    }

    fn add_entry(&mut self, dir: &mut Inode, name: &str, ino: u32, ftype: u8) -> Result<()> {
        let nb = name.as_bytes();
        if nb.len() > 255 { return Err(FsError::InvalidName); }
        if dir.flags() & FL_INLINE != 0 { return Err(FsError::Unsupported); }
        self.unindex(dir)?;
        let need = (8 + nb.len() + 3) & !3;
        let u = self.usable();
        let ft = if self.incompat & I_FILETYPE != 0 { ftype } else { 0 };
        let put = |blk: &mut [u8], o: usize, rl: usize| {
            put32(blk, o, ino); put16(blk, o + 4, rl as u16); blk[o + 6] = nb.len() as u8; blk[o + 7] = ft;
            blk[o + 8..o + 8 + nb.len()].copy_from_slice(nb);
        };
        let blocks: Vec<u64> = self.map(dir)?.into_iter().flat_map(|(_, p, c, _)| p..p + c).collect();
        for b in &blocks {
            let mut blk = self.block(*b)?;
            let mut o = 0;
            while o + 8 <= u {
                let (eino, rl, nl) = (le32(&blk, o), le16(&blk, o + 4) as usize, blk[o + 6] as usize);
                if rl < 8 || o + rl > u { break; }
                let used = if eino == 0 { 0 } else { (8 + nl + 3) & !3 };
                if rl - used >= need {
                    if used == 0 { put(&mut blk, o, rl); }
                    else { put16(&mut blk, o + 4, used as u16); put(&mut blk, o + used, rl - used); }
                    self.dir_tail(dir, &mut blk);
                    self.put_block(*b, &blk)?;
                    return Ok(());
                }
                o += rl;
            }
        }
        // No room: add a block to the folder.
        let mut runs: Vec<(u64, u64, u64)> = self.map(dir)?.into_iter().map(|(l, p, c, _)| (l, p, c)).collect();
        let nl = (dir.size() + self.bs - 1) / self.bs;
        let goal = (dir.ino - 1) / self.ipg;
        let nbk = self.alloc_blocks(1, goal)?[0].0;
        let mut blk = vec![0u8; self.bs as usize];
        put(&mut blk, 0, u);
        self.dir_tail(dir, &mut blk);
        self.put_block(nbk, &blk)?;
        match runs.last_mut() { Some(r) if r.0 + r.2 == nl && r.1 + r.2 == nbk => r.2 += 1, _ => runs.push((nl, nbk, 1)) }
        let old_tree = self.tree_blocks(dir)?;
        self.set_extents(dir, &runs)?;
        if !old_tree.is_empty() { let t: Vec<(u64, u64)> = old_tree.into_iter().map(|b| (b, 1)).collect(); self.free_runs(&t)?; }
        dir.set_size((nl + 1) * self.bs);
        self.put_inode(dir)
    }

    fn remove_entry(&mut self, dir: &mut Inode, e: &DirEnt) -> Result<()> {
        let mut blk = self.block(e.block)?;
        match e.prev {
            Some(p) => { let rl = le16(&blk, p + 4) + le16(&blk, e.off + 4); put16(&mut blk, p + 4, rl); }
            None => put32(&mut blk, e.off, 0),
        }
        if dir.flags() & FL_INDEX != 0 && self.csum() {
            // Leaves of a hashed folder carry the same tail as linear blocks.
        }
        self.dir_tail(dir, &mut blk);
        self.put_block(e.block, &blk)
    }

    fn set_dotdot(&mut self, dir: &Inode, parent: u32) -> Result<()> {
        let b = self.map(dir)?.first().map(|r| r.1).ok_or(FsError::Corrupt)?;
        let mut blk = self.block(b)?;
        let o = le16(&blk, 4) as usize;
        put32(&mut blk, o, parent);
        self.dir_tail(dir, &mut blk);
        self.put_block(b, &blk)
    }

    fn bump_links(&mut self, n: &mut Inode, delta: i32) {
        let l = n.links() as i32 + delta;
        n.set_links(if self.ro_compat & R_DIR_NLINK != 0 && l >= 65000 { 1 } else { l.max(0) as u16 });
    }

    fn check_writable(&self) -> Result<()> { if self.ro { Err(FsError::ReadOnly) } else { Ok(()) } }

    /// Light consistency check: checksums and free counts.
    pub fn verify(&mut self) -> Result<Vec<String>> {
        let mut bad = Vec::new();
        if self.csum() && crc32c(!0, &self.sb[..0x3FC]) != le32(&self.sb, 0x3FC) { bad.push(String::from("superblock checksum")); }
        let mut free_b = 0u64;
        let mut free_i = 0u64;
        for g in 0..self.groups {
            if self.ro_compat & (R_GDT_CSUM | R_METADATA_CSUM) != 0 && self.gd_checksum(g) != le16(self.gd(g), 0x1E) { bad.push(format!("group {} descriptor checksum", g)); }
            free_b += self.free_blocks_in(g) as u64;
            free_i += self.free_inodes_in(g) as u64;
            if self.gflags(g) & BG_BLOCK_UNINIT == 0 {
                let bb = self.block_bitmap(g);
                let bmp = self.block(bb)?;
                let count = self.group_blocks(g);
                let zeros = (0..count).filter(|&i| bmp[(i / 8) as usize] & (1 << (i % 8)) == 0).count() as u32;
                if zeros != self.free_blocks_in(g) { bad.push(format!("group {}: {} free blocks in bitmap, {} in descriptor", g, zeros, self.free_blocks_in(g))); }
                if self.csum() {
                    let c = crc32c(self.seed, &bmp[..self.bpg as usize / 8]);
                    let want = self.gd16(g, 0x18, 0x38);
                    let c = if self.dsz >= 64 { c } else { c & 0xFFFF };
                    if c != want { bad.push(format!("group {} block bitmap checksum", g)); }
                }
            }
        }
        let sb_free = le32(&self.sb, 12) as u64 | self.free_hi().map(|h| (le32(&self.sb, h) as u64) << 32).unwrap_or(0);
        if sb_free != free_b { bad.push(format!("superblock free blocks {} vs groups {}", sb_free, free_b)); }
        if le32(&self.sb, 16) as u64 != free_i { bad.push(format!("superblock free inodes {} vs groups {}", le32(&self.sb, 16), free_i)); }
        Ok(bad)
    }
}

impl<S: Sectors> Volume for Ext<S> {
    fn fs_name(&self) -> &'static str { self.name }
    fn label(&self) -> String { String::from_utf8_lossy(&self.sb[120..136]).trim_end_matches('\0').trim().to_string() }
    fn serial(&self) -> u32 { le32(&self.sb, 104) }
    fn capacity(&self) -> (u64, u64) {
        let free = le32(&self.sb, 12) as u64 | self.free_hi().map(|h| (le32(&self.sb, h) as u64) << 32).unwrap_or(0);
        (self.blocks * self.bs, free * self.bs)
    }
    fn read_only(&self) -> bool { self.ro }
    fn set_clock(&mut self, epoch: u64, _: i32) { self.clock = epoch; }

    fn list(&mut self, path: &str) -> Result<Vec<Entry>> {
        let d = self.walk(path)?;
        let ents = self.dir_entries(&d)?;
        let mut out = Vec::new();
        for e in ents {
            if e.name == "." || e.name == ".." || (d.ino == ROOT && e.name == "lost+found") { continue; }
            let n = self.inode(e.ino)?;
            if let Some(en) = self.entry_of(e.name, &n) { out.push(en); }
        }
        Ok(out)
    }
    fn stat(&mut self, path: &str) -> Result<Entry> {
        let n = self.walk(path)?;
        let name = parts(path).last().map(|s| s.to_string()).unwrap_or_default();
        self.entry_of(name, &n).ok_or(FsError::Unsupported)
    }
    fn read(&mut self, path: &str) -> Result<Vec<u8>> {
        // Symbolic links are followed (up to 8 hops) within the volume.
        let mut p = String::from(path);
        for _ in 0..8 {
            let n = self.walk(&p)?;
            if n.is_dir() { return Err(FsError::IsDir); }
            if n.flags() & I_ENCRYPT != 0 { return Err(FsError::Unsupported); }
            let data = self.read_inode_data(&n)?;
            if n.mode() & S_IFMT != S_IFLNK { return Ok(data); }
            p = crate::util::link_target(&p, &data);
        }
        Err(FsError::NotFound)
    }

    fn write(&mut self, path: &str, data: &[u8], append: bool) -> Result<()> {
        self.check_writable()?;
        let (parent, leaf) = split(path);
        valid_name(&leaf)?;
        let mut dir = self.walk(&parent)?;
        if !dir.is_dir() { return Err(FsError::NotDir); }
        let goal = (dir.ino - 1) / self.ipg;
        let r = (|| {
            match self.lookup(&dir, &leaf)? {
                Some(e) => {
                    let mut n = self.inode(e.ino)?;
                    if n.is_dir() { return Err(FsError::IsDir); }
                    if n.mode() & S_IFMT != S_IFREG { return Err(FsError::Unsupported); }
                    let body = if append { let mut v = self.read_inode_data(&n)?; v.extend_from_slice(data); v } else { data.to_vec() };
                    let old = n.clone();
                    let runs = self.write_data(goal, &body)?;
                    self.set_extents(&mut n, &runs)?;
                    n.set_size(body.len() as u64);
                    self.stamp(&mut n, false);
                    self.put_inode(&mut n)?;
                    self.release(&old)
                }
                None => {
                    let ino = self.alloc_inode(false, goal)?;
                    let mut n = self.new_inode(ino, S_IFREG | 0o644);
                    n.set_links(1);
                    let runs = self.write_data(goal, data)?;
                    self.set_extents(&mut n, &runs)?;
                    n.set_size(data.len() as u64);
                    self.put_inode(&mut n)?;
                    self.add_entry(&mut dir, &leaf, ino, 1)?;
                    self.stamp(&mut dir, false);
                    self.put_inode(&mut dir)
                }
            }
        })();
        let f = self.flush_meta();
        r.and(f)
    }

    fn make_dir(&mut self, path: &str) -> Result<()> {
        self.check_writable()?;
        let (parent, leaf) = split(path);
        valid_name(&leaf)?;
        let mut dir = self.walk(&parent)?;
        if !dir.is_dir() { return Err(FsError::NotDir); }
        if self.lookup(&dir, &leaf)?.is_some() { return Err(FsError::Exists); }
        let r = (|| {
            let goal = (dir.ino - 1) / self.ipg;
            let ino = self.alloc_inode(true, goal)?;
            let mut n = self.new_inode(ino, S_IFDIR | 0o755);
            n.set_links(2);
            let b = self.alloc_blocks(1, goal)?[0].0;
            let u = self.usable();
            let mut blk = vec![0u8; self.bs as usize];
            put32(&mut blk, 0, ino); put16(&mut blk, 4, 12); blk[6] = 1; blk[7] = 2; blk[8] = b'.';
            put32(&mut blk, 12, dir.ino); put16(&mut blk, 16, (u - 12) as u16); blk[18] = 2; blk[19] = 2; blk[20] = b'.'; blk[21] = b'.';
            if self.incompat & I_FILETYPE == 0 { blk[7] = 0; blk[19] = 0; }
            self.set_extents(&mut n, &[(0, b, 1)])?;
            n.set_size(self.bs);
            self.dir_tail(&n, &mut blk);
            self.put_block(b, &blk)?;
            self.put_inode(&mut n)?;
            self.add_entry(&mut dir, &leaf, ino, 2)?;
            self.bump_links(&mut dir, 1);
            self.stamp(&mut dir, false);
            self.put_inode(&mut dir)
        })();
        let f = self.flush_meta();
        r.and(f)
    }

    fn remove(&mut self, path: &str) -> Result<()> {
        self.check_writable()?;
        let (parent, leaf) = split(path);
        let mut dir = self.walk(&parent)?;
        let e = self.lookup(&dir, &leaf)?.ok_or(FsError::NotFound)?;
        if e.name == "." || e.name == ".." { return Err(FsError::InvalidName); }
        let mut n = self.inode(e.ino)?;
        let is_dir = n.is_dir();
        if is_dir && self.dir_entries(&n)?.iter().any(|x| x.name != "." && x.name != "..") { return Err(FsError::NotEmpty); }
        let r = (|| {
            self.remove_entry(&mut dir, &e)?;
            if is_dir { self.bump_links(&mut dir, -1); }
            self.stamp(&mut dir, false);
            self.put_inode(&mut dir)?;
            let left = if is_dir { 0 } else { n.links().saturating_sub(1) };
            n.set_links(left);
            if left == 0 {
                self.release(&n)?;
                // A deletion time below the inode count reads as an orphan-list link to e2fsck. Without a clock,
                // use the last time the volume was written or mounted (mkfs sets both).
                let floor = le32(&self.sb, 0x30).max(le32(&self.sb, 0x2C)).max(le32(&self.sb, 0) + 1);
                put32(&mut n.raw, 0x14, (self.clock as u32).max(floor));
                self.stamp(&mut n, true);
                self.put_inode(&mut n)?;
                self.free_inode(n.ino, is_dir)
            } else { self.stamp(&mut n, true); self.put_inode(&mut n) }
        })();
        let f = self.flush_meta();
        r.and(f)
    }

    fn rename(&mut self, from: &str, to: &str) -> Result<()> {
        self.check_writable()?;
        let (fp, fl) = split(from);
        let (tp, tl) = split(to);
        valid_name(&tl)?;
        let mut src = self.walk(&fp)?;
        let e = self.lookup(&src, &fl)?.ok_or(FsError::NotFound)?;
        let n = self.inode(e.ino)?;
        let mut dst = self.walk(&tp)?;
        if !dst.is_dir() { return Err(FsError::NotDir); }
        // Onto itself: nothing to do (as on the other formats).
        if dst.ino == src.ino && fl == tl { return Ok(()); }
        if n.is_dir() {
            // Refuse moving a folder into itself.
            let mut cur = dst.ino;
            for _ in 0..4096 {
                if cur == n.ino { return Err(FsError::Busy); }
                if cur == ROOT { break; }
                let c = self.inode(cur)?;
                cur = self.lookup(&c, "..")?.map(|x| x.ino).unwrap_or(ROOT);
            }
        }
        if let Some(x) = self.lookup(&dst, &tl)? {
            if x.ino == n.ino && src.ino == dst.ino && x.name != tl {
                // Change of case only: fall through (remove + add).
            } else { return Err(FsError::Exists); }
        }
        let r = (|| {
            let ft = if n.is_dir() { 2 } else if n.mode() & S_IFMT == S_IFLNK { 7 } else { 1 };
            if src.ino == dst.ino {
                self.remove_entry(&mut src, &e)?;
                let mut d2 = self.inode(src.ino)?;
                self.add_entry(&mut d2, &tl, n.ino, ft)?;
                let mut d2 = self.inode(src.ino)?;
                self.stamp(&mut d2, false);
                return self.put_inode(&mut d2);
            }
            self.add_entry(&mut dst, &tl, n.ino, ft)?;
            let mut src = self.inode(src.ino)?;
            let e = self.lookup(&src, &fl)?.ok_or(FsError::NotFound)?;
            self.remove_entry(&mut src, &e)?;
            let mut dst = self.inode(dst.ino)?;
            if n.is_dir() {
                self.set_dotdot(&n, dst.ino)?;
                self.bump_links(&mut src, -1);
                self.bump_links(&mut dst, 1);
            }
            self.stamp(&mut src, false);
            self.stamp(&mut dst, false);
            self.put_inode(&mut src)?;
            self.put_inode(&mut dst)
        })();
        let f = self.flush_meta();
        r.and(f)
    }

    fn sync(&mut self) -> Result<()> { self.flush_meta()?; self.dev.flush() }
    fn restart(&mut self) -> bool { self.dev.restart() }
    fn check(&mut self) -> Result<Vec<String>> { self.verify() }
}
