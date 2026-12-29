//! AuraFS — the native file system of AuroraOS.
//!
//! On-disk format (little endian, 4 KiB blocks):
//!
//! ```text
//! block 0            superblock  (magic "AURAFS\0\x01", geometry, counters, CRC-32)
//! block 1            immutable recovery superblock (v3)
//! block 2..          allocation bitmap (1 bit per block; starts at 1 on v1/v2)
//! block b..          inode table (128-byte inodes, 32 per block, each CRC-32 protected)
//! block j..          journal (v2): header block + up to 504 staged blocks
//! block d..          data blocks (file contents and directory records)
//! ```
//!
//! What makes it Aurora's own:
//! * **Spheres instead of rwx bits.** Every inode carries an access sphere:
//!   `Private` (owner only), `Public` (every user may read; the owner edits),
//!   or `System` (read-only for users, writable by the admin). Isolation is
//!   enforced *inside* the file system: listings silently omit what a user
//!   may not see, and path walks stop at private directories of other users.
//! * **Extent-based files.** Six direct extents in the inode plus one
//!   overflow block of 511 extents; the allocator prefers contiguous runs.
//! * **Checksummed metadata.** The superblock and every inode are CRC-32
//!   protected and verified on load.
//! * **Checked contents (v5).** Each block of a file ends in sums over what it holds, whose it is and which writing of
//!   the file it belongs to (`checked.rs`), or in a seal (`sealed.rs`): a damaged block is an error, never wrong data.
//! * **Hashed directory records.** Each entry stores an FNV-1a name hash, so
//!   lookups compare one integer before touching the name.
//! * **Copy-on-write data, journaled metadata (v2/v3).** Replacement file,
//!   directory and overflow blocks are written to previously free space and
//!   flushed before the journal publishes their metadata. Metadata that
//!   cannot fit the journal is rejected before writing; v1 has no journal.
//! * **Search-native.** [`AuraFs::walk`] streams exactly the entries a user
//!   may see, which is what feeds the Universal Directory Search Protocol.
#![no_std]
extern crate alloc;
mod checked;
mod compression;
pub mod cache;
pub mod fde;
pub use compression::Compression;
mod fresh;
mod held;
mod repair;
pub use repair::{LABEL, LABEL_TOP};
mod sealed;
mod sharing;
mod round;
mod salvage;
pub mod touched;
mod upgrade;
#[cfg(test)]
mod tests_checked;
pub use round::{Bad, Round};
pub use salvage::Salvage;
pub use upgrade::Summing;

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

pub const BLOCK: usize = 4096;
pub const MAGIC: [u8; 8] = *b"AURAFS\0\x01";
/// The format of new volumes, and the newest there is: version 3, and what is in files has sums (`checked.rs`). It has a
/// number of its own because a system that does not know those would take the files for damaged, and repair them.
pub const VERSION: u32 = 5;
/// The same without those sums (`upgrade` adds them).
pub const PLAIN_VERSION: u32 = 3;
/// Opt-in copy-on-write inode trees and persistent extent sharing.
pub const SHARED_VERSION: u32 = 4;
/// The oldest format version this build mounts (the newest is `VERSION`). System update manifests
/// carry both, so the boot selector refuses a trial that could not mount the current volumes.
pub const OLDEST_VERSION: u32 = 1;
const RECOVERY_BLOCK: u64 = 1;
pub const JOURNAL_MAGIC: [u8; 8] = *b"AURAJNL1";
/// Max blocks in one journal transaction (header holds 504 targets).
pub const JOURNAL_TX_MAX: usize = 504;
pub const INODE_SIZE: usize = 128;
pub const INODES_PER_BLOCK: usize = BLOCK / INODE_SIZE;
pub const DIRECT: usize = 6;
pub const OVERFLOW_MAX: usize = (BLOCK - 4) / 8;
pub const ROOT: u32 = 1;
pub const ADMIN_UID: u32 = 0;
/// Owner of kernel-held secrets such as the accounts file: never encrypted
/// with a user key (the kernel must read it before anyone signs in).
pub const SYSTEM_UID: u32 = 0xFFFF_FFF0;
pub const NAME_MAX: usize = 255;
/// Free blocks an append that grows a file leaves alone.
const APPEND_LEAVES: u64 = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FsError {
    Io, BadMagic, Corrupt, NotFound, Exists, NotDir, IsDir, NotEmpty, NoSpace, Denied, InvalidName, TooLarge, Busy, Locked,
    /// The volume is mounted read-only.
    ReadOnly,
    /// The operation is not supported on this file system (or across volumes).
    Unsupported,
    /// The owner's disk quota would be exceeded.
    Quota,
    /// There is not enough memory for it now.
    NoMemory,
}

impl FsError {
    pub fn as_str(&self) -> &'static str {
        match self {
            FsError::Io => "device error",
            FsError::BadMagic => "not an AuraFS volume",
            FsError::Corrupt => "damaged: it is not what was written there",
            FsError::NotFound => "no such file or folder",
            FsError::Exists => "already exists",
            FsError::NotDir => "not a folder",
            FsError::IsDir => "is a folder",
            FsError::NotEmpty => "folder is not empty",
            FsError::NoSpace => "volume is full",
            FsError::Denied => "access denied by sphere",
            FsError::InvalidName => "invalid name",
            FsError::TooLarge => "file too large",
            FsError::Busy => "cannot move a folder into itself",
            FsError::Locked => "encrypted and locked: its owner must sign in (or unlock) first",
            FsError::ReadOnly => "the volume is mounted read-only",
            FsError::Unsupported => "not supported on this file system",
            FsError::Quota => "the owner's disk quota is used up",
            FsError::NoMemory => "not enough memory for it now",
        }
    }
}

pub type Result<T> = core::result::Result<T, FsError>;

/// Anything that stores 4 KiB blocks: RAM, an ATA disk, a virtio disk...
pub trait BlockDevice {
    fn block_count(&self) -> u64;
    fn read_block(&mut self, n: u64, buf: &mut [u8]) -> Result<()>;
    fn write_block(&mut self, n: u64, buf: &[u8]) -> Result<()>;
    fn flush(&mut self) -> Result<()> { Ok(()) }
    /// Reads `buf.len() / BLOCK` consecutive blocks from `n`. Devices that can do it in one command override this.
    fn read_blocks(&mut self, n: u64, buf: &mut [u8]) -> Result<()> {
        if buf.len() % BLOCK != 0 || n.checked_add((buf.len() / BLOCK) as u64).is_none_or(|end| end > self.block_count()) { return Err(FsError::Io); }
        for (i, b) in buf.chunks_exact_mut(BLOCK).enumerate() { self.read_block(n + i as u64, b)?; }
        Ok(())
    }
    /// Most blocks one `read_blocks` or `write_run` call should ask for.
    fn max_run(&self) -> usize { 1 }
    /// Writes consecutive blocks from `n`, at most `max_run`. Devices that can do it in one command override this. When it
    /// fails or the power goes, any of them may be written and the others not, as if they had been written one by one.
    fn write_run(&mut self, n: u64, blocks: &[&[u8]]) -> Result<()> {
        if blocks.iter().any(|b| b.len() < BLOCK) || n.checked_add(blocks.len() as u64).is_none_or(|end| end > self.block_count()) { return Err(FsError::Io); }
        for (i, b) in blocks.iter().enumerate() { self.write_block(n + i as u64, b)?; }
        Ok(())
    }
    /// Blocks `n..n + count` will be read next. A cache in front of the device fetches them in as few requests as it can;
    /// whatever goes wrong is said when they are read. Answers how many it took note of, one at least: say the rest when
    /// those have been read.
    fn will_read(&mut self, _n: u64, count: u64) -> u64 { count.max(1) }
    /// Tells the device that blocks `n..n + count` hold nothing any more (ATA TRIM, NVMe deallocate), so a
    /// flash drive can erase them ahead of time. What they read back afterwards is undefined.
    fn discard(&mut self, _n: u64, _count: u64) -> Result<()> { Err(FsError::Unsupported) }
    /// The drive's own health report (SMART), first line the verdict; None if it gives none.
    fn health(&mut self) -> Option<Vec<String>> { None }
    /// `read_blocks` from the device itself, whatever a cache in front of it holds; that stays as it is.
    fn read_from_disk(&mut self, n: u64, buf: &mut [u8]) -> Result<()> { self.read_blocks(n, buf) }
    /// Empties any cache in front of the device (writes are already through); answers the blocks dropped. For
    /// measuring reads from the disk itself.
    fn drop_cache(&mut self) -> usize { 0 }
}

/// Writes `blocks`, whose numbers rise, those beside each other in one request.
fn write_all<'a, D: BlockDevice>(dev: &mut D, blocks: impl Iterator<Item = (u64, &'a [u8])>) -> Result<()> {
    let most = dev.max_run().clamp(1, RUN_MAX);
    let mut blocks = blocks.peekable();
    let mut run: Vec<&[u8]> = Vec::with_capacity(most);
    while let Some((n, b)) = blocks.next() {
        run.clear();
        run.push(b);
        while run.len() < most {
            let Some((_, b)) = blocks.next_if(|p| p.0 == n + run.len() as u64) else { break };
            run.push(b);
        }
        dev.write_run(n, &run)?;
    }
    Ok(())
}
/// Most blocks in one request, whatever the device would take.
const RUN_MAX: usize = 64;

/// In-memory block device (tests, host tools, previews).
#[derive(Clone)]
pub struct RamDisk { pub data: Vec<u8> }

impl RamDisk {
    pub fn new(blocks: usize) -> Self { Self { data: vec![0; blocks * BLOCK] } }
    pub fn from_bytes(data: Vec<u8>) -> Self { Self { data } }
    pub fn into_bytes(self) -> Vec<u8> { self.data }
}

impl BlockDevice for RamDisk {
    fn block_count(&self) -> u64 { (self.data.len() / BLOCK) as u64 }
    fn read_block(&mut self, n: u64, buf: &mut [u8]) -> Result<()> {
        if n >= self.block_count() || buf.len() < BLOCK { return Err(FsError::Io); }
        let o = n as usize * BLOCK;
        buf[..BLOCK].copy_from_slice(&self.data[o..o + BLOCK]);
        Ok(())
    }
    fn write_block(&mut self, n: u64, buf: &[u8]) -> Result<()> {
        if n >= self.block_count() || buf.len() < BLOCK { return Err(FsError::Io); }
        let o = n as usize * BLOCK;
        self.data[o..o + BLOCK].copy_from_slice(&buf[..BLOCK]);
        Ok(())
    }
    fn discard(&mut self, n: u64, count: u64) -> Result<()> {
        let end = n.checked_add(count).filter(|&end| end <= self.block_count()).ok_or(FsError::Io)?;
        let (o, e) = (n as usize * BLOCK, end as usize * BLOCK);
        self.data[o..e].fill(0);
        Ok(())
    }
}

// ------------------------------------------------------------------ helpers

const fn crc_table(poly: u32) -> [u32; 256] {
    let mut t = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 { c = if c & 1 != 0 { poly ^ (c >> 1) } else { c >> 1 }; k += 1; }
        t[i] = c;
        i += 1;
    }
    t
}
static CRC: [u32; 256] = crc_table(0xEDB8_8320);
static CRC_C: [u32; 256] = crc_table(0x82F6_3B78);

pub fn crc32(data: &[u8]) -> u32 {
    let mut c = 0xFFFF_FFFFu32;
    for &b in data { c = CRC[((c ^ b as u32) & 0xFF) as usize] ^ (c >> 8); }
    !c
}

/// The two checksums over the blocks staged in the journal: CRC-32, and CRC-32C.
///
/// CRC-32 alone does not see the metadata: an inode and the superblock end in their own CRC-32, and a CRC run over
/// data followed by that same CRC comes out the same whatever the data is. CRC-32C has another polynomial.
struct JournalSum(u32, u32);
impl JournalSum {
    fn new() -> Self { JournalSum(!0, !0) }
    fn update(&mut self, data: &[u8]) {
        for &b in data {
            self.0 = CRC[((self.0 ^ b as u32) & 0xFF) as usize] ^ (self.0 >> 8);
            self.1 = CRC_C[((self.1 ^ b as u32) & 0xFF) as usize] ^ (self.1 >> 8);
        }
    }
    /// (CRC-32, CRC-32C). The second is never 0, which is what a header written before it existed holds.
    fn finish(&self) -> (u32, u32) { (!self.0, (!self.1).max(1)) }
}

/// FNV-1a, used for directory record hashes.
pub fn name_hash(s: &str) -> u32 {
    let mut h = 0x811C_9DC5u32;
    for b in s.bytes() { h ^= b as u32; h = h.wrapping_mul(0x0100_0193); }
    h
}

fn rd16(b: &[u8], o: usize) -> u16 { u16::from_le_bytes([b[o], b[o + 1]]) }
fn rd32(b: &[u8], o: usize) -> u32 { u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]) }
fn rd64(b: &[u8], o: usize) -> u64 { (rd32(b, o) as u64) | ((rd32(b, o + 4) as u64) << 32) }
fn wr16(b: &mut [u8], o: usize, v: u16) { b[o..o + 2].copy_from_slice(&v.to_le_bytes()); }
fn wr32(b: &mut [u8], o: usize, v: u32) { b[o..o + 4].copy_from_slice(&v.to_le_bytes()); }
fn wr64(b: &mut [u8], o: usize, v: u64) { b[o..o + 8].copy_from_slice(&v.to_le_bytes()); }

// ------------------------------------------------------------------ types

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum NodeKind { Free = 0, File = 1, Dir = 2, App = 3 }

impl NodeKind {
    fn from(v: u8) -> Self { match v { 1 => Self::File, 2 => Self::Dir, 3 => Self::App, _ => Self::Free } }
}

/// Access sphere: Aurora's replacement for permission bits.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Sphere { Private = 0, Public = 1, System = 2 }

impl Sphere {
    fn from(v: u8) -> Self { match v { 1 => Self::Public, 2 => Self::System, _ => Self::Private } }
    pub fn as_str(&self) -> &'static str {
        match self { Sphere::Private => "private", Sphere::Public => "public", Sphere::System => "system" }
    }
}

/// Who is asking. Exactly one account (uid 0) is the admin.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cred { pub uid: u32, pub admin: bool }

impl Cred {
    pub const KERNEL: Cred = Cred { uid: ADMIN_UID, admin: true };
    pub fn user(uid: u32) -> Self { Self { uid, admin: uid == ADMIN_UID } }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Extent { pub start: u32, pub len: u32 }

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Inode {
    pub kind: NodeKind,
    pub sphere: Sphere,
    pub flags: u16,
    pub owner: u32,
    pub size: u64,
    logical_size: u64,
    pub ctime: u64,
    pub mtime: u64,
    pub parent: u32,
    pub extents: Vec<Extent>,
    pub overflow: u32,
    map: u32,
    /// Extra readers and writers beyond the sphere: `(uid, ACL_READ | ACL_WRITE)`.
    pub acl: Vec<(u32, u8)>,
    /// Block holding the access list and extended attributes (0 = none).
    attrs: u32,
    /// With `F_CHECKED`: which writing of the whole file this is, and the sums of its last block.
    stamp: u32,
    sums: u64,
}

impl Inode {
    fn blank(kind: NodeKind, sphere: Sphere, owner: u32, parent: u32, now: u64) -> Self {
        Self { kind, sphere, flags: 0, owner, size: 0, logical_size: 0, ctime: now, mtime: now, parent, extents: Vec::new(), overflow: 0, map: 0,
               acl: Vec::new(), attrs: 0, stamp: 0, sums: 0 }
    }
    /// Where block `number` of its contents is.
    fn block_at(&self, mut number: u64) -> Option<u32> {
        for e in &self.extents {
            if number < u64::from(e.len) { return Some(e.start + number as u32); }
            number -= u64::from(e.len);
        }
        None
    }
    pub fn blocks(&self) -> u64 {
        self.extents.iter().map(|e| e.len as u64).sum::<u64>() + (self.overflow != 0 || self.map != 0) as u64 + (self.attrs != 0) as u64
    }
    /// The rights the access list gives `uid` (0 if none).
    pub fn granted(&self, uid: u32) -> u8 {
        self.acl.iter().find(|(u, _)| *u == uid).map_or(0, |(_, r)| *r)
    }
}

// ------------------------------------------------------------ attributes

/// Access-list right: may read the file, or walk and list the folder.
pub const ACL_READ: u8 = 1;
/// Access-list right: may change the file, or add entries to the folder.
pub const ACL_WRITE: u8 = 2;
/// Most named users one node may list.
pub const ACL_MAX: usize = 32;
pub const XATTR_NAME_MAX: usize = 64;
pub const XATTR_VALUE_MAX: usize = 1024;
/// Names under this prefix are set by the admin only.
pub const XATTR_SYSTEM: &str = "system.";
const QUOTA_PREFIX: &str = "system.quota.";
const ATTR_MAGIC: [u8; 4] = *b"AXA1";

/// One node's access list and extended attributes, as stored in its
/// attribute block: magic, entry counts, the entries, then a CRC-32.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Attrs { pub acl: Vec<(u32, u8)>, pub xattrs: Vec<(String, Vec<u8>)> }

impl Attrs {
    pub fn is_empty(&self) -> bool { self.acl.is_empty() && self.xattrs.is_empty() }

    fn encode(&self) -> Result<Vec<u8>> {
        let mut b = vec![0u8; BLOCK];
        b[0..4].copy_from_slice(&ATTR_MAGIC);
        wr16(&mut b, 4, self.acl.len() as u16);
        wr16(&mut b, 6, self.xattrs.len() as u16);
        let mut o = 8;
        let mut put = |b: &mut [u8], bytes: &[u8]| -> Result<()> {
            if o + bytes.len() > BLOCK - 4 { return Err(FsError::TooLarge); }
            b[o..o + bytes.len()].copy_from_slice(bytes);
            o += bytes.len();
            Ok(())
        };
        for (uid, r) in &self.acl { put(&mut b, &uid.to_le_bytes())?; put(&mut b, &[*r])?; }
        for (k, v) in &self.xattrs {
            put(&mut b, &[k.len() as u8])?;
            put(&mut b, k.as_bytes())?;
            put(&mut b, &(v.len() as u16).to_le_bytes())?;
            put(&mut b, v)?;
        }
        let c = crc32(&b[..BLOCK - 4]);
        wr32(&mut b, BLOCK - 4, c);
        Ok(b)
    }

    fn decode(b: &[u8]) -> Result<Self> {
        if b[0..4] != ATTR_MAGIC || rd32(b, BLOCK - 4) != crc32(&b[..BLOCK - 4]) { return Err(FsError::Corrupt); }
        let (na, nx) = (rd16(b, 4) as usize, rd16(b, 6) as usize);
        if na > ACL_MAX { return Err(FsError::Corrupt); }
        let mut o = 8;
        let mut take = |n: usize| -> Result<&[u8]> {
            if o + n > BLOCK - 4 { return Err(FsError::Corrupt); }
            o += n;
            Ok(&b[o - n..o])
        };
        let mut a = Attrs::default();
        for _ in 0..na {
            let e = take(5)?;
            if e[4] == 0 || e[4] & !(ACL_READ | ACL_WRITE) != 0 { return Err(FsError::Corrupt); }
            a.acl.push((rd32(e, 0), e[4]));
        }
        for _ in 0..nx {
            let kl = take(1)?[0] as usize;
            let k = core::str::from_utf8(take(kl)?).map_err(|_| FsError::Corrupt)?.to_string();
            let vl = rd16(take(2)?, 0) as usize;
            let v = take(vl)?.to_vec();
            a.xattrs.push((k, v));
        }
        Ok(a)
    }
}

/// What happened to a node, for change notification.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChangeKind { Create = 1, Modify = 2, Remove = 3, MovedFrom = 4, MovedTo = 5, Attrib = 6 }

/// One published change. `node` is the node as it was (for a removal) or
/// is now, without its extents, so a watcher's access can be checked even
/// after the node is gone. `label` snapshots its effective MAC level, including
/// ancestors, while the pathname and attributes still exist. `readers` holds
/// the non-admins permitted to walk and read the entire path then (None means
/// everyone). `cookie` pairs the two halves of a move.
#[derive(Clone, Debug)]
pub struct Change { pub kind: ChangeKind, pub path: String, pub node: Inode, pub cookie: u32, pub label: u8, pub readers: Option<Vec<u32>> }

/// Most changes kept between two `take_changes` calls; older ones are
/// dropped and `take_changes` reports the loss.
pub const CHANGES_MAX: usize = 4096;

fn valid_xattr_name(n: &str) -> bool {
    !n.is_empty() && n.len() <= XATTR_NAME_MAX && n.bytes().all(|b| b.is_ascii_graphic())
}

#[derive(Clone, Debug)]
pub struct DirEntry { pub ino: u32, pub kind: NodeKind, pub name: String }

/// One row of a listing, already filtered for the caller.
#[derive(Clone, Debug)]
pub struct Listing {
    pub name: String,
    pub ino: u32,
    pub kind: NodeKind,
    pub sphere: Sphere,
    pub owner: u32,
    pub size: u64,
    pub mtime: u64,
    /// It has an access list or tags of its own.
    pub attrs: bool,
}

#[derive(Clone, Debug)]
pub struct Stat {
    pub ino: u32,
    pub kind: NodeKind,
    pub sphere: Sphere,
    pub owner: u32,
    pub size: u64,
    pub blocks: u64,
    pub extents: usize,
    pub ctime: u64,
    pub mtime: u64,
}

#[derive(Clone, Debug)]
pub struct Usage { pub blocks: u64, pub free_blocks: u64, pub inodes: u32, pub free_inodes: u32 }

#[derive(Clone, Debug, PartialEq)]
struct Super {
    total: u64,
    inode_count: u32,
    bitmap_start: u32,
    bitmap_blocks: u32,
    itable_start: u32,
    itable_blocks: u32,
    data_start: u32,
    root: u32,
    free_blocks: u32,
    free_inodes: u32,
    mounts: u32,
    created: u64,
    label: [u8; 32],
    serial: u64,
    state: u32,
    journal_start: u32,
    journal_blocks: u32,
    journal_seq: u64,
    replays: u32,
    version: u32,
    compression: Compression,
    /// Encrypted files are written sealed block by block (`F_CHUNKED`). A kernel from before that form cannot read
    /// them, so of volumes of version 3 only those made with it, or upgraded by the admin, use it. Version 5 has it.
    chunked: bool,
}

impl Super {
    fn encode(&self) -> Vec<u8> {
        let mut b = vec![0u8; BLOCK];
        b[0..8].copy_from_slice(&MAGIC);
        wr32(&mut b, 8, self.version);
        wr32(&mut b, 12, BLOCK as u32);
        wr64(&mut b, 16, self.total);
        wr32(&mut b, 24, self.inode_count);
        wr32(&mut b, 28, self.bitmap_start);
        wr32(&mut b, 32, self.bitmap_blocks);
        wr32(&mut b, 36, self.itable_start);
        wr32(&mut b, 40, self.itable_blocks);
        wr32(&mut b, 44, self.data_start);
        wr32(&mut b, 48, self.root);
        wr32(&mut b, 52, self.free_blocks);
        wr32(&mut b, 56, self.free_inodes);
        wr32(&mut b, 60, self.mounts);
        wr64(&mut b, 64, self.created);
        b[72..104].copy_from_slice(&self.label);
        wr64(&mut b, 104, self.serial);
        wr32(&mut b, 112, self.state);
        wr32(&mut b, 116, self.journal_start);
        wr32(&mut b, 120, self.journal_blocks);
        wr64(&mut b, 124, self.journal_seq);
        wr32(&mut b, 132, self.replays);
        b[136] = self.compression as u8;
        b[137] = self.chunked as u8;
        let c = crc32(&b[..508]);
        wr32(&mut b, 508, c);
        b
    }
    fn decode(b: &[u8]) -> Result<Self> {
        if b[0..8] != MAGIC { return Err(FsError::BadMagic); }
        if rd32(b, 508) != crc32(&b[..508]) { return Err(FsError::Corrupt); }
        let version = rd32(b, 8);
        if !(OLDEST_VERSION..=VERSION).contains(&version) || rd32(b, 12) != BLOCK as u32 { return Err(FsError::BadMagic); }
        let v2 = version >= 2;
        let mut label = [0u8; 32];
        label.copy_from_slice(&b[72..104]);
        Ok(Self {
            total: rd64(b, 16), inode_count: rd32(b, 24), bitmap_start: rd32(b, 28), bitmap_blocks: rd32(b, 32),
            itable_start: rd32(b, 36), itable_blocks: rd32(b, 40), data_start: rd32(b, 44), root: rd32(b, 48),
            free_blocks: rd32(b, 52), free_inodes: rd32(b, 56), mounts: rd32(b, 60), created: rd64(b, 64),
            label, serial: rd64(b, 104), state: rd32(b, 112),
            journal_start: if v2 { rd32(b, 116) } else { 0 }, journal_blocks: if v2 { rd32(b, 120) } else { 0 },
            journal_seq: if v2 { rd64(b, 124) } else { 0 }, replays: if v2 { rd32(b, 132) } else { 0 }, version,
            compression: if version >= 3 { Compression::from_byte(b[136])? } else { Compression::None },
            chunked: version == VERSION || version == PLAIN_VERSION && b[137] & 1 != 0,
        })
    }

    fn validate_layout(&self, device_blocks: u64) -> Result<()> {
        let bitmap_end = u64::from(self.bitmap_start) + u64::from(self.bitmap_blocks);
        let itable_end = u64::from(self.itable_start) + if self.version == SHARED_VERSION { 0 } else { u64::from(self.itable_blocks) };
        let journal_end = u64::from(self.journal_start) + u64::from(self.journal_blocks);
        if self.total < 64 || self.total > device_blocks || self.root != ROOT
            || self.inode_count <= ROOT || self.inode_count > 65_536
            || self.bitmap_start == 0 || bitmap_end > u64::from(self.itable_start)
            || self.total.div_ceil((BLOCK * 8) as u64) != u64::from(self.bitmap_blocks)
            || self.bitmap_blocks > u32::MAX / (BLOCK as u32 * 8)
            || self.inode_count.div_ceil(INODES_PER_BLOCK as u32) != self.itable_blocks
            || itable_end > u64::from(self.data_start) || u64::from(self.data_start) >= self.total
            || (self.version >= 3 && self.bitmap_start <= RECOVERY_BLOCK as u32)
            || (self.version >= 2 && (self.journal_blocks < 2 || self.journal_blocks as usize > JOURNAL_TX_MAX + 1
                || u64::from(self.journal_start) < itable_end || journal_end > u64::from(self.data_start)))
        { return Err(FsError::Corrupt); }
        if self.version == SHARED_VERSION && (itable_end != journal_end - u64::from(self.journal_blocks)
            || sharing::Geometry::new(journal_end as u32, self.total)?.end != self.data_start) {
            return Err(FsError::Corrupt);
        }
        Ok(())
    }

    fn same_layout(&self, other: &Self) -> bool {
        // (Those two have everything in the same place: an upgrade may have been cut short.)
        let of = |s: &Self| if s.version == VERSION { PLAIN_VERSION } else { s.version };
        self.total == other.total && self.inode_count == other.inode_count
            && self.bitmap_start == other.bitmap_start && self.bitmap_blocks == other.bitmap_blocks
            && self.itable_start == other.itable_start && self.itable_blocks == other.itable_blocks
            && self.journal_start == other.journal_start && self.journal_blocks == other.journal_blocks
            && self.data_start == other.data_start && of(self) == of(other) && self.root == other.root
            && self.compression == other.compression
    }
}

/// Replays a committed journal transaction. Returns true if one was applied.
fn replay<D: BlockDevice>(dev: &mut D, layout: &Super) -> Result<bool> {
    let js = u64::from(layout.journal_start);
    let mut h = vec![0u8; BLOCK];
    dev.read_block(js, &mut h)?;
    if h[0..8] != JOURNAL_MAGIC || rd32(&h, 4092) != crc32(&h[..4092]) || rd32(&h, 20) != 1 { return Ok(false); }
    let count = rd32(&h, 16) as usize;
    if count == 0 || count >= layout.journal_blocks as usize { return Err(FsError::Corrupt); }
    let mut blocks = Vec::with_capacity(count);
    let mut crc = JournalSum::new();
    for i in 0..count {
        let mut d = vec![0u8; BLOCK];
        dev.read_block(js + 1 + i as u64, &mut d)?;
        crc.update(&d);
        blocks.push(d);
    }
    // Not what the header was written for: old state stands.
    let (a, b) = crc.finish();
    if a != rd32(&h, 24) || ![0, b].contains(&rd32(&h, 28)) { return Ok(false); }
    let mut destinations = alloc::collections::BTreeSet::new();
    let shared = if layout.version == SHARED_VERSION {
        Some(sharing::Geometry::new(layout.journal_start + layout.journal_blocks, layout.total)?)
    } else { None };
    for (i, d) in blocks.iter().enumerate() {
        let dst = rd64(&h, 32 + i * 8);
        if dst >= layout.total || (js..js + u64::from(layout.journal_blocks)).contains(&dst)
            || (layout.version >= 3 && dst == RECOVERY_BLOCK)
            || !destinations.insert(dst)
            || (dst == 0 && !layout.same_layout(&Super::decode(d)?))
            || shared.as_ref().is_some_and(|g| dst != 0
                && !(u64::from(layout.bitmap_start)..u64::from(layout.bitmap_start) + u64::from(layout.bitmap_blocks)).contains(&dst)
                && !g.journal_target(dst))
        { return Err(FsError::Corrupt); }
    }
    for (i, d) in blocks.iter().enumerate() { dev.write_block(rd64(&h, 32 + i * 8), d)?; }
    dev.flush()?;
    wr32(&mut h, 20, 0);
    let c = crc32(&h[..4092]);
    wr32(&mut h, 4092, c);
    dev.write_block(js, &h)?;
    dev.flush()?;
    Ok(true)
}

/// True if a block looks like an AuraFS superblock.
pub fn probe(block0: &[u8]) -> bool { block0.len() >= 8 && block0[0..8] == MAGIC }

/// Checks whether block 1 contains a valid recovery superblock (v3 or newer).
pub fn probe_recovery(block1: &[u8], device_blocks: u64) -> bool {
    block1.len() >= BLOCK && Super::decode(block1)
        .is_ok_and(|s| s.version >= 3 && s.validate_layout(device_blocks).is_ok())
}

// ------------------------------------------------------------------ paths

/// Joins `path` onto `cwd` and resolves `.` and `..`. Always absolute.
/// Size of the plaintext (encrypted files carry a nonce and a tag).
/// The longest file that is read as a whole, into memory; longer ones only in parts (`hold`).
pub const WHOLE_MAX: u64 = 32 << 20;
/// The key of one person's files; and while it is being changed (`AuraFs::rekey_begin`) the one before, which some files
/// have still.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Keys { pub now: [u8; 32], pub before: Option<[u8; 32]> }
impl From<[u8; 32]> for Keys { fn from(now: [u8; 32]) -> Keys { Keys { now, before: None } } }
/// (Keys are not to be shown, not even in an error.)
impl core::fmt::Debug for Keys { fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result { f.write_str(if self.before.is_some() { "Keys(2)" } else { "Keys(1)" }) } }

/// Room for `size` bytes, a number from the disk. (As they are stored, sealed ones are a little longer.)
fn room_for(size: u64) -> Result<Vec<u8>> {
    if size > WHOLE_MAX + WHOLE_MAX / 64 { return Err(FsError::TooLarge); }
    let mut v = Vec::new();
    v.try_reserve_exact(size as usize).map_err(|_| FsError::NoMemory)?;
    Ok(v)
}

fn plain_size(n: &Inode) -> u64 {
    if n.flags & F_COMPRESSED != 0 { n.logical_size }
    else if n.flags & F_CHUNKED != 0 { sealed::plain_len(n.size).unwrap_or(0) }
    else if n.flags & F_ENCRYPTED != 0 { n.size.saturating_sub(aurora_crypto::aead::OVERHEAD as u64) }
    else { sumless(n) }
}
/// How long the contents are as they are stored (packed, if they are), without their sums.
fn sumless(n: &Inode) -> u64 { if n.flags & F_CHECKED != 0 { checked::plain_len(n.size).unwrap_or(0) } else { n.size } }

pub fn normalize(cwd: &str, path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    let full: String = if path.starts_with('/') { path.to_string() } else {
        let mut s = cwd.to_string(); s.push('/'); s.push_str(path); s
    };
    for p in full.split('/') {
        match p {
            "" | "." => {}
            ".." => { parts.pop(); }
            x => parts.push(x),
        }
    }
    if parts.is_empty() { return String::from("/"); }
    let mut out = String::new();
    for p in parts { out.push('/'); out.push_str(p); }
    out
}

/// Splits an absolute path into (parent, name).
pub fn split(path: &str) -> (String, String) {
    let p = normalize("/", path);
    match p.rfind('/') {
        Some(0) => (String::from("/"), p[1..].to_string()),
        Some(i) => (p[..i].to_string(), p[i + 1..].to_string()),
        None => (String::from("/"), p),
    }
}

fn valid_name(n: &str) -> bool {
    !n.is_empty() && n.len() <= NAME_MAX && n != "." && n != ".." && !n.contains('/') && !n.contains('\0')
}

/// A name for something new. Without control characters: a line break in a name could make one entry look like two in
/// a listing, and a request look like more than it is. (Names that have them already can be opened and renamed.)
fn new_name(n: &str) -> bool { valid_name(n) && !n.chars().any(char::is_control) }

// ------------------------------------------------------------------ volume

// Mount incarnations are unique even for the same on-disk image. The counter
// never wraps back to an identity that may belong to a live move.
static NEXT_MOVE_INCARNATION: AtomicU64 = AtomicU64::new(1);
fn new_move_incarnation() -> Option<u64> {
    NEXT_MOVE_INCARNATION.try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1)).ok()
}

pub struct AuraFs<D: BlockDevice> {
    dev: D,
    sb: Super,
    bitmap: Vec<u8>,
    /// The allocation map last published on disk. A block retired by the
    /// current edit is not available until the metadata switch commits.
    committed_bitmap: Vec<u8>,
    /// As it is on the disk, once it is there.
    committed_sb: Option<Super>,
    bitmap_dirty: BTreeSet<usize>,
    itable: Vec<u8>,
    ovf: BTreeMap<u32, Vec<Extent>>,
    /// Attribute blocks, by block number (loaded at mount, like `ovf`).
    attr_map: BTreeMap<u32, Attrs>,
    sharing: Option<sharing::State>,
    /// Files held open, by number.
    holds: BTreeMap<u32, held::Held>,
    /// Files being written in parts, by number.
    fresh: BTreeMap<u32, fresh::Fresh>,
    /// The blocks kept for both kinds.
    kept: held::Marks,
    last_hold: u32,
    clock: u64,
    /// Blocks written by the current operation, not yet on disk.
    pending: BTreeMap<u64, Vec<u8>>,
    /// A failed write or barrier may leave a live journal. Never reuse it
    /// until a fresh mount has recovered the on-disk state.
    io_failed: bool,
    /// Process-local mutation proof, not an on-disk timestamp or journal number.
    move_incarnation: Option<u64>,
    move_epoch: Option<u64>,
    /// What the newest changes were about.
    touched: touched::Touched,
    /// Inside `touching`: whether all that was changed so far is known.
    known: Option<bool>,
    stats: JournalStats,
    /// Unlocked file keys, by owner uid (cleared on sign-out).
    keys: BTreeMap<u32, Keys>,
    /// Owners whose Private files must be stored encrypted.
    sealed: alloc::collections::BTreeSet<u32>,
    /// Change log for watchers: `None` until `track_changes(true)`.
    changes: Option<Vec<Change>>,
    /// Changes made by the current edit, published only if it commits.
    edit_changes: Vec<Change>,
    changes_lost: bool,
    move_cookie: u32,
    /// Damage (`repair`): inodes that nothing may use until a repair, and why; blocks of the table that the disk did not
    /// give; what the mount found.
    hurt: BTreeMap<u32, u8>,
    unread: BTreeSet<usize>,
    found: Vec<String>,
    /// A check (false: nothing is written) or a repair is going on. And what repairs gave to the administrator.
    mending: Option<bool>,
    given: Vec<u32>,
    /// Blocks of the tables that the disk does not give.
    dead: usize,
    /// How many files got a stamp (`checked.rs`) since the mount, and how many wrong bits in files were put right.
    stamps: u32,
    healed: u32,
}

/// Inode flag: the content is `XChaCha20-Poly1305(owner key, aad = ino, owner)`.
pub const F_ENCRYPTED: u16 = 1;
const F_COMPRESSED: u16 = 2;
/// With `F_ENCRYPTED`: each block is sealed by itself (`sealed.rs`), not the file as one.
const F_CHUNKED: u16 = 4;
/// Without `F_ENCRYPTED`: each block ends in its sums (`checked.rs`).
const F_CHECKED: u16 = 8;
/// All that say how contents are stored.
const F_FORM: u16 = F_ENCRYPTED | F_COMPRESSED | F_CHUNKED | F_CHECKED;

/// Encryption-at-rest summary for `disk` / `vault`.
#[derive(Clone, Copy, Debug, Default)]
pub struct CryptoStats { pub encrypted: u32, pub private_plain: u32, pub unlocked: usize, pub owners: usize }

/// Journal counters since mount.
#[derive(Clone, Copy, Debug, Default)]
pub struct JournalStats { pub transactions: u64, pub blocks: u64, pub unjournaled: u64, pub replayed: u32 }

/// Result of [`AuraFs::check`].
#[derive(Clone, Debug, Default)]
pub struct CheckReport { pub dirs: u32, pub files: u32, pub blocks_used: u64, pub errors: Vec<String> }

impl<D: BlockDevice> AuraFs<D> {
    /// Writes a fresh, empty AuraFS volume onto `dev`.
    pub fn format(dev: D, label: &str, now: u64, serial: u64) -> Result<Self> {
        Self::format_with_compression(dev, label, now, serial, Compression::None)
    }

    pub fn format_with_compression(dev: D, label: &str, now: u64, serial: u64, compression: Compression) -> Result<Self> {
        Self::format_version(dev, label, now, serial, compression, VERSION)
    }

    /// Formats an opt-in v4 volume with snapshots and whole-file reflinks.
    pub fn format_shared(dev: D, label: &str, now: u64, serial: u64, compression: Compression) -> Result<Self> {
        Self::format_version(dev, label, now, serial, compression, SHARED_VERSION)
    }

    /// Formats a volume of version 3, for systems from before there were sums over what is in files.
    pub fn format_plain(dev: D, label: &str, now: u64, serial: u64, compression: Compression) -> Result<Self> {
        Self::format_version(dev, label, now, serial, compression, PLAIN_VERSION)
    }

    fn format_version(mut dev: D, label: &str, now: u64, serial: u64, compression: Compression, version: u32) -> Result<Self> {
        let total = dev.block_count();
        if total < 64 { return Err(FsError::NoSpace); }
        if total.div_ceil((BLOCK * 8) as u64) > u64::from(u32::MAX / (BLOCK as u32 * 8)) {
            return Err(FsError::NoSpace);
        }
        let inode_count = (((total / 8).clamp(256, 65_536) as u32) + 31) / 32 * 32;
        let bitmap_blocks = ((total as usize + BLOCK * 8 - 1) / (BLOCK * 8)) as u32;
        let itable_blocks = inode_count / INODES_PER_BLOCK as u32;
        let bitmap_start = RECOVERY_BLOCK as u32 + 1;
        let itable_start = bitmap_start + bitmap_blocks;
        let journal_start = itable_start + if version == SHARED_VERSION { 0 } else { itable_blocks };
        let journal_blocks = ((total / 32).clamp(16, JOURNAL_TX_MAX as u64 + 1)) as u32;
        let after_journal = journal_start + journal_blocks;
        let sharing = if version == SHARED_VERSION {
            Some(sharing::State::new(sharing::Geometry::new(after_journal, total)?))
        } else { None };
        let data_start = sharing.as_ref().map_or(after_journal, |s| s.geometry.end);
        let mut lb = [0u8; 32];
        for (i, b) in label.bytes().take(32).enumerate() { lb[i] = b; }
        let sb = Super {
            total, inode_count, bitmap_start, bitmap_blocks, itable_start, itable_blocks, data_start, root: ROOT,
            free_blocks: (total as u32).saturating_sub(data_start), free_inodes: inode_count - 2,
            mounts: 1, created: now, label: lb, serial, state: 1,
            journal_start, journal_blocks, journal_seq: 0, replays: 0, version, compression, chunked: [PLAIN_VERSION, VERSION].contains(&version),
        };
        sb.validate_layout(total)?;
        let zero = vec![0u8; BLOCK];
        for b in 0..u64::from(after_journal) { dev.write_block(b, &zero)?; }
        if let Some(s) = &sharing { s.geometry.initialize(&mut dev)?; }
        let mut fs = Self {
            dev, bitmap: vec![0u8; bitmap_blocks as usize * BLOCK], committed_bitmap: vec![0u8; bitmap_blocks as usize * BLOCK], committed_sb: None, bitmap_dirty: BTreeSet::new(),
            itable: vec![0u8; itable_blocks as usize * BLOCK], ovf: BTreeMap::new(), attr_map: BTreeMap::new(), sb, clock: now, sharing, holds: BTreeMap::new(), fresh: BTreeMap::new(), kept: held::Marks::default(), last_hold: 0,
            pending: BTreeMap::new(), io_failed: false, move_incarnation: new_move_incarnation(), move_epoch: Some(0), touched: touched::Touched::new(false), known: None, stats: JournalStats::default(), keys: BTreeMap::new(), sealed: Default::default(),
            changes: None, edit_changes: Vec::new(), changes_lost: false, move_cookie: 0,
            hurt: BTreeMap::new(), unread: BTreeSet::new(), found: Vec::new(), mending: None, given: Vec::new(), dead: 0, stamps: 0, healed: 0,
        };
        for b in 0..data_start { fs.set_bit(b, true); }
        // Blocks past the end of the device are never allocatable.
        for b in total as u32..(bitmap_blocks * BLOCK as u32 * 8) { fs.set_bit(b, true); }
        let root = Inode::blank(NodeKind::Dir, Sphere::System, ADMIN_UID, ROOT, now);
        fs.put_inode(ROOT, &root)?;
        fs.commit()?;
        fs.dev.write_block(RECOVERY_BLOCK, &fs.sb.encode())?;
        fs.dev.flush()?;
        Ok(fs)
    }

    /// Mounts an existing volume, verifying checksums. Files and folders that are damaged are set apart (`repair`).
    pub fn mount(mut dev: D, now: u64) -> Result<Self> {
        let mut b = vec![0u8; BLOCK];
        let primary = dev.read_block(0, &mut b).and_then(|()| Super::decode(&b))
            .and_then(|sb| { sb.validate_layout(dev.block_count())?; Ok(sb) });
        let first = match primary {
            Ok(sb) => sb,
            Err(e) => {
                dev.read_block(RECOVERY_BLOCK, &mut b).map_err(|_| e)?;
                if !probe_recovery(&b, dev.block_count()) { return Err(e); }
                Super::decode(&b)?
            }
        };
        let replayed = if first.journal_blocks > 0 { replay(&mut dev, &first)? } else { false };
        if replayed { dev.read_block(0, &mut b)?; }
        let mut sb = Super::decode(&b)?;
        if replayed { sb.replays += 1; }
        let mut bitmap = vec![0u8; sb.bitmap_blocks as usize * BLOCK];
        let itable = vec![0u8; sb.itable_blocks as usize * BLOCK];
        let sharing = if sb.version == SHARED_VERSION {
            for i in 0..sb.bitmap_blocks as usize {
                dev.read_block(sb.bitmap_start as u64 + i as u64, &mut bitmap[i * BLOCK..(i + 1) * BLOCK])?;
            }
            Some(sharing::State::new(sharing::Geometry::new(sb.journal_start + sb.journal_blocks, sb.total)?))
        } else { None };
        sb.mounts += 1;
        let mut fs = Self { dev, committed_sb: None, sb, committed_bitmap: bitmap.clone(), bitmap, bitmap_dirty: BTreeSet::new(), itable, ovf: BTreeMap::new(), attr_map: BTreeMap::new(), clock: now, sharing, holds: BTreeMap::new(), fresh: BTreeMap::new(), kept: held::Marks::default(), last_hold: 0,
                            pending: BTreeMap::new(), io_failed: false, move_incarnation: new_move_incarnation(), move_epoch: Some(0), touched: touched::Touched::new(false), known: None, stats: JournalStats { replayed: replayed as u32, ..Default::default() },
                            keys: BTreeMap::new(), sealed: Default::default(),
                            changes: None, edit_changes: Vec::new(), changes_lost: false, move_cookie: 0,
                            hurt: BTreeMap::new(), unread: BTreeSet::new(), found: Vec::new(), mending: None, given: Vec::new(), dead: 0, stamps: 0, healed: 0 };
        if fs.sharing.is_some() {
            fs.load_shared()?;
            fs.validate_shared()?;
            fs.sb.free_blocks = fs.count_free_blocks();
            fs.sb.free_inodes = fs.count_free_inodes();
        } else {
            fs.read_tables();
            fs.survey()?;
        }
        if fs.inode(ROOT)?.kind != NodeKind::Dir { return Err(FsError::Corrupt); }
        fs.commit()?;
        Ok(fs)
    }

    pub fn into_device(self) -> D { self.dev }
    /// A raw mutable device borrow may write outside the journal. Invalidate
    /// earlier move proofs before exposing it. As with the filesystem itself,
    /// the caller must not retain independently writable aliases to the device.
    pub fn device(&mut self) -> &mut D { self.mark_move_mutation(); &mut self.dev }
    /// The device, for what changes nothing that is stored on it: its health, its cache, writing out what it has, or
    /// starting it again.
    pub fn device_as_it_is(&mut self) -> &mut D { &mut self.dev }

    /// Identifies the mounted volume and its mutation revision for guarded
    /// copy/move operations. None means a journal/device failure or exhausted
    /// counter prevents us from proving continuity. Ordinary reads and a clean
    /// successful sync do not advance this token. Unrelated edits may advance it.
    pub fn move_revision(&self) -> Option<(u64, u64)> {
        if self.io_failed { return None; }
        Some((self.move_incarnation?, self.move_epoch?))
    }

    /// Process-local identity of this mount, independent of the mutation
    /// epoch and I/O health. Use only to identify the owner of in-memory
    /// staging handles; publishing data still requires a valid revision.
    pub fn move_incarnation(&self) -> Option<u64> { self.move_incarnation }

    /// Whether nothing was changed since `revision` (of `move_revision`) at `path`, in it or above it. False too if that
    /// cannot be told.
    pub fn untouched_since(&self, revision: (u64, u64), path: &str) -> bool {
        self.move_revision().is_some_and(|(mount, now)| mount == revision.0 && self.touched.untouched(revision.1, now, path))
    }

    /// Whatever `op` changes, it is about `paths` and what is in them, and nothing else.
    fn touching<T>(&mut self, paths: &[&str], op: impl FnOnce(&mut Self) -> T) -> T {
        if let Some(known) = self.known {
            // Of the one around this one it is known what it is about.
            self.known = Some(known && paths.is_empty());
            return op(self);
        }
        let before = self.move_epoch;
        self.known = Some(true);
        let r = op(self);
        if let (Some(true), Some(from), Some(to)) = (self.known.take(), before, self.move_epoch) { self.touched.note(from, to, paths); }
        r
    }

    fn mark_move_mutation(&mut self) {
        if self.mending != Some(false) { self.move_epoch = self.move_epoch.and_then(|n| n.checked_add(1)); }
    }

    fn move_io_result<T>(&mut self, result: Result<T>) -> Result<T> {
        if matches!(&result, Err(FsError::Io)) { self.move_epoch = None; }
        result
    }
    pub fn device_ref(&self) -> &D { &self.dev }
    pub fn set_clock(&mut self, now: u64) { self.clock = now; }
    pub fn mounts(&self) -> u32 { self.sb.mounts }
    pub fn created(&self) -> u64 { self.sb.created }
    pub fn serial(&self) -> u64 { self.sb.serial }
    pub fn label(&self) -> String {
        let n = self.sb.label.iter().position(|&b| b == 0).unwrap_or(32);
        String::from_utf8_lossy(&self.sb.label[..n]).into_owned()
    }
    pub fn usage(&self) -> Usage {
        Usage { blocks: self.sb.total, free_blocks: self.count_free_blocks() as u64, inodes: self.sb.inode_count, free_inodes: self.count_free_inodes() }
    }

    // ---- bitmap
    fn bit(&self, b: u32) -> bool { self.bitmap[b as usize / 8] & (1 << (b % 8)) != 0 }
    fn committed_bit(&self, b: u32) -> bool { self.committed_bitmap[b as usize / 8] & (1 << (b % 8)) != 0 }
    fn available(&self, b: u32) -> bool { !self.bit(b) && !self.committed_bit(b) && !self.is_kept(b) }
    fn set_bit(&mut self, b: u32, v: bool) {
        if self.bit(b) == v { return; }
        self.mark_move_mutation();
        if self.sharing.is_some() && b >= self.sb.data_start && u64::from(b) < self.sb.total {
            if v { self.sb.free_blocks -= 1; } else { self.sb.free_blocks += 1; }
        }
        let i = b as usize / 8;
        if v { self.bitmap[i] |= 1 << (b % 8); } else { self.bitmap[i] &= !(1 << (b % 8)); }
        self.bitmap_dirty.insert(i / BLOCK);
    }
    fn count_free_blocks(&self) -> u32 {
        // Every commit asks: whole bytes at a time, single bits only at the two ends.
        let (start, end) = (self.sb.data_start, self.sb.total as u32);
        let (a, z) = (start.next_multiple_of(8).min(end), end / 8 * 8);
        if a >= z { return (start..end).filter(|&b| !self.bit(b)).count() as u32; }
        let ends = (start..a).chain(z..end).filter(|&b| !self.bit(b)).count() as u32;
        ends + self.bitmap[a as usize / 8..z as usize / 8].iter().map(|x| x.count_zeros()).sum::<u32>()
    }
    fn count_free_inodes(&self) -> u32 {
        (2..self.sb.inode_count).filter(|&i| self.itable[i as usize * INODE_SIZE] == 0).count() as u32
    }

    /// Allocates `n` blocks, preferring the longest contiguous runs.
    fn alloc_blocks(&mut self, n: u32) -> Result<Vec<Extent>> {
        let out = self.find_blocks(n)?;
        for e in &out { for b in e.start..e.start + e.len { self.set_bit(b, true); } }
        Ok(out)
    }

    fn find_blocks(&self, n: u32) -> Result<Vec<Extent>> {
        if n == 0 { return Ok(Vec::new()); }
        let mut runs: Vec<Extent> = Vec::new();
        let mut b = self.sb.data_start;
        let end = self.sb.total as u32;
        while b < end {
            // Those in use, 64 at a time.
            if b % 64 == 0 && held::word(&self.bitmap, b / 64) == u64::MAX { b = b.saturating_add(64); continue; }
            if !self.available(b) { b += 1; continue; }
            let s = b;
            while b < end && self.available(b) { b += 1; }
            runs.push(Extent { start: s, len: b - s });
        }
        if runs.iter().map(|r| r.len as u64).sum::<u64>() < n as u64 { return Err(FsError::NoSpace); }
        // A single run that fits wins (best fit); otherwise take largest first.
        let mut out = Vec::new();
        if let Some(r) = runs.iter().filter(|r| r.len >= n).min_by_key(|r| r.len) {
            out.push(Extent { start: r.start, len: n });
        } else {
            runs.sort_by(|a, b| b.len.cmp(&a.len));
            let mut left = n;
            for r in runs {
                if left == 0 { break; }
                let take = r.len.min(left);
                out.push(Extent { start: r.start, len: take });
                left -= take;
            }
        }
        Ok(out)
    }

    fn free_extents(&mut self, ex: &[Extent]) {
        for e in ex { for b in e.start..e.start + e.len {
            self.set_bit(b, false);
            self.pending.remove(&u64::from(b));
        } }
    }

    /// A pre-commit error must not leave unpublished directory/inode changes
    /// that a later sync could accidentally publish. Device failures during
    /// commit are different: the outcome may be uncertain, so require remount.
    /// An edit of what is at `paths`, or in them.
    fn edit_at<T>(&mut self, paths: &[&str], op: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> { self.touching(paths, |fs| fs.edit(op)) }
    fn edit<T>(&mut self, op: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        if self.io_failed { return Err(FsError::Io); }
        self.mark_move_mutation();
        self.edit_changes.clear();
        match op(self).and_then(|v| {
            if !self.pending.is_empty() || self.sharing.as_ref().is_some_and(|s| !s.dirty_inodes.is_empty()) { self.commit()?; }
            Ok(v)
        }) {
            Ok(v) => { self.publish_changes(); Ok(v) }
            Err(e) => {
                self.edit_changes.clear();
                if !self.io_failed && (!self.bitmap_dirty.is_empty() || !self.pending.is_empty()
                    || self.sharing.as_ref().is_some_and(|s| !s.dirty_inodes.is_empty())) {
                    let restored = self.discard_edit();
                    if restored.is_err() { self.io_failed = true; return Err(FsError::Io); }
                }
                self.move_io_result(Err(e))
            }
        }
    }

    fn discard_edit(&mut self) -> Result<()> {
        if self.sharing.is_some() {
            self.pending.clear();
            for i in core::mem::take(&mut self.bitmap_dirty) {
                let r = i * BLOCK..(i + 1) * BLOCK;
                self.bitmap[r.clone()].copy_from_slice(&self.committed_bitmap[r]);
            }
            self.load_shared()?;
            self.sb.free_blocks = self.count_free_blocks();
            self.sb.free_inodes = self.count_free_inodes();
            return Ok(());
        }
        self.reread()?;
        self.pending.clear();
        self.bitmap.copy_from_slice(&self.committed_bitmap);
        self.bitmap_dirty.clear();
        self.ovf.clear();
        self.attr_map.clear();
        for ino in self.good() {
            if self.load_lists(ino) == (true, true) { continue; }
            // Of a repair that failed, this may be one that it had not come to an end with.
            if self.mending.is_none() { return Err(FsError::Io); }
            self.hurt.insert(ino, 0);
        }
        Ok(())
    }

    /// Persists dirty bitmap blocks and the superblock.
    pub fn commit(&mut self) -> Result<()> {
        if self.io_failed { return Err(FsError::Io); }
        if self.sharing.is_some() {
            let result = self.publish_inode_pages();
            self.move_io_result(result)?;
        }
        // Nothing has changed since the last one, which was safe when it ended.
        if self.pending.is_empty() && self.bitmap_dirty.is_empty() && self.committed_sb.as_ref() == Some(&self.sb) {
            let result = self.dev.flush();
            if result.is_err() { self.move_epoch = None; }
            return result;
        }
        self.mark_move_mutation();
        let cap = (self.sb.journal_blocks as usize).saturating_sub(1).min(JOURNAL_TX_MAX);
        let metadata = self.pending.range(1..u64::from(self.sb.data_start)).count()
            + self.bitmap_dirty.len() + 1;
        if cap != 0 && metadata > cap { return Err(FsError::TooLarge); }
        let dirty = core::mem::take(&mut self.bitmap_dirty);
        for &i in &dirty {
            let blk = self.sb.bitmap_start as u64 + i as u64;
            let data = self.bitmap[i * BLOCK..(i + 1) * BLOCK].to_vec();
            self.stage(blk, data);
        }
        if self.sharing.is_none() {
            self.sb.free_blocks = self.count_free_blocks();
            self.sb.free_inodes = self.count_free_inodes();
        }
        self.sb.journal_seq += 1;
        let b = self.sb.encode();
        self.stage(0, b);
        let result = self.apply();
        if result.is_err() { self.io_failed = true; }
        else {
            self.committed_sb = Some(self.sb.clone());
            for i in dirty {
                let r = i * BLOCK..(i + 1) * BLOCK;
                self.committed_bitmap[r.clone()].copy_from_slice(&self.bitmap[r]);
            }
        }
        result
    }

    fn stage(&mut self, blk: u64, data: Vec<u8>) { self.mark_move_mutation(); self.pending.insert(blk, data); }

    fn fetch(&mut self, blk: u64, buf: &mut [u8]) -> Result<()> {
        if let Some(d) = self.pending.get(&blk) { buf[..BLOCK].copy_from_slice(d); return Ok(()); }
        self.dev.read_block(blk, buf)
    }

    /// Flush unpublished extents, then publish their pointers and allocation
    /// metadata through the journal. File size does not consume journal slots.
    fn apply(&mut self) -> Result<()> {
        if self.pending.is_empty() { return Ok(()); }
        let data = self.pending.split_off(&u64::from(self.sb.data_start));
        let tx = core::mem::take(&mut self.pending);
        for &b in data.keys() {
            if b >= self.sb.total || self.committed_bit(b as u32) || !self.bit(b as u32) {
                return Err(FsError::Corrupt);
            }
        }
        write_all(&mut self.dev, data.iter().map(|(b, d)| (*b, &d[..])))?;
        let cap = (self.sb.journal_blocks as usize).saturating_sub(1).min(JOURNAL_TX_MAX);
        if cap == 0 {
            // v1 is legacy and has no atomic metadata journal.
            self.stats.unjournaled += 1;
            if !data.is_empty() { self.dev.flush()?; }
            write_all(&mut self.dev, tx.iter().map(|(b, d)| (*b, &d[..])))?;
            return self.dev.flush();
        }
        debug_assert!(tx.len() <= cap);
        let js = self.sb.journal_start as u64;
        let mut crc = JournalSum::new();
        for d in tx.values() { crc.update(d); }
        write_all(&mut self.dev, (js + 1..).zip(tx.values()).map(|(b, d)| (b, &d[..])))?;
        // Makes the new data and the staged metadata safe together: nothing refers to either before the header below.
        self.dev.flush()?;
        let mut h = vec![0u8; BLOCK];
        h[0..8].copy_from_slice(&JOURNAL_MAGIC);
        wr64(&mut h, 8, self.sb.journal_seq);
        wr32(&mut h, 16, tx.len() as u32);
        wr32(&mut h, 20, 1);
        let (a, b) = crc.finish();
        wr32(&mut h, 24, a);
        wr32(&mut h, 28, b);
        for (i, b) in tx.keys().enumerate() { wr64(&mut h, 32 + i * 8, *b); }
        let hc = crc32(&h[..4092]);
        wr32(&mut h, 4092, hc);
        self.dev.write_block(js, &h)?;
        self.dev.flush()?;
        write_all(&mut self.dev, tx.iter().map(|(b, d)| (*b, &d[..])))?;
        self.dev.flush()?;
        // The next flush will do for this, whichever comes. Until then a power cut may leave the header, and what it names:
        // as it was, and to write it again changes nothing; or the next change's in its place, and then the sums are not
        // those of the header. What it names is not written anywhere else before that change's own header is safe.
        wr32(&mut h, 20, 0);
        let hc = crc32(&h[..4092]);
        wr32(&mut h, 4092, hc);
        self.dev.write_block(js, &h)?;
        self.stats.transactions += 1;
        self.stats.blocks += tx.len() as u64;
        Ok(())
    }

    pub fn journal_stats(&self) -> JournalStats { self.stats }
    pub fn version(&self) -> u32 { self.sb.version }
    pub fn journal_blocks(&self) -> u32 { self.sb.journal_blocks }
    pub fn journal_seq(&self) -> u64 { self.sb.journal_seq }
    pub fn replays(&self) -> u32 { self.sb.replays }

    // (Every edit ends with a commit of its own: there are only counts left to write.)
    pub fn sync(&mut self) -> Result<()> { self.touching(&[], Self::commit) }

    // ---- inodes
    pub fn inode(&mut self, ino: u32) -> Result<Inode> {
        let mut n = self.inode_header(ino)?;
        if n.map != 0 { n.extents = self.map_extents(n.map, n.size)?; }
        Ok(n)
    }

    fn inode_header(&self, ino: u32) -> Result<Inode> {
        if ino == 0 || ino >= self.sb.inode_count { return Err(FsError::NotFound); }
        if self.hurt.contains_key(&ino) { return Err(FsError::Corrupt); }
        let b = &self.itable[ino as usize * INODE_SIZE..(ino as usize + 1) * INODE_SIZE];
        self.decode_inode(b)
    }

    fn decode_inode(&self, b: &[u8]) -> Result<Inode> {
        if b[0] == 0 { return Err(FsError::NotFound); }
        if rd32(b, 124) != crc32(&b[..124]) { return Err(FsError::Corrupt); }
        let count = rd32(b, 36) as usize;
        if count > DIRECT + OVERFLOW_MAX { return Err(FsError::Corrupt); }
        let mut extents = Vec::with_capacity(count);
        for i in 0..count.min(DIRECT) {
            extents.push(Extent { start: rd32(b, 40 + i * 8), len: rd32(b, 44 + i * 8) });
        }
        let overflow = rd32(b, 88);
        let mut ino_v = Inode {
            kind: NodeKind::from(b[0]), sphere: Sphere::from(b[1]), flags: rd16(b, 2), owner: rd32(b, 4),
            size: rd64(b, 8), logical_size: if self.sb.version >= 3 { rd64(b, 96) } else { 0 },
            ctime: rd64(b, 16), mtime: rd64(b, 24), parent: rd32(b, 92), extents, overflow,
            map: if self.sharing.is_some() { rd32(b, 104) } else { 0 },
            acl: Vec::new(),
            attrs: if self.sharing.is_none() && self.sb.version >= 3 { rd32(b, 108) } else { 0 }, stamp: 0, sums: 0,
        };
        let checked = ino_v.flags & F_CHECKED != 0;
        if checked { (ino_v.stamp, ino_v.sums) = (rd32(b, 112), rd64(b, 116)); }
        if ino_v.attrs != 0 {
            ino_v.acl = self.attr_map.get(&ino_v.attrs).ok_or(FsError::Corrupt)?.acl.clone();
        }
        if ino_v.flags & F_COMPRESSED != 0 && (self.sb.compression == Compression::None
            || ino_v.kind != NodeKind::File || ino_v.sphere == Sphere::Private || ino_v.flags & F_ENCRYPTED != 0
            || !(BLOCK as u64 + 1..=compression::MAX_LOGICAL as u64).contains(&ino_v.logical_size)
            || ino_v.size == 0 || ino_v.size.div_ceil(BLOCK as u64) >= if checked { checked::stored_len(ino_v.logical_size) } else { ino_v.logical_size }.div_ceil(BLOCK as u64)) {
            return Err(FsError::Corrupt);
        }
        if ino_v.flags & !F_FORM != 0 || (ino_v.flags & F_CHUNKED != 0 && (![PLAIN_VERSION, VERSION].contains(&self.sb.version) || ino_v.flags & F_ENCRYPTED == 0
            || ino_v.kind != NodeKind::File || sealed::plain_len(ino_v.size).is_none()))
            || (checked && (self.sb.version != VERSION || ino_v.flags & F_ENCRYPTED != 0 || ino_v.kind != NodeKind::File || checked::plain_len(ino_v.size).is_none())) {
            return Err(FsError::Corrupt);
        }
        if self.sharing.is_some() {
            if count != 0 || overflow != 0 || (ino_v.size == 0) != (ino_v.map == 0)
                || ino_v.kind == NodeKind::Free || b[1] > Sphere::System as u8
                || ino_v.flags & !(F_ENCRYPTED | F_COMPRESSED) != 0
                || (ino_v.flags & F_ENCRYPTED != 0 && (ino_v.sphere != Sphere::Private
                    || ino_v.kind != NodeKind::File || ino_v.size < aurora_crypto::aead::OVERHEAD as u64)) {
                return Err(FsError::Corrupt);
            }
            return Ok(ino_v);
        }
        if count > DIRECT {
            // Overflow extent blocks are loaded into RAM at mount time.
            let v = self.ovf.get(&overflow).ok_or(FsError::Corrupt)?;
            if v.len() != count - DIRECT { return Err(FsError::Corrupt); }
            ino_v.extents.extend_from_slice(v);
        } else if overflow != 0 { return Err(FsError::Corrupt); }
        Ok(ino_v)
    }

    fn put_inode(&mut self, ino: u32, n: &Inode) -> Result<()> {
        if ino == 0 || ino >= self.sb.inode_count { return Err(FsError::NotFound); }
        // What else is in that block of the table is not known, so it is not written but by a repair.
        if self.mending.is_none() && self.unread.contains(&(ino as usize / INODES_PER_BLOCK)) { return Err(FsError::Io); }
        let mut b = [0u8; INODE_SIZE];
        b[0] = n.kind as u8;
        b[1] = n.sphere as u8;
        wr16(&mut b, 2, n.flags);
        wr32(&mut b, 4, n.owner);
        wr64(&mut b, 8, n.size);
        wr64(&mut b, 16, n.ctime);
        wr64(&mut b, 24, n.mtime);
        wr32(&mut b, 32, 1);
        if self.sharing.is_some() {
            wr32(&mut b, 104, n.map);
        } else {
            wr32(&mut b, 36, n.extents.len() as u32);
            for (i, e) in n.extents.iter().take(DIRECT).enumerate() {
                wr32(&mut b, 40 + i * 8, e.start);
                wr32(&mut b, 44 + i * 8, e.len);
            }
        }
        wr32(&mut b, 88, n.overflow);
        wr32(&mut b, 92, n.parent);
        if self.sharing.is_none() && self.sb.version >= 3 { wr32(&mut b, 108, n.attrs); }
        if self.sb.version >= 3 { wr64(&mut b, 96, n.logical_size); }
        if n.flags & F_CHECKED != 0 { wr32(&mut b, 112, n.stamp); wr64(&mut b, 116, n.sums); }
        let c = crc32(&b[..124]);
        wr32(&mut b, 124, c);
        let o = ino as usize * INODE_SIZE;
        if self.sharing.is_some() && ino != ROOT && self.itable[o] == 0 { self.sb.free_inodes -= 1; }
        self.itable[o..o + INODE_SIZE].copy_from_slice(&b);
        self.dirty_inode_page(ino);
        Ok(())
    }

    fn dirty_inode_page(&mut self, ino: u32) {
        self.mark_move_mutation();
        let blk = ino as usize / INODES_PER_BLOCK;
        if let Some(s) = &mut self.sharing {
            s.dirty_inodes.insert(blk);
            return;
        }
        let data = self.itable[blk * BLOCK..(blk + 1) * BLOCK].to_vec();
        self.stage(self.sb.itable_start as u64 + blk as u64, data);
    }

    fn free_inode(&mut self, ino: u32) -> Result<()> {
        let o = ino as usize * INODE_SIZE;
        if self.sharing.is_some() && ino != ROOT && self.itable[o] != 0 { self.sb.free_inodes += 1; }
        for b in &mut self.itable[o..o + INODE_SIZE] { *b = 0; }
        self.dirty_inode_page(ino);
        Ok(())
    }

    fn alloc_inode(&self) -> Result<u32> {
        (2..self.sb.inode_count).find(|&i| self.itable[i as usize * INODE_SIZE] == 0 && !self.fresh.values().any(|f| f.wants(i))).ok_or(FsError::NoSpace)
    }

    // ---- data
    fn read_data(&mut self, n: &Inode) -> Result<Vec<u8>> {
        let mut out = room_for(n.size)?;
        let mut buf = vec![0u8; BLOCK];
        'outer: for e in &n.extents {
            let mut said = 0;
            for b in e.start..e.start + e.len {
                if out.len() as u64 >= n.size { break 'outer; }
                if said == 0 { said = self.dev.will_read(u64::from(b), u64::from(e.start + e.len - b).min((n.size - out.len() as u64).div_ceil(BLOCK as u64))); }
                said -= 1;
                self.fetch(b as u64, &mut buf)?;
                let take = (n.size as usize - out.len()).min(BLOCK);
                out.extend_from_slice(&buf[..take]);
            }
        }
        Ok(out)
    }

    /// `len` bytes from `off` on, of the contents of a file as they are stored, without their sums. `Corrupt`: some of it is
    /// not what was written.
    fn contents(&mut self, ino: u32, n: &Inode, off: u64, len: usize) -> Result<Vec<u8>> {
        if n.flags & F_CHECKED == 0 { return self.stored(n, off, len); }
        if len == 0 { return Ok(Vec::new()); }
        let end = off.checked_add(len as u64).filter(|&e| e <= sumless(n)).ok_or(FsError::Corrupt)?;
        let (body, block) = (checked::BODY as u64, BLOCK as u64);
        let (first, last) = (off / body, (end - 1) / body);
        let mut raw = self.stored(n, first * block, ((last + 1) * block).min(n.size).saturating_sub(first * block) as usize)?;
        let mut out = Vec::new();
        out.try_reserve_exact(len).map_err(|_| FsError::NoMemory)?;
        for (number, b) in (first..).zip(raw.chunks_mut(BLOCK)) {
            let of = checked::Of { ino, stamp: n.stamp };
            if checked::hold(of, u32::try_from(number).map_err(|_| FsError::Corrupt)?, b)? { self.heal(n, number, b); }
            if (number + 1) * block >= n.size && checked::sums_of(b)? != n.sums { return Err(FsError::Corrupt); }
            let (from, to) = (off.saturating_sub(number * body) as usize, (end - number * body).min(body) as usize);
            out.extend_from_slice(b.get(from..to).ok_or(FsError::Corrupt)?);
        }
        Ok(out)
    }
    /// One bit of block `number` of a file was wrong, and `b` is what it should be. It is written where it is: whatever a
    /// power cut leaves of that differs from it in that one bit at most.
    fn heal(&mut self, n: &Inode, number: u64, b: &[u8]) {
        if self.mending == Some(false) || self.io_failed { return; }
        self.healed = self.healed.saturating_add(1);
        let Some(at) = n.block_at(number) else { return };
        let mut whole = vec![0u8; BLOCK];
        whole[..b.len()].copy_from_slice(b);
        self.touching(&[], Self::mark_move_mutation);
        if self.dev.write_block(u64::from(at), &whole).is_err() { self.move_epoch = None; }
    }
    /// How many wrong bits in files were put right since the mount.
    pub fn healed(&self) -> u32 { self.healed }
    /// Whether what is in files has sums, for those written since it does.
    pub fn sums_files(&self) -> bool { self.sb.version == VERSION }
    /// A number that no earlier writing of any file has, or as good as: the journal's number, and a count for those within one.
    fn new_stamp(&mut self) -> u32 {
        self.stamps = self.stamps.wrapping_add(1);
        let mut b = [0u8; 12];
        wr64(&mut b, 0, self.sb.journal_seq);
        wr32(&mut b, 8, self.stamps);
        crc32(&b)
    }
    /// `body` as this volume stores it, for `n`: with sums, where files have them.
    fn with_sums(&mut self, ino: u32, n: &mut Inode, body: Vec<u8>) -> Result<Vec<u8>> {
        n.flags &= !F_CHECKED;
        if !self.sums_files() { return Ok(body); }
        let stamp = self.new_stamp();
        let (stored, sums) = checked::wrap(checked::Of { ino, stamp }, &body)?;
        (n.flags, n.stamp, n.sums) = (n.flags | F_CHECKED, stamp, sums);
        Ok(stored)
    }

    fn write_data(&mut self, ino: u32, n: &mut Inode, data: &[u8]) -> Result<()> {
        let need = u32::try_from(data.len().div_ceil(BLOCK)).map_err(|_| FsError::TooLarge)?;
        if self.sharing.is_none() {
            let old = n.extents.iter().map(|e| u64::from(e.len)).sum::<u64>() + (n.overflow != 0) as u64;
            self.charge(n.owner, old, u64::from(need) + (need as usize > DIRECT) as u64)?;
        }
        let ex = self.alloc_blocks(need)?;
        let old = core::mem::take(&mut n.extents);
        self.place(ino, n, ex.clone(), &old, &ex, data, data.len() as u64)
    }

    /// Adds `data` to a plain file, or one sealed block by block, without touching the blocks before its last:
    /// that one, unless it is full and not sealed, is copied to a new place, as every change here goes to free space.
    /// Answers false, having changed nothing, when the file must be written anew: it is shared (v4), or so many appends
    /// landed apart that one rewrite should join its pieces.
    fn append_data(&mut self, ino: u32, n: &mut Inode, data: &[u8]) -> Result<bool> {
        let have = n.extents.iter().map(|e| u64::from(e.len)).sum::<u64>();
        // A rewrite of `have` blocks comes at most once every `have / 16` pieces, so an append costs a bounded
        // number of blocks on average whatever the file's size.
        let pieces = (have / 16).clamp(16, OVERFLOW_MAX as u64) as usize;
        if self.sharing.is_some() || have != n.size.div_ceil(BLOCK as u64) || n.extents.len() >= pieces { return Ok(false); }
        // One from before the upgrade gets its sums.
        if self.sums_files() && n.flags & (F_ENCRYPTED | F_CHECKED) == 0 { return Ok(false); }
        // Its blocks have the key from before: one file has one key.
        if n.flags & F_ENCRYPTED != 0 && self.keys.get(&n.owner).is_some_and(|k| k.before.is_some()) && self.key_that_opens(ino, n)? != self.keys.get(&n.owner).map(|k| k.now) { return Ok(false); }
        self.go_on(ino, n, data)?;
        Ok(true)
    }

    /// Stages the extents of `ex` that the record has no room for. The block ends in a checksum; before 2026-12-26 that was
    /// zero.
    fn stage_list(&mut self, at: u32, ex: &[Extent]) {
        let mut blk = vec![0u8; BLOCK];
        let rest = &ex[DIRECT..];
        wr32(&mut blk, 0, rest.len() as u32);
        for (i, e) in rest.iter().enumerate() { wr32(&mut blk, 4 + i * 8, e.start); wr32(&mut blk, 8 + i * 8, e.len); }
        let c = crc32(&blk[..BLOCK - 4]).max(1);
        wr32(&mut blk, BLOCK - 4, c);
        self.stage(u64::from(at), blk);
        self.ovf.insert(at, rest.to_vec());
    }

    /// Makes `ex` the extents of a file or folder of `size` bytes: `data` goes to the blocks of `new` (part of
    /// `ex`), and the blocks of `old` and the previous overflow block are freed.
    #[allow(clippy::too_many_arguments)]
    fn place(&mut self, ino: u32, n: &mut Inode, ex: Vec<Extent>, old: &[Extent], new: &[Extent], data: &[u8], size: u64) -> Result<()> {
        let overflow = if self.sharing.is_some() {
            n.map = self.stage_extent_map(&ex)?;
            0
        } else {
            if ex.len() > DIRECT + OVERFLOW_MAX { return Err(FsError::TooLarge); }
            let overflow = if ex.len() > DIRECT { self.alloc_blocks(1)?[0].start } else { 0 };
            self.free_extents(old);
            if n.overflow != 0 {
                self.free_extents(&[Extent { start: n.overflow, len: 1 }]);
                self.ovf.remove(&n.overflow);
            }
            overflow
        };
        let mut buf = vec![0u8; BLOCK];
        let mut off = 0usize;
        for e in new {
            for b in e.start..e.start + e.len {
                let take = (data.len() - off).min(BLOCK);
                buf[..take].copy_from_slice(&data[off..off + take]);
                for x in &mut buf[take..] { *x = 0; }
                self.stage(b as u64, buf.clone());
                off += take;
            }
        }
        if overflow != 0 {
            self.stage_list(overflow, &ex);
        }
        n.overflow = overflow;
        n.extents = ex;
        n.size = size;
        n.mtime = self.clock;
        self.put_inode(ino, n)
    }

    // ---- directories
    fn read_dir(&mut self, ino: u32) -> Result<Vec<DirEntry>> {
        let n = self.inode(ino)?;
        if n.kind != NodeKind::Dir { return Err(FsError::NotDir); }
        let raw = self.read_data(&n)?;
        Self::decode_dir(&raw)
    }

    fn decode_dir(raw: &[u8]) -> Result<Vec<DirEntry>> {
        let (mut out, mut i) = (Vec::new(), 0);
        while i + 10 <= raw.len() {
            let end = i + 10 + raw[i + 9] as usize;
            let name = String::from_utf8_lossy(raw.get(i + 10..end).ok_or(FsError::Corrupt)?).into_owned();
            out.push(DirEntry { ino: rd32(raw, i), kind: NodeKind::from(raw[i + 8]), name });
            i = end;
        }
        if i == raw.len() { Ok(out) } else { Err(FsError::Corrupt) }
    }

    fn write_dir(&mut self, ino: u32, entries: &[DirEntry]) -> Result<()> {
        let mut raw = Vec::new();
        for e in entries {
            raw.extend_from_slice(&e.ino.to_le_bytes());
            raw.extend_from_slice(&name_hash(&e.name).to_le_bytes());
            raw.push(e.kind as u8);
            raw.push(e.name.len() as u8);
            raw.extend_from_slice(e.name.as_bytes());
        }
        let mut n = self.inode(ino)?;
        self.write_data(ino, &mut n, &raw)
    }

    /// Whether something that folder `dir` names says that it is in another one: then the entry is damaged, and to follow it
    /// may lead round in circles, or past a folder that is private.
    fn astray(&self, dir: u32, ino: u32) -> bool {
        self.sharing.is_none() && ino < self.sb.inode_count && !self.hurt.contains_key(&ino) && self.itable[ino as usize * INODE_SIZE] != 0
            && (ino == ROOT || rd32(&self.itable, ino as usize * INODE_SIZE + 92) != dir)
    }

    fn lookup(&mut self, dir: u32, name: &str) -> Result<Option<u32>> {
        let n = self.inode(dir)?;
        if n.kind != NodeKind::Dir { return Err(FsError::NotDir); }
        let raw = self.read_data(&n)?;
        let h = name_hash(name);
        let mut i = 0;
        while i + 10 <= raw.len() {
            let len = raw[i + 9] as usize;
            if i + 10 + len > raw.len() { return Err(FsError::Corrupt); }
            if rd32(&raw, i + 4) == h && &raw[i + 10..i + 10 + len] == name.as_bytes() {
                let ino = rd32(&raw, i);
                return if self.astray(dir, ino) { Err(FsError::Corrupt) } else { Ok(Some(ino)) };
            }
            i += 10 + len;
        }
        Ok(None)
    }

    // ---- access model
    /// The sphere decides first; a node's access list then adds named
    /// readers and writers. Nothing widens a System node for non-admins.
    pub fn can_read(c: &Cred, n: &Inode) -> bool {
        c.admin || n.sphere != Sphere::Private || n.owner == c.uid || n.granted(c.uid) & ACL_READ != 0
    }
    pub fn can_write(c: &Cred, n: &Inode) -> bool {
        c.admin || (n.sphere != Sphere::System && (n.owner == c.uid || n.granted(c.uid) & ACL_WRITE != 0))
    }
    /// May `c` add entries to directory `d`? Own folders, Public folders
    /// (shared drop-boxes where each user still only edits their own files)
    /// and Private folders whose access list gives `c` write.
    pub fn can_create_in(c: &Cred, d: &Inode) -> bool {
        c.admin || (d.sphere == Sphere::Private && (d.owner == c.uid || d.granted(c.uid) & ACL_WRITE != 0)) || d.sphere == Sphere::Public
    }
    fn can_remove(c: &Cred, d: &Inode, n: &Inode) -> bool {
        c.admin || (n.owner == c.uid && n.sphere != Sphere::System && Self::can_create_in(c, d))
    }

    /// Resolves a path, enforcing read access on every folder walked through.
    /// A node whose access list names the caller also opens the folders
    /// above it for passing through (not listing): sharing `~/Shared` lets
    /// the grantee reach it without seeing the rest of the home. A walk that
    /// ends anywhere else below an unreadable folder answers `Denied`, never
    /// `NotFound`, so names there do not leak.
    pub fn resolve(&mut self, c: &Cred, path: &str) -> Result<u32> {
        let p = normalize("/", path);
        let mut cur = ROOT;
        let mut blocked = false;
        for part in p.split('/').filter(|s| !s.is_empty()) {
            let n = self.inode_header(cur)?;
            if !Self::can_read(c, &n) { blocked = true; } else if n.granted(c.uid) != 0 { blocked = false; }
            if n.kind != NodeKind::Dir { return Err(if blocked { FsError::Denied } else { FsError::NotDir }); }
            cur = match self.lookup(cur, part)? {
                Some(i) => i,
                None => return Err(if blocked { FsError::Denied } else { FsError::NotFound }),
            };
        }
        let n = self.inode_header(cur)?;
        if !Self::can_read(c, &n) || (blocked && n.granted(c.uid) == 0) { return Err(FsError::Denied); }
        Ok(cur)
    }

    pub fn exists(&mut self, c: &Cred, path: &str) -> bool { self.resolve(c, path).is_ok() }

    pub fn stat(&mut self, c: &Cred, path: &str) -> Result<Stat> {
        let ino = self.resolve(c, path)?;
        let n = self.inode(ino)?;
        Ok(Stat { ino, kind: n.kind, sphere: n.sphere, owner: n.owner, size: plain_size(&n), blocks: n.blocks(),
                  extents: n.extents.len(), ctime: n.ctime, mtime: n.mtime })
    }

    /// A sum over all that the entry of a file says of it: whose it is, its dates, its size and where its blocks are. Whatever
    /// writes the file or changes something about it changes that.
    pub fn entry_sum(&mut self, c: &Cred, path: &str) -> Result<u32> {
        let ino = self.resolve(c, path)?;
        self.inode_header(ino)?;
        Ok(rd32(&self.itable[ino as usize * INODE_SIZE..], 124) ^ ino)
    }

    /// Directory listing, filtered to what `c` may see. Folders first.
    pub fn list(&mut self, c: &Cred, path: &str) -> Result<Vec<Listing>> {
        let ino = self.resolve(c, path)?;
        let mut out = Vec::new();
        let dir = self.inode_header(ino)?;
        for e in self.read_dir(ino)? {
            if self.hurt.contains_key(&e.ino) || self.astray(ino, e.ino) {
                // It is there and cannot be used. Its name is for those who may know that of everything here.
                if c.admin || dir.sphere == Sphere::Private && dir.owner == c.uid { out.push(Listing { name: e.name, ino: e.ino, kind: e.kind, sphere: Sphere::Private, owner: dir.owner, size: 0, mtime: 0, attrs: false }); }
                continue;
            }
            let n = self.inode(e.ino)?;
            if !Self::can_read(c, &n) { continue; }
            out.push(Listing { name: e.name, ino: e.ino, kind: n.kind, sphere: n.sphere, owner: n.owner, size: plain_size(&n), mtime: n.mtime, attrs: n.attrs != 0 });
        }
        out.sort_by(|a, b| (b.kind == NodeKind::Dir).cmp(&(a.kind == NodeKind::Dir)).then(a.name.cmp(&b.name)));
        Ok(out)
    }

    pub fn read_file(&mut self, c: &Cred, path: &str) -> Result<Vec<u8>> {
        let ino = self.resolve(c, path)?;
        let n = self.inode(ino)?;
        if n.kind == NodeKind::Dir { return Err(FsError::IsDir); }
        self.read_plain(ino, &n)
    }

    // ---- encryption at rest
    /// Registers that `uid`'s Private files are stored encrypted.
    // (Keys are no part of what is in files. What is being written when one changes is written again for the new one: `publish`.)
    pub fn require_encryption(&mut self, uid: u32) { if self.sealed.insert(uid) { self.touching(&[], Self::mark_move_mutation); } }
    pub fn unlock(&mut self, uid: u32, key: impl Into<Keys>) {
        let key = key.into();
        if self.sealed.insert(uid) || self.keys.get(&uid) != Some(&key) { self.touching(&[], Self::mark_move_mutation); }
        self.keys.insert(uid, key);
    }
    pub fn lock(&mut self, uid: u32) {
        self.unhold_sealed(uid);
        if let Some(mut k) = self.keys.remove(&uid) {
            self.touching(&[], Self::mark_move_mutation);
            for b in k.now.iter_mut().chain(k.before.iter_mut().flatten()) { *b = 0; }
            core::hint::black_box(&k);
        }
    }
    pub fn lock_all(&mut self) { let u: Vec<u32> = self.keys.keys().copied().collect(); for x in u { self.lock(x); } }
    pub fn key_of(&self, uid: u32) -> Option<Keys> { self.keys.get(&uid).copied() }
    /// Changes a node's owner (admin only).
    pub fn chown(&mut self, c: &Cred, path: &str, owner: u32) -> Result<()> {
        self.edit_at(&[path], |fs| fs.chown_inner(c, path, owner))
    }
    fn chown_inner(&mut self, c: &Cred, path: &str, owner: u32) -> Result<()> {
        if !c.admin { return Err(FsError::Denied); }
        let ino = self.resolve(c, path)?;
        let mut n = self.inode(ino)?;
        if n.flags & F_ENCRYPTED != 0 { return Err(FsError::Busy); }
        n.owner = owner;
        self.note(ChangeKind::Attrib, path, &n, 0);
        self.put_inode(ino, &n)
    }
    /// Gives a file or a folder (not what is in it) to `owner`. An encrypted file is read with the key of the one who had it
    /// and written with the new owner's, so both have to be unlocked; what is not encrypted yet is when `owner` next signs in.
    pub fn give(&mut self, c: &Cred, path: &str, owner: u32) -> Result<()> {
        if !c.admin { return Err(FsError::Denied); }
        self.edit_at(&[path], |fs| {
            let ino = fs.resolve(c, path)?;
            let old = fs.inode(ino)?;
            if ino == ROOT || old.owner == SYSTEM_UID || old.sphere == Sphere::System { return Err(FsError::Denied); }
            if old.owner == owner { return Ok(()); }
            let mut n = old.clone();
            n.owner = owner;
            fs.charge(owner, 0, old.size.div_ceil(BLOCK as u64) + (old.overflow != 0) as u64 + (old.attrs != 0) as u64)?;
            // It may be encrypted for `owner` already, if a repair could not tell whose it is: the key says so.
            let theirs = old.flags & F_ENCRYPTED != 0 && fs.keys.contains_key(&owner) && fs.opens(ino, &n).is_ok();
            if !theirs && (old.flags & F_ENCRYPTED != 0 || (fs.wants_encryption(&n) && fs.keys.contains_key(&owner))) {
                fs.rewrite_all(ino, &old, &mut n)?;
            }
            fs.note(ChangeKind::Attrib, path, &n, 0);
            fs.put_inode(ino, &n)
        })
    }
    pub fn is_unlocked(&self, uid: u32) -> bool { self.keys.contains_key(&uid) }
    /// A volume of the version whose files can share blocks, with snapshots.
    pub fn has_snapshots(&self) -> bool { self.sharing.is_some() }
    pub fn is_sealed(&self, uid: u32) -> bool { self.sealed.contains(&uid) }

    fn wants_encryption(&self, n: &Inode) -> bool {
        n.kind == NodeKind::File && n.sphere == Sphere::Private && self.sealed.contains(&n.owner)
    }
    /// Are encrypted files written so that an append seals only their end?
    pub fn sealed_by_block(&self) -> bool { self.sb.chunked }
    fn aad(ino: u32, owner: u32) -> [u8; 16] {
        let mut a = [0u8; 16];
        a[..8].copy_from_slice(b"aurafs-e");
        a[8..12].copy_from_slice(&ino.to_le_bytes());
        a[12..].copy_from_slice(&owner.to_le_bytes());
        a
    }
    fn read_plain(&mut self, ino: u32, n: &Inode) -> Result<Vec<u8>> {
        let size = plain_size(n);
        if size > WHOLE_MAX { return Err(FsError::TooLarge); }
        if size > fresh::PART as u64 && (n.flags & F_ENCRYPTED == 0 || n.flags & F_CHUNKED != 0) {
            let (mut out, mut from) = (room_for(size)?, held::Held::of(ino, n.clone(), None));
            while (out.len() as u64) < size {
                let b = self.part(&mut from, out.len() as u64, fresh::PART)?;
                if b.is_empty() { return Err(FsError::Corrupt); }
                out.extend_from_slice(&b);
            }
            return Ok(out);
        }
        if n.flags & F_ENCRYPTED == 0 {
            let raw = if n.flags & F_CHECKED != 0 { self.contents(ino, n, 0, sumless(n) as usize)? } else { self.read_data(n)? };
            return if n.flags & F_COMPRESSED != 0 { compression::unpack(self.sb.compression, &raw, n.logical_size as usize) } else { Ok(raw) };
        }
        let raw = self.read_data(n)?;
        let Keys { now, before } = *self.keys.get(&n.owner).ok_or(FsError::Locked)?;
        let open = |key: &[u8; 32]| {
            if n.flags & F_CHUNKED != 0 { return sealed::open(key, sealed::Of { ino, owner: n.owner }, 0, sealed::START, &raw); }
            aurora_crypto::aead::open(key, &Self::aad(ino, n.owner), &raw).ok_or(FsError::Corrupt)
        };
        open(&now).or_else(|e| before.and_then(|k| open(&k).ok()).ok_or(e))
    }
    /// Reads all of a file, to see that it can be.
    fn opens(&mut self, ino: u32, n: &Inode) -> Result<()> {
        if n.flags & F_ENCRYPTED != 0 && n.flags & F_CHUNKED == 0 { return self.read_plain(ino, n).map(|_| ()); }
        let (mut at, mut from) = (0, held::Held::of(ino, n.clone(), None));
        while at < from.size() {
            let b = self.part(&mut from, at, fresh::PART)?;
            if b.is_empty() { return Err(FsError::Corrupt); }
            at += b.len() as u64;
        }
        Ok(())
    }
    fn write_plain(&mut self, ino: u32, n: &mut Inode, body: &[u8]) -> Result<()> {
        let seals = self.wants_encryption(n);
        if self.packs(n, body.len() as u64) {
            if let Some(packed) = compression::pack(self.sb.compression, body) {
                let packed = self.with_sums(ino, n, packed)?;
                // (With the sums it may take as many blocks after all.)
                let whole = if n.flags & F_CHECKED != 0 { checked::stored_len(body.len() as u64) } else { body.len() as u64 };
                if (packed.len() as u64).div_ceil(BLOCK as u64) < whole.div_ceil(BLOCK as u64) {
                    n.flags = n.flags & !(F_ENCRYPTED | F_CHUNKED) | F_COMPRESSED;
                    n.logical_size = body.len() as u64;
                    return self.write_data(ino, n, &packed);
                }
            }
        }
        match self.rewrite(ino, n, None, body) { Err(FsError::Unsupported) => {} r => return r }
        // On a volume with snapshots, or one that seals every file as one.
        n.flags &= !F_FORM;
        n.logical_size = 0;
        if !seals { return self.write_data(ino, n, body); }
        let key = self.keys.get(&n.owner).ok_or(FsError::Locked)?.now;
        n.flags |= F_ENCRYPTED;
        if self.sb.chunked {
            n.flags |= F_CHUNKED;
            let blob = sealed::seal(&key, sealed::Of { ino, owner: n.owner }, 0, sealed::START, body)?;
            return self.write_data(ino, n, &blob);
        }
        let blob = aurora_crypto::aead::seal(&key, &Self::aad(ino, n.owner), body);
        self.write_data(ino, n, &blob)
    }
    /// Whether contents of this length are tried to be packed.
    fn packs(&self, n: &Inode, size: u64) -> bool {
        self.sb.compression != Compression::None && n.kind == NodeKind::File && n.sphere != Sphere::Private && size > BLOCK as u64 && size <= compression::MAX_LOGICAL as u64
    }
    /// Writes the contents of a file (`old` is its record as it is) once more, for the record `new`. It was not changed, so
    /// its date stays.
    fn rewrite_all(&mut self, ino: u32, old: &Inode, new: &mut Inode) -> Result<()> {
        let whole = if self.packs(new, plain_size(old)) { true } else {
            match self.rewrite(ino, new, Some(old), &[]) { Err(FsError::Unsupported) => true, r => { r?; false } }
        };
        if whole { let body = self.read_plain(ino, old)?; self.write_plain(ino, new, &body)?; }
        new.mtime = old.mtime;
        self.put_inode(ino, new)
    }
    /// Re-encodes a file whose sphere changed (Private <-> Public). Call with
    /// the old inode (to decrypt) and the new one (to decide).
    fn recode(&mut self, ino: u32, old: &Inode, new: &mut Inode) -> Result<()> {
        let undo_compression = old.flags & F_COMPRESSED != 0 && new.sphere == Sphere::Private;
        if new.kind != NodeKind::File || (!undo_compression && (old.flags & F_ENCRYPTED != 0) == self.wants_encryption(new)) { return Ok(()); }
        self.rewrite_all(ino, old, new)
    }
    /// Can the sphere change go ahead? (Needs the key when content must be re-encoded.)
    fn recode_possible(&self, old: &Inode, new: &Inode) -> bool {
        new.kind != NodeKind::File || (old.flags & F_ENCRYPTED != 0) == self.wants_encryption(new) || self.keys.contains_key(&old.owner)
    }
    /// Encrypts every plaintext Private file of `uid` (first unlock, or a disk
    /// written before 0.8). The key must be unlocked. Returns the count.
    pub fn encrypt_owned(&mut self, uid: u32) -> Result<u32> {
        if !self.keys.contains_key(&uid) { return Err(FsError::Locked); }
        let mut done = 0;
        for ino in 2..self.sb.inode_count {
            if self.itable[ino as usize * INODE_SIZE] == 0 { continue; }
            let Ok(n) = self.inode(ino) else { continue };
            if n.owner != uid || n.flags & F_ENCRYPTED != 0 || !self.wants_encryption(&n) { continue; }
            let mut m = n.clone();
            self.edit(|fs| fs.rewrite_all(ino, &n, &mut m))?;
            done += 1;
        }
        Ok(done)
    }
    pub fn crypto_stats(&self) -> CryptoStats {
        let mut s = CryptoStats { unlocked: self.keys.len(), owners: self.sealed.len(), ..Default::default() };
        for ino in 2..self.sb.inode_count {
            if self.itable[ino as usize * INODE_SIZE] == 0 { continue; }
            let Ok(n) = self.inode_header(ino) else { continue };
            if n.flags & F_ENCRYPTED != 0 { s.encrypted += 1; }
            else if n.kind == NodeKind::File && n.sphere == Sphere::Private && n.owner != SYSTEM_UID { s.private_plain += 1; }
        }
        s
    }
    /// Raw stored bytes of a file (ciphertext if encrypted), without their sums: admin tools only.
    pub fn read_raw(&mut self, c: &Cred, path: &str) -> Result<(bool, Vec<u8>)> {
        let ino = self.resolve(c, path)?;
        let n = self.inode(ino)?;
        if n.flags & F_CHECKED != 0 { return Ok((false, self.contents(ino, &n, 0, sumless(&n) as usize)?)); }
        Ok((n.flags & F_ENCRYPTED != 0, self.read_data(&n)?))
    }

    fn create(&mut self, c: &Cred, path: &str, kind: NodeKind, owner: u32, sphere: Option<Sphere>) -> Result<u32> {
        self.create_as(c, path, kind, owner, sphere, None)
    }
    /// Whether something may be made at `path`: its name, the number of its folder, and its sphere.
    fn place_for(&mut self, c: &Cred, path: &str, sphere: Option<Sphere>) -> Result<(String, u32, Sphere)> {
        let (parent, name) = split(path);
        if !new_name(&name) { return Err(FsError::InvalidName); }
        let pino = self.resolve(c, &parent)?;
        let pn = self.inode(pino)?;
        if pn.kind != NodeKind::Dir { return Err(FsError::NotDir); }
        if !Self::can_create_in(c, &pn) { return Err(FsError::Denied); }
        if self.lookup(pino, &name)?.is_some() { return Err(FsError::Exists); }
        let sphere = sphere.unwrap_or(match pn.sphere {
            Sphere::Public => Sphere::Public,
            Sphere::System if c.admin => Sphere::System,
            _ => Sphere::Private,
        });
        Ok((name, pino, sphere))
    }
    /// Check the exact destination directory/ACL/name rules for creating a
    /// new entry without reserving an inode or changing filesystem state.
    pub fn may_create(&mut self, c: &Cred, path: &str) -> Result<()> {
        self.place_for(c, path, None).map(|_| ())
    }

    /// `ino`: the number it gets, a free one.
    fn create_as(&mut self, c: &Cred, path: &str, kind: NodeKind, owner: u32, sphere: Option<Sphere>, ino: Option<u32>) -> Result<u32> {
        let (name, pino, sphere) = self.place_for(c, path, sphere)?;
        let ino = match ino { Some(i) => i, None => self.alloc_inode()? };
        let n = Inode::blank(kind, sphere, owner, pino, self.clock);
        self.put_inode(ino, &n)?;
        let mut ents = self.read_dir(pino)?;
        ents.push(DirEntry { ino, kind, name });
        self.write_dir(pino, &ents)?;
        self.note(ChangeKind::Create, path, &n, 0);
        Ok(ino)
    }

    pub fn make_dir(&mut self, c: &Cred, path: &str) -> Result<()> {
        self.edit_at(&[path], |fs| fs.create(c, path, NodeKind::Dir, c.uid, None).map(|_| ()))
    }

    /// Creates an empty file if missing; refreshes mtime otherwise.
    pub fn touch(&mut self, c: &Cred, path: &str) -> Result<()> {
        self.edit_at(&[path], |fs| fs.touch_inner(c, path))
    }
    fn touch_inner(&mut self, c: &Cred, path: &str) -> Result<()> {
        match self.resolve(c, path) {
            Ok(ino) => {
                let mut n = self.inode(ino)?;
                if !Self::can_write(c, &n) { return Err(FsError::Denied); }
                n.mtime = self.clock;
                self.note(ChangeKind::Attrib, path, &n, 0);
                self.put_inode(ino, &n)
            }
            Err(FsError::NotFound) => self.create(c, path, NodeKind::File, c.uid, None).map(|_| ()),
            Err(e) => Err(e),
        }
    }

    /// Checks whether a caller may overwrite an existing file without
    /// modifying its data, metadata or allocation. This uses the write
    /// operation's ACL and encryption checks, not merely read permission.
    pub fn check_file_write(&mut self, c: &Cred, path: &str) -> Result<()> {
        if self.io_failed { return Err(FsError::Io); }
        let ino = self.resolve(c, path)?;
        let n = self.inode(ino)?;
        if n.kind == NodeKind::Dir { return Err(FsError::IsDir); }
        if !Self::can_write(c, &n) { return Err(FsError::Denied); }
        if self.wants_encryption(&n) && !self.keys.contains_key(&n.owner) { return Err(FsError::Locked); }
        Ok(())
    }

    pub fn write_file(&mut self, c: &Cred, path: &str, data: &[u8], append: bool) -> Result<()> {
        self.edit_at(&[path], |fs| fs.write_file_inner(c, path, data, append))
    }
    fn write_file_inner(&mut self, c: &Cred, path: &str, data: &[u8], append: bool) -> Result<()> {
        let (ino, made) = match self.resolve(c, path) {
            Ok(i) => (i, false),
            Err(FsError::NotFound) => (self.create(c, path, NodeKind::File, c.uid, None)?, true),
            Err(e) => return Err(e),
        };
        let mut n = self.inode(ino)?;
        if n.kind == NodeKind::Dir { return Err(FsError::IsDir); }
        if !Self::can_write(c, &n) { return Err(FsError::Denied); }
        if self.wants_encryption(&n) && !self.keys.contains_key(&n.owner) { return Err(FsError::Locked); }
        // A plain file that stays plain grows in place. On a volume with compression a rewrite may pack it better.
        let plain = n.flags & (F_ENCRYPTED | F_COMPRESSED) == 0 && !self.wants_encryption(&n)
            && (self.sb.compression == Compression::None || n.sphere == Sphere::Private);
        let sealed = n.flags & F_CHUNKED != 0 && self.sb.chunked && self.wants_encryption(&n);
        if append && !made && (plain || sealed) && self.append_data(ino, &mut n, data)? {
            self.note(ChangeKind::Modify, path, &n, 0);
            return Ok(());
        }
        if !append { self.write_plain(ino, &mut n, data)?; }
        else {
            let old = n.clone();
            let whole = if self.packs(&n, plain_size(&n) + data.len() as u64) { true } else {
                match self.rewrite(ino, &mut n, Some(&old), data) { Err(FsError::Unsupported) => true, r => { r?; false } }
            };
            if whole {
                let mut body = self.read_plain(ino, &old)?;
                body.try_reserve_exact(data.len()).map_err(|_| FsError::NoMemory)?;
                body.extend_from_slice(data);
                self.write_plain(ino, &mut n, &body)?;
            }
        }
        if !made { self.note(ChangeKind::Modify, path, &n, 0); }
        Ok(())
    }

    pub fn remove(&mut self, c: &Cred, path: &str) -> Result<()> {
        self.edit_at(&[path], |fs| fs.remove_inner(c, path))
    }
    /// Whether `c` could remove what is at `path`, were it empty.
    pub fn may_remove(&mut self, c: &Cred, path: &str) -> Result<()> {
        let (parent, name) = split(path);
        if name.is_empty() { return Err(FsError::Denied); }
        let pino = self.resolve(c, &parent)?;
        let pn = self.inode(pino)?;
        let ino = self.lookup(pino, &name)?.ok_or(FsError::NotFound)?;
        let n = self.inode(ino)?;
        if !Self::can_read(c, &n) { return Err(FsError::NotFound); }
        if Self::can_remove(c, &pn, &n) { Ok(()) } else { Err(FsError::Denied) }
    }
    fn remove_inner(&mut self, c: &Cred, path: &str) -> Result<()> {
        self.may_remove(c, path)?;
        let (parent, name) = split(path);
        let pino = self.resolve(c, &parent)?;
        let ino = self.lookup(pino, &name)?.ok_or(FsError::NotFound)?;
        let n = self.inode(ino)?;
        if n.kind == NodeKind::Dir && !self.read_dir(ino)?.is_empty() { return Err(FsError::NotEmpty); }
        // Snapshot the name's label and its ancestors before freeing attrs or
        // the directory entry. Failed edits never publish edit_changes.
        self.note(ChangeKind::Remove, path, &n, 0);
        if self.sharing.is_none() {
            self.free_extents(&n.extents);
            if n.overflow != 0 {
                self.free_extents(&[Extent { start: n.overflow, len: 1 }]);
                self.ovf.remove(&n.overflow);
            }
            if n.attrs != 0 {
                self.free_extents(&[Extent { start: n.attrs, len: 1 }]);
                self.attr_map.remove(&n.attrs);
            }
        }
        self.free_inode(ino)?;
        let ents: Vec<DirEntry> = self.read_dir(pino)?.into_iter().filter(|e| e.ino != ino).collect();
        self.write_dir(pino, &ents)?;
        Ok(())
    }

    /// Moves or renames. If `to` is an existing folder, moves inside it.
    pub fn rename(&mut self, c: &Cred, from: &str, to: &str) -> Result<()> {
        self.edit_at(&[from, to], |fs| fs.rename_inner(c, from, to))
    }
    fn rename_inner(&mut self, c: &Cred, from: &str, to: &str) -> Result<()> {
        let from = normalize("/", from);
        let mut to = normalize("/", to);
        if let Ok(t) = self.resolve(c, &to) {
            if self.inode(t)?.kind == NodeKind::Dir {
                let (_, name) = split(&from);
                to = normalize(&to, &name);
            } else { return Err(FsError::Exists); }
        }
        // Onto itself: nothing moves, but the source must still be there.
        if to == from { return self.resolve(c, &from).map(|_| ()); }
        if to.starts_with(&from) && to.as_bytes().get(from.len()) == Some(&b'/') { return Err(FsError::Busy); }
        let (fp, fname) = split(&from);
        let (tp, tname) = split(&to);
        if !new_name(&tname) { return Err(FsError::InvalidName); }
        let fpi = self.resolve(c, &fp)?;
        let fpn = self.inode(fpi)?;
        let ino = self.lookup(fpi, &fname)?.ok_or(FsError::NotFound)?;
        let mut n = self.inode(ino)?;
        let before = n.clone();
        if !Self::can_read(c, &n) { return Err(FsError::NotFound); }
        if !Self::can_remove(c, &fpn, &n) { return Err(FsError::Denied); }
        let tpi = self.resolve(c, &tp)?;
        let tpn = self.inode(tpi)?;
        if tpn.kind != NodeKind::Dir { return Err(FsError::NotDir); }
        if !Self::can_create_in(c, &tpn) { return Err(FsError::Denied); }
        if self.lookup(tpi, &tname)?.is_some() { return Err(FsError::Exists); }
        {
            let mut probe = n.clone();
            if probe.sphere != Sphere::System {
                probe.sphere = if tpn.sphere == Sphere::Public { Sphere::Public } else if tpn.sphere == Sphere::Private { Sphere::Private } else { probe.sphere };
            }
            if !self.recode_possible(&n, &probe) { return Err(FsError::Locked); }
        }
        self.move_cookie = self.move_cookie.wrapping_add(1).max(1);
        let cookie = self.move_cookie;
        // The old effective label is not recoverable after a rename.
        self.note(ChangeKind::MovedFrom, &from, &before, cookie);
        let ents: Vec<DirEntry> = self.read_dir(fpi)?.into_iter().filter(|e| e.ino != ino).collect();
        self.write_dir(fpi, &ents)?;
        let mut tents = self.read_dir(tpi)?;
        tents.push(DirEntry { ino, kind: n.kind, name: tname });
        self.write_dir(tpi, &tents)?;
        n.parent = tpi;
        // Moving into a Public folder publishes; moving home makes it private.
        if n.sphere != Sphere::System {
            n.sphere = if tpn.sphere == Sphere::Public { Sphere::Public } else if tpn.sphere == Sphere::Private { Sphere::Private } else { n.sphere };
        }
        self.recode(ino, &before, &mut n)?;
        self.put_inode(ino, &n)?;
        self.note(ChangeKind::MovedTo, &to, &n, cookie);
        Ok(())
    }

    pub fn copy(&mut self, c: &Cred, from: &str, to: &str) -> Result<()> {
        let st = self.stat(c, from)?;
        if st.kind == NodeKind::Dir { return Err(FsError::IsDir); }
        let mut to = normalize("/", to);
        if let Ok(t) = self.resolve(c, &to) {
            if self.inode(t)?.kind == NodeKind::Dir { let (_, name) = split(from); to = normalize(&to, &name); }
        }
        if self.exists(c, &to) { return Err(FsError::Exists); }
        if st.size > compression::MAX_LOGICAL as u64 {
            match self.copy_in_parts(c, from, &to) { Err(FsError::Unsupported) => {} r => return r }
        }
        let data = self.read_file(c, from)?;
        self.write_file(c, &to, &data, false)
    }

    pub fn set_sphere(&mut self, c: &Cred, path: &str, s: Sphere) -> Result<()> {
        self.edit_at(&[path], |fs| fs.set_sphere_inner(c, path, s))
    }
    fn set_sphere_inner(&mut self, c: &Cred, path: &str, s: Sphere) -> Result<()> {
        let ino = self.resolve(c, path)?;
        if ino == ROOT { return Err(FsError::Denied); }
        let mut n = self.inode(ino)?;
        if !(c.admin || n.owner == c.uid) || (s == Sphere::System && !c.admin) || (n.sphere == Sphere::System && !c.admin) {
            return Err(FsError::Denied);
        }
        let before = n.clone();
        n.sphere = s;
        if !self.recode_possible(&before, &n) { return Err(FsError::Locked); }
        self.recode(ino, &before, &mut n)?;
        self.note(ChangeKind::Attrib, path, &n, 0);
        self.put_inode(ino, &n)
    }

    /// Kernel-only helpers for provisioning (owner and sphere chosen explicitly).
    pub fn provision_dir(&mut self, path: &str, owner: u32, s: Sphere) -> Result<()> {
        self.edit_at(&[path], |fs| fs.create(&Cred::KERNEL, path, NodeKind::Dir, owner, Some(s)).map(|_| ()))
    }
    pub fn provision_file(&mut self, path: &str, owner: u32, s: Sphere, kind: NodeKind, data: &[u8]) -> Result<()> {
        self.edit_at(&[path], |fs| {
            let ino = fs.create(&Cred::KERNEL, path, kind, owner, Some(s))?;
            let mut n = fs.inode(ino)?;
            fs.write_plain(ino, &mut n, data)
        })
    }

    // ---- secure erase
    /// Removes a file and overwrites the blocks it held with zeros once the removal is committed. Copies the
    /// file system made earlier (copy-on-write rewrites) are not reached: `scrub_free` covers those. v4
    /// volumes share blocks with snapshots and answer `Unsupported`.
    pub fn shred(&mut self, c: &Cred, path: &str) -> Result<u64> {
        if self.sharing.is_some() { return Err(FsError::Unsupported); }
        let ino = self.resolve(c, path)?;
        let n = self.inode(ino)?;
        if n.kind == NodeKind::Dir { return Err(FsError::IsDir); }
        let mut blocks: Vec<u32> = n.extents.iter().flat_map(|e| e.start..e.start + e.len).collect();
        blocks.extend([n.overflow, n.attrs].into_iter().filter(|&b| b != 0));
        self.remove(c, path)?;
        // (They are free now, and no file's.)
        self.touching(&[], |fs| fs.zero_free(&blocks))
    }

    /// Overwrites every free data block, and the journal's copies of old metadata, with zeros (admin only).
    /// Returns the blocks written.
    pub fn scrub_free(&mut self, c: &Cred) -> Result<u64> {
        if !c.admin { return Err(FsError::Denied); }
        if self.sharing.is_some() { return Err(FsError::Unsupported); }
        self.commit()?;
        let free: Vec<u32> = (self.sb.data_start..self.sb.total as u32).filter(|&b| !self.bit(b) && !self.committed_bit(b)).collect();
        let mut done = self.zero_free(&free)?;
        // The journal header says no transaction is open after a commit, so its data blocks are spare.
        let zero = vec![0u8; BLOCK];
        let js = u64::from(self.sb.journal_start);
        self.mark_move_mutation();
        for b in js + 1..js + u64::from(self.sb.journal_blocks) {
            let result = self.dev.write_block(b, &zero);
            self.move_io_result(result)?;
            done += 1;
        }
        let result = self.dev.flush();
        self.move_io_result(result)?;
        Ok(done)
    }

    /// Discards every free data block and the unused journal on the device (admin; like `fstrim`).
    /// Returns (blocks, ranges). `Unsupported` when the device has no TRIM, or on v4 volumes, where
    /// snapshots may still hold blocks the bitmap shows as free.
    pub fn trim_free(&mut self, c: &Cred) -> Result<(u64, u64)> {
        if !c.admin { return Err(FsError::Denied); }
        if self.sharing.is_some() { return Err(FsError::Unsupported); }
        if self.io_failed { return Err(FsError::Io); }
        self.commit()?;
        let mut runs: Vec<(u64, u64)> = Vec::new();
        for b in self.sb.data_start..self.sb.total as u32 {
            if !self.available(b) { continue; }
            match runs.last_mut() {
                Some((s, n)) if *s + *n == u64::from(b) => *n += 1,
                _ => runs.push((u64::from(b), 1)),
            }
        }
        let js = u64::from(self.sb.journal_start);
        if self.sb.journal_blocks > 1 { runs.push((js + 1, u64::from(self.sb.journal_blocks) - 1)); }
        let mut blocks = 0;
        if !runs.is_empty() { self.mark_move_mutation(); }
        for &(s, n) in &runs {
            let result = self.dev.discard(s, n);
            self.move_io_result(result)?;
            blocks += n;
        }
        let result = self.dev.flush();
        self.move_io_result(result)?;
        Ok((blocks, runs.len() as u64))
    }

    /// (A file held open that has one of `blocks` is not held any longer.)
    fn zero_free(&mut self, blocks: &[u32]) -> Result<u64> {
        if self.io_failed { return Err(FsError::Io); }
        // (What is being written is no remains of anything.)
        let coming: BTreeSet<u32> = self.fresh.values().flat_map(|f| f.runs().flat_map(|e| e.start..e.start + e.len)).collect();
        let blocks: Vec<u32> = blocks.iter().copied().filter(|&b| b >= self.sb.data_start && u64::from(b) < self.sb.total && !self.bit(b) && !self.committed_bit(b) && !coming.contains(&b)).collect();
        if !blocks.is_empty() { self.mark_move_mutation(); }
        self.unhold(&blocks);
        let zero = vec![0u8; BLOCK];
        let mut n = 0;
        for b in blocks {
            let result = self.dev.write_block(u64::from(b), &zero);
            self.move_io_result(result)?;
            n += 1;
        }
        let result = self.dev.flush();
        self.move_io_result(result)?;
        Ok(n)
    }

    /// The encrypted files of `uid`. One that is damaged may be that person's as well, and would not open any more once the
    /// key has changed.
    fn sealed_of(&mut self, uid: u32) -> Result<Vec<u32>> {
        let mut files = Vec::new();
        for ino in 2..self.sb.inode_count {
            if self.itable[ino as usize * INODE_SIZE] == 0 { continue; }
            let n = self.inode(ino)?;
            if n.owner == uid && n.flags & F_ENCRYPTED != 0 { files.push(ino); }
        }
        Ok(files)
    }
    /// Begins to change the key of `uid`, which has to be unlocked. From now on what is written gets the new key, and both
    /// open files; so both have to be kept somewhere **before** this. `rekey_rest` changes the files, and once none has the
    /// key from before, `rekey_end` forgets it. Every file is read first: a damaged one would be lost with the old key, and
    /// so nothing begins. Nor does it when there is no room for a second version of the longest. Answers how many files there are.
    pub fn rekey_begin(&mut self, uid: u32, new_key: [u8; 32]) -> Result<u32> {
        let old = *self.keys.get(&uid).ok_or(FsError::Locked)?;
        if old.before.is_some() { return Err(FsError::Busy); }
        let files = self.sealed_of(uid)?;
        let mut most = 0;
        for &ino in &files { let n = self.inode(ino)?; most = most.max(n.size.div_ceil(BLOCK as u64)); self.opens(ino, &n)?; }
        if self.count_available(most + APPEND_LEAVES) < most + APPEND_LEAVES && most > 0 { return Err(FsError::NoSpace); }
        self.mark_move_mutation();
        self.hold_key(uid, &old.now);
        self.keys.insert(uid, Keys { now: new_key, before: Some(old.now) });
        Ok(files.len() as u32)
    }
    /// Encrypts again the files of `uid` that have the key from before, one by one; stopping it at any point does no harm.
    /// Answers how many it did, and how many have yet to be done: those there was no room for, or that cannot be read.
    pub fn rekey_rest(&mut self, uid: u32) -> Result<(u32, u32)> {
        let Some(Keys { now, before: Some(_) }) = self.keys.get(&uid).copied() else { return Ok((0, 0)) };
        let (mut done, mut left) = (0, 0);
        for ino in self.sealed_of(uid)? {
            let old = self.inode(ino)?;
            match self.key_that_opens(ino, &old)? {
                Some(k) if k == now => {}
                Some(_) => match self.edit(|fs| { let mut n = old.clone(); fs.rewrite_all(ino, &old, &mut n) }) {
                    Ok(()) => done += 1,
                    Err(FsError::Io) => return Err(FsError::Io),
                    Err(_) => left += 1,
                },
                None => left += 1,
            }
        }
        Ok((done, left))
    }
    /// No file has the key from before any more: it is forgotten.
    pub fn rekey_end(&mut self, uid: u32) {
        if self.keys.get(&uid).is_some_and(|k| k.before.is_some()) { self.mark_move_mutation(); }
        if let Some(k) = self.keys.get_mut(&uid) { if let Some(b) = &mut k.before { b.fill(0); core::hint::black_box(&b); } k.before = None; }
    }
    /// The one of its owner's keys that a sealed file has. None: neither opens it.
    fn key_that_opens(&mut self, ino: u32, n: &Inode) -> Result<Option<[u8; 32]>> {
        let k = *self.keys.get(&n.owner).ok_or(FsError::Locked)?;
        let blocks = n.flags & F_CHUNKED != 0;
        // The first block says it, or the whole file where that is sealed as one.
        let raw = if blocks { self.stored(n, 0, n.size.min(BLOCK as u64) as usize)? } else { self.read_data(n)? };
        let of = sealed::Of { ino, owner: n.owner };
        Ok([Some(k.now), k.before].into_iter().flatten().find(|key| {
            if blocks { sealed::open_part(key, of, 0, sealed::START, &raw, n.size <= BLOCK as u64).is_ok() } else { aurora_crypto::aead::open(key, &Self::aad(ino, n.owner), &raw).is_some() }
        }))
    }
    /// The key to read a sealed file with. (If neither opens it that shows when it is read.)
    pub(crate) fn key_for(&mut self, ino: u32, n: &Inode) -> Result<[u8; 32]> {
        let k = *self.keys.get(&n.owner).ok_or(FsError::Locked)?;
        Ok(if k.before.is_none() { k.now } else { self.key_that_opens(ino, n)?.unwrap_or(k.now) })
    }

    // ---- change notification
    /// Starts (or stops and forgets) keeping a log of changes for watchers.
    pub fn track_changes(&mut self, on: bool) {
        self.changes = on.then(Vec::new);
        self.changes_lost = false;
    }
    /// Takes the changes published since the last call, and whether some
    /// were dropped because more than [`CHANGES_MAX`] piled up.
    pub fn take_changes(&mut self) -> (Vec<Change>, bool) {
        let lost = core::mem::take(&mut self.changes_lost);
        (self.changes.as_mut().map(core::mem::take).unwrap_or_default(), lost)
    }
    // Match the shell's four MAC levels. An unknown or damaged label is
    // never evidence that an event is safe to disclose.
    fn watch_label_value(value: &[u8]) -> u8 {
        match value { b"public" => 0, b"internal" => 1, b"confidential" => 2, _ => 3 }
    }

    fn watch_node_label(&self, n: &Inode) -> u8 {
        if n.attrs == 0 { return 0; }
        let Some(a) = self.attr_map.get(&n.attrs) else { return 3; };
        a.xattrs.iter().find(|(k, _)| k == LABEL).map_or(0, |(_, v)| Self::watch_label_value(v))
    }

    /// Effective label for watch visibility, including all extant ancestors.
    /// An absent leaf can still inherit a label from its parent; a corrupt
    /// lookup, node or attribute record is treated as secret.
    pub fn watch_label_at(&mut self, path: &str) -> u8 {
        let mut cur = ROOT;
        let Ok(root) = self.inode_header(cur) else { return 3 };
        let mut best = self.watch_node_label(&root);
        for part in normalize("/", path).split('/').filter(|p| !p.is_empty()) {
            cur = match self.lookup(cur, part) {
                Ok(Some(ino)) => ino,
                Ok(None) => break,
                Err(_) => return 3,
            };
            let Ok(node) = self.inode_header(cur) else { return 3 };
            best = best.max(self.watch_node_label(&node));
        }
        best
    }

    // Compact snapshot of AuraFS::resolve's blocked-walk state. An
    // unreadable private directory blocks traversal until a readable node
    // explicitly grants the caller access. Keep the finite allowed set once
    // a private node is encountered; a public path needs no allocation.
    fn watch_add_readers(readers: &mut Option<BTreeSet<u32>>, n: &Inode) -> bool {
        if n.sphere == Sphere::Private {
            let allowed = readers.get_or_insert_with(|| n.acl.iter()
                .filter_map(|&(uid, r)| (r & ACL_READ != 0).then_some(uid)).chain(core::iter::once(n.owner)).collect());
            allowed.retain(|&uid| uid == n.owner || n.granted(uid) & ACL_READ != 0);
            allowed.extend(n.acl.iter().filter_map(|&(uid, r)| (r != 0 && (uid == n.owner || r & ACL_READ != 0)).then_some(uid)));
        } else if let Some(allowed) = readers {
            allowed.extend(n.acl.iter().filter_map(|&(uid, r)| (r != 0).then_some(uid)));
        }
        // A maliciously deep chain of ACLs must not grow each queued event
        // without bound. Fail closed for non-admins if this cap is reached.
        readers.as_ref().is_none_or(|allowed| allowed.len() <= 256)
    }

    fn watch_readers(&mut self, path: &str, leaf: &Inode) -> Option<Vec<u32>> {
        let mut readers = None;
        let mut cur = ROOT;
        let mut parts = path.split('/').filter(|p| !p.is_empty()).peekable();
        while let Some(part) = parts.next() {
            let Ok(n) = self.inode_header(cur) else { return Some(Vec::new()) };
            if n.kind != NodeKind::Dir || !Self::watch_add_readers(&mut readers, &n) { return Some(Vec::new()); }
            if parts.peek().is_some() {
                let Ok(Some(ino)) = self.lookup(cur, part) else { return Some(Vec::new()) };
                cur = ino;
            }
        }
        if !Self::watch_add_readers(&mut readers, leaf) { return Some(Vec::new()); }
        readers.map(|ids| ids.into_iter().collect())
    }

    fn note(&mut self, kind: ChangeKind, path: &str, n: &Inode, cookie: u32) {
        self.note_at_least(kind, path, n, cookie, 0);
    }

    fn note_at_least(&mut self, kind: ChangeKind, path: &str, n: &Inode, cookie: u32, floor: u8) {
        if self.changes.is_none() { return; }
        let path = normalize("/", path);
        let label = floor.max(self.watch_node_label(n)).max(self.watch_label_at(&path));
        let readers = self.watch_readers(&path, n);
        let mut node = n.clone();
        node.extents = Vec::new();
        self.edit_changes.push(Change { kind, path, node, cookie, label, readers });
    }
    fn publish_changes(&mut self) {
        let new = core::mem::take(&mut self.edit_changes);
        let Some(log) = self.changes.as_mut() else { return };
        log.extend(new);
        if log.len() > CHANGES_MAX {
            let drop = log.len() - CHANGES_MAX;
            log.drain(..drop);
            self.changes_lost = true;
        }
    }

    // ---- access lists, extended attributes and quotas
    /// Rewrites a node's attribute block copy-on-write: the new block is
    /// published with the inode, the old one freed in the same transaction.
    fn modify_attrs(&mut self, ino: u32, f: impl FnOnce(&mut Attrs) -> Result<()>) -> Result<()> {
        if self.sharing.is_some() || self.sb.version < 3 { return Err(FsError::Unsupported); }
        let mut n = self.inode(ino)?;
        let mut a = if n.attrs != 0 { self.attr_map.get(&n.attrs).cloned().ok_or(FsError::Corrupt)? } else { Attrs::default() };
        f(&mut a)?;
        let old = n.attrs;
        n.attrs = 0;
        if !a.is_empty() {
            let blk = a.encode()?;
            self.charge(n.owner, (old != 0) as u64, 1)?;
            let b = self.alloc_blocks(1)?[0].start;
            self.stage(u64::from(b), blk);
            self.attr_map.insert(b, a.clone());
            n.attrs = b;
        }
        if old != 0 {
            self.free_extents(&[Extent { start: old, len: 1 }]);
            self.attr_map.remove(&old);
        }
        n.acl = a.acl;
        self.put_inode(ino, &n)
    }

    fn stored_attrs(&self, n: &Inode) -> Attrs {
        self.attr_map.get(&n.attrs).cloned().unwrap_or_default()
    }

    /// The access list and extended attributes of a node `c` may read.
    pub fn attrs(&mut self, c: &Cred, path: &str) -> Result<Attrs> {
        let ino = self.resolve(c, path)?;
        let n = self.inode_header(ino)?;
        Ok(self.stored_attrs(&n))
    }

    /// Gives `uid` the rights `ACL_READ | ACL_WRITE` on a node (0 revokes).
    /// Only the owner or the admin may change a node's list.
    pub fn set_acl(&mut self, c: &Cred, path: &str, uid: u32, rights: u8) -> Result<()> {
        self.edit_at(&[path], |fs| {
            if rights & !(ACL_READ | ACL_WRITE) != 0 { return Err(FsError::InvalidName); }
            let ino = fs.resolve(c, path)?;
            let n = fs.inode_header(ino)?;
            if !(c.admin || (n.owner == c.uid && n.sphere != Sphere::System)) { return Err(FsError::Denied); }
            fs.note(ChangeKind::Attrib, path, &n, 0);
            fs.modify_attrs(ino, |a| {
                a.acl.retain(|(u, _)| *u != uid);
                if rights != 0 {
                    if a.acl.len() >= ACL_MAX { return Err(FsError::TooLarge); }
                    a.acl.push((uid, rights));
                    a.acl.sort_unstable();
                }
                Ok(())
            })
        })
    }

    pub fn xattr_get(&mut self, c: &Cred, path: &str, name: &str) -> Result<Vec<u8>> {
        let a = self.attrs(c, path)?;
        a.xattrs.into_iter().find(|(k, _)| k == name).map(|(_, v)| v).ok_or(FsError::NotFound)
    }

    /// Sets (or with `None` removes) an extended attribute. Needs write
    /// access to the node; names under `system.` are for the admin only.
    pub fn xattr_set(&mut self, c: &Cred, path: &str, name: &str, value: Option<&[u8]>) -> Result<()> {
        self.edit_at(&[path], |fs| {
            if !valid_xattr_name(name) { return Err(FsError::InvalidName); }
            if value.is_some_and(|v| v.len() > XATTR_VALUE_MAX) { return Err(FsError::TooLarge); }
            let ino = fs.resolve(c, path)?;
            let n = fs.inode_header(ino)?;
            if !Self::can_write(c, &n) || (name.starts_with(XATTR_SYSTEM) && !c.admin) { return Err(FsError::Denied); }
            // Raising then lowering a class within one batch must not make
            // the earlier classification event public. Keep max(old, new).
            let floor = if name == LABEL { value.map_or(0, Self::watch_label_value) } else { 0 };
            fs.note_at_least(ChangeKind::Attrib, path, &n, 0, floor);
            fs.modify_attrs(ino, |a| {
                let had = a.xattrs.len();
                a.xattrs.retain(|(k, _)| k != name);
                match value {
                    Some(v) => { a.xattrs.push((name.to_string(), v.to_vec())); a.xattrs.sort(); Ok(()) }
                    None if a.xattrs.len() == had => Err(FsError::NotFound),
                    None => Ok(()),
                }
            })
        })
    }

    /// Limits the blocks `uid` may own (0 removes the limit). Admin only.
    /// Stored as a `system.quota.<uid>` attribute of the root folder.
    pub fn set_quota(&mut self, c: &Cred, uid: u32, blocks: u64) -> Result<()> {
        if !c.admin { return Err(FsError::Denied); }
        let key = format!("{}{}", QUOTA_PREFIX, uid);
        self.edit(|fs| fs.modify_attrs(ROOT, |a| {
            a.xattrs.retain(|(k, _)| *k != key);
            if blocks > 0 { a.xattrs.push((key, blocks.to_le_bytes().to_vec())); a.xattrs.sort(); }
            Ok(())
        }))
    }

    fn root_attrs(&self) -> Option<&Attrs> {
        if self.sharing.is_some() || self.sb.version < 3 { return None; }
        let o = ROOT as usize * INODE_SIZE;
        self.attr_map.get(&rd32(&self.itable[o..o + INODE_SIZE], 108))
    }

    fn quota_limit(&self, uid: u32) -> Option<u64> {
        let key = format!("{}{}", QUOTA_PREFIX, uid);
        self.root_attrs()?.xattrs.iter().find(|(k, v)| *k == key && v.len() == 8).map(|(_, v)| rd64(v, 0))
    }

    /// Blocks owned by `uid`: data, overflow and attribute blocks.
    pub fn owner_usage(&self, uid: u32) -> u64 {
        (1..self.sb.inode_count as usize).map(|i| {
            let b = &self.itable[i * INODE_SIZE..(i + 1) * INODE_SIZE];
            if b[0] == 0 || rd32(b, 4) != uid || self.hurt.contains_key(&(i as u32)) { return 0; }
            rd64(b, 8).div_ceil(BLOCK as u64) + (rd32(b, 88) != 0) as u64 + (self.sharing.is_none() && rd32(b, 108) != 0) as u64
        }).sum()
    }

    /// `(used, limit)` in blocks for one user.
    pub fn quota(&self, uid: u32) -> (u64, Option<u64>) { (self.owner_usage(uid), self.quota_limit(uid)) }

    /// Every user with a limit: `(uid, used, limit)`.
    pub fn quotas(&self) -> Vec<(u32, u64, u64)> {
        let Some(a) = self.root_attrs() else { return Vec::new() };
        let mut v: Vec<(u32, u64, u64)> = a.xattrs.iter().filter_map(|(k, val)| {
            let uid = k.strip_prefix(QUOTA_PREFIX)?.parse().ok()?;
            (val.len() == 8).then(|| (uid, 0, rd64(val, 0)))
        }).collect();
        for e in &mut v { e.1 = self.owner_usage(e.0); }
        v
    }

    /// Refuses growth from `old` to `new` blocks past the owner's limit.
    /// Shrinking is always allowed, so an owner over quota can clean up.
    fn charge(&self, owner: u32, old: u64, new: u64) -> Result<()> {
        if new <= old || self.mending.is_some() { return Ok(()); }
        let Some(limit) = self.quota_limit(owner) else { return Ok(()) };
        if (self.owner_usage(owner) + self.kept_by(owner)).saturating_sub(old) + new > limit { return Err(FsError::Quota); }
        Ok(())
    }

    /// Depth-first walk of everything `c` may see under `path`.
    pub fn walk(&mut self, c: &Cred, path: &str, f: &mut dyn FnMut(&str, &Listing)) -> Result<()> {
        let base = normalize("/", path);
        // What comes next is at the end.
        let mut todo: Vec<(String, Listing)> = self.list(c, &base)?.into_iter().rev().map(|it| (normalize(&base, &it.name), it)).collect();
        // A damaged folder may have another twice.
        let mut been = BTreeSet::new();
        while let Some((p, it)) = todo.pop() {
            f(&p, &it);
            if it.kind == NodeKind::Dir && (been.insert(it.ino) || self.sharing.is_some()) { todo.extend(self.list(c, &p).unwrap_or_default().into_iter().rev().map(|it| (normalize(&p, &it.name), it))); }
        }
        Ok(())
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    extern crate std;

    #[test]
    fn ram_disk_refuses_wrapped_or_partial_transfers_without_mutation() {
        let mut d = RamDisk::new(2);
        let block = [0x34; BLOCK];
        d.write_block(1, &block).unwrap();
        let before = d.data.clone();
        let mut read = [0; BLOCK];
        let wrapped = 1u64 << (usize::BITS - 12);
        for n in [2, wrapped, u64::MAX] {
            assert_eq!(d.read_block(n, &mut read), Err(FsError::Io));
            assert_eq!(d.write_block(n, &block), Err(FsError::Io));
        }
        assert_eq!(d.write_block(0, &[1; 7]), Err(FsError::Io));
        assert_eq!(d.read_block(0, &mut [0; 7]), Err(FsError::Io));
        assert_eq!(d.read_blocks(0, &mut [0; BLOCK + 1]), Err(FsError::Io));
        assert_eq!(d.write_run(1, &[&block, &block]), Err(FsError::Io));
        assert_eq!(d.write_run(0, &[&block, &[1; 7]]), Err(FsError::Io));
        assert_eq!(d.discard(wrapped, 1), Err(FsError::Io));
        assert_eq!(d.discard(1, u64::MAX), Err(FsError::Io));
        assert_eq!(d.data, before);
    }

    const ALICE: Cred = Cred { uid: 1000, admin: false };
    const BOB: Cred = Cred { uid: 1001, admin: false };

    fn vol() -> AuraFs<RamDisk> {
        let mut fs = AuraFs::format(RamDisk::new(2048), "test", 1, 7).unwrap();
        fs.provision_dir("/home", 0, Sphere::System).unwrap();
        fs.provision_dir("/home/alice", 1000, Sphere::Private).unwrap();
        fs.provision_dir("/home/bob", 1001, Sphere::Private).unwrap();
        fs.provision_dir("/public", 0, Sphere::Public).unwrap();
        fs.provision_file("/home/alice/notes.md", 1000, Sphere::Private, NodeKind::File, b"hello").unwrap();
        fs.commit().unwrap();
        fs
    }

    #[test]
    fn move_revision_tracks_native_edits_not_observation() {
        let mut fs = vol();
        let path = "/home/alice/notes.md";
        let initial = fs.move_revision().unwrap();
        fs.set_clock(19);
        assert_eq!(fs.read_file(&ALICE, path).unwrap(), b"hello");
        fs.stat(&ALICE, path).unwrap();
        fs.list(&ALICE, "/home/alice").unwrap();
        let (held, size) = fs.hold(&ALICE, path).unwrap();
        assert_eq!(size, 5);
        assert_eq!(fs.held_read(held, 0, 5).unwrap(), b"hello");
        fs.release(held);
        fs.sync().unwrap();
        assert_eq!(fs.move_revision(), Some(initial));

        fs.write_file(&ALICE, path, b"world", false).unwrap();
        fs.write_file(&ALICE, path, b"hello", false).unwrap();
        let after_aba = fs.move_revision().unwrap();
        assert_eq!(after_aba.0, initial.0);
        assert!(after_aba.1 > initial.1);

        let fresh = fs.begin(&ALICE, path, 3).unwrap();
        let began = fs.move_revision().unwrap();
        assert_ne!(began, after_aba);
        fs.put(fresh, b"new").unwrap();
        let wrote = fs.move_revision().unwrap();
        assert_ne!(wrote, began);
        fs.finish(&ALICE, fresh, path).unwrap();
        let finished = fs.move_revision().unwrap();
        assert_ne!(finished, wrote);
        let fresh = fs.begin(&ALICE, path, 0).unwrap();
        let began = fs.move_revision();
        fs.abandon(fresh);
        assert_ne!(fs.move_revision(), began);
        assert_eq!(fs.read_file(&ALICE, path).unwrap(), b"new");

        let before_raw = fs.move_revision();
        let _ = fs.device();
        assert_ne!(fs.move_revision(), before_raw);
        let before_key = fs.move_revision();
        fs.unlock(ALICE.uid, [7; 32]);
        assert_ne!(fs.move_revision(), before_key);
        let unlocked = fs.move_revision();
        fs.lock(ALICE.uid);
        assert_ne!(fs.move_revision(), unlocked);

        let still_mounted = fs.move_revision().unwrap();
        let mut remounted = AuraFs::mount(fs.into_device(), 19).unwrap();
        assert_ne!(remounted.move_revision().unwrap().0, still_mounted.0);
        remounted.move_epoch = Some(u64::MAX);
        remounted.mark_move_mutation();
        assert_eq!(remounted.move_revision(), None);
        remounted.mark_move_mutation();
        assert_eq!(remounted.move_revision(), None);

        let mut other = vol();
        other.io_failed = true;
        assert_eq!(other.move_revision(), None);
    }

    #[test]
    fn move_revision_is_unavailable_after_failed_clean_sync() {
        let device = WriteBack { stable: vol().into_device(), cached: BTreeMap::new(),
            flushes: 0, fail_on: None, writes: 0 };
        let mut fs = AuraFs::mount(device, 5).unwrap();
        fs.dev.fail_on = Some(fs.dev.flushes + 1);
        assert!(fs.move_revision().is_some());
        assert_eq!(fs.sync(), Err(FsError::Io));
        assert_eq!(fs.move_revision(), None);
        fs.dev.fail_on = None;
        fs.sync().unwrap();
        assert_eq!(fs.move_revision(), None);
    }

    /// Roadmap §12.2, compatibility across a system update: a newer kernel never rewrites the on-disk format of
    /// a volume it mounts, so the previous generation can still mount the root after a trial falls back. Every
    /// format version keeps its number through writes, commits and remounts.
    #[test]
    fn format_version_survives_use_by_a_newer_kernel() {
        let mut tested = std::vec::Vec::new();
        for v in 1..=VERSION {
            let fs = AuraFs::format_version(RamDisk::new(2048), "old", 1, 7, Compression::None, v);
            let Ok(mut fs) = fs else { continue }; // a version this build can no longer create
            fs.provision_dir("/home", 0, Sphere::System).unwrap();
            fs.provision_dir("/home/alice", 1000, Sphere::Private).unwrap();
            fs.commit().unwrap();
            let mut fs = AuraFs::mount(fs.into_device(), 2).unwrap();
            fs.write_file(&ALICE, "/home/alice/a.txt", &[7u8; 9000], false).unwrap();
            fs.write_file(&ALICE, "/home/alice/a.txt", b"more", true).unwrap();
            fs.sync().unwrap();
            let dev = fs.into_device();
            assert_eq!(u32::from_le_bytes(dev.data[8..12].try_into().unwrap()), v, "format version {v} rewritten");
            let mut fs = AuraFs::mount(dev, 3).unwrap();
            assert_eq!(fs.read_file(&ALICE, "/home/alice/a.txt").unwrap().len(), 9004);
            tested.push(v);
        }
        assert!([PLAIN_VERSION, SHARED_VERSION, VERSION].iter().all(|v| tested.contains(v)), "{tested:?}");
        std::println!("format versions kept through use: {tested:?}");
    }

    #[test]
    fn encryption_at_rest() {
        let mut fs = vol();
        let k = [7u8; 32];
        fs.unlock(1000, k);
        assert_eq!(fs.encrypt_owned(1000).unwrap(), 1, "seeded notes.md migrated");
        fs.write_file(&ALICE, "/home/alice/secret.txt", b"the quick brown fox", false).unwrap();
        let (enc, raw) = fs.read_raw(&Cred::KERNEL, "/home/alice/secret.txt").unwrap();
        assert!(enc && raw.len() == 19 + 40);
        assert!(!raw.windows(5).any(|w| w == b"quick"), "no plaintext on disk");
        assert_eq!(fs.stat(&ALICE, "/home/alice/secret.txt").unwrap().size, 19);
        fs.write_file(&ALICE, "/home/alice/secret.txt", b" jumps", true).unwrap();
        assert_eq!(fs.read_file(&ALICE, "/home/alice/secret.txt").unwrap(), b"the quick brown fox jumps");
        // Raw disk image never contains the plaintext.
        let dev = fs.into_device();
        assert!(!dev.data.windows(5).any(|w| w == b"quick"));
        let mut fs = AuraFs::mount(dev, 3).unwrap();
        fs.require_encryption(1000);
        // Locked: even the admin credential cannot read without the key.
        assert_eq!(fs.read_file(&Cred::KERNEL, "/home/alice/secret.txt"), Err(FsError::Locked));
        assert_eq!(fs.write_file(&ALICE, "/home/alice/new.txt", b"x", false), Err(FsError::Locked));
        assert_eq!(fs.set_sphere(&ALICE, "/home/alice/secret.txt", Sphere::Public), Err(FsError::Locked));
        fs.unlock(1000, [8u8; 32]);
        assert_eq!(fs.read_file(&ALICE, "/home/alice/secret.txt"), Err(FsError::Corrupt), "wrong key fails authentication");
        fs.unlock(1000, k);
        assert_eq!(fs.read_file(&ALICE, "/home/alice/notes.md").unwrap(), b"hello");
        // Sharing decrypts into Public; moving back home re-encrypts.
        fs.rename(&ALICE, "/home/alice/secret.txt", "/public/fox.txt").unwrap();
        assert_eq!(fs.read_raw(&Cred::KERNEL, "/public/fox.txt").unwrap(), (false, b"the quick brown fox jumps".to_vec()));
        assert_eq!(fs.read_file(&BOB, "/public/fox.txt").unwrap(), b"the quick brown fox jumps");
        fs.rename(&ALICE, "/public/fox.txt", "/home/alice/fox.txt").unwrap();
        assert!(fs.read_raw(&Cred::KERNEL, "/home/alice/fox.txt").unwrap().0);
        fs.lock_all();
        assert_eq!(fs.read_file(&ALICE, "/home/alice/fox.txt"), Err(FsError::Locked));
        assert!(fs.check().unwrap().errors.is_empty());
    }

    #[test]
    fn format_mount_roundtrip_persists() {
        let mut fs = vol();
        fs.write_file(&ALICE, "/home/alice/a.txt", b"persist me", false).unwrap();
        let dev = fs.into_device();
        let mut fs = AuraFs::mount(dev, 2).unwrap();
        assert_eq!(fs.mounts(), 2); // format counts as mount #1
        assert_eq!(fs.read_file(&ALICE, "/home/alice/a.txt").unwrap(), b"persist me");
        assert_eq!(fs.label(), "test");
    }

    #[test]
    fn new_names_have_no_control_characters() {
        let mut fs = vol();
        fs.write_file(&ALICE, "/home/alice/a", b"x", false).unwrap();
        for bad in ["/home/alice/b\nd  0  etc", "/home/alice/\u{1b}[2J", "/home/alice/x\u{9b}m", "/home/alice/tab\t"] {
            assert_eq!(fs.write_file(&ALICE, bad, b"x", false).unwrap_err(), FsError::InvalidName, "{bad:?}");
            assert_eq!(fs.make_dir(&ALICE, bad).unwrap_err(), FsError::InvalidName);
            assert_eq!(fs.rename(&ALICE, "/home/alice/a", bad).unwrap_err(), FsError::InvalidName);
        }
        fs.rename(&ALICE, "/home/alice/a", "/home/alice/größe ש 漢").unwrap();
    }
    #[test]
    fn isolation_between_users() {
        let mut fs = vol();
        assert_eq!(fs.read_file(&BOB, "/home/alice/notes.md").unwrap_err(), FsError::Denied);
        assert_eq!(fs.list(&BOB, "/home/alice").unwrap_err(), FsError::Denied);
        assert_eq!(fs.write_file(&BOB, "/home/alice/x", b"x", false).unwrap_err(), FsError::Denied);
        let names: std::vec::Vec<_> = fs.list(&BOB, "/home").unwrap().into_iter().map(|l| l.name).collect();
        assert_eq!(names, ["bob"]);
        let all = fs.list(&Cred::KERNEL, "/home").unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(fs.read_file(&Cred::KERNEL, "/home/alice/notes.md").unwrap(), b"hello");
    }

    #[test]
    fn public_is_shared_but_owned() {
        let mut fs = vol();
        fs.write_file(&ALICE, "/public/plan.txt", b"v1", false).unwrap();
        assert_eq!(fs.read_file(&BOB, "/public/plan.txt").unwrap(), b"v1");
        assert_eq!(fs.write_file(&BOB, "/public/plan.txt", b"v2", false).unwrap_err(), FsError::Denied);
        assert_eq!(fs.remove(&BOB, "/public/plan.txt").unwrap_err(), FsError::Denied);
        assert_eq!(fs.stat(&ALICE, "/public/plan.txt").unwrap().sphere, Sphere::Public);
        fs.remove(&ALICE, "/public/plan.txt").unwrap();
    }

    #[test]
    fn system_is_read_only_for_users() {
        let mut fs = vol();
        assert_eq!(fs.make_dir(&ALICE, "/home/carol").unwrap_err(), FsError::Denied);
        assert_eq!(fs.remove(&ALICE, "/home/bob").unwrap_err(), FsError::NotFound);
        fs.make_dir(&Cred::KERNEL, "/home/carol").unwrap();
    }

    #[test]
    fn share_and_seal() {
        let mut fs = vol();
        fs.set_sphere(&ALICE, "/home/alice/notes.md", Sphere::Public).unwrap();
        // Bob still cannot walk through alice's private home folder.
        assert_eq!(fs.read_file(&BOB, "/home/alice/notes.md").unwrap_err(), FsError::Denied);
        assert_eq!(fs.set_sphere(&BOB, "/home/alice/notes.md", Sphere::Private).unwrap_err(), FsError::Denied);
        assert_eq!(fs.set_sphere(&ALICE, "/home/alice/notes.md", Sphere::System).unwrap_err(), FsError::Denied);
    }

    #[test]
    fn rename_copy_remove() {
        let mut fs = vol();
        fs.make_dir(&ALICE, "/home/alice/Docs").unwrap();
        fs.rename(&ALICE, "/home/alice/notes.md", "/home/alice/Docs").unwrap();
        assert!(fs.exists(&ALICE, "/home/alice/Docs/notes.md"));
        fs.copy(&ALICE, "/home/alice/Docs/notes.md", "/home/alice/n2.md").unwrap();
        assert_eq!(fs.read_file(&ALICE, "/home/alice/n2.md").unwrap(), b"hello");
        assert_eq!(fs.remove(&ALICE, "/home/alice/Docs").unwrap_err(), FsError::NotEmpty);
        assert_eq!(fs.rename(&ALICE, "/home/alice/Docs", "/home/alice/Docs/inner").unwrap_err(), FsError::Busy);
        fs.remove(&ALICE, "/home/alice/Docs/notes.md").unwrap();
        fs.remove(&ALICE, "/home/alice/Docs").unwrap();
        fs.rename(&ALICE, "/home/alice/n2.md", "/public/n2.md").unwrap();
        assert_eq!(fs.stat(&BOB, "/public/n2.md").unwrap().sphere, Sphere::Public);
    }

    #[test]
    fn space_is_reclaimed() {
        let mut fs = vol();
        let before = fs.usage().free_blocks;
        let big = std::vec![7u8; BLOCK * 40 + 3];
        fs.write_file(&ALICE, "/home/alice/big", &big, false).unwrap();
        assert_eq!(fs.usage().free_blocks, before - 41);
        assert_eq!(fs.read_file(&ALICE, "/home/alice/big").unwrap(), big);
        fs.remove(&ALICE, "/home/alice/big").unwrap();
        assert_eq!(fs.usage().free_blocks, before);
    }

    #[test]
    fn fragmented_file_uses_overflow_and_survives_remount() {
        let mut fs = vol();
        // Create a checkerboard of 1-block holes so a large file needs many extents.
        for i in 0..20 { fs.write_file(&ALICE, &std::format!("/home/alice/f{}", i), b"x", false).unwrap(); }
        for i in (0..20).step_by(2) { fs.remove(&ALICE, &std::format!("/home/alice/f{}", i)).unwrap(); }
        let free = fs.usage().free_blocks as usize;
        let data: std::vec::Vec<u8> = (0..(free - 2) * checked::BODY).map(|i| (i % 251) as u8).collect();
        fs.write_file(&ALICE, "/home/alice/frag", &data, false).unwrap();
        let st = fs.stat(&ALICE, "/home/alice/frag").unwrap();
        assert!(st.extents > DIRECT, "extents={}", st.extents);
        let mut fs = AuraFs::mount(fs.into_device(), 3).unwrap();
        assert_eq!(fs.read_file(&ALICE, "/home/alice/frag").unwrap(), data);
        assert_eq!(fs.write_file(&ALICE, "/home/alice/more", &std::vec![1u8; BLOCK * 8], false).unwrap_err(), FsError::NoSpace);
        assert_eq!(fs.read_file(&ALICE, "/home/alice/frag").unwrap().len(), data.len());
    }

    #[test]
    fn corruption_is_detected() {
        let mut dev = vol().into_device();
        // A superblock whose copy is damaged too. (What becomes of damage elsewhere: `repair`.)
        dev.data[90] ^= 0xFF;
        dev.data[RECOVERY_BLOCK as usize * BLOCK + 90] ^= 0xFF;
        assert_eq!(AuraFs::mount(dev, 4).err(), Some(FsError::Corrupt));
        let mut blank = RamDisk::new(64);
        let mut b = std::vec![0u8; BLOCK];
        blank.read_block(0, &mut b).unwrap();
        assert!(!probe(&b));
    }

    #[test]
    fn invalid_journal_never_writes_a_home_block() {
        let fs = vol();
        let layout = fs.sb.clone();
        let mut dev = fs.into_device();
        let js = u64::from(layout.journal_start);
        let data = vec![0x5a; BLOCK];
        dev.write_block(js + 1, &data).unwrap();
        let mut h = vec![0; BLOCK];
        h[..8].copy_from_slice(&JOURNAL_MAGIC);
        wr32(&mut h, 16, 1);
        wr32(&mut h, 20, 1);
        wr32(&mut h, 24, crc32(&data));
        for target in [js, layout.total, 0] {
            wr64(&mut h, 32, target);
            let checksum = crc32(&h[..4092]);
            wr32(&mut h, 4092, checksum);
            dev.write_block(js, &h).unwrap();
            let before = dev.data.clone();
            assert!(replay(&mut dev, &layout).is_err());
            assert_eq!(before, dev.data);
        }
    }

    #[test]
    fn a_journal_block_from_another_transaction_is_refused() {
        let mut fs = vol();
        let layout = fs.sb.clone();
        let itable = |fs: &mut AuraFs<RamDisk>| { let mut b = vec![0u8; BLOCK]; fs.device().read_block(u64::from(layout.itable_start), &mut b).unwrap(); b };
        let old = itable(&mut fs);
        fs.write_file(&ALICE, "/home/alice/notes.md", b"another", false).unwrap();
        let new = itable(&mut fs);
        assert_ne!(old, new);
        // Every inode carries its own CRC-32, so CRC-32 over the block cannot tell the two apart; CRC-32C can.
        let sums = |b: &[u8]| { let mut s = JournalSum::new(); s.update(b); s.finish() };
        assert_eq!(crc32(&old), crc32(&new));
        assert_eq!(sums(&old).0, crc32(&old));
        assert_ne!(sums(&old).1, sums(&new).1);
        assert_eq!({ let mut s = JournalSum::new(); s.update(b"123456789"); s.finish() }, (0xCBF4_3926, 0xE306_9283));
        // A header that is still marked committed, over a block a later transaction has replaced.
        let js = u64::from(layout.journal_start);
        let mut dev = fs.into_device();
        let mut h = vec![0; BLOCK];
        h[..8].copy_from_slice(&JOURNAL_MAGIC);
        wr32(&mut h, 16, 1);
        wr32(&mut h, 20, 1);
        wr32(&mut h, 24, sums(&old).0);
        wr64(&mut h, 32, u64::from(layout.itable_start));
        let mut try_with = |second: u32, body: &[u8]| {
            wr32(&mut h, 28, second);
            let c = crc32(&h[..4092]);
            wr32(&mut h, 4092, c);
            dev.write_block(js, &h).unwrap();
            dev.write_block(js + 1, body).unwrap();
            replay(&mut dev, &layout)
        };
        assert_eq!(try_with(sums(&old).1, &new), Ok(false));
        assert_eq!(try_with(sums(&old).1, &old), Ok(true));
        // A header written before the second checksum existed is still replayed.
        assert_eq!(try_with(0, &old), Ok(true));
    }

    /// Drops every write after `budget` writes: a power cut mid-operation.
    struct PowerCut { disk: RamDisk, budget: usize }
    impl BlockDevice for PowerCut {
        fn block_count(&self) -> u64 { self.disk.block_count() }
        fn read_block(&mut self, n: u64, b: &mut [u8]) -> Result<()> { self.disk.read_block(n, b) }
        fn write_block(&mut self, n: u64, b: &[u8]) -> Result<()> {
            if self.budget == 0 { return Ok(()); }
            self.budget -= 1;
            self.disk.write_block(n, b)
        }
    }

    #[test]
    fn journal_survives_power_cut_at_every_write() {
        let base = vol().into_device().data;
        // Count how many device writes one operation takes.
        let mut probe_fs = AuraFs::mount(PowerCut { disk: RamDisk::from_bytes(base.clone()), budget: usize::MAX }, 5).unwrap();
        let before = probe_fs.device().budget;
        let new = std::vec![9u8; BLOCK * 3 + 17];
        probe_fs.write_file(&ALICE, "/home/alice/new.bin", &new, false).unwrap();
        probe_fs.write_file(&ALICE, "/home/alice/notes.md", b"edited", false).unwrap();
        let writes = before - probe_fs.device().budget;
        assert!(writes > 10, "writes={}", writes);
        let mut outcomes = [0usize; 3];
        for cut in 0..=writes {
            let dev = PowerCut { disk: RamDisk::from_bytes(base.clone()), budget: usize::MAX };
            let mut fs = AuraFs::mount(dev, 5).unwrap();
            fs.device().budget = cut;
            let _ = fs.write_file(&ALICE, "/home/alice/new.bin", &new, false);
            let _ = fs.write_file(&ALICE, "/home/alice/notes.md", b"edited", false);
            // Power returns: remount the surviving bytes.
            let disk = fs.into_device().disk;
            let mut fs = AuraFs::mount(disk, 6).unwrap_or_else(|e| panic!("cut {}: mount {:?}", cut, e));
            let rep = fs.check().unwrap();
            assert!(rep.errors.is_empty(), "cut {}: {:?}", cut, rep.errors);
            let a = fs.read_file(&ALICE, "/home/alice/new.bin");
            match a { Ok(d) => assert_eq!(d, new, "cut {}", cut), Err(e) => assert_eq!(e, FsError::NotFound, "cut {}", cut) }
            let n = fs.read_file(&ALICE, "/home/alice/notes.md").unwrap();
            assert!(n == b"hello" || n == b"edited", "cut {}: {:?}", cut, n);
            outcomes[(fs.exists(&ALICE, "/home/alice/new.bin") as usize) + (n == b"edited") as usize] += 1;
        }
        assert!(outcomes[0] > 0 && outcomes[2] > 0, "{:?}", outcomes);
    }

    /// A log written line by line: each line costs a few blocks however long the log is, it stays in few pieces,
    /// and no other file or free block is lost on the way.
    #[test]
    fn appends_cost_the_same_at_any_size() {
        append_costs(Cred::KERNEL, "/log");
        append_costs(ALICE, "/home/alice/log");
    }
    /// The key of alice, whose files are sealed block by block; the admin's `/log` is plain.
    const KEY: [u8; 32] = [7; 32];
    fn append_costs(k: Cred, log: &str) {
        let mut fs = vol();
        fs.unlock(1000, KEY);
        fs.write_file(&k, log, b"", false).unwrap();
        // A sealed file that holds nothing still has a block.
        let free = fs.usage().free_blocks + fs.stat(&k, log).unwrap().blocks;
        let dev = PowerCut { disk: fs.into_device(), budget: usize::MAX };
        let mut fs = AuraFs::mount(dev, 5).unwrap();
        fs.unlock(1000, KEY);
        let (mut want, mut cost) = (Vec::new(), Vec::new());
        for i in 0..6000usize {
            let line = std::format!("line {} {}\n", i, "x".repeat(i % 180));
            let before = fs.device().budget;
            fs.write_file(&k, log, line.as_bytes(), true).unwrap();
            cost.push(before - fs.device().budget);
            want.extend_from_slice(line.as_bytes());
        }
        assert!(want.len() > 140 * BLOCK, "{}", want.len());
        assert!(fs.read_file(&k, log).unwrap() == want);
        let st = fs.stat(&k, log).unwrap();
        assert!(st.extents <= 16, "{} pieces", st.extents);
        let total: usize = cost.iter().sum();
        assert!(total / cost.len() <= 12, "{} blocks an append", total / cost.len());
        // Rewrites that join the pieces are rare.
        assert!(cost.iter().filter(|&&c| c > 20).count() < 60, "{}", cost.iter().filter(|&&c| c > 20).count());
        fs.device().budget = usize::MAX;
        let mut fs = AuraFs::mount(fs.into_device().disk, 6).unwrap();
        fs.unlock(1000, KEY);
        assert!(fs.check().unwrap().errors.is_empty());
        assert!(fs.read_file(&k, log).unwrap() == want);
        assert_eq!(fs.usage().free_blocks + st.blocks, free);
        // An append of nothing and one of several blocks.
        fs.write_file(&k, log, b"", true).unwrap();
        let big = std::vec![3u8; 5 * BLOCK + 9];
        fs.write_file(&k, log, &big, true).unwrap();
        want.extend_from_slice(&big);
        assert!(fs.read_file(&k, log).unwrap() == want);
        assert!(fs.check().unwrap().errors.is_empty());
    }

    /// Power fails at every write of a run of appends: the log then holds a whole number of the lines, never less
    /// than the ones already answered, and never a damaged one.
    #[test]
    fn appends_survive_a_power_cut_at_every_write() {
        cut_appends(Cred::KERNEL, "/log");
        cut_appends(ALICE, "/home/alice/log");
    }
    fn cut_appends(k: Cred, log: &str) {
        let mut fs = vol();
        fs.unlock(1000, KEY);
        fs.write_file(&k, log, &std::vec![b'a'; BLOCK - 40], false).unwrap();
        let base = fs.into_device().data;
        let lines: Vec<Vec<u8>> = (0..5u8).map(|i| std::vec![b'0' + i; 30 + i as usize * 1100]).collect();
        for cut in 0.. {
            let mut fs = AuraFs::mount(PowerCut { disk: RamDisk::from_bytes(base.clone()), budget: usize::MAX }, 5).unwrap();
            fs.unlock(1000, KEY);
            fs.device().budget = cut;
            let mut held = std::vec![std::vec![b'a'; BLOCK - 40]];
            let mut sure = 0;
            for (i, l) in lines.iter().enumerate() {
                // Once the power is gone the last block may not be there to add to: a sealed one says so.
                let done = fs.write_file(&k, log, l, true);
                assert!(done.is_ok() || fs.device().budget == 0, "cut {cut}: {done:?}");
                held.push([held[i].as_slice(), l].concat());
                if fs.device().budget > 0 { sure = i + 1; }
            }
            let left = fs.device().budget;
            let mut fs = AuraFs::mount(fs.into_device().disk, 6).unwrap_or_else(|e| panic!("cut {cut}: {e:?}"));
            fs.unlock(1000, KEY);
            let rep = fs.check().unwrap();
            assert!(rep.errors.is_empty(), "cut {cut}: {:?}", rep.errors);
            let got = fs.read_file(&k, log).unwrap();
            let at = held.iter().position(|h| *h == got).unwrap_or_else(|| panic!("cut {cut}: {} bytes match no state", got.len()));
            assert!(at >= sure, "cut {cut}: {at} of {sure} answered lines");
            if left > 0 { assert_eq!(at, lines.len()); break; }
        }
    }

    /// Appends stop while there is still room to delete something.
    #[test]
    fn a_growing_log_leaves_room_to_delete() {
        let mut fs = vol();
        let k = Cred::KERNEL;
        fs.write_file(&k, "/log", b"start", false).unwrap();
        let end = loop { if let Err(e) = fs.write_file(&k, "/log", &[b'x'; 3000], true) { break e; } };
        assert_eq!(end, FsError::NoSpace);
        assert!(fs.usage().free_blocks >= APPEND_LEAVES, "{:?}", fs.usage());
        fs.remove(&ALICE, "/home/alice/notes.md").unwrap();
        fs.remove(&k, "/log").unwrap();
        assert!(fs.check().unwrap().errors.is_empty());
    }

    /// What one seal over the whole file refused, the chain of sealed blocks refuses too: exchanged, repeated,
    /// missing and older blocks, and a file cut short, also when each block taken alone is genuine.
    #[test]
    fn sealed_blocks_open_only_in_their_place() {
        let of = sealed::Of { ino: 9, owner: 1000 };
        let body: Vec<u8> = (0..3 * sealed::BODY + 100).map(|i| (i / 7) as u8).collect();
        let whole = sealed::seal(&KEY, of, 0, sealed::START, &body).unwrap();
        let open = |b: &[u8]| sealed::open(&KEY, of, 0, sealed::START, b);
        assert_eq!(whole.len(), 3 * BLOCK + 100 + 40);
        assert_eq!(sealed::plain_len(whole.len() as u64), Some(body.len() as u64));
        assert!(open(&whole).unwrap() == body);
        let block = |b: &[u8], i: usize| b[i * BLOCK..((i + 1) * BLOCK).min(b.len())].to_vec();
        let join = |v: &[Vec<u8>]| v.concat();
        let w: Vec<Vec<u8>> = (0..4).map(|i| block(&whole, i)).collect();
        assert!(open(&join(&[w[1].clone(), w[0].clone(), w[2].clone(), w[3].clone()])).is_err(), "exchanged");
        assert!(open(&join(&[w[0].clone(), w[1].clone(), w[1].clone(), w[3].clone()])).is_err(), "repeated");
        assert!(open(&join(&[w[0].clone(), w[1].clone(), w[3].clone()])).is_err(), "missing");
        for n in 0..4 { assert!(open(&join(&w[..n])).is_err(), "cut to {n} blocks"); }
        // The same contents sealed again: no block of one fits into the other.
        let again = sealed::seal(&KEY, of, 0, sealed::START, &body).unwrap();
        for i in 0..4 {
            let mut m = w.clone();
            m[i] = block(&again, i);
            assert!(open(&join(&m)).is_err(), "block {i} of another version");
        }
        for (ino, owner) in [(8, 1000), (9, 1001)] { assert!(sealed::open(&KEY, sealed::Of { ino, owner }, 0, sealed::START, &whole).is_err()); }
        for at in [0, 30, BLOCK - 1, BLOCK, whole.len() - 1] { let mut m = whole.clone(); m[at] ^= 1; assert!(open(&m).is_err(), "byte {at}"); }
        // Lengths no file has.
        assert_eq!((sealed::plain_len(0), sealed::plain_len(39), sealed::plain_len(40), sealed::plain_len(BLOCK as u64 + 39)), (None, None, Some(0), None));
        assert!(open(&sealed::seal(&KEY, of, 0, sealed::START, b"").unwrap()).unwrap().is_empty());
        for n in [1, sealed::BODY - 1, sealed::BODY, sealed::BODY + 1, 2 * sealed::BODY] {
            let b = sealed::seal(&KEY, of, 0, sealed::START, &body[..n]).unwrap();
            assert_eq!(sealed::plain_len(b.len() as u64), Some(n as u64));
            assert!(open(&b).unwrap() == body[..n]);
        }
    }

    /// A volume from before the block-by-block form keeps the old one, readable by the kernel before this, until
    /// the admin says otherwise; then each file changes over when it is next written, and both forms are read.
    #[test]
    fn an_older_volume_keeps_the_whole_file_seal_until_upgraded() {
        let mut fs = AuraFs::format_plain(RamDisk::new(4096), "t", 1, 7, Compression::None).unwrap();
        for (p, owner) in [("/home", 0), ("/home/alice", 1000)] { fs.provision_dir(p, owner, Sphere::Private).unwrap(); }
        fs.set_sphere(&Cred::KERNEL, "/home", Sphere::System).unwrap();
        fs.sb.chunked = false;
        fs.commit().unwrap();
        let mut fs = AuraFs::mount(fs.into_device(), 2).unwrap();
        assert!(!fs.sealed_by_block());
        fs.unlock(1000, KEY);
        let (a, b) = ("/home/alice/a", "/home/alice/b");
        let body = std::vec![5u8; 9000];
        for f in [a, b] { fs.write_file(&ALICE, f, &body, false).unwrap(); fs.write_file(&ALICE, f, b"x", true).unwrap(); }
        let flags = |fs: &mut AuraFs<RamDisk>, p: &str| { let i = fs.stat(&ALICE, p).unwrap().ino; fs.inode(i).unwrap().flags };
        assert_eq!(flags(&mut fs, a), F_ENCRYPTED);
        assert_eq!(fs.begin(&ALICE, a, 0), Err(FsError::Unsupported));
        assert_eq!(fs.upgrade(&ALICE), Err(FsError::Denied));
        fs.upgrade(&Cred::KERNEL).unwrap();
        let mut fs = AuraFs::mount(fs.into_device(), 3).unwrap();
        assert!(fs.sealed_by_block());
        assert_eq!(fs.stat(&ALICE, a).unwrap().size, 9001);
        assert_eq!(fs.write_file(&ALICE, a, b"y", true), Err(FsError::Locked));
        fs.unlock(1000, KEY);
        fs.write_file(&ALICE, a, b"y", true).unwrap();
        fs.write_file(&ALICE, a, b"z", true).unwrap();
        assert_eq!((flags(&mut fs, a), flags(&mut fs, b)), (F_ENCRYPTED | F_CHUNKED, F_ENCRYPTED));
        assert_eq!(fs.stat(&ALICE, a).unwrap().size, 9003);
        assert_eq!(fs.read_file(&ALICE, a).unwrap(), [body.as_slice(), b"xyz"].concat());
        assert_eq!(fs.read_file(&ALICE, b).unwrap(), [body.as_slice(), b"x"].concat());
        // A new key, and publishing, take either form; a public file has sums.
        fs.rekey_begin(1000, [8; 32]).unwrap();
        assert_eq!(fs.rekey_rest(1000).unwrap(), (2, 0));
        fs.rekey_end(1000);
        assert_eq!(fs.read_file(&ALICE, a).unwrap().len(), 9003);
        fs.set_sphere(&ALICE, a, Sphere::Public).unwrap();
        assert_eq!(flags(&mut fs, a), F_CHECKED);
        assert_eq!(fs.read_file(&ALICE, a).unwrap().len(), 9003);
        assert!(fs.check().unwrap().errors.is_empty());
        assert_eq!(AuraFs::format_shared(RamDisk::new(2048), "s", 1, 1, Compression::None).unwrap().upgrade(&Cred::KERNEL), Err(FsError::Unsupported));
    }

    // ------------------------------------------------------------- fault injection (roadmap Sprint 2)

    /// Records every write and flush, in order, so a test can rebuild what any crash would have left on disk.
    enum Ev { Write(u64, Vec<u8>), Flush }
    struct Recorder { disk: RamDisk, log: Vec<Ev> }
    impl BlockDevice for Recorder {
        fn block_count(&self) -> u64 { self.disk.block_count() }
        fn read_block(&mut self, n: u64, b: &mut [u8]) -> Result<()> { self.disk.read_block(n, b) }
        fn write_block(&mut self, n: u64, b: &[u8]) -> Result<()> { self.log.push(Ev::Write(n, b.to_vec())); self.disk.write_block(n, b) }
        fn flush(&mut self) -> Result<()> { self.log.push(Ev::Flush); Ok(()) }
    }

    /// The workload every fault test runs: a new three-block file and an edit of an existing one.
    fn fault_workload<D: BlockDevice>(fs: &mut AuraFs<D>, new: &[u8]) -> (Result<()>, Result<()>) {
        (fs.write_file(&ALICE, "/home/alice/new.bin", new, false), fs.write_file(&ALICE, "/home/alice/notes.md", b"edited", false))
    }

    /// After any fault the volume must mount, check clean, and hold each file either as before or as written.
    fn assert_old_or_new(disk: RamDisk, new: &[u8], what: &str) -> (bool, bool) {
        let mut fs = AuraFs::mount(disk, 6).unwrap_or_else(|e| panic!("{what}: mount {e:?}"));
        let rep = fs.check().unwrap();
        assert!(rep.errors.is_empty(), "{what}: {:?}", rep.errors);
        let made = match fs.read_file(&ALICE, "/home/alice/new.bin") {
            Ok(d) => { assert_eq!(d, new, "{what}: new.bin"); true }
            Err(e) => { assert_eq!(e, FsError::NotFound, "{what}: new.bin"); false }
        };
        let n = fs.read_file(&ALICE, "/home/alice/notes.md").unwrap_or_else(|e| panic!("{what}: notes {e:?}"));
        assert!(n == b"hello" || n == b"edited", "{what}: notes {:?}", n);
        (made, n == b"edited")
    }

    /// Small deterministic generator, so a failing case can be rerun.
    fn lcg(x: &mut u64) -> u64 { *x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407); *x >> 33 }

    #[test]
    fn survives_reordered_writes_between_flushes() {
        // A drive with a volatile cache may persist any subset of the writes since the last flush, in any order.
        let base = vol().into_device().data;
        let new = std::vec![7u8; BLOCK * 3 + 5];
        let mut fs = AuraFs::mount(Recorder { disk: RamDisk::from_bytes(base.clone()), log: Vec::new() }, 5).unwrap();
        let (a, b) = fault_workload(&mut fs, &new);
        a.unwrap(); b.unwrap();
        let log = fs.into_device().log;
        let flushes = log.iter().filter(|e| matches!(e, Ev::Flush)).count();
        assert!(flushes >= 2, "the workload must flush ({flushes})");
        let mut cases = 0;
        for cut in 0..=log.len() {
            // Everything before the last flush at or before `cut` is stable; later writes may or may not be.
            let stable_to = log[..cut].iter().rposition(|e| matches!(e, Ev::Flush)).map_or(0, |i| i + 1);
            for seed in 0..6u64 {
                let mut disk = RamDisk::from_bytes(base.clone());
                for e in &log[..stable_to] { if let Ev::Write(n, d) = e { disk.write_block(*n, d).unwrap(); } }
                let mut x = seed ^ (cut as u64) << 8;
                let mut pending: Vec<&Ev> = log[stable_to..cut].iter().collect();
                // Persist a random subset in a random order (later picks overwrite earlier ones).
                for i in (1..pending.len()).rev() { let j = (lcg(&mut x) as usize) % (i + 1); pending.swap(i, j); }
                for e in pending { if let Ev::Write(n, d) = e { if lcg(&mut x) % 2 == 0 { disk.write_block(*n, d).unwrap(); } } }
                assert_old_or_new(disk, &new, &format!("cut {cut} seed {seed}"));
                cases += 1;
            }
        }
        assert!(cases > 50);
    }

    /// Fails writes with an I/O error: the `fail` numbered writes (0-based), or every write from `from` on.
    struct FailingWrites { disk: RamDisk, writes: usize, fail: Option<usize>, from: Option<usize> }
    impl BlockDevice for FailingWrites {
        fn block_count(&self) -> u64 { self.disk.block_count() }
        fn read_block(&mut self, n: u64, b: &mut [u8]) -> Result<()> { self.disk.read_block(n, b) }
        fn write_block(&mut self, n: u64, b: &[u8]) -> Result<()> {
            let i = self.writes;
            self.writes += 1;
            if self.fail == Some(i) || self.from.is_some_and(|f| i >= f) { return Err(FsError::Io); }
            self.disk.write_block(n, b)
        }
    }

    #[test]
    fn io_errors_at_every_write_leave_a_consistent_volume() {
        let base = vol().into_device().data;
        let new = std::vec![3u8; BLOCK * 3 + 9];
        let mut probe = AuraFs::mount(FailingWrites { disk: RamDisk::from_bytes(base.clone()), writes: 0, fail: None, from: None }, 5).unwrap();
        let at_mount = probe.device().writes;
        let _ = fault_workload(&mut probe, &new);
        let writes = probe.device().writes - at_mount;
        for k in 0..writes {
            // The device dies at write k: the call reports the error and nothing that follows reaches the disk.
            let mut fs = AuraFs::mount(FailingWrites { disk: RamDisk::from_bytes(base.clone()), writes: 0, fail: None, from: None }, 5).unwrap();
            fs.device().from = Some(at_mount + k);
            let (a, b) = fault_workload(&mut fs, &new);
            assert!(a.is_err() || b.is_err(), "dead at write {k}: an error must be reported");
            assert_old_or_new(fs.into_device().disk, &new, &format!("dead at write {k}"));

            // One write fails and the device recovers: the program carries on, then syncs.
            let mut fs = AuraFs::mount(FailingWrites { disk: RamDisk::from_bytes(base.clone()), writes: 0, fail: None, from: None }, 5).unwrap();
            fs.device().fail = Some(at_mount + k);
            let (a, b) = fault_workload(&mut fs, &new);
            assert!(a.is_err() || b.is_err(), "write {k} failed: an error must be reported");
            let later = fs.write_file(&ALICE, "/home/alice/later.txt", b"after the error", false);
            let _ = fs.sync();
            let disk = fs.into_device().disk;
            assert_old_or_new(RamDisk::from_bytes(disk.data.clone()), &new, &format!("write {k} failed"));
            let mut fs = AuraFs::mount(disk, 6).unwrap();
            if later.is_ok() {
                assert_eq!(fs.read_file(&ALICE, "/home/alice/later.txt").unwrap(), b"after the error", "write {k} failed: a later write that succeeded was lost");
            }
        }
    }

    #[test]
    fn torn_sector_writes_are_detected_or_harmless() {
        // A power cut in the middle of a 4 KiB write: only its first sectors reach the medium.
        let base = vol().into_device().data;
        let new = std::vec![5u8; BLOCK * 3 + 1];
        let mut fs = AuraFs::mount(Recorder { disk: RamDisk::from_bytes(base.clone()), log: Vec::new() }, 5).unwrap();
        let (a, b) = fault_workload(&mut fs, &new);
        a.unwrap(); b.unwrap();
        let log = fs.into_device().log;
        for (i, e) in log.iter().enumerate() {
            let Ev::Write(n, d) = e else { continue };
            for sectors in [1usize, 4, 7] {
                let mut disk = RamDisk::from_bytes(base.clone());
                for e in &log[..i] { if let Ev::Write(n, d) = e { disk.write_block(*n, d).unwrap(); } }
                let at = *n as usize * BLOCK;
                disk.data[at..at + sectors * 512].copy_from_slice(&d[..sectors * 512]);
                assert_old_or_new(disk, &new, &format!("write {i} torn after {sectors} sectors"));
            }
        }
    }

    /// Models a write-back cache: only a successful flush persists writes.
    struct WriteBack {
        stable: RamDisk,
        cached: BTreeMap<u64, Vec<u8>>,
        flushes: usize,
        fail_on: Option<usize>,
        writes: usize,
    }
    impl BlockDevice for WriteBack {
        fn block_count(&self) -> u64 { self.stable.block_count() }
        fn read_block(&mut self, n: u64, b: &mut [u8]) -> Result<()> {
            if let Some(d) = self.cached.get(&n) { b.copy_from_slice(d); Ok(()) }
            else { self.stable.read_block(n, b) }
        }
        fn write_block(&mut self, n: u64, b: &[u8]) -> Result<()> {
            self.writes += 1;
            self.cached.insert(n, b.to_vec());
            Ok(())
        }
        fn flush(&mut self) -> Result<()> {
            self.flushes += 1;
            if self.fail_on == Some(self.flushes) { return Err(FsError::Io); }
            for (n, data) in core::mem::take(&mut self.cached) {
                self.stable.write_block(n, &data)?;
            }
            Ok(())
        }
    }

    #[test]
    fn large_cow_write_survives_each_failed_barrier() {
        let base = vol().into_device().data;
        let old = vec![0x33; BLOCK * 80 + 3];
        let new = vec![0x99; BLOCK * 84 + 19];
        let path = "/home/alice/big";
        let mut base = AuraFs::mount(RamDisk::from_bytes(base), 5).unwrap();
        assert!(old.len() > base.journal_blocks() as usize * BLOCK);
        base.write_file(&ALICE, path, &old, false).unwrap();
        assert_eq!(base.journal_stats().unjournaled, 0);
        let ino = base.resolve(&ALICE, path).unwrap();
        let old_extents = base.inode(ino).unwrap().extents;
        let base = base.into_device().into_bytes();
        for stop in 1..=4 {
            let dev = WriteBack { stable: RamDisk::from_bytes(base.clone()), cached: BTreeMap::new(),
                flushes: 0, fail_on: None, writes: 0 };
            let mut fs = AuraFs::mount(dev, 5).unwrap();
            fs.device().fail_on = Some(fs.device().flushes + stop);
            let result = fs.write_file(&ALICE, path, &new, false);
            if stop <= 3 {
                assert_eq!(result, Err(FsError::Io), "barrier {stop}");
                let writes = fs.device().writes;
                fs.device().fail_on = None;
                assert_eq!(fs.sync(), Err(FsError::Io));
                assert_eq!(fs.device().writes, writes);
            } else {
                assert_eq!(result, Ok(()));
                // Only that the journal is done with is not safe yet: the next flush takes it along.
                let js = u64::from(fs.sb.journal_start);
                assert_eq!(fs.device().cached.keys().copied().collect::<Vec<_>>(), [js]);
                assert_eq!(fs.journal_stats().unjournaled, 0);
            }
            let disk = fs.into_device().stable;
            for e in &old_extents {
                let range = e.start as usize * BLOCK..(e.start + e.len) as usize * BLOCK;
                assert_eq!(&disk.data[range.clone()], &base[range], "old extent overwritten at barrier {stop}");
            }
            let mut fs = AuraFs::mount(disk, 6).unwrap();
            assert!(fs.check().unwrap().errors.is_empty());
            // (After the first, that the change of the mount itself was done with had not been made safe.)
            assert_eq!(fs.replays(), u32::from(stop != 2));
            let want = if stop <= 2 { &old } else { &new };
            assert_eq!(&fs.read_file(&ALICE, path).unwrap(), want);
        }
    }

    #[test]
    fn failed_cow_edit_leaves_no_inode_or_allocation_changes() {
        let mut fs = vol();
        let n = fs.usage().free_blocks;
        let full = vec![0x55; (n as usize - 3) * checked::BODY];
        fs.write_file(&ALICE, "/home/alice/full", &full, false).unwrap();
        let before = fs.usage().free_blocks;
        let disk = fs.device().data.clone();
        assert_eq!(fs.write_file(&ALICE, "/home/alice/full", &full, false), Err(FsError::NoSpace));
        assert_eq!(fs.write_file(&ALICE, "/home/alice/missing", &full, false), Err(FsError::NoSpace));
        assert!(!fs.exists(&ALICE, "/home/alice/missing"));
        assert_eq!(fs.usage().free_blocks, before);
        assert_eq!(fs.device().data, disk);
        fs.sync().unwrap();
        let mut fs = AuraFs::mount(fs.into_device(), 9).unwrap();
        assert!(!fs.exists(&ALICE, "/home/alice/missing"));
        assert!(fs.read_file(&ALICE, "/home/alice/full").unwrap() == full);
        assert!(fs.check().unwrap().errors.is_empty());
    }

    #[test]
    fn oversized_metadata_is_rejected_before_writing() {
        let mut fs = vol();
        let before = fs.device().data.clone();
        // (The new contents are in a free block.)
        let used: Vec<usize> = (0..fs.sb.total as usize).filter(|&b| b < fs.sb.data_start as usize || fs.bit(b as u32)).collect();
        let cap = fs.sb.journal_blocks;
        fs.sb.journal_blocks = 2; // one metadata slot: a file update needs more
        assert_eq!(fs.write_file(&ALICE, "/home/alice/notes.md", b"no", false), Err(FsError::TooLarge));
        assert!(used.iter().all(|b| fs.device().data[b * BLOCK..(b + 1) * BLOCK] == before[b * BLOCK..(b + 1) * BLOCK]));
        fs.sb.journal_blocks = cap;
        assert_eq!(fs.read_file(&ALICE, "/home/alice/notes.md").unwrap(), b"hello");
        assert!(fs.check().unwrap().errors.is_empty());
    }

    #[test]
    fn a_block_in_use_that_is_marked_free_is_not_given_away() {
        let mut fs = vol();
        let ino = fs.resolve(&ALICE, "/home/alice/notes.md").unwrap();
        let block = fs.inode(ino).unwrap().extents[0].start as usize;
        let bitmap = fs.sb.bitmap_start as usize * BLOCK;
        let mut disk = fs.into_device();
        disk.data[bitmap + block / 8] &= !(1 << (block % 8));
        let mut fs = AuraFs::mount(disk, 9).unwrap();
        assert_eq!(fs.found(), ["1 block(s) in use were marked free; put right"]);
        assert!(fs.bit(block as u32) && fs.check().unwrap().errors.is_empty());
        let mut fs = AuraFs::mount(fs.into_device(), 10).unwrap();
        assert!(fs.found().is_empty());
        assert_eq!(fs.read_file(&ALICE, "/home/alice/notes.md").unwrap(), b"hello");
    }

    #[test]
    fn torn_primary_recovers_and_replays_from_immutable_superblock() {
        let base = vol().into_device();
        for pending in [false, true] {
            let disk = RamDisk::from_bytes(base.data.clone());
            let dev = WriteBack { stable: disk, cached: BTreeMap::new(), flushes: 0, fail_on: None, writes: 0 };
            let mut fs = AuraFs::mount(dev, 7).unwrap();
            if pending {
                // Keep the committed journal, but lose the incomplete home write.
                fs.device().fail_on = Some(fs.device().flushes + 3);
                assert_eq!(fs.write_file(&ALICE, "/home/alice/notes.md", b"replacement", false), Err(FsError::Io));
            } else {
                // With nothing to write, one flush: what the last change left to do.
                let (writes, flushes) = (fs.device().writes, fs.device().flushes);
                fs.sync().unwrap();
                assert_eq!((fs.device().writes, fs.device().flushes), (writes, flushes + 1));
            }
            let mut raw = fs.into_device().stable;
            let anchor = raw.data[BLOCK..2 * BLOCK].to_vec();
            // Simulate a torn 4 KiB write that takes out both magic and CRC.
            raw.data[..512].fill(0x93);
            assert!(!probe(&raw.data[..BLOCK]));
            assert!(probe_recovery(&anchor, raw.block_count()));
            let mut fs = AuraFs::mount(raw, 8).unwrap();
            let expected: &[u8] = if pending { b"replacement" } else { b"hello" };
            assert_eq!(fs.read_file(&ALICE, "/home/alice/notes.md").unwrap(), expected);
            assert_eq!(fs.journal_stats().replayed, u32::from(pending));
            assert!(fs.check().unwrap().errors.is_empty());
            let mut repaired = fs.into_device();
            assert!(Super::decode(&repaired.data[..BLOCK]).is_ok());
            assert_eq!(&repaired.data[BLOCK..2 * BLOCK], &anchor);
            repaired.data[..2 * BLOCK].fill(0);
            assert!(AuraFs::mount(repaired, 9).is_err());
        }
    }

    #[test]
    fn transparent_compression_is_checked_and_preserves_logical_bytes() {
        for codec in [Compression::Lz4, Compression::Zstd] {
            let mut fs = AuraFs::format_with_compression(RamDisk::new(256), "test", 12, 1, codec).unwrap();
            fs.provision_dir("/public", 1000, Sphere::Public).unwrap();
            let p = "/public/blob";
            let mut content = vec![0; BLOCK * 4 + 51];
            // Both compressed and raw chunks in the same file.
            let mut state = 1u32;
            for b in &mut content[BLOCK..2 * BLOCK] {
                state ^= state << 13; state ^= state >> 17; state ^= state << 5;
                *b = state as u8;
            }
            fs.provision_file(p, 1000, Sphere::Public, NodeKind::File, &content).unwrap();
            let info = fs.stat(&ALICE, p).unwrap();
            assert_eq!(info.size, content.len() as u64);
            assert!(info.blocks < 5, "{codec:?} did not save blocks");
            assert_ne!(fs.inode(info.ino).unwrap().flags & F_COMPRESSED, 0);
            let mut fs = AuraFs::mount(fs.into_device(), 42).unwrap();
            assert_eq!(fs.read_file(&BOB, p).unwrap(), content);
            assert!(fs.check().unwrap().errors.is_empty());
            let inode = fs.inode(info.ino).unwrap();
            let raw = fs.read_raw(&Cred::KERNEL, p).unwrap().1;
            let mut corrupt = raw.clone();
            corrupt[2] ^= 1;
            assert_eq!(compression::unpack(codec, &corrupt, content.len()), Err(FsError::Corrupt));
            assert_eq!(compression::unpack(codec, &raw[..raw.len() - 1], content.len()), Err(FsError::Corrupt));
            assert_eq!(compression::unpack(codec, &raw, compression::MAX_LOGICAL + 1), Err(FsError::Corrupt));
            fs.unlock(1000, [42; 32]);
            fs.set_sphere(&ALICE, p, Sphere::Private).unwrap();
            let updated = fs.inode(info.ino).unwrap();
            assert_eq!(updated.flags & (F_COMPRESSED | F_ENCRYPTED), F_ENCRYPTED);
            assert_ne!(updated.extents[0].start, inode.extents[0].start);
            assert_eq!(fs.read_file(&BOB, p), Err(FsError::Denied));
            assert_eq!(fs.read_file(&ALICE, p).unwrap(), content);
        }
    }

    #[test]
    fn check_is_clean_and_v1_volumes_still_mount() {
        let mut fs = vol();
        let r = fs.check().unwrap();
        assert!(r.errors.is_empty(), "{:?}", r.errors);
        assert_eq!((r.dirs, r.files), (5, 1));
        assert_eq!(fs.version(), VERSION);
        assert!(fs.journal_stats().transactions > 0);
        // Downgrade the superblock to v1 (no journal fields): it still mounts, unjournaled.
        let mut dev = fs.into_device();
        let mut b = std::vec![0u8; BLOCK];
        dev.read_block(0, &mut b).unwrap();
        wr32(&mut b, 8, 1);
        for x in &mut b[116..136] { *x = 0; }
        let c = crc32(&b[..508]); wr32(&mut b, 508, c);
        dev.write_block(0, &b).unwrap();
        let mut fs = AuraFs::mount(dev, 9).unwrap();
        assert_eq!(fs.version(), 1);
        fs.write_file(&ALICE, "/home/alice/v1.txt", b"ok", false).unwrap();
        assert_eq!(fs.journal_stats().unjournaled, 2); // mount + write, both in place
    }

    #[test]
    fn access_lists_extend_spheres_and_survive_remount() {
        let mut fs = vol();
        assert_eq!(fs.read_file(&BOB, "/home/alice/notes.md"), Err(FsError::Denied));
        assert_eq!(fs.set_acl(&BOB, "/home/alice/notes.md", 1001, ACL_READ), Err(FsError::Denied), "only the owner grants");
        fs.set_acl(&ALICE, "/home/alice", 1001, ACL_READ).unwrap();
        fs.set_acl(&ALICE, "/home/alice/notes.md", 1001, ACL_READ).unwrap();
        assert_eq!(fs.read_file(&BOB, "/home/alice/notes.md").unwrap(), b"hello");
        assert!(fs.list(&BOB, "/home/alice").unwrap().iter().any(|l| l.name == "notes.md"));
        assert_eq!(fs.write_file(&BOB, "/home/alice/notes.md", b"x", false), Err(FsError::Denied), "read is not write");
        assert_eq!(fs.write_file(&BOB, "/home/alice/new.txt", b"x", false), Err(FsError::Denied));
        fs.set_acl(&ALICE, "/home/alice/notes.md", 1001, ACL_READ | ACL_WRITE).unwrap();
        fs.write_file(&BOB, "/home/alice/notes.md", b"edited by bob", false).unwrap();
        assert_eq!(fs.stat(&ALICE, "/home/alice/notes.md").unwrap().owner, 1000, "a writer does not take ownership");
        assert_eq!(fs.remove(&BOB, "/home/alice/notes.md"), Err(FsError::Denied), "only the owner removes");
        fs.set_acl(&ALICE, "/home/alice", 1001, ACL_READ | ACL_WRITE).unwrap();
        fs.write_file(&BOB, "/home/alice/from-bob.txt", b"hi", false).unwrap();
        assert_eq!(fs.attrs(&ALICE, "/home/alice").unwrap().acl, vec![(1001, ACL_READ | ACL_WRITE)]);
        // System stays admin-only whatever the list says.
        assert_eq!(fs.set_acl(&ALICE, "/home", 1000, ACL_WRITE), Err(FsError::Denied));
        fs.set_acl(&Cred::KERNEL, "/home", 1001, ACL_WRITE).unwrap();
        assert_eq!(fs.make_dir(&BOB, "/home/carol"), Err(FsError::Denied));
        let r = fs.check().unwrap();
        assert!(r.errors.is_empty(), "{:?}", r.errors);
        let mut fs = AuraFs::mount(fs.into_device(), 2).unwrap();
        assert_eq!(fs.read_file(&BOB, "/home/alice/notes.md").unwrap(), b"edited by bob");
        fs.set_acl(&ALICE, "/home/alice/notes.md", 1001, 0).unwrap();
        assert_eq!(fs.read_file(&BOB, "/home/alice/notes.md"), Err(FsError::Denied));
        assert!(fs.attrs(&ALICE, "/home/alice/notes.md").unwrap().acl.is_empty());
        for u in 0..ACL_MAX as u32 { fs.set_acl(&BOB, "/home/alice/from-bob.txt", 2000 + u, ACL_READ).unwrap(); }
        assert_eq!(fs.set_acl(&BOB, "/home/alice/from-bob.txt", 9999, ACL_READ), Err(FsError::TooLarge));
        let before = fs.usage().free_blocks;
        fs.remove(&BOB, "/home/alice/from-bob.txt").unwrap();
        assert!(fs.usage().free_blocks >= before + 2, "data and attribute blocks are freed");
        assert!(fs.check().unwrap().errors.is_empty());
    }

    #[test]
    fn extended_attributes() {
        let mut fs = vol();
        fs.xattr_set(&ALICE, "/home/alice/notes.md", "user.tag", Some(b"draft")).unwrap();
        fs.xattr_set(&ALICE, "/home/alice/notes.md", "user.mime", Some(b"text/markdown")).unwrap();
        fs.xattr_set(&ALICE, "/home/alice/notes.md", "user.tag", Some(b"final")).unwrap();
        assert_eq!(fs.xattr_get(&ALICE, "/home/alice/notes.md", "user.tag").unwrap(), b"final");
        assert_eq!(fs.xattr_get(&BOB, "/home/alice/notes.md", "user.tag"), Err(FsError::Denied));
        assert_eq!(fs.xattr_set(&ALICE, "/home/alice/notes.md", "system.label", Some(b"x")), Err(FsError::Denied));
        assert_eq!(fs.xattr_set(&ALICE, "/home/alice/notes.md", "bad name", Some(b"x")), Err(FsError::InvalidName));
        assert_eq!(fs.xattr_set(&ALICE, "/home/alice/notes.md", "user.big", Some(&[0u8; XATTR_VALUE_MAX + 1])), Err(FsError::TooLarge));
        // Many values that fit alone overflow the block together.
        let mut overflowed = false;
        for i in 0..8 {
            match fs.xattr_set(&ALICE, "/home/alice/notes.md", &format!("user.v{}", i), Some(&[1u8; XATTR_VALUE_MAX])) {
                Err(FsError::TooLarge) => { overflowed = true; break; }
                r => r.unwrap(),
            }
        }
        assert!(overflowed);
        fs.write_file(&ALICE, "/home/alice/notes.md", b"new body", false).unwrap();
        let mut fs = AuraFs::mount(fs.into_device(), 2).unwrap();
        let a = fs.attrs(&ALICE, "/home/alice/notes.md").unwrap();
        assert!(a.xattrs.iter().any(|(k, v)| k == "user.mime" && v == b"text/markdown"), "kept across rewrites and remounts");
        fs.xattr_set(&ALICE, "/home/alice/notes.md", "user.tag", None).unwrap();
        assert_eq!(fs.xattr_get(&ALICE, "/home/alice/notes.md", "user.tag"), Err(FsError::NotFound));
        assert_eq!(fs.xattr_set(&ALICE, "/home/alice/notes.md", "user.tag", None), Err(FsError::NotFound));
        fs.copy(&ALICE, "/home/alice/notes.md", "/home/alice/copy.md").unwrap();
        assert!(fs.attrs(&ALICE, "/home/alice/copy.md").unwrap().xattrs.is_empty(), "a copy starts without attributes");
        assert!(fs.check().unwrap().errors.is_empty());
    }

    #[test]
    fn quotas_limit_growth_but_not_cleanup() {
        let mut fs = vol();
        assert_eq!(fs.set_quota(&ALICE, 1000, 4), Err(FsError::Denied));
        let used = fs.quota(1000).0;
        fs.set_quota(&Cred::KERNEL, 1000, used + 3).unwrap();
        assert_eq!(fs.quota(1000), (used, Some(used + 3)));
        fs.write_file(&ALICE, "/home/alice/a.bin", &[1u8; 2 * BLOCK], false).unwrap();
        assert_eq!(fs.write_file(&ALICE, "/home/alice/b.bin", &[1u8; 2 * BLOCK], false), Err(FsError::Quota));
        assert!(!fs.exists(&ALICE, "/home/alice/b.bin"), "the failed write left nothing behind");
        assert_eq!(fs.write_file(&ALICE, "/home/alice/a.bin", &[1u8; 5 * BLOCK], false), Err(FsError::Quota));
        assert_eq!(fs.read_file(&ALICE, "/home/alice/a.bin").unwrap().len(), 2 * BLOCK);
        fs.write_file(&BOB, "/home/bob/big.bin", &[1u8; 8 * BLOCK], false).unwrap();
        // Lower the limit below use: shrinking and removing still work.
        fs.set_quota(&Cred::KERNEL, 1000, 1).unwrap();
        fs.write_file(&ALICE, "/home/alice/a.bin", &[1u8; BLOCK], false).unwrap();
        fs.remove(&ALICE, "/home/alice/a.bin").unwrap();
        let mut fs = AuraFs::mount(fs.into_device(), 2).unwrap();
        assert_eq!(fs.quotas(), vec![(1000, fs.owner_usage(1000), 1)]);
        fs.set_quota(&Cred::KERNEL, 1000, 0).unwrap();
        assert!(fs.quotas().is_empty());
        fs.write_file(&ALICE, "/home/alice/b.bin", &[1u8; 2 * BLOCK], false).unwrap();
        assert!(fs.check().unwrap().errors.is_empty());
    }

    #[test]
    fn change_log_records_committed_edits_only() {
        let mut fs = vol();
        fs.write_file(&ALICE, "/home/alice/before.txt", b"x", false).unwrap();
        assert!(fs.take_changes().0.is_empty(), "nothing is kept until tracking starts");
        fs.track_changes(true);
        fs.write_file(&ALICE, "/home/alice/a.txt", b"one", false).unwrap();
        fs.write_file(&ALICE, "/home/alice/a.txt", b"two", true).unwrap();
        fs.make_dir(&ALICE, "/home/alice/d").unwrap();
        fs.rename(&ALICE, "/home/alice/a.txt", "/home/alice/d/b.txt").unwrap();
        fs.set_sphere(&ALICE, "/home/alice/d/b.txt", Sphere::Public).unwrap();
        fs.xattr_set(&ALICE, "/home/alice/d/b.txt", "user.k", Some(b"v")).unwrap();
        fs.remove(&ALICE, "/home/alice/d/b.txt").unwrap();
        assert_eq!(fs.write_file(&BOB, "/home/alice/x.txt", b"no", false), Err(FsError::Denied));
        assert_eq!(fs.remove(&ALICE, "/home/alice/d/missing"), Err(FsError::NotFound));
        let (ch, lost) = fs.take_changes();
        assert!(!lost);
        let got: Vec<(ChangeKind, &str)> = ch.iter().map(|c| (c.kind, c.path.as_str())).collect();
        assert_eq!(got, vec![
            (ChangeKind::Create, "/home/alice/a.txt"), (ChangeKind::Modify, "/home/alice/a.txt"),
            (ChangeKind::Create, "/home/alice/d"),
            (ChangeKind::MovedFrom, "/home/alice/a.txt"), (ChangeKind::MovedTo, "/home/alice/d/b.txt"),
            (ChangeKind::Attrib, "/home/alice/d/b.txt"), (ChangeKind::Attrib, "/home/alice/d/b.txt"),
            (ChangeKind::Remove, "/home/alice/d/b.txt"),
        ]);
        assert!(ch[3].cookie != 0 && ch[3].cookie == ch[4].cookie);
        assert_eq!(ch[7].node.sphere, Sphere::Public, "a removal carries the node as it was");
        assert!(!AuraFs::<RamDisk>::can_read(&BOB, &ch[0].node) && AuraFs::<RamDisk>::can_read(&BOB, &ch[7].node));
        // A failed edit publishes nothing, even when it got far.
        let used = fs.quota(1000).0;
        fs.set_quota(&Cred::KERNEL, 1000, used).unwrap();
        fs.take_changes();
        assert_eq!(fs.write_file(&ALICE, "/home/alice/big.bin", &[0u8; 3 * BLOCK], false), Err(FsError::Quota));
        assert!(fs.take_changes().0.is_empty());
        fs.set_quota(&Cred::KERNEL, 1000, 0).unwrap();
        fs.take_changes();
        for i in 0..CHANGES_MAX / 2 + 1 { fs.touch(&ALICE, &format!("/home/alice/t{}", i % 8)).unwrap(); fs.touch(&ALICE, "/home/alice/t0").unwrap(); }
        let (ch, lost) = fs.take_changes();
        assert!(lost && ch.len() == CHANGES_MAX);
        fs.track_changes(false);
        fs.touch(&ALICE, "/home/alice/t0").unwrap();
        assert!(fs.take_changes().0.is_empty());
    }

    #[test]
    fn shred_scrub_and_key_rotation() {
        let mut fs = vol();
        let k1 = [1u8; 32];
        fs.unlock(1000, k1);
        fs.encrypt_owned(1000).unwrap();
        fs.write_file(&ALICE, "/home/alice/b.txt", b"second", false).unwrap();
        fs.write_file(&Cred::KERNEL, "/public/plain.txt", &[b'Q'; 3 * checked::BODY], false).unwrap();
        let has_q = |fs: &mut AuraFs<RamDisk>| fs.device().data.windows(64).any(|w| w.iter().all(|&b| b == b'Q'));
        assert!(has_q(&mut fs));
        assert_eq!(fs.shred(&Cred::KERNEL, "/public/plain.txt").unwrap(), 3);
        assert!(!has_q(&mut fs), "the shredded blocks are zero");
        assert!(fs.read_file(&Cred::KERNEL, "/public/plain.txt").is_err());
        // Older copies left by copy-on-write rewrites are reached by a scrub of free space.
        fs.write_file(&Cred::KERNEL, "/public/v.txt", &[b'Z'; BLOCK], false).unwrap();
        fs.write_file(&Cred::KERNEL, "/public/v.txt", b"short", false).unwrap();
        assert!(fs.device().data.windows(64).any(|w| w.iter().all(|&b| b == b'Z')));
        assert_eq!(fs.scrub_free(&ALICE), Err(FsError::Denied));
        assert!(fs.scrub_free(&Cred::KERNEL).unwrap() > 100);
        assert!(!fs.device().data.windows(64).any(|w| w.iter().all(|&b| b == b'Z')));
        assert!(fs.check().unwrap().errors.is_empty());
        // Rotation: every file opens with the new key and not the old one.
        let k2 = [2u8; 32];
        assert_eq!(fs.rekey_begin(1000, k2).unwrap(), 2);
        assert_eq!(fs.rekey_begin(1000, [3; 32]), Err(FsError::Busy));
        assert_eq!(fs.rekey_rest(1000).unwrap(), (2, 0));
        assert_eq!(fs.rekey_rest(1000).unwrap(), (0, 0));
        fs.rekey_end(1000);
        assert_eq!(fs.read_file(&ALICE, "/home/alice/b.txt").unwrap(), b"second");
        let mut fs = AuraFs::mount(fs.into_device(), 2).unwrap();
        fs.unlock(1000, k1);
        assert_eq!(fs.read_file(&ALICE, "/home/alice/notes.md"), Err(FsError::Corrupt), "the old key no longer opens it");
        fs.unlock(1000, k2);
        assert_eq!(fs.read_file(&ALICE, "/home/alice/notes.md").unwrap(), b"hello");
        assert_eq!(AuraFs::mount(fs.into_device(), 3).unwrap().rekey_begin(1000, k1), Err(FsError::Locked));
    }

    #[test]
    fn repair_fixes_leaks_orphans_and_bad_entries() {
        let mut fs = vol();
        fs.write_file(&Cred::KERNEL, "/public/kept.txt", b"kept", false).unwrap();
        fs.write_file(&Cred::KERNEL, "/public/lost.txt", b"lost but found", false).unwrap();
        assert_eq!(fs.repair(&Cred::KERNEL).unwrap(), Vec::<String>::new(), "a clean volume needs nothing");
        // Damage: a leaked block, a file whose folder entry vanished, and an entry naming a free inode as a folder.
        let free = (fs.sb.data_start..fs.sb.total as u32).rev().find(|&b| !fs.bit(b)).unwrap();
        let public = fs.resolve(&Cred::KERNEL, "/public").unwrap();
        let lost = fs.resolve(&Cred::KERNEL, "/public/lost.txt").unwrap();
        let ghost = fs.alloc_inode().unwrap();
        fs.edit(|fs| {
            fs.set_bit(free, true);
            let mut ents: Vec<DirEntry> = fs.read_dir(public)?.into_iter().filter(|e| e.ino != lost).collect();
            ents.push(DirEntry { ino: ghost, kind: NodeKind::Dir, name: "ghost.txt".into() });
            fs.write_dir(public, &ents)?;
            fs.commit()
        }).unwrap();
        let errs = fs.check().unwrap().errors;
        assert!(errs.iter().any(|e| e.contains("allocated but not linked")), "{:?}", errs);
        assert!(errs.iter().any(|e| e.contains("1 block(s) are marked in use and belong to nothing")), "{:?}", errs);
        assert_eq!(fs.repair(&ALICE), Err(FsError::Denied));
        let fixed = fs.repair(&Cred::KERNEL).unwrap();
        assert!(fixed.iter().any(|l| l.contains("ghost.txt") && l.contains("free inode")), "{:?}", fixed);
        assert!(fixed.iter().any(|l| l.contains(&format!("back in its folder as /public/inode-{lost}"))), "{:?}", fixed);
        assert!(fixed.iter().any(|l| l.contains("leaked")) && fixed.len() == errs.len(), "{:?}", fixed);
        assert_eq!(fs.check().unwrap().errors, Vec::<String>::new());
        assert_eq!(fs.read_file(&Cred::KERNEL, &format!("/public/inode-{lost}")).unwrap(), b"lost but found");
        assert_eq!(fs.read_file(&Cred::KERNEL, "/public/kept.txt").unwrap(), b"kept");
        // The repair was committed: a fresh mount agrees.
        let mut fs = AuraFs::mount(fs.into_device(), 2).unwrap();
        assert_eq!(fs.check().unwrap().errors, Vec::<String>::new());
        assert_eq!(fs.repair(&Cred::KERNEL).unwrap(), Vec::<String>::new());
    }

    #[test]
    fn trim_discards_only_free_blocks() {
        let mut fs = vol();
        fs.write_file(&Cred::KERNEL, "/public/keep.txt", &[b'K'; 2 * BLOCK], false).unwrap();
        fs.write_file(&Cred::KERNEL, "/public/gone.txt", &[b'G'; 4 * BLOCK], false).unwrap();
        fs.remove(&Cred::KERNEL, "/public/gone.txt").unwrap();
        assert!(fs.device().data.windows(64).any(|w| w.iter().all(|&b| b == b'G')));
        assert_eq!(fs.trim_free(&ALICE), Err(FsError::Denied));
        let (blocks, ranges) = fs.trim_free(&Cred::KERNEL).unwrap();
        assert!(blocks > 4 && ranges >= 1, "{} blocks in {} ranges", blocks, ranges);
        assert!(!fs.device().data.windows(64).any(|w| w.iter().all(|&b| b == b'G')), "the freed blocks were discarded");
        assert_eq!(fs.read_file(&Cred::KERNEL, "/public/keep.txt").unwrap(), vec![b'K'; 2 * BLOCK]);
        assert!(fs.check().unwrap().errors.is_empty());
        let mut fs = AuraFs::mount(fs.into_device(), 2).unwrap();
        assert_eq!(fs.read_file(&Cred::KERNEL, "/public/keep.txt").unwrap(), vec![b'K'; 2 * BLOCK]);
    }

    #[test]
    fn paths_normalize() {
        assert_eq!(normalize("/home/alice", "../bob/./x"), "/home/bob/x");
        assert_eq!(normalize("/", ".."), "/");
        assert_eq!(split("/home/alice/a.txt"), ("/home/alice".into(), "a.txt".into()));
        assert_eq!(split("/top"), ("/".into(), "top".into()));
    }
}
