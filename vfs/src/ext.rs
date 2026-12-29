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
//! points at it, then the old blocks are freed; what is added to a file goes
//! behind it. A file that comes in parts (parts.rs) goes to blocks that count
//! as free until all of it is there, and blocks of files held open are not used
//! again until those are released. What a change does to the
//! volume's own structures goes through the journal (jbd2.rs) as one
//! record, so after a power cut it is there as a whole or not at all, and a
//! volume that Linux or Aurora was cut off from is put right at the mount.
//! A volume without a journal is written in an order that keeps each file
//! whole.
//!
//! Damage: what of the superblock, the group descriptors and the journal is
//! damaged is found at the mount; a copy is used, and the volume is only
//! read until it is repaired (ext/repair.rs). Limits, refused cleanly:
//! * A journal on another disk, or with fast commits still in it.
//! * Adding a name to a hashed (htree) folder turns that folder back into a
//!   plain linear one first; Linux and `e2fsck` both accept this.
//! * Volumes using bigalloc, quotas, meta_bg, encryption, casefolding or
//!   inline data are read-only. ext2/ext3 volumes (no extents) are read-only.
use crate::util::{crc16, crc32c, FILE_MAX, held, le16, le32, parts, put16, put32, read_at, same_name, split, valid_name, write_at};
use crate::jbd2::{self, Journal};
use crate::parts::{Body, Parts, Units};
use crate::{Entry, FsError, Result, Sectors, Volume};
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

mod repair;

const ROOT: u32 = 2;
const S_IFMT: u16 = 0xF000;
const S_IFDIR: u16 = 0x4000;
const S_IFREG: u16 = 0x8000;
const S_IFLNK: u16 = 0xA000;
/// What a block of extended attributes begins with.
const ATTRS: u32 = 0xEA02_0000;
const FL_INDEX: u32 = 0x1000;
const FL_EXTENTS: u32 = 0x80000;
const FL_HUGE: u32 = 0x40000;
const FL_INLINE: u32 = 0x1000_0000;
const EXT_MAGIC: u16 = 0xF30A;
const MAX_LEN: u64 = 32768;

// feature bits
const C_HAS_JOURNAL: u32 = 0x4;
const C_SPARSE_2: u32 = 0x200;
/// Those there are at all.
const C_KNOWN: u32 = 0x1E3F;
const C_ORPHAN_FILE: u32 = 0x1000;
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
const I_CASEFOLD: u32 = 0x20000;
const R_SPARSE: u32 = 0x1;
const R_LARGE_FILE: u32 = 0x2;
const R_BTREE_DIR: u32 = 0x4;
const R_HUGE_FILE: u32 = 0x8;
const R_GDT_CSUM: u32 = 0x10;
const R_DIR_NLINK: u32 = 0x20;
const R_EXTRA_ISIZE: u32 = 0x40;
const R_BIGALLOC: u32 = 0x200;
const R_METADATA_CSUM: u32 = 0x400;
/// There may be files in the orphan file: Linux sets it while it uses the volume.
const R_ORPHANS: u32 = 0x10000;
/// Not 0x10000: a volume with encrypted files is not opened.
const READ_INCOMPAT: u32 = I_FILETYPE | I_RECOVER | I_META_BG | I_EXTENTS | I_64BIT | I_MMP | I_FLEX_BG | I_EA_INODE | I_CSUM_SEED | I_LARGEDIR | I_INLINE | I_CASEFOLD;
const WRITE_INCOMPAT: u32 = I_FILETYPE | I_EXTENTS | I_64BIT | I_FLEX_BG | I_CSUM_SEED | I_LARGEDIR;
const WRITE_RO: u32 = R_SPARSE | R_LARGE_FILE | R_BTREE_DIR | R_HUGE_FILE | R_GDT_CSUM | R_DIR_NLINK | R_EXTRA_ISIZE | R_METADATA_CSUM;
// group flags
const BG_INODE_UNINIT: u16 = 0x1;
const BG_BLOCK_UNINIT: u16 = 0x2;
// what is known at the mount to be damaged
const HURT_SUPER: &str = "the superblock is damaged";
const HURT_GROUPS: &str = "the list of block groups is damaged";
const HURT_JOURNAL: &str = "the journal is damaged";
const HURT_ERRORS: &str = "the journal says that the volume has errors";
const HURT_ORPHANS: &str = "files that were being deleted are damaged";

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
    fn owner(&self) -> (u16, u16) { (le16(&self.raw, 2), le16(&self.raw, 0x18)) }
    /// Whether nothing was ever stored here: there are dates at most.
    fn is_blank(&self) -> bool { self.mode() == 0 && self.owner() == (0, 0) && self.raw[4..8].iter().chain(&self.raw[0x1A..0x24]).chain(&self.raw[0x28..0x64]).chain(&self.raw[0x68..0x78]).all(|&b| b == 0) }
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
    want_ro: bool,
    /// A write failed halfway: what is in memory may not be what is on the disk.
    stale: bool,
    log: Option<Journal>,
    /// On a volume that is only read and whose journal was not empty: the blocks to read from there instead.
    in_log: BTreeMap<u64, (u64, bool)>,
    /// What the mount found damaged, and what a repair does about it. The volume is only read until then.
    hurt: Vec<(&'static str, &'static str)>,
    /// The groups whose descriptor comes from a copy, which says where everything is but not what is used.
    regained: BTreeSet<u32>,
    /// The volume is being checked or repaired; `dry`: nothing may be written.
    mending: bool,
    dry: bool,
    /// The change being made: its blocks of metadata, and the group descriptors and the superblock as they were.
    changed: BTreeMap<u64, Vec<u8>>,
    old_groups: BTreeMap<u32, Vec<u8>>,
    old_sb: Option<Vec<u8>>,
    parts: Parts,
}

impl<S: Sectors> Ext<S> {
    pub fn mount(dev: S, want_ro: bool) -> Result<Self> {
        let mut fs = Ext { dev, bs: 1024, sb: Vec::new(), gdt: Vec::new(), groups: 0, bpg: 0, ipg: 0, isz: 0, dsz: 0, first_data: 0, blocks: 0,
            compat: 0, incompat: 0, ro_compat: 0, seed: 0, name: "", ro: want_ro, why_ro: "", clock: 0, want_ro, stale: false, log: None,
            in_log: BTreeMap::new(), hurt: Vec::new(), regained: BTreeSet::new(), mending: false, dry: false, changed: BTreeMap::new(), old_groups: BTreeMap::new(), old_sb: None,
            parts: Parts::default() };
        fs.load()?;
        Ok(fs)
    }

    /// Reads what the volume is from the disk: at the mount, and again when a write failed halfway.
    fn load(&mut self) -> Result<()> {
        self.log = None;
        self.in_log.clear();
        self.forget();
        self.hurt.clear();
        let sb = read_at(&mut self.dev, 1024, 1024)?;
        self.read_head(sb)?;
        self.ro = true;
        self.why_ro = if self.want_ro { "mounted read-only" }
            else if self.incompat & I_EXTENTS == 0 { "ext2/ext3 volumes are read-only in AuroraOS" }
            else if self.incompat & !(WRITE_INCOMPAT | I_RECOVER) != 0 { "uses features Aurora does not write (inline data, meta_bg, casefold, MMP)" }
            else if self.ro_compat & !(WRITE_RO | R_ORPHANS) != 0 { "uses features Aurora does not write (bigalloc, quota)" }
            else { "" };
        if self.compat & C_HAS_JOURNAL != 0 { self.open_log()?; }
        if !self.want_ro {
            let mut needed = self.places();
            if let Some(l) = &self.log { needed.extend(l.places()); }
            if let Ok(runs) = self.inode(2).and_then(|root| self.map(&root)) { needed.extend(runs.iter().map(|r| (r.1, r.2))); }
            self.parts.needed(needed.into_iter());
        }
        let wrong = self.recount();
        if self.why_ro.is_empty() && self.hurt.is_empty() {
            self.ro = false;
            if wrong { self.old_sb = Some(self.sb.clone()); }
            if self.change(|fs| fs.settle()).is_err() {
                self.ro = true;
                self.hurt.push((HURT_ORPHANS, "cleared"));
            }
        }
        if self.why_ro.is_empty() && !self.hurt.is_empty() { self.why_ro = crate::DAMAGED; }
        self.stale = false;
        // Nothing of what the mount itself wrote is left open.
        if self.log.as_ref().is_some_and(|l| l.live) { self.sync()?; }
        Ok(())
    }

    /// Takes over the superblock `sb` and reads the list of groups. Where one is damaged its copy is used.
    fn read_head(&mut self, sb: Vec<u8>) -> Result<()> {
        if le16(&sb, 56) != 0xEF53 { return Err(FsError::BadMagic); }
        let fresh = |fs: &mut Self| { fs.hurt.retain(|h| h.0 != HURT_SUPER && h.0 != HURT_GROUPS); fs.regained.clear(); };
        fresh(self);
        let summed = le32(&sb, 100) & R_METADATA_CSUM != 0;
        // Without a checksum, damage shows in what does not fit the rest.
        let holds = if summed { Self::sum_holds(&sb) } else { Self::fitting(&sb).is_none() };
        self.sb = sb;
        match self.read_super() {
            Ok(()) if holds => return self.read_groups(),
            // A cut between the two sectors of the superblock leaves one that does not add up. The group descriptors have
            // checksums of their own, made from what the superblock says: if all of them hold, only the counts can be wrong.
            Ok(()) => if summed && Self::fitting(&self.sb).is_none() && self.read_groups().is_ok() && self.regained.is_empty() && self.geometry_holds() { return Ok(()); },
            Err(FsError::Unsupported) if holds => return Err(FsError::Unsupported),
            Err(_) => {}
        }
        let own = self.sb.clone();
        for bs in (0..7).map(|i| 1024u64 << i) {
            let at = (bs * 8 + (bs == 1024) as u64) * bs;
            if at + 1024 > self.dev.sector_count() * 512 { break; }
            let mut copy = read_at(&mut self.dev, at, 1024)?;
            if le16(&copy, 56) != 0xEF53 || le16(&copy, 0x5A) != 1 || !Self::sum_holds(&copy) { continue; }
            // It does not say whether the volume was in use.
            put16(&mut copy, 0x5A, 0);
            if le32(&copy, 92) & C_HAS_JOURNAL != 0 { let f = le32(&copy, 96) | I_RECOVER; put32(&mut copy, 96, f); }
            if le32(&copy, 92) & C_ORPHAN_FILE != 0 { let f = le32(&copy, 100) | R_ORPHANS; put32(&mut copy, 100, f); }
            self.sb = copy;
            fresh(self);
            if self.read_super().is_ok() && self.bs == bs && self.bpg as u64 == bs * 8 && self.read_groups().is_ok() {
                self.hurt.insert(0, (HURT_SUPER, "taken from its copy"));
                return Ok(());
            }
        }
        // No copy: then with what can be told from the rest. If the groups are where it says, it is right in what matters.
        self.sb = Self::fitting(&own).unwrap_or(own);
        fresh(self);
        self.read_super()?;
        self.read_groups()?;
        self.hurt.insert(0, (HURT_SUPER, "put right as far as the rest tells"));
        Ok(())
    }
    /// A superblock with all that follows from the rest of it put right; None if it is right.
    fn fitting(sb: &[u8]) -> Option<Vec<u8>> {
        let (mut b, compat, incompat, ro_compat) = (sb.to_vec(), le32(sb, 92), le32(sb, 96), le32(sb, 100));
        if incompat & !(WRITE_INCOMPAT | I_RECOVER) != 0 || ro_compat & !(WRITE_RO | R_ORPHANS) != 0 || compat & C_SPARSE_2 != 0 { return None; }
        let isz = le16(sb, 88);
        if le32(sb, 76) == 0 && (compat | incompat | ro_compat) != 0 && isz >= 128 && isz.is_power_of_two() { put32(&mut b, 76, 1); }
        if le32(sb, 76) > 1 { put32(&mut b, 76, 1); }
        if ro_compat & R_METADATA_CSUM != 0 { b[0x175] = 1; }
        let new = le32(&b, 76) != 0;
        // Blocks are clusters here.
        put32(&mut b, 28, le32(sb, 24));
        put32(&mut b, 36, le32(sb, 32));
        put32(&mut b, 20, (le32(sb, 24) == 0) as u32);
        let blocks = le32(sb, 4) as u64 | if incompat & I_64BIT != 0 { (le32(sb, 0x150) as u64) << 32 } else { 0 };
        let kept = le32(sb, 8) as u64 | if incompat & I_64BIT != 0 { (le32(sb, 0x154) as u64) << 32 } else { 0 };
        if kept > blocks / 2 { put32(&mut b, 8, (blocks / 20) as u32); put32(&mut b, 0x154, (blocks / 20 >> 32) as u32); }
        if new {
            // `mkfs` makes no others.
            put32(&mut b, 84, 11);
            for o in [0x15C, 0x15E] { let v = le16(sb, o); if isz > 128 && v != 0 && (v < 4 || v > isz - 128 || v % 4 != 0) { put16(&mut b, o, 32.min(isz - 128)); } }
            if sb[0x174] > 31 { b[0x174] = 4; }
        }
        // The journal is inode 8, or on another disk.
        let (inode, elsewhere) = (le32(sb, 0xE0), le32(sb, 0xE4) != 0 && sb[0xD0..0xE0].iter().any(|&b| b != 0));
        let mut c = compat & C_KNOWN;
        if inode != 0 || c & C_HAS_JOURNAL != 0 && !elsewhere { c |= C_HAS_JOURNAL; put32(&mut b, 0xE0, 8); }
        if c & C_HAS_JOURNAL == 0 { put32(&mut b, 96, incompat & !I_RECOVER); }
        c = if le32(sb, 0x280) != 0 { c | C_ORPHAN_FILE } else { c & !C_ORPHAN_FILE };
        // A name that was given to a feature nobody made: Linux ignores it, and its fsck refuses the volume.
        let ro = ro_compat & !R_BTREE_DIR;
        put32(&mut b, 100, if c & C_ORPHAN_FILE == 0 { ro & !R_ORPHANS } else { ro });
        put32(&mut b, 92, c);
        (b != sb).then_some(b)
    }
    fn sum_holds(sb: &[u8]) -> bool { le32(sb, 100) & R_METADATA_CSUM == 0 || crc32c(!0, &sb[..0x3FC]) == le32(sb, 0x3FC) }

    /// Takes over what the superblock in `self.sb` says of the volume.
    fn read_super(&mut self) -> Result<()> {
        let sb = &self.sb;
        if le16(sb, 56) != 0xEF53 { return Err(FsError::BadMagic); }
        let (compat, incompat, ro_compat) = (le32(sb, 92), le32(sb, 96), le32(sb, 100));
        if incompat & !READ_INCOMPAT != 0 || incompat & I_JOURNAL_DEV != 0 || le32(sb, 24) > 6 { return Err(FsError::Unsupported); }
        let bs = 1024u64 << le32(sb, 24);
        let (bpg, ipg) = (le32(sb, 32), le32(sb, 40));
        let isz = if le32(sb, 76) == 0 { 128 } else { le16(sb, 88) as usize };
        let dsz = if incompat & I_64BIT != 0 { (le16(sb, 254) as usize).max(32) } else { 32 };
        let blocks = le32(sb, 4) as u64 | if incompat & I_64BIT != 0 { (le32(sb, 0x150) as u64) << 32 } else { 0 };
        let first_data = le32(sb, 20) as u64;
        if bpg == 0 || ipg == 0 || blocks <= first_data { return Err(FsError::Corrupt); }
        if !isz.is_power_of_two() || !dsz.is_power_of_two() || incompat & I_64BIT != 0 && (dsz < 64 || incompat & I_EXTENTS == 0) || le16(sb, 0xCE) as u64 > bs / 4 { return Err(FsError::Corrupt); }
        // An inode and a group descriptor each fit in a block, and so do a group's bitmaps.
        if isz < 128 || isz as u64 > bs || dsz as u64 > bs || ipg as u64 > bs * 8 || bpg as u64 > bs * 8 && ro_compat & R_BIGALLOC == 0 { return Err(FsError::Corrupt); }
        if blocks.checked_mul(bs).is_none_or(|n| n > self.dev.sector_count() * 512) { return Err(FsError::Corrupt); }
        let groups = u32::try_from((blocks - first_data).div_ceil(bpg as u64)).map_err(|_| FsError::Corrupt)?;
        if ipg.checked_mul(groups) != Some(le32(sb, 0)) || ipg % 8 != 0 || bpg % 8 != 0 { return Err(FsError::Corrupt); }
        self.seed = if incompat & I_CSUM_SEED != 0 { le32(sb, 0x270) } else { crc32c(!0, &sb[104..120]) };
        self.name = if incompat & (I_EXTENTS | I_64BIT | I_FLEX_BG) != 0 || ro_compat & (R_HUGE_FILE | R_METADATA_CSUM | R_EXTRA_ISIZE) != 0 { "ext4" }
            else if compat & C_HAS_JOURNAL != 0 { "ext3" } else { "ext2" };
        (self.compat, self.incompat, self.ro_compat) = (compat, incompat, ro_compat);
        (self.bs, self.groups, self.bpg, self.ipg, self.isz, self.dsz, self.first_data, self.blocks) = (bs, groups, bpg, ipg, isz, dsz, first_data, blocks);
        Ok(())
    }
    fn super_sum(&self) -> u32 { crc32c(!0, &self.sb[..0x3FC]) }
    fn super_holds(&self) -> bool { Self::sum_holds(&self.sb) }

    /// The list of groups as group `of` has it: 0 has the one that counts, others may have a copy.
    fn group_list(&mut self, of: u32) -> Result<Vec<u8>> {
        let per = (self.bs as usize / self.dsz) as u32;
        let nblk = self.groups.div_ceil(per);
        let first_meta = if self.incompat & I_META_BG != 0 { le32(&self.sb, 0x104) } else { u32::MAX };
        let mut gdt = Vec::with_capacity(held(&self.dev, nblk as u64 * self.bs)?);
        for i in 0..nblk {
            let at = if i < first_meta { self.group_first(of) + 1 + i as u64 } else {
                let g = i * per;
                self.group_first(g) + self.has_super(g) as u64
            };
            gdt.extend(self.block(at)?);
        }
        Ok(gdt)
    }
    fn read_groups(&mut self) -> Result<()> {
        self.gdt = self.group_list(0)?;
        if self.incompat & I_META_BG != 0 || !self.known() { return if (0..self.groups).all(|g| self.places_on(g)) { Ok(()) } else { Err(FsError::Corrupt) }; }
        if (0..self.groups).all(|g| self.group_holds(g)) && self.apart() { return Ok(()); }
        for of in (1..self.groups).filter(|&g| self.has_super(g)).take(8).collect::<Vec<_>>() {
            let Ok(copy) = self.group_list(of) else { continue };
            // Without checksums it cannot be said which of those that are in each other's way are wrong.
            let all = (0..self.groups).all(|g| self.group_holds(g));
            for g in 0..self.groups {
                let o = g as usize * self.dsz;
                if !all && self.group_holds(g) || all && self.gdt[o..o + 12] == copy[o..o + 12] { continue; }
                let was = self.gdt[o..o + self.dsz].to_vec();
                self.gdt[o..o + self.dsz].copy_from_slice(&copy[o..o + self.dsz]);
                if !self.group_holds(g) { self.gdt[o..o + self.dsz].copy_from_slice(&was); continue; }
                let f = self.gflags(g) & !(BG_INODE_UNINIT | BG_BLOCK_UNINIT);
                put16(&mut self.gdt, o + 0x12, f);
                put16(&mut self.gdt, o + 0x1C, 0);
                if self.dsz >= 64 { put16(&mut self.gdt, o + 0x32, 0); }
                self.stamp_group(g);
                self.regained.insert(g);
            }
            if (0..self.groups).all(|g| self.group_holds(g)) && self.apart() {
                self.hurt.push((HURT_GROUPS, "taken from its copy"));
                return Ok(());
            }
        }
        Err(FsError::Corrupt)
    }
    fn stamp_group(&mut self, g: u32) {
        if self.ro_compat & (R_GDT_CSUM | R_METADATA_CSUM) != 0 { let c = self.gd_checksum(g); let o = g as usize * self.dsz; put16(&mut self.gdt, o + 0x1E, c); }
    }
    /// Whether the bitmaps and the inodes of a group are on the volume.
    fn places_on(&self, g: u32) -> bool {
        let table = (self.ipg as u64 * self.isz as u64).div_ceil(self.bs);
        let on = |at: u64, n: u64| at > self.first_data && at.checked_add(n).is_some_and(|e| e <= self.blocks);
        on(self.block_bitmap(g), 1) && on(self.inode_bitmap(g), 1) && on(self.inode_table(g), table)
    }
    fn group_holds(&self, g: u32) -> bool {
        self.places_on(g) && (self.ro_compat & (R_GDT_CSUM | R_METADATA_CSUM) == 0 || self.gd_checksum(g) == le16(self.gd(g), 0x1E))
    }
    /// Whether no two groups have their bitmaps or inodes at the same place.
    fn apart(&self) -> bool {
        let table = (self.ipg as u64 * self.isz as u64).div_ceil(self.bs);
        let mut v: Vec<(u64, u64)> = (0..self.groups).flat_map(|g| [(self.block_bitmap(g), 1), (self.inode_bitmap(g), 1), (self.inode_table(g), table)]).collect();
        v.sort_unstable();
        v.windows(2).all(|w| w[0].0 + w[0].1 <= w[1].0)
    }

    /// Whether every group descriptor's checksum holds, and the copy of the superblock in the next group, if there is a
    /// good one, says the same of everything that does not change while the volume is used.
    fn geometry_holds(&mut self) -> bool {
        if (0..self.groups).any(|g| self.gd_checksum(g) != le16(self.gd(g), 0x1E)) { return false; }
        if self.groups < 2 || !self.has_super(1) { return true; }
        let at = self.group_first(1) * self.bs;
        let Ok(copy) = read_at(&mut self.dev, at, 1024) else { return false };
        if le16(&copy, 56) != 0xEF53 || crc32c(!0, &copy[..0x3FC]) != le32(&copy, 0x3FC) { return true; }
        let same = |o: usize, but: u32| le32(&copy, o) & !but == le32(&self.sb, o) & !but;
        [0, 4, 20, 24, 32, 40, 76, 92, 104, 108, 112, 116, 0xE0, 0x150].iter().all(|&o| same(o, 0)) && same(96, I_RECOVER) && same(100, R_ORPHANS)
            && [88, 0xCE].iter().all(|&o| le16(&copy, o) == le16(&self.sb, o)) && le16(&copy, 254) == le16(&self.sb, 254)
    }
    /// Counts what is free from the group descriptors: Linux brings the counts in the superblock up to date only when it
    /// is done with a volume. Returns whether they were wrong, or the superblock's checksum was.
    fn recount(&mut self) -> bool {
        let (mut blocks, mut inodes) = (0u64, 0u64);
        let before = self.sb.clone();
        for g in 0..self.groups { blocks += self.free_blocks_in(g) as u64; inodes += self.free_inodes_in(g) as u64; }
        put32(&mut self.sb, 12, blocks as u32);
        if let Some(h) = self.free_hi() { put32(&mut self.sb, h, (blocks >> 32) as u32); }
        put32(&mut self.sb, 16, inodes as u32);
        if self.csum() { let c = self.super_sum(); put32(&mut self.sb, 0x3FC, c); }
        self.sb != before
    }

    // ---- the journal
    /// Opens the journal. What it holds is copied to where it belongs; on a volume that is only read it is read from
    /// the journal instead.
    fn open_log(&mut self) -> Result<()> {
        let inum = le32(&self.sb, 0xE0);
        let give_up = |fs: &mut Self, why| { if fs.why_ro.is_empty() { fs.why_ro = why; } };
        if inum == 0 { give_up(self, "its journal is on another disk"); return Ok(()); }
        let damaged = |fs: &mut Self| match fs.known() {
            _ if fs.hurt.iter().any(|h| h.0 == HURT_JOURNAL) => {}
            true => fs.hurt.push((HURT_JOURNAL, "made empty")),
            false => give_up(fs, jbd2::DAMAGED),
        };
        let (places, sure) = self.log_places(inum);
        // One that may be in the wrong place is read, and never written to.
        if !sure { damaged(self); }
        let mut read = Err(jbd2::DAMAGED);
        for runs in places {
            let at = runs[0].1;
            let sb = read_at(&mut self.dev, at * self.bs, jbd2::SUPER)?;
            match Journal::open(sb, self.bs, runs) {
                Ok(l) => {
                    let f = l.scan(self.blocks, &mut |b| self.block(b))?;
                    let whole = !f.bad;
                    if whole || read.is_err() { read = Ok((l, f, at)); }
                    if whole { break; }
                }
                Err(why) => if read.is_err() { read = Err(why); }
            }
        }
        let (mut log, found, at) = match read { Ok(l) => l, Err(jbd2::DAMAGED) => { damaged(self); return Ok(()) } Err(why) => { give_up(self, why); return Ok(()) } };
        let marked = self.incompat & I_RECOVER != 0;
        if found.bad && marked { damaged(self); }
        if !self.why_ro.is_empty() || !sure || found.bad && marked {
            if marked { self.in_log = found.home; }
        } else {
            // Without the mark, what is in the log was in its place already.
            if marked {
                let mut some = BTreeMap::new();
                for (&home, &(at, escaped)) in &found.home {
                    some.insert(home, Journal::plain(self.block(at)?, escaped));
                    if some.len() == 64 { self.put_home(core::mem::take(&mut some))?; }
                }
                self.put_home(some)?;
                self.dev.flush()?;
            }
            let started = log.started();
            let empty = log.emptied(&found);
            if started { write_at(&mut self.dev, at * self.bs, &empty)?; self.dev.flush()?; }
        }
        if marked {
            // The superblock and the descriptors may have been in it.
            let (b, o) = self.super_place();
            let sb = self.block(b)?[o..o + 1024].to_vec();
            self.read_head(sb)?;
            if self.why_ro.is_empty() && self.hurt.is_empty() {
                self.recount();
                self.mark_log(false)?;
                self.dev.flush()?;
            }
        }
        if log.errors() { self.hurt.push((HURT_ERRORS, "cleared")); }
        if !found.bad && sure { self.log = Some(log); }
        Ok(())
    }
    /// Where the journal's blocks may be: (first in the journal, on the volume, how many), and whether that is sure. What the
    /// volume changes is written there first, so with one in the wrong place something else is lost. Its inode is believed if
    /// it leads to none of the volume's own blocks and is like the copy that the superblock has of it. If not, either may
    /// lead to what the journal holds.
    fn log_places(&mut self, inum: u32) -> (Vec<Vec<(u64, u64, u64)>>, bool) {
        let copy = self.log_copy(inum);
        let inode = self.inode(inum).ok().filter(|n| self.inode_holds(n));
        let mut runs_of = |n: &Inode| self.map(n).ok().filter(|runs| self.log_can_be(runs)).map(|runs| runs.iter().map(|r| (r.0, r.1, r.2)).collect::<Vec<_>>());
        let same = match (&inode, &copy) { (Some(n), Some(c)) => n.iblock() == c.iblock(), (_, None) => true, _ => false };
        let runs = inode.and_then(|n| runs_of(&n));
        if same && runs.is_some() { return (runs.into_iter().collect(), true); }
        (runs.into_iter().chain(copy.and_then(|c| runs_of(&c))).collect(), false)
    }
    /// The journal's inode as the superblock has it, if it does.
    fn log_copy(&self, inum: u32) -> Option<Inode> {
        if self.sb[0xFD] != 1 { return None; }
        let copy = &self.sb[0x10C..0x10C + 68];
        let mut n = Inode { ino: inum, raw: vec![0; self.isz] };
        put16(&mut n.raw, 0, S_IFREG | 0o600);
        n.set_links(1);
        n.raw[0x28..0x28 + 60].copy_from_slice(&copy[..60]);
        n.set_size((le32(copy, 60) as u64) << 32 | le32(copy, 64) as u64);
        if le16(n.iblock(), 0) == EXT_MAGIC { put32(&mut n.raw, 0x20, FL_EXTENTS); }
        if self.isz > 128 { put16(&mut n.raw, 0x80, 32.min(self.isz as u16 - 128)); }
        Some(n)
    }
    /// Whether these can be the journal's blocks: from the first on without a gap, all different, and none that the volume
    /// itself needs.
    fn log_can_be(&self, runs: &[(u64, u64, u64, bool)]) -> bool {
        let mut at = 0;
        for r in runs { if r.0 != at || !r.3 || r.2 == 0 || r.1 <= self.first_data || r.1.checked_add(r.2).is_none_or(|e| e > self.blocks) { return false; } at += r.2; }
        let mut taken: Vec<(u64, u64)> = runs.iter().map(|r| (r.1, r.2)).collect();
        taken.sort_unstable();
        // The volume's own may be at one place twice, if it is damaged; the journal has nothing to do with that.
        at > 0 && taken.windows(2).all(|w| w[0].0 + w[0].1 <= w[1].0)
            && self.places().iter().all(|&(p, n)| { let i = taken.partition_point(|t| t.0 + t.1 <= p); taken.get(i).is_none_or(|t| t.0 >= p.saturating_add(n)) })
    }

    /// The block that the superblock is in, and where in it.
    fn super_place(&self) -> (u64, usize) { if self.bs == 1024 { (1, 0) } else { (0, 1024) } }
    /// Says in the superblock, on the disk, whether the journal has to be read after a cut.
    fn mark_log(&mut self, used: bool) -> Result<()> {
        // What a change has made of the superblock so far is not written yet.
        let now = core::mem::take(&mut self.sb);
        self.sb = self.old_sb.clone().unwrap_or_else(|| now.clone());
        let set = |sb: &mut Vec<u8>| { let f = le32(sb, 96); put32(sb, 96, if used { f | I_RECOVER } else { f & !I_RECOVER }); };
        set(&mut self.sb);
        if self.csum() { let c = self.super_sum(); put32(&mut self.sb, 0x3FC, c); }
        let r = write_at(&mut self.dev, 1024, &self.sb);
        let written = core::mem::replace(&mut self.sb, now);
        if self.old_sb.is_some() { self.old_sb = Some(written); set(&mut self.sb); } else { self.sb = written; }
        self.incompat = le32(&self.sb, 96);
        r
    }

    /// Runs `f`, which changes the volume in memory, and writes all of it, so that after a cut all of it is there or
    /// nothing. When `f` fails nothing has changed. (Without a journal the steps are written in an order that keeps the
    /// files whole: see `step`.)
    fn change<T>(&mut self, f: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        if self.ro { return Err(FsError::ReadOnly); }
        let r = f(self).and_then(|v| self.commit().map(|()| v));
        if r.is_err() { self.undo(); }
        r
    }
    fn forget(&mut self) { self.changed.clear(); self.old_groups.clear(); self.old_sb = None; }
    fn undo(&mut self) {
        for (g, old) in core::mem::take(&mut self.old_groups) { let o = g as usize * self.dsz; self.gdt[o..o + old.len()].copy_from_slice(&old); }
        if let Some(sb) = self.old_sb.take() { self.sb = sb; self.ro_compat = le32(&self.sb, 100); }
        self.changed.clear();
    }

    /// Between two steps of a change on a volume without a journal: what the first did is on the disk before anything
    /// of the second. With a journal all steps are one.
    fn step(&mut self) -> Result<()> {
        if self.log.is_some() || self.dry { return Ok(()); }
        self.commit()?;
        self.dev.flush()
    }

    fn commit(&mut self) -> Result<()> {
        if self.changed.is_empty() && self.old_groups.is_empty() && self.old_sb.is_none() { return Ok(()); }
        self.seal()?;
        if self.log.as_ref().is_some_and(|l| !l.fits(self.changed.len()).0) { return Err(FsError::TooLarge); }
        // From here on the disk may have some of it. If a write fails, what it has is read again.
        self.stale = true;
        self.put_change()?;
        self.stale = false;
        self.forget();
        Ok(())
    }

    /// Adds the changed group descriptors and the superblock to the change.
    fn seal(&mut self) -> Result<()> {
        let per = self.bs as usize / self.dsz;
        let groups: Vec<u32> = self.old_groups.keys().copied().collect();
        for &g in &groups { self.stamp_group(g); }
        for i in groups.iter().map(|&g| g as usize / per).collect::<BTreeSet<_>>() {
            let s = i * self.bs as usize;
            let data = self.gdt[s..s + self.bs as usize].to_vec();
            self.put_block(self.first_data + 1 + i as u64, data)?;
        }
        if self.old_sb.is_some() {
            if self.log.is_some() { let f = le32(&self.sb, 96) | I_RECOVER; put32(&mut self.sb, 96, f); }
            if self.clock != 0 { put32(&mut self.sb, 48, self.clock as u32); }
            if self.csum() { let c = self.super_sum(); put32(&mut self.sb, 0x3FC, c); }
            let (b, o) = self.super_place();
            let mut block = self.block(b)?;
            block[o..o + 1024].copy_from_slice(&self.sb);
            self.changed.insert(b, block);
        }
        Ok(())
    }

    fn put_change(&mut self) -> Result<()> {
        let Some(mut log) = self.log.take() else { let c = core::mem::take(&mut self.changed); return self.put_home(c) };
        let r = self.put_logged(&mut log);
        self.log = Some(log);
        r
    }
    fn put_logged(&mut self, log: &mut Journal) -> Result<()> {
        let sb_at = log.place(0)? * self.bs;
        if !log.live {
            let sb = log.begin(self.incompat & I_64BIT != 0, self.csum()).ok_or(FsError::Unsupported)?;
            write_at(&mut self.dev, sb_at, &sb)?;
            self.dev.flush()?;
            self.mark_log(true)?;
            self.dev.flush()?;
        } else if !log.fits(self.changed.len()).1 {
            // What the log holds is in its place once the disk has written it: then its room can be used again.
            self.dev.flush()?;
            write_at(&mut self.dev, sb_at, &log.renew())?;
            self.dev.flush()?;
        }
        let (blocks, commit) = log.record(&self.changed, self.clock)?;
        self.put_home(blocks.into_iter().collect())?;
        // The files' own data was written before and is on the disk with this.
        self.dev.flush()?;
        write_at(&mut self.dev, commit.0 * self.bs, &commit.1)?;
        self.dev.flush()?;
        let c = core::mem::take(&mut self.changed);
        self.put_home(c)
    }
    /// Before `runs` are written as file data: if the log would put back what they held before, it is emptied.
    fn release_log(&mut self, runs: &[(u64, u64)]) -> Result<()> {
        let Some(log) = self.log.as_mut().filter(|l| l.live && runs.iter().any(|&(s, c)| l.held.range(s..s + c).next().is_some())) else { return Ok(()) };
        self.dev.flush()?;
        let (at, sb) = (log.place(0)? * self.bs, log.renew());
        // If this fails the log still holds them.
        if let Err(e) = write_at(&mut self.dev, at, &sb).and_then(|()| self.dev.flush()) { self.stale = true; return Err(e); }
        Ok(())
    }
    /// Writes blocks where they belong, neighbours together.
    fn put_home(&mut self, blocks: BTreeMap<u64, Vec<u8>>) -> Result<()> {
        let mut run: (u64, Vec<u8>) = (0, Vec::new());
        for (b, data) in blocks {
            if run.1.is_empty() || run.0 + run.1.len() as u64 / self.bs != b || run.1.len() >= 1 << 20 {
                if !run.1.is_empty() { write_at(&mut self.dev, run.0 * self.bs, &run.1)?; }
                run = (b, Vec::new());
            }
            run.1.extend(data);
        }
        if run.1.is_empty() { Ok(()) } else { write_at(&mut self.dev, run.0 * self.bs, &run.1) }
    }

    /// After a write that failed halfway the disk is read again, before anything else is done with it.
    fn awake(&mut self) -> Result<()> { if self.stale { self.load() } else { Ok(()) } }

    // ---- what Linux leaves when it is cut off
    /// Finishes what was cut off: files that were deleted while programs had them open, and files being shortened.
    fn settle(&mut self) -> Result<()> {
        let mut next = le32(&self.sb, 0xE8);
        for _ in 0..self.ipg * self.groups {
            if next == 0 { break; }
            next = self.settle_inode(next)?;
        }
        if le32(&self.sb, 0xE8) != 0 { put32(self.sb_mut(), 0xE8, 0); }
        if self.ro_compat & R_ORPHANS == 0 { return Ok(()); }
        if self.compat & C_ORPHAN_FILE != 0 {
            let f = self.inode(le32(&self.sb, 0x280))?;
            let end = self.bs as usize - 8;
            for b in self.map(&f)?.into_iter().flat_map(|(_, p, c, _)| p..p + c) {
                let mut blk = self.block(b)?;
                if le32(&blk, end) != 0x0B10_CA04 { return Err(FsError::Corrupt); }
                let mut any = false;
                for o in (0..end).step_by(4) { let ino = le32(&blk, o); if ino != 0 { self.settle_inode(ino)?; put32(&mut blk, o, 0); any = true; } }
                if !any { continue; }
                if self.csum() { let c = crc32c(crc32c(self.inode_seed(&f), &b.to_le_bytes()), &blk[..end]); put32(&mut blk, end + 4, c); }
                self.put_block(b, blk)?;
            }
        }
        self.ro_compat &= !R_ORPHANS;
        let f = self.ro_compat;
        put32(self.sb_mut(), 100, f);
        Ok(())
    }
    /// One of them. Returns the number that its deletion time stood for: the next in the list.
    fn settle_inode(&mut self, ino: u32) -> Result<u32> {
        let mut n = self.named(ino)?;
        let next = le32(&n.raw, 0x14);
        if n.links() == 0 { self.delete_inode(&mut n)?; return Ok(next); }
        put32(&mut n.raw, 0x14, 0);
        let keep = n.size().div_ceil(self.bs);
        let old = self.map(&n)?;
        if n.flags() & FL_EXTENTS != 0 && old.iter().any(|r| r.0 + r.2 > keep) {
            let tree = self.tree_blocks(&n)?;
            let left: Vec<_> = old.iter().filter(|r| r.0 < keep).map(|r| (r.0, r.1, r.2.min(keep - r.0), r.3)).collect();
            self.set_extents(&mut n, &left)?;
            let cut = old.iter().map(|r| { let k = keep.saturating_sub(r.0).min(r.2); (r.1 + k, r.2 - k) }).chain(tree.into_iter().map(|b| (b, 1)));
            self.free_runs(&cut.collect::<Vec<_>>())?;
        }
        self.put_inode(&mut n)?;
        Ok(next)
    }
    /// Gives back all that an inode without a name has, and the inode.
    fn delete_inode(&mut self, n: &mut Inode) -> Result<()> {
        self.release(n)?;
        self.release_attrs(n)?;
        // A deletion time below the inode count reads as an orphan-list link to e2fsck. Without a clock,
        // use the last time the volume was written or mounted (mkfs sets both).
        let floor = le32(&self.sb, 0x30).max(le32(&self.sb, 0x2C)).max(le32(&self.sb, 0) + 1);
        put32(&mut n.raw, 0x14, (self.clock as u32).max(floor));
        self.stamp(n, true);
        self.put_inode(n)?;
        self.free_inode(n.ino, n.is_dir())
    }

    /// Why the volume is read-only ("" if writable).
    pub fn read_only_reason(&self) -> &'static str { self.why_ro }
    fn csum(&self) -> bool { self.ro_compat & R_METADATA_CSUM != 0 }
    fn has_super(&self, g: u32) -> bool { self.ro_compat & R_SPARSE == 0 || sparse_group(g) }
    fn group_first(&self, g: u32) -> u64 { self.first_data + g as u64 * self.bpg as u64 }
    fn group_blocks(&self, g: u32) -> u32 { (self.blocks - self.group_first(g)).min(self.bpg as u64) as u32 }

    fn block(&mut self, b: u64) -> Result<Vec<u8>> {
        if b >= self.blocks { return Err(FsError::Corrupt); }
        if let Some(d) = self.changed.get(&b) { return Ok(d.clone()); }
        let (at, escaped) = self.in_log.get(&b).copied().unwrap_or((b, false));
        Ok(Journal::plain(read_at(&mut self.dev, at * self.bs, self.bs as usize)?, escaped))
    }
    /// Blocks `b..b + n`, which are a file's data.
    fn blocks_of_file(&mut self, b: u64, n: u64) -> Result<Vec<u8>> {
        if b.checked_add(n).is_none_or(|e| e > self.blocks) { return Err(FsError::Corrupt); }
        let len = held(&self.dev, n * self.bs)?;
        let mut v = read_at(&mut self.dev, b * self.bs, len)?;
        let moved: Vec<u64> = self.in_log.range(b..b + n).map(|(k, _)| *k).collect();
        for k in moved { let (o, d) = (((k - b) * self.bs) as usize, self.block(k)?); v[o..o + d.len()].copy_from_slice(&d); }
        Ok(v)
    }
    /// Makes `data` the contents of block `b` with the change that is being made.
    fn put_block(&mut self, b: u64, data: Vec<u8>) -> Result<()> {
        if self.ro { return Err(FsError::ReadOnly); }
        if b >= self.blocks || b == 0 && self.first_data == 0 { return Err(FsError::Corrupt); }
        self.changed.insert(b, data);
        Ok(())
    }

    // ---- group descriptors
    fn gd(&self, g: u32) -> &[u8] { let o = g as usize * self.dsz; &self.gdt[o..o + self.dsz] }
    fn gd_mut(&mut self, g: u32) -> &mut [u8] {
        let (o, d) = (g as usize * self.dsz, self.dsz);
        let r = &mut self.gdt[o..o + d];
        self.old_groups.entry(g).or_insert_with(|| r.to_vec());
        r
    }
    fn sb_mut(&mut self) -> &mut [u8] { self.old_sb.get_or_insert_with(|| self.sb.clone()); &mut self.sb }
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
        let (b, o) = (at / self.bs, (at % self.bs) as usize);
        if b >= self.blocks { return Err(FsError::Corrupt); }
        if self.changed.contains_key(&b) || self.in_log.contains_key(&b) { let d = self.block(b)?; return Ok(Inode { ino, raw: d[o..o + self.isz].to_vec() }); }
        Ok(Inode { ino, raw: read_at(&mut self.dev, at, self.isz)? })
    }
    /// What the checksums of an inode's own blocks begin with.
    fn inode_seed(&self, n: &Inode) -> u32 { crc32c(crc32c(self.seed, &n.ino.to_le_bytes()), &n.generation().to_le_bytes()) }
    fn inode_csum(&self, n: &Inode) -> u32 {
        let r = &n.raw;
        let mut c = crc32c(self.inode_seed(n), &r[..0x7C]);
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
    /// Whether an inode has the checksum it should.
    fn inode_holds(&self, n: &Inode) -> bool {
        if !self.csum() { return true; }
        let (c, wide) = (self.inode_csum(n), self.isz > 128 && le16(&n.raw, 0x80) >= 4);
        le16(&n.raw, 0x7C) == c as u16 && (!wide || le16(&n.raw, 0x82) == (c >> 16) as u16)
    }
    fn put_inode(&mut self, n: &mut Inode) -> Result<()> {
        if self.csum() {
            let c = self.inode_csum(n);
            put16(&mut n.raw, 0x7C, c as u16);
            if self.isz > 128 && le16(&n.raw, 0x80) >= 4 { put16(&mut n.raw, 0x82, (c >> 16) as u16); }
        }
        let at = self.inode_loc(n.ino)?;
        let (b, o) = (at / self.bs, (at % self.bs) as usize);
        let mut blk = self.block(b)?;
        blk[o..o + self.isz].copy_from_slice(&n.raw);
        self.put_block(b, blk)
    }

    // ---- file block mapping: (logical, physical, count, initialized)
    fn map(&mut self, n: &Inode) -> Result<Vec<(u64, u64, u64, bool)>> {
        let mut out = Vec::new();
        // Its blocks, and those that say where they are, are all different ones: a file cannot have more than there are.
        let mut left = self.blocks;
        if n.flags() & FL_EXTENTS != 0 {
            let root = n.iblock().to_vec();
            self.walk_extents(&root, &mut out, 0, &mut left)?;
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
                self.indirect(top, lvl, &mut l, nblocks, &mut out, &mut push, &mut left)?;
            }
        }
        Ok(out)
    }
    #[allow(clippy::too_many_arguments)]
    fn indirect(&mut self, b: u64, lvl: u32, l: &mut u64, nblocks: u64, out: &mut Vec<(u64, u64, u64, bool)>, push: &mut dyn FnMut(&mut Vec<(u64, u64, u64, bool)>, u64, u64), left: &mut u64) -> Result<()> {
        *left = left.checked_sub(1).ok_or(FsError::Corrupt)?;
        let data = self.block(b)?;
        let per = self.bs / 4;
        for i in 0..per as usize {
            if *l >= nblocks { break; }
            let p = le32(&data, i * 4) as u64;
            if lvl == 1 { if p != 0 { *left = left.checked_sub(1).ok_or(FsError::Corrupt)?; } push(out, *l, p); *l += 1; }
            else if p == 0 { *l += per.pow(lvl - 1); }
            else { self.indirect(p, lvl - 1, l, nblocks, out, push, left)?; }
        }
        Ok(())
    }
    /// How many entries a node of an extent tree has, and how many levels are below it.
    fn node(node: &[u8], seen: u32) -> Result<(usize, u16)> {
        let n = le16(node, 2) as usize;
        if le16(node, 0) != EXT_MAGIC || seen > 8 || 12 + n * 12 > node.len() { return Err(FsError::Corrupt); }
        Ok((n, le16(node, 6)))
    }
    fn walk_extents(&mut self, node: &[u8], out: &mut Vec<(u64, u64, u64, bool)>, depth_seen: u32, left: &mut u64) -> Result<()> {
        let (n, depth) = Self::node(node, depth_seen)?;
        for i in 0..n {
            let e = &node[12 + i * 12..24 + i * 12];
            if depth == 0 {
                let len = le16(e, 4) as u64;
                let (len, init) = if len > MAX_LEN { (len - MAX_LEN, false) } else { (len, true) };
                let p = (le16(e, 6) as u64) << 32 | le32(e, 8) as u64;
                *left = left.checked_sub(len).ok_or(FsError::Corrupt)?;
                out.push((le32(e, 0) as u64, p, len, init));
            } else {
                let child = (le16(e, 8) as u64) << 32 | le32(e, 4) as u64;
                *left = left.checked_sub(1).ok_or(FsError::Corrupt)?;
                let b = self.block(child)?;
                self.walk_extents(&b, out, depth_seen + 1, left)?;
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
        let (n, depth) = Self::node(node, d)?;
        if depth == 0 { return Ok(()); }
        for i in 0..n {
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
        if size > FILE_MAX { return Err(FsError::TooLarge); }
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
            let chunk = self.blocks_of_file(p, (len as u64).div_ceil(self.bs))?;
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

    /// The first inode that a file or folder may have; those before it are the format's own.
    fn first_ino(&self) -> u32 { if le32(&self.sb, 76) == 0 { 11 } else { le32(&self.sb, 84) } }
    /// The inode that a folder's entry names, or the list of deleted files. A damaged one may name one of the volume's own,
    /// such as the journal, which must not be written to or deleted as a file.
    fn named(&mut self, ino: u32) -> Result<Inode> {
        let own = self.compat & C_HAS_JOURNAL != 0 && ino == le32(&self.sb, 0xE0) || self.compat & C_ORPHAN_FILE != 0 && ino == le32(&self.sb, 0x280);
        if own || ino < self.first_ino() && ino != ROOT { return Err(FsError::Corrupt); }
        self.inode(ino)
    }

    fn walk(&mut self, path: &str) -> Result<Inode> {
        let mut cur = self.inode(ROOT)?;
        for p in parts(path) {
            if !cur.is_dir() { return Err(FsError::NotDir); }
            let e = self.lookup(&cur, p)?.ok_or(FsError::NotFound)?;
            cur = self.named(e.ino)?;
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
        let sb = self.sb_mut();
        put32(sb, off_lo, v as u32);
        if let Some(h) = off_hi { put32(sb, h, (v >> 32) as u32); }
    }
    fn free_hi(&self) -> Option<usize> { if self.incompat & I_64BIT != 0 { Some(0x158) } else { None } }

    fn bitmap_csum_set(&mut self, g: u32, bmp: &[u8], inode: bool) {
        if !self.csum() { return; }
        let n = if inode { self.ipg as usize / 8 } else { self.bpg as usize / 8 };
        let c = crc32c(self.seed, &bmp[..n.min(bmp.len())]);
        if inode { self.set_gd16(g, 0x1A, 0x3A, c); } else { self.set_gd16(g, 0x18, 0x38, c); }
    }

    /// Whether a bitmap has the checksum it should.
    fn map_holds(&self, g: u32, bmp: &[u8], inode: bool) -> bool {
        if !self.csum() { return true; }
        let (n, at) = if inode { (self.ipg, (0x1A, 0x3A)) } else { (self.bpg, (0x18, 0x38)) };
        let c = crc32c(self.seed, &bmp[..(n as usize / 8).min(bmp.len())]);
        self.gd16(g, at.0, at.1) == if self.dsz >= 64 { c } else { c & 0xFFFF }
    }

    /// Allocates `n` blocks, preferring group `goal`; returns runs (start, len).
    fn alloc_blocks(&mut self, n: u64, goal: u32) -> Result<Vec<(u64, u64)>> { self.alloc_near(n, self.group_first(goal)) }
    /// The same, from block `goal` on if there are any.
    fn alloc_near(&mut self, n: u64, goal: u64) -> Result<Vec<(u64, u64)>> {
        let (runs, maps) = self.pick(n, goal)?;
        self.put_maps(maps)?;
        Ok(runs)
    }
    /// Whether there are `n` free blocks beside those kept for the administrator and for files that are coming.
    fn room_for(&self, n: u64) -> Result<()> {
        let total_free = le32(&self.sb, 12) as u64 | self.free_hi().map(|h| (le32(&self.sb, h) as u64) << 32).unwrap_or(0);
        let reserved = if self.mending { 0 } else { le32(&self.sb, 8) as u64 };
        if n.saturating_add(reserved).saturating_add(self.parts.coming()) > total_free { Err(FsError::NoSpace) } else { Ok(()) }
    }
    /// `n` free blocks as runs (start, len), and the bitmaps of their groups with them used, and how many are in each.
    /// Nothing is changed.
    fn pick(&mut self, n: u64, goal: u64) -> Result<(Vec<(u64, u64)>, Vec<(u32, Vec<u8>, u32)>)> {
        let (mut runs, mut maps): (Vec<(u64, u64)>, Vec<(u32, Vec<u8>, u32)>) = (Vec::new(), Vec::new());
        let mut need = n;
        self.room_for(n)?;
        let from = if goal < self.blocks { goal.saturating_sub(self.first_data) } else { 0 };
        let (first, skip) = ((from / self.bpg as u64) as u32, (from % self.bpg as u64) as u32);
        // The first group comes again at the end, for what lies before the goal.
        for k in 0..=self.groups {
            if need == 0 { break; }
            let g = ((first as u64 + k as u64) % self.groups as u64) as u32;
            if self.free_blocks_in(g) == 0 { continue; }
            let again = k == self.groups;
            let (mut bmp, mut got) = match maps.first() {
                Some(m) if again && m.0 == g => { let m = maps.remove(0); (m.1, m.2) }
                _ => { let Some(b) = self.blocks_used(g)? else { continue }; (b, 0) }
            };
            let start = self.group_first(g);
            let (mut i, end) = (if k == 0 { skip } else { 0 }, if again { skip } else { self.group_blocks(g) });
            while i < end && need > 0 {
                let b = start + i as u64;
                if let Some(p) = self.parts.past(b) { i = (p - start).min(end as u64) as u32; continue; }
                if bmp[(i / 8) as usize] & (1 << (i % 8)) == 0 {
                    bmp[(i / 8) as usize] |= 1 << (i % 8);
                    match runs.last_mut() { Some(r) if r.0 + r.1 == b => r.1 += 1, _ => runs.push((b, 1)) }
                    need -= 1; got += 1;
                }
                i += 1;
            }
            if got > 0 { maps.push((g, bmp, got)); }
        }
        if need > 0 { return Err(FsError::NoSpace); }
        Ok((runs, maps))
    }
    /// Puts bitmaps in place in which so many more blocks are used.
    fn put_maps(&mut self, maps: Vec<(u32, Vec<u8>, u32)>) -> Result<()> {
        for (g, bmp, got) in maps {
            self.bitmap_csum_set(g, &bmp, false);
            self.put_block(self.block_bitmap(g), bmp)?;
            self.set_gflags(g, !BG_BLOCK_UNINIT);
            let f = self.free_blocks_in(g).saturating_sub(got);
            self.set_gd16(g, 0xC, 0x2C, f);
            let hi = self.free_hi();
            self.sb_add(12, hi, -(got as i64));
        }
        Ok(())
    }
    /// Blocks that `find` found get used.
    fn claim(&mut self, runs: &[(u64, u64)]) -> Result<()> {
        let mut maps: BTreeMap<u32, (Vec<u8>, u32)> = BTreeMap::new();
        for &(first, count) in runs {
            for b in first..first + count {
                let (g, i) = (((b - self.first_data) / self.bpg as u64) as u32, ((b - self.first_data) % self.bpg as u64) as usize);
                if !maps.contains_key(&g) { let m = self.blocks_used(g)?.ok_or(FsError::Corrupt)?; maps.insert(g, (m, 0)); }
                let m = maps.get_mut(&g).ok_or(FsError::Corrupt)?;
                if m.0[i / 8] & (1 << (i % 8)) != 0 { return Err(FsError::Corrupt); }
                m.0[i / 8] |= 1 << (i % 8);
                m.1 += 1;
            }
        }
        self.put_maps(maps.into_iter().map(|(g, (m, n))| (g, m, n)).collect())
    }

    fn set_gflags(&mut self, g: u32, keep: u16) { let f = self.gflags(g); if f & keep != f { put16(self.gd_mut(g), 0x12, f & keep); } }
    /// Which blocks of a group are used. A group that nothing was ever stored in has no bitmap on the disk yet, only what
    /// `mkfs` put there, which follows from the layout. None: it does not add up, so the group is left alone.
    fn blocks_used(&mut self, g: u32) -> Result<Option<Vec<u8>>> {
        if self.gflags(g) & BG_BLOCK_UNINIT == 0 || self.ro_compat & (R_GDT_CSUM | R_METADATA_CSUM) == 0 { return self.block(self.block_bitmap(g)).map(Some); }
        let bmp = self.fresh_map(g);
        Ok((bmp.iter().map(|b| b.count_zeros()).sum::<u32>() == self.free_blocks_in(g)).then_some(bmp))
    }
    /// Where the superblocks, the lists of groups, the bitmaps and the inodes are: (first, how many).
    fn places(&self) -> Vec<(u64, u64)> {
        let head = 1 + self.gdt.len() as u64 / self.bs + le16(&self.sb, 0xCE) as u64;
        let table = (self.ipg as u64 * self.isz as u64).div_ceil(self.bs);
        let mut v = Vec::new();
        for g in 0..self.groups {
            if self.has_super(g) { v.push((self.group_first(g), head)); }
            v.extend([(self.block_bitmap(g), 1), (self.inode_bitmap(g), 1), (self.inode_table(g), table)]);
        }
        v
    }
    /// The bitmap of a group that nothing was ever stored in.
    fn fresh_map(&self, g: u32) -> Vec<u8> {
        let (first, count) = (self.group_first(g), self.group_blocks(g) as u64);
        let mut bmp = vec![0u8; self.bs as usize];
        let mut set = |from: u64, n: u64| for b in from.max(first)..from.saturating_add(n).min(first + count) { let i = (b - first) as usize; bmp[i / 8] |= 1 << (i % 8); };
        if self.has_super(g) { set(first, 1 + (self.gdt.len() as u64 / self.bs) + le16(&self.sb, 0xCE) as u64); }
        set(self.block_bitmap(g), 1);
        set(self.inode_bitmap(g), 1);
        set(self.inode_table(g), (self.ipg as u64 * self.isz as u64).div_ceil(self.bs));
        for i in count as usize..bmp.len() * 8 { bmp[i / 8] |= 1 << (i % 8); }
        bmp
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
            // Nothing in a group without a bitmap was ever given out.
            if self.gflags(g) & BG_BLOCK_UNINIT != 0 { continue; }
            let mut bmp = self.block(bb)?;
            let mut freed = 0u32;
            for i in bits { let m = 1u8 << (i % 8); if bmp[(i / 8) as usize] & m != 0 { bmp[(i / 8) as usize] &= !m; freed += 1; } }
            self.bitmap_csum_set(g, &bmp, false);
            self.put_block(bb, bmp)?;
            let f = self.free_blocks_in(g) + freed;
            self.set_gd16(g, 0xC, 0x2C, f);
            let hi = self.free_hi();
            self.sb_add(12, hi, freed as i64);
        }
        Ok(())
    }

    fn alloc_inode(&mut self, dir: bool, goal: u32) -> Result<u32> {
        let first_ino = self.first_ino();
        for k in 0..self.groups {
            let g = (goal + k) % self.groups;
            if self.free_inodes_in(g) == 0 { continue; }
            let ib = self.inode_bitmap(g);
            let fresh = self.gflags(g) & BG_INODE_UNINIT != 0 && self.ro_compat & (R_GDT_CSUM | R_METADATA_CSUM) != 0;
            let mut bmp = if fresh {
                // As with the blocks. Linux wants the group's blocks set up too once it has a file.
                let Some(used) = self.blocks_used(g)? else { continue };
                if self.gflags(g) & BG_BLOCK_UNINIT != 0 {
                    self.bitmap_csum_set(g, &used, false);
                    self.put_block(self.block_bitmap(g), used)?;
                }
                self.set_gflags(g, !(BG_INODE_UNINIT | BG_BLOCK_UNINIT));
                let mut b = vec![0u8; self.bs as usize];
                for i in self.ipg as usize..b.len() * 8 { b[i / 8] |= 1 << (i % 8); }
                b
            } else { self.block(ib)? };
            for i in 0..self.ipg {
                let ino = g * self.ipg + i + 1;
                if ino < first_ino { continue; }
                if bmp[(i / 8) as usize] & (1 << (i % 8)) != 0 { continue; }
                bmp[(i / 8) as usize] |= 1 << (i % 8);
                self.bitmap_csum_set(g, &bmp, true);
                self.put_block(ib, bmp)?;
                let f = self.free_inodes_in(g) - 1;
                self.set_gd16(g, 0xE, 0x2E, f);
                if dir { let u = self.gd16(g, 0x10, 0x30) + 1; self.set_gd16(g, 0x10, 0x30, u); }
                if self.ro_compat & (R_GDT_CSUM | R_METADATA_CSUM) != 0 {
                    let unused = self.gd16(g, 0x1C, 0x32);
                    if i + 1 > self.ipg.saturating_sub(unused) { self.set_gd16(g, 0x1C, 0x32, self.ipg - (i + 1)); }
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
        self.bitmap_csum_set(g, &bmp, true);
        self.put_block(ib, bmp)?;
        let f = self.free_inodes_in(g) + 1;
        self.set_gd16(g, 0xE, 0x2E, f);
        if dir { let u = self.gd16(g, 0x10, 0x30).saturating_sub(1); self.set_gd16(g, 0x10, 0x30, u); }
        self.sb_add(16, None, 1);
        Ok(())
    }

    // ---- extents
    fn extent_entries(runs: &[(u64, u64, u64, bool)]) -> Vec<[u8; 12]> {
        // (logical, physical, len, written) split to extents of 32768 blocks, or one less if nothing was written there yet.
        let mut v = Vec::new();
        for &(l, p, c, written) in runs {
            let (max, mark) = if written { (MAX_LEN, 0) } else { (MAX_LEN - 1, MAX_LEN) };
            let mut done = 0;
            while done < c {
                let n = (c - done).min(max);
                let mut e = [0u8; 12];
                put32(&mut e, 0, (l + done) as u32);
                put16(&mut e, 4, (n + mark) as u16);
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
        let c = crc32c(self.inode_seed(n), &blk[..at]);
        put32(blk, at, c);
    }

    /// Whether a block of an extent tree has the checksum it should.
    fn node_holds(&self, n: &Inode, blk: &[u8]) -> bool {
        let at = 12 + le16(blk, 4) as usize * 12;
        !self.csum() || at + 4 <= blk.len() && le32(blk, at) == crc32c(self.inode_seed(n), &blk[..at])
    }

    /// Points inode `n` at `runs` (logical, physical, len, written). i_blocks is set from data, tree and attributes.
    fn set_extents(&mut self, n: &mut Inode, runs: &[(u64, u64, u64, bool)]) -> Result<()> {
        let ents = Self::extent_entries(runs);
        let mut ib = [0u8; 60];
        put16(&mut ib, 0, EXT_MAGIC);
        put16(&mut ib, 4, 4);
        let mut tree = Vec::new();
        // What does not fit into the inode goes to blocks, and where those are to the level above.
        let (mut level, mut depth) = (ents, 0u16);
        let max = (self.bs as usize - 12 - if self.csum() { 4 } else { 0 }) / 12;
        while level.len() > 4 {
            let got = self.alloc_blocks(level.len().div_ceil(max) as u64, (n.ino - 1) / self.ipg)?;
            let mut above = Vec::new();
            for (b, chunk) in got.iter().flat_map(|&(s, c)| s..s + c).zip(level.chunks(max)) {
                let mut blk = vec![0u8; self.bs as usize];
                put16(&mut blk, 0, EXT_MAGIC);
                put16(&mut blk, 2, chunk.len() as u16);
                put16(&mut blk, 4, max as u16);
                put16(&mut blk, 6, depth);
                for (i, e) in chunk.iter().enumerate() { blk[12 + i * 12..24 + i * 12].copy_from_slice(e); }
                self.ext_tail(n, &mut blk, max);
                self.put_block(b, blk)?;
                let mut idx = [0u8; 12];
                idx[..4].copy_from_slice(&chunk[0][..4]);
                put32(&mut idx, 4, b as u32);
                put16(&mut idx, 8, (b >> 32) as u16);
                above.push(idx);
                tree.push(b);
            }
            (level, depth) = (above, depth + 1);
        }
        put16(&mut ib, 2, level.len() as u16);
        put16(&mut ib, 6, depth);
        for (i, e) in level.iter().enumerate() { ib[12 + i * 12..24 + i * 12].copy_from_slice(e); }
        n.raw[0x28..0x28 + 60].copy_from_slice(&ib);
        let fl = (n.flags() | FL_EXTENTS) & !(FL_INLINE | FL_HUGE);
        put32(&mut n.raw, 0x20, fl);
        let data: u64 = runs.iter().map(|r| r.2).sum::<u64>() + tree.len() as u64 + (Self::attr_block(n) != 0) as u64;
        let sectors = data * (self.bs / 512);
        put32(&mut n.raw, 0x1C, sectors as u32);
        put16(&mut n.raw, 0x74, (sectors >> 32) as u16);
        Ok(())
    }

    /// The block that an inode's extended attributes are in, 0 if they fit beside it.
    fn attr_block(n: &Inode) -> u64 { le32(&n.raw, 0x68) as u64 | (le16(&n.raw, 0x76) as u64) << 32 }
    /// Gives up a deleted file's share of its attribute block, which files with the same attributes have together.
    fn release_attrs(&mut self, n: &Inode) -> Result<()> {
        let b = Self::attr_block(n);
        if b == 0 { return Ok(()); }
        let mut blk = self.block(b)?;
        if le32(&blk, 0) != ATTRS { return Err(FsError::Corrupt); }
        let left = le32(&blk, 4).saturating_sub(1);
        if left == 0 { return self.free_runs(&[(b, 1)]); }
        put32(&mut blk, 4, left);
        if self.csum() { let c = self.attr_sum(b, &blk); put32(&mut blk, 16, c); }
        self.put_block(b, blk)
    }

    fn attr_sum(&self, at: u64, b: &[u8]) -> u32 { crc32c(crc32c(crc32c(crc32c(self.seed, &at.to_le_bytes()), &b[..16]), &[0; 4]), &b[20..]) }

    fn release(&mut self, n: &Inode) -> Result<()> {
        if n.flags() & FL_INLINE != 0 || (n.mode() & S_IFMT == S_IFLNK && le32(&n.raw, 0x1C) == 0) { return Ok(()); }
        let mut runs: Vec<(u64, u64)> = self.map(n)?.into_iter().map(|(_, p, c, _)| (p, c)).collect();
        for b in self.tree_blocks(n)? { runs.push((b, 1)); }
        self.free_runs(&runs)
    }

    /// Writes `data` to new blocks, from block `goal` on if there are any.
    fn write_data(&mut self, goal: u64, data: &[u8]) -> Result<Vec<(u64, u64, u64, bool)>> {
        let nb = (data.len() as u64 + self.bs - 1) / self.bs;
        if nb == 0 { return Ok(Vec::new()); }
        let runs = self.alloc_near(nb, goal)?;
        self.release_log(&runs)?;
        let mut l = 0u64;
        let mut out = Vec::new();
        for &(p, c) in &runs {
            let s = (l * self.bs) as usize;
            let e = (((l + c) * self.bs) as usize).min(data.len());
            let mut chunk = data[s..e].to_vec();
            chunk.resize((c * self.bs) as usize, 0);
            write_at(&mut self.dev, p * self.bs, &chunk)?;
            out.push((l, p, c, true));
            l += c;
        }
        Ok(out)
    }

    /// The file at `path`, or where the symbolic link there leads (up to 8 of them, within the volume).
    fn file(&mut self, path: &str) -> Result<Inode> {
        let mut p = String::from(path);
        for _ in 0..8 {
            let n = self.walk(&p)?;
            if n.is_dir() { return Err(FsError::IsDir); }
            if n.mode() & S_IFMT != S_IFLNK { return Ok(n); }
            let to = self.read_inode_data(&n)?;
            p = crate::util::link_target(&p, &to);
        }
        Err(FsError::NotFound)
    }

    /// The folder and the name of a file that is written, if one may be there.
    fn place_for(&mut self, path: &str) -> Result<(Inode, String)> {
        self.check_writable()?;
        let (parent, leaf) = split(path);
        valid_name(&leaf)?;
        let dir = self.walk(&parent)?;
        if !dir.is_dir() { return Err(FsError::NotDir); }
        if let Some(e) = self.lookup(&dir, &leaf)? {
            let n = self.named(e.ino)?;
            if n.is_dir() { return Err(FsError::IsDir); }
            if n.mode() & S_IFMT != S_IFREG { return Err(FsError::Unsupported); }
        }
        Ok((dir, leaf))
    }

    /// The file at `path` gets `size` bytes of contents, in blocks that `lay` allocates, from the one it is told on if there
    /// are any.
    fn put_file(&mut self, path: &str, size: u64, lay: impl FnOnce(&mut Self, u64) -> Result<Vec<(u64, u64, u64, bool)>>) -> Result<()> {
        let (mut dir, leaf) = self.place_for(path)?;
        let goal = (dir.ino - 1) / self.ipg;
        self.change(|fs| {
            fs.may_be_long(size);
            match fs.lookup(&dir, &leaf)? {
                Some(e) => {
                    let mut n = fs.named(e.ino)?;
                    let old = n.clone();
                    let runs = lay(fs, fs.group_first(goal))?;
                    fs.set_extents(&mut n, &runs)?;
                    n.set_size(size);
                    fs.stamp(&mut n, false);
                    fs.step()?;
                    fs.put_inode(&mut n)?;
                    fs.step()?;
                    fs.release(&old)
                }
                None => {
                    let ino = fs.alloc_inode(false, goal)?;
                    let mut n = fs.new_inode(ino, S_IFREG | 0o644);
                    n.set_links(1);
                    let runs = lay(fs, fs.group_first(goal))?;
                    fs.set_extents(&mut n, &runs)?;
                    n.set_size(size);
                    fs.put_inode(&mut n)?;
                    fs.step()?;
                    fs.add_entry(&mut dir, &leaf, ino, 1)?;
                    fs.stamp(&mut dir, false);
                    fs.put_inode(&mut dir)
                }
            }
        })
    }
    /// A volume with a file of 2 GiB or more says so.
    fn may_be_long(&mut self, size: u64) {
        if size < 1 << 31 || self.ro_compat & R_LARGE_FILE != 0 { return; }
        self.ro_compat |= R_LARGE_FILE;
        let r = self.ro_compat;
        put32(self.sb_mut(), 100, r);
    }

    /// Adds `data` behind file `n`: fills its last block up, and puts the rest into new ones. False if it is not laid out
    /// so that this can be done.
    fn add(&mut self, n: &Inode, data: &[u8]) -> Result<bool> {
        if n.size() == 0 || n.flags() & FL_EXTENTS == 0 || n.flags() & FL_INLINE != 0 { return Ok(false); }
        let (size, bs) = (n.size(), self.bs);
        let mut runs = self.map(n)?;
        let (blocks, at) = (size.div_ceil(bs), size % bs);
        let Some(&(l, p, c, true)) = runs.last() else { return Ok(false) };
        if l + c != blocks { return Ok(false); }
        let all = size.checked_add(data.len() as u64).filter(|s| *s <= self.longest()).ok_or(FsError::TooLarge)?;
        let (fits, more) = data.split_at(((blocks * bs - size) as usize).min(data.len()));
        self.change(|fs| {
            fs.may_be_long(all);
            // Beyond the end of the file as it is, so nothing of it shows before the inode says so.
            if !fits.is_empty() { fs.release_log(&[(p + c - 1, 1)])?; write_at(&mut fs.dev, (p + c - 1) * bs + at, fits)?; }
            let (mut n, mut old) = (n.clone(), Vec::new());
            if !more.is_empty() {
                old = fs.tree_blocks(&n)?.into_iter().map(|b| (b, 1)).collect();
                for (l, p, c, written) in fs.write_data(p + c, more)? {
                    match runs.last_mut() { Some(r) if r.1 + r.2 == p => r.2 += c, _ => runs.push((blocks + l, p, c, written)) }
                }
                fs.set_extents(&mut n, &runs)?;
            }
            n.set_size(all);
            fs.stamp(&mut n, false);
            fs.step()?;
            fs.put_inode(&mut n)?;
            fs.step()?;
            fs.free_runs(&old)
        })?;
        Ok(true)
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
        let c = crc32c(self.inode_seed(dir), &blk[..bs - 12]);
        put32(blk, bs - 4, c);
    }
    /// Whether a block of a folder has the checksum it should.
    fn names_hold(&self, dir: &Inode, blk: &[u8]) -> bool {
        let e = blk.len();
        !self.csum() || le32(blk, e - 12) == 0 && le32(blk, e - 8) == 0xDE00_000C && le32(blk, e - 4) == crc32c(self.inode_seed(dir), &blk[..e - 12])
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
            self.put_block(*b, blk)?;
        }
        let fl = dir.flags() & !FL_INDEX;
        put32(&mut dir.raw, 0x20, fl);
        self.put_inode(dir)
    }

    fn add_entry(&mut self, dir: &mut Inode, name: &str, ino: u32, ftype: u8) -> Result<()> { self.add_entry_bytes(dir, name.as_bytes(), ino, ftype) }
    fn add_entry_bytes(&mut self, dir: &mut Inode, nb: &[u8], ino: u32, ftype: u8) -> Result<()> {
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
                if used > rl { return Err(FsError::Corrupt); }
                if rl - used >= need {
                    if used == 0 { put(&mut blk, o, rl); }
                    else { put16(&mut blk, o + 4, used as u16); put(&mut blk, o + used, rl - used); }
                    self.dir_tail(dir, &mut blk);
                    return self.put_block(*b, blk);
                }
                o += rl;
            }
        }
        // No room: add a block to the folder.
        let mut runs = self.map(dir)?;
        let nl = (dir.size() + self.bs - 1) / self.bs;
        let goal = (dir.ino - 1) / self.ipg;
        let nbk = self.alloc_blocks(1, goal)?[0].0;
        let mut blk = vec![0u8; self.bs as usize];
        put(&mut blk, 0, u);
        self.dir_tail(dir, &mut blk);
        self.put_block(nbk, blk)?;
        match runs.last_mut() { Some(r) if r.0 + r.2 == nl && r.1 + r.2 == nbk => r.2 += 1, _ => runs.push((nl, nbk, 1, true)) }
        let old_tree = self.tree_blocks(dir)?;
        self.set_extents(dir, &runs)?;
        dir.set_size((nl + 1) * self.bs);
        self.step()?;
        self.put_inode(dir)?;
        if old_tree.is_empty() { return Ok(()); }
        self.step()?;
        self.free_runs(&old_tree.into_iter().map(|b| (b, 1)).collect::<Vec<_>>())
    }

    fn remove_entry(&mut self, dir: &mut Inode, e: &DirEnt) -> Result<()> {
        let mut blk = self.block(e.block)?;
        match e.prev {
            Some(p) => { let rl = le16(&blk, p + 4) + le16(&blk, e.off + 4); put16(&mut blk, p + 4, rl); }
            None => put32(&mut blk, e.off, 0),
        }
        // Leaves of a hashed folder carry the same tail as linear blocks.
        self.dir_tail(dir, &mut blk);
        self.put_block(e.block, blk)
    }

    fn set_dotdot(&mut self, dir: &Inode, parent: u32) -> Result<()> {
        let b = self.map(dir)?.first().map(|r| r.1).ok_or(FsError::Corrupt)?;
        let mut blk = self.block(b)?;
        let o = le16(&blk, 4) as usize;
        put32(&mut blk, o, parent);
        self.dir_tail(dir, &mut blk);
        self.put_block(b, blk)
    }

    fn bump_links(&mut self, n: &mut Inode, delta: i32) {
        let l = n.links() as i32 + delta;
        n.set_links(if self.ro_compat & R_DIR_NLINK != 0 && l >= 65000 { 1 } else { l.max(0) as u16 });
    }

    fn check_writable(&mut self) -> Result<()> { self.awake()?; if self.ro { Err(FsError::ReadOnly) } else { Ok(()) } }

    /// A light check, for volumes with things in them that are not known here: checksums and free counts.
    fn glance(&mut self) -> Result<Vec<String>> {
        let mut bad = Vec::new();
        if !self.super_holds() { bad.push(String::from("superblock checksum")); }
        let mut free_b = 0u64;
        let mut free_i = 0u64;
        for g in 0..self.groups {
            if self.ro_compat & (R_GDT_CSUM | R_METADATA_CSUM) != 0 && self.gd_checksum(g) != le16(self.gd(g), 0x1E) { bad.push(format!("group {} descriptor checksum", g)); }
            free_b += self.free_blocks_in(g) as u64;
            free_i += self.free_inodes_in(g) as u64;
            // With bigalloc a bit stands for several blocks.
            if self.gflags(g) & BG_BLOCK_UNINIT == 0 && self.ro_compat & R_BIGALLOC == 0 {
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

impl<S: Sectors> Units for Ext<S> {
    fn parts(&mut self) -> &mut Parts { &mut self.parts }
    fn unit(&self) -> u64 { self.bs }
    fn fetch(&mut self, first: u64, n: u64) -> Result<Vec<u8>> { self.blocks_of_file(first, n) }
    /// A block's place in its file has 32 bits.
    fn longest(&self) -> u64 { u32::MAX as u64 * self.bs }
    fn find(&mut self, n: u64, goal: u64) -> Result<Vec<(u64, u64)>> {
        let (runs, _) = self.pick(n, goal)?;
        self.release_log(&runs)?;
        Ok(runs)
    }
    fn store(&mut self, first: u64, skip: u64, data: &[u8]) -> Result<()> {
        if self.ro { return Err(FsError::ReadOnly); }
        write_at(&mut self.dev, first * self.bs + skip, data)
    }
}

impl<S: Sectors> Volume for Ext<S> {
    fn fs_name(&self) -> &'static str { self.name }
    fn label(&self) -> String { String::from_utf8_lossy(&self.sb[120..136]).trim_end_matches('\0').trim().to_string() }
    fn serial(&self) -> u32 { le32(&self.sb, 104) }
    fn capacity(&self) -> (u64, u64) {
        let free = le32(&self.sb, 12) as u64 | self.free_hi().map(|h| (le32(&self.sb, h) as u64) << 32).unwrap_or(0);
        (self.blocks * self.bs, free.saturating_sub(self.parts.coming()) * self.bs)
    }
    fn read_only(&self) -> bool { self.ro }
    fn set_clock(&mut self, epoch: u64, _: i32) { self.clock = epoch; }

    fn list(&mut self, path: &str) -> Result<Vec<Entry>> {
        self.awake()?;
        let d = self.walk(path)?;
        let ents = self.dir_entries(&d)?;
        let mut out = Vec::new();
        for e in ents {
            if e.name == "." || e.name == ".." || (d.ino == ROOT && e.name == "lost+found") { continue; }
            // One that names nothing is no reason to hide the others.
            let n = match self.named(e.ino) { Err(FsError::Corrupt) => continue, n => n? };
            if let Some(en) = self.entry_of(e.name, &n) { out.push(en); }
        }
        Ok(out)
    }
    fn stat(&mut self, path: &str) -> Result<Entry> {
        self.awake()?;
        let n = self.walk(path)?;
        let name = parts(path).last().map(|s| s.to_string()).unwrap_or_default();
        self.entry_of(name, &n).ok_or(FsError::Unsupported)
    }
    fn read(&mut self, path: &str) -> Result<Vec<u8>> {
        self.awake()?;
        let n = self.file(path)?;
        self.read_inode_data(&n)
    }

    fn hold(&mut self, path: &str) -> Result<(u32, u64)> {
        self.awake()?;
        let n = self.file(path)?;
        if n.flags() & FL_INLINE != 0 { return Err(FsError::Unsupported); }
        let mut b = Body::new(n.size(), n.size());
        for (l, p, c, written) in self.map(&n)? { b.gap(l)?; b.push(written.then_some(p), c)?; }
        Ok(self.parts.hold(b))
    }
    fn held_read(&mut self, id: u32, off: u64, len: usize) -> Result<Vec<u8>> { self.held_part(id, off, len) }
    fn release(&mut self, id: u32) { self.parts.release(id); }

    fn begin(&mut self, path: &str, size: u64) -> Result<u32> {
        let (dir, _) = self.place_for(path)?;
        if size > self.longest() { return Err(FsError::TooLarge); }
        let n = size.div_ceil(self.bs);
        self.room_for(n)?;
        // The bitmaps of its groups are changed in one record.
        if self.log.as_ref().is_some_and(|l| !l.fits((n / self.bpg as u64) as usize + 8).0) { return Err(FsError::TooLarge); }
        let goal = self.group_first((dir.ino - 1) / self.ipg);
        Ok(self.parts.begin(goal))
    }
    fn put(&mut self, id: u32, data: &[u8]) -> Result<()> {
        if let Err(e) = self.check_writable() { self.parts.abandon(id); return Err(e); }
        self.come(id, data)
    }
    fn finish(&mut self, id: u32, path: &str) -> Result<()> {
        if let Err(e) = self.check_writable() { self.parts.abandon(id); return Err(e); }
        let f = self.all_come(id)?;
        let r = self.put_file(path, f.size, |fs, _| {
            fs.claim(&f.runs)?;
            let mut l = 0;
            Ok(f.runs.iter().map(|&(p, c)| { l += c; (l - c, p, c, true) }).collect())
        });
        self.parts.keep_again();
        r
    }
    fn abandon(&mut self, id: u32) { self.parts.abandon(id); }

    fn write(&mut self, path: &str, data: &[u8], append: bool) -> Result<()> {
        if append {
            let (dir, leaf) = self.place_for(path)?;
            if let Some(e) = self.lookup(&dir, &leaf)? {
                let n = self.named(e.ino)?;
                if data.is_empty() || self.add(&n, data)? { return Ok(()); }
                let mut all = self.read_inode_data(&n)?;
                all.extend_from_slice(data);
                return self.put_file(path, all.len() as u64, |fs, goal| fs.write_data(goal, &all));
            }
        }
        self.put_file(path, data.len() as u64, |fs, goal| fs.write_data(goal, data))
    }

    fn make_dir(&mut self, path: &str) -> Result<()> {
        self.check_writable()?;
        let (parent, leaf) = split(path);
        valid_name(&leaf)?;
        let mut dir = self.walk(&parent)?;
        if !dir.is_dir() { return Err(FsError::NotDir); }
        if self.lookup(&dir, &leaf)?.is_some() { return Err(FsError::Exists); }
        self.change(|fs| {
            let goal = (dir.ino - 1) / fs.ipg;
            let ino = fs.alloc_inode(true, goal)?;
            let mut n = fs.new_inode(ino, S_IFDIR | 0o755);
            n.set_links(2);
            let b = fs.alloc_blocks(1, goal)?[0].0;
            let u = fs.usable();
            let mut blk = vec![0u8; fs.bs as usize];
            put32(&mut blk, 0, ino); put16(&mut blk, 4, 12); blk[6] = 1; blk[7] = 2; blk[8] = b'.';
            put32(&mut blk, 12, dir.ino); put16(&mut blk, 16, (u - 12) as u16); blk[18] = 2; blk[19] = 2; blk[20] = b'.'; blk[21] = b'.';
            if fs.incompat & I_FILETYPE == 0 { blk[7] = 0; blk[19] = 0; }
            fs.set_extents(&mut n, &[(0, b, 1, true)])?;
            n.set_size(fs.bs);
            fs.dir_tail(&n, &mut blk);
            fs.put_block(b, blk)?;
            fs.put_inode(&mut n)?;
            fs.step()?;
            fs.add_entry(&mut dir, &leaf, ino, 2)?;
            fs.bump_links(&mut dir, 1);
            fs.stamp(&mut dir, false);
            fs.put_inode(&mut dir)
        })
    }

    fn remove(&mut self, path: &str) -> Result<()> {
        self.check_writable()?;
        let (parent, leaf) = split(path);
        let mut dir = self.walk(&parent)?;
        let e = self.lookup(&dir, &leaf)?.ok_or(FsError::NotFound)?;
        if e.name == "." || e.name == ".." { return Err(FsError::InvalidName); }
        let mut n = self.named(e.ino)?;
        let is_dir = n.is_dir();
        if is_dir && self.dir_entries(&n)?.iter().any(|x| x.name != "." && x.name != "..") { return Err(FsError::NotEmpty); }
        self.change(|fs| {
            fs.remove_entry(&mut dir, &e)?;
            if is_dir { fs.bump_links(&mut dir, -1); }
            fs.stamp(&mut dir, false);
            fs.put_inode(&mut dir)?;
            fs.step()?;
            let left = if is_dir { 0 } else { n.links().saturating_sub(1) };
            n.set_links(left);
            if left == 0 { fs.delete_inode(&mut n) } else { fs.stamp(&mut n, true); fs.put_inode(&mut n) }
        })
    }

    fn rename(&mut self, from: &str, to: &str) -> Result<()> {
        self.check_writable()?;
        let (fp, fl) = split(from);
        let (tp, tl) = split(to);
        valid_name(&tl)?;
        let src = self.walk(&fp)?;
        let e = self.lookup(&src, &fl)?.ok_or(FsError::NotFound)?;
        let n = self.named(e.ino)?;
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
        self.change(|fs| {
            let ft = if n.is_dir() { 2 } else if n.mode() & S_IFMT == S_IFLNK { 7 } else { 1 };
            // The new name first, so that the file always has one.
            fs.add_entry(&mut dst, &tl, n.ino, ft)?;
            if n.is_dir() && src.ino != dst.ino { fs.bump_links(&mut dst, 1); }
            fs.stamp(&mut dst, false);
            fs.put_inode(&mut dst)?;
            fs.step()?;
            // Adding it may have moved the old one within its block, or the folder's blocks.
            let mut src = fs.inode(src.ino)?;
            let e = fs.dir_entries(&src)?.into_iter().find(|x| x.name == e.name && x.ino == n.ino).ok_or(FsError::NotFound)?;
            fs.remove_entry(&mut src, &e)?;
            if n.is_dir() && src.ino != dst.ino { fs.set_dotdot(&n, dst.ino)?; fs.bump_links(&mut src, -1); }
            fs.stamp(&mut src, false);
            fs.put_inode(&mut src)
        })
    }

    fn sync(&mut self) -> Result<()> {
        self.awake()?;
        self.dev.flush()?;
        let Some((at, sb)) = self.log.as_mut().filter(|l| l.live).map(|l| (l.place(0), l.close())) else { return Ok(()) };
        // All is where it belongs: the journal need not be read after a cut, by whoever comes next.
        self.stale = true;
        write_at(&mut self.dev, at? * self.bs, &sb)?;
        self.dev.flush()?;
        self.mark_log(false)?;
        self.dev.flush()?;
        self.stale = false;
        Ok(())
    }
    /// A change is on the disk, in the journal, when it is made.
    fn keep(&mut self) -> Result<()> { if self.log.is_some() { self.awake() } else { self.sync() } }
    fn restart(&mut self) -> bool { self.dev.restart() }
    fn check(&mut self) -> Result<Vec<String>> { self.awake()?; self.verify() }
    fn repair(&mut self) -> Result<Vec<String>> {
        if self.parts.busy() { return Err(FsError::Busy); }
        self.awake()?;
        self.mend_all()
    }
}
