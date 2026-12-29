//! The AuroraOS virtual file system layer (1.0).
//!
//! One tree, many disks. AuraFS is always `/`; every other volume the kernel
//! can read is mounted under `/media/<name>`. Files, Find (UDSP), the Aura
//! Shell and the HTTP server all go through [`Vfs`], so they treat every disk
//! the same way.
//!
//! * [`Volume`] is the interface each foreign file system implements (FAT is
//!   the first: [`fat::Fat`]). Volumes know nothing about users.
//! * [`Vfs`] owns the AuraFS root plus a mount table and routes each path.
//!   It derefs to [`AuraFs`] for AuraFS-only features (keys, journal, check).
//! * Isolation still holds: foreign file systems have no Aurora owners, so
//!   each mount carries an [`Access`] rule enforced here. New disks are
//!   **admin-only** until the admin shares them with one user or everyone.
//!   Mounts a user may not see are absent from listings and from search,
//!   exactly like another user's private folder.
//! * [`part`] reads MBR and GPT partition tables and names the file systems
//!   it finds, including ones Aurora cannot open yet.
#![no_std]
extern crate alloc;

pub mod apfs;
pub mod aura;
pub mod backup;
mod binding;
mod changes;
mod copying;
mod reading;
pub mod exfat;
pub mod ext;
pub mod fat;
pub mod iso;
mod jbd2;
pub mod ntfs;
pub mod part;
mod parts;
mod tracked;
pub mod util;

use alloc::boxed::Box;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use core::cell::RefCell;
use core::ops::{Deref, DerefMut};

pub use binding::MappingBinding;
pub use changes::{Change, ChangeKind};
pub use copying::Copying;
pub use reading::Reading;
pub use aurafs::{normalize, AuraFs, BlockDevice, Cred, FsError, Listing, NodeKind, Result, Sphere, Stat, ADMIN_UID, SYSTEM_UID};

/// Where foreign volumes appear.
pub const MEDIA: &str = "/media";

/// The first component under /media, from a normalized absolute path.
/// A lock on a path below /media conservatively covers that entire mount
/// name, compared ASCII-case-insensitively, even for native fallback paths.
pub fn media_lock_domain(path: &str) -> Option<&str> {
    path.strip_prefix("/media/")?.split('/').next().filter(|n| !n.is_empty())
}

/// The only files the system writes on a boot partition (mounted read-only): the screen-mode setting the kernel
/// reads before it chooses the mode.
pub const BOOT_SETTINGS: &[&str] = &["/aurora/display.conf"];
/// Where a trial boot proves it ran healthily to the A/B boot selector (see boot-selector, `healthy`).
pub const BOOT_HEALTH: &str = "/aurora/slots/health";
/// The selector writes a fresh boot marker; this is never a shell-writable slot file.
pub const BOOT_VOLUME_MARKER: &str = "/aurora/slots/boot.id";
/// The boot selector's update history on the boot partition (one line per decision, newest last).
pub const BOOT_HISTORY: &str = "/aurora/slots/history";
/// What lies in the A/B slots, and beside them the manifest of a system that is there and that nobody has installed yet:
/// the boot selector looks at a slot only if its own manifest is in it.
pub const SLOT_FILES: &[&str] = &["a.efi", "a.man", "b.efi", "b.man", SLOT_NEXT];
pub const SLOT_NEXT: &str = "next.man";
/// Saved access rules, one line per volume: `<key> everyone|admin|user:<uid>`.
pub const VOLUMES_FILE: &str = "/etc/aura/volumes";

// ------------------------------------------------------------------ devices

/// Size of one addressable sector for foreign file systems.
pub const SECTOR: usize = 512;

/// A disk (or a slice of one) addressed in 512-byte sectors.
pub trait Sectors {
    fn sector_count(&self) -> u64;
    /// `buf.len()` is a multiple of 512.
    fn read_sectors(&mut self, lba: u64, buf: &mut [u8]) -> Result<()>;
    fn write_sectors(&mut self, lba: u64, buf: &[u8]) -> Result<()>;
    fn flush(&mut self) -> Result<()> { Ok(()) }
    /// Re-initialises the controller after sleep; false if it did not return.
    fn restart(&mut self) -> bool { true }
    /// Discards sectors `lba..lba + count` (TRIM); see [`BlockDevice::discard`].
    fn discard_sectors(&mut self, _lba: u64, _count: u64) -> Result<()> { Err(FsError::Unsupported) }
    /// See [`BlockDevice::health`].
    fn health(&mut self) -> Option<Vec<String>> { None }
    /// Sectors `lba..lba + count` will be read next; see [`BlockDevice::will_read`]. Answers how many it took note of.
    fn will_read_sectors(&mut self, _lba: u64, count: u64) -> u64 { count.max(1) }
    /// Most sectors that one transfer moves in one request, for who would gather more.
    fn max_sectors(&self) -> usize { 8 }
}

/// 512-byte sector view of a 4 KiB [`BlockDevice`], with a one-block cache.
pub struct Blocks<B: BlockDevice> { pub inner: B, cached: Option<u64>, buf: Vec<u8> }

impl<B: BlockDevice> Blocks<B> {
    pub fn new(inner: B) -> Self { Self { inner, cached: None, buf: vec![0; aurafs::BLOCK] } }
    /// Drops the cached block (after a controller reset).
    pub fn invalidate(&mut self) { self.cached = None; }
    fn load(&mut self, b: u64) -> Result<()> {
        if self.cached != Some(b) { self.cached = None; self.inner.read_block(b, &mut self.buf)?; self.cached = Some(b); }
        Ok(())
    }
}

const PER: u64 = (aurafs::BLOCK / SECTOR) as u64;
/// Most blocks in one request, whatever the device would take.
const RUN_MAX: usize = 64;
/// How much of a file or a table is read or written at once, in bytes: what the storage drivers move in one request.
const PIECE: usize = 128 << 10;

impl<B: BlockDevice> Sectors for Blocks<B> {
    fn sector_count(&self) -> u64 { self.inner.block_count().saturating_mul(PER) }
    fn read_sectors(&mut self, lba: u64, out: &mut [u8]) -> Result<()> {
        if out.len() % SECTOR != 0 { return Err(FsError::Io); }
        let end = lba.checked_add((out.len() / SECTOR) as u64).filter(|&end| end <= self.sector_count()).ok_or(FsError::Io)?.div_ceil(PER);
        let (mut done, mut said) = (0, 0);
        while done < out.len() {
            let s = lba + (done / SECTOR) as u64;
            let (b, o) = (s / PER, (s % PER) as usize * SECTOR);
            let n = (aurafs::BLOCK - o).min(out.len() - done);
            // (One block is no more than what reading it says.)
            if said == 0 { said = if self.cached == Some(b) || b + 1 == end { 1 } else { self.inner.will_read(b, end - b).max(1) }; }
            said -= 1;
            self.load(b)?;
            out[done..done + n].copy_from_slice(&self.buf[o..o + n]);
            done += n;
        }
        Ok(())
    }
    fn write_sectors(&mut self, lba: u64, data: &[u8]) -> Result<()> {
        if data.len() % SECTOR != 0 || lba.checked_add((data.len() / SECTOR) as u64).is_none_or(|end| end > self.sector_count()) { return Err(FsError::Io); }
        let mut done = 0;
        while done < data.len() {
            let s = lba + (done / SECTOR) as u64;
            let (b, o) = (s / PER, (s % PER) as usize * SECTOR);
            let whole = if o == 0 { ((data.len() - done) / aurafs::BLOCK).min(self.inner.max_run()).min(RUN_MAX) } else { 0 };
            if whole > 1 {
                // Whole blocks go in one request.
                if self.cached.is_some_and(|c| (b..b + whole as u64).contains(&c)) { self.cached = None; }
                let run = &data[done..done + whole * aurafs::BLOCK];
                self.inner.write_run(b, &run.chunks_exact(aurafs::BLOCK).collect::<Vec<_>>())?;
                done += run.len();
                continue;
            }
            let n = (aurafs::BLOCK - o).min(data.len() - done);
            if n < aurafs::BLOCK { self.load(b)?; } else { self.cached = Some(b); }
            self.buf[o..o + n].copy_from_slice(&data[done..done + n]);
            if let Err(e) = self.inner.write_block(b, &self.buf) { self.cached = None; return Err(e); }
            done += n;
        }
        Ok(())
    }
    fn flush(&mut self) -> Result<()> { self.inner.flush() }
    /// Only whole 4 KiB blocks inside the range are discarded.
    fn discard_sectors(&mut self, lba: u64, count: u64) -> Result<()> {
        let limit = lba.checked_add(count).filter(|&end| end <= self.sector_count()).ok_or(FsError::Io)?;
        let (first, end) = (lba.div_ceil(PER), limit / PER);
        if end <= first { return Ok(()); }
        if self.cached.is_some_and(|b| b >= first && b < end) { self.cached = None; }
        self.inner.discard(first, end - first)
    }
    fn health(&mut self) -> Option<Vec<String>> { self.inner.health() }
    fn will_read_sectors(&mut self, lba: u64, count: u64) -> u64 {
        let limit = self.sector_count();
        if lba >= limit || count == 0 { return 1; }
        let (first, end) = (lba / PER, lba.saturating_add(count).min(limit).div_ceil(PER));
        let took = first + self.inner.will_read(first, end - first).min(end - first);
        took.saturating_mul(PER).saturating_sub(lba).max(1)
    }
    fn max_sectors(&self) -> usize { self.inner.max_run().max(1).saturating_mul(PER as usize) }
}

/// A disk shared by several partitions (each mount holds a clone).
pub struct Shared<S: Sectors>(pub Rc<RefCell<S>>);
impl<S: Sectors> Clone for Shared<S> { fn clone(&self) -> Self { Shared(self.0.clone()) } }
impl<S: Sectors> Shared<S> { pub fn new(s: S) -> Self { Shared(Rc::new(RefCell::new(s))) } }
impl<S: Sectors> Sectors for Shared<S> {
    fn sector_count(&self) -> u64 { self.0.borrow().sector_count() }
    fn read_sectors(&mut self, lba: u64, b: &mut [u8]) -> Result<()> { self.0.borrow_mut().read_sectors(lba, b) }
    fn write_sectors(&mut self, lba: u64, b: &[u8]) -> Result<()> { self.0.borrow_mut().write_sectors(lba, b) }
    fn flush(&mut self) -> Result<()> { self.0.borrow_mut().flush() }
    fn restart(&mut self) -> bool { self.0.borrow_mut().restart() }
    fn discard_sectors(&mut self, lba: u64, count: u64) -> Result<()> { self.0.borrow_mut().discard_sectors(lba, count) }
    fn health(&mut self) -> Option<Vec<String>> { self.0.borrow_mut().health() }
    fn will_read_sectors(&mut self, lba: u64, count: u64) -> u64 { self.0.borrow_mut().will_read_sectors(lba, count) }
    fn max_sectors(&self) -> usize { self.0.borrow().max_sectors() }
}

/// A partition: sectors `start..start + count` of the disk below.
#[derive(Clone)]
pub struct Partition<S: Sectors> { pub disk: S, pub start: u64, pub count: u64 }
impl<S: Sectors> Partition<S> {
    /// The disk address of `lba..lba + n` in the partition, if it lies inside it (a partition table on an
    /// untrusted disk can name any start and size, so every sum is checked).
    fn at(&self, lba: u64, n: u64) -> Result<u64> {
        let end = lba.checked_add(n).filter(|&end| end <= self.count).ok_or(FsError::Io)?;
        if self.start.checked_add(end).is_none_or(|end| end > self.disk.sector_count()) { return Err(FsError::Io); }
        self.start.checked_add(lba).ok_or(FsError::Io)
    }
}
impl<S: Sectors> Sectors for Partition<S> {
    fn sector_count(&self) -> u64 { self.count }
    fn read_sectors(&mut self, lba: u64, b: &mut [u8]) -> Result<()> {
        if b.len() % SECTOR != 0 { return Err(FsError::Io); }
        let at = self.at(lba, (b.len() / SECTOR) as u64)?;
        self.disk.read_sectors(at, b)
    }
    fn write_sectors(&mut self, lba: u64, b: &[u8]) -> Result<()> {
        if b.len() % SECTOR != 0 { return Err(FsError::Io); }
        let at = self.at(lba, (b.len() / SECTOR) as u64)?;
        self.disk.write_sectors(at, b)
    }
    fn flush(&mut self) -> Result<()> { self.disk.flush() }
    fn restart(&mut self) -> bool { self.disk.restart() }
    fn discard_sectors(&mut self, lba: u64, count: u64) -> Result<()> {
        let at = self.at(lba, count)?;
        self.disk.discard_sectors(at, count)
    }
    fn will_read_sectors(&mut self, lba: u64, count: u64) -> u64 {
        let count = count.min(self.count.saturating_sub(lba));
        self.at(lba, count).map_or(count.max(1), |at| self.disk.will_read_sectors(at, count))
    }
    fn max_sectors(&self) -> usize { self.disk.max_sectors() }
}

/// In-memory sectors (tests, host tools).
pub struct MemDisk(pub Vec<u8>);
impl Sectors for MemDisk {
    fn sector_count(&self) -> u64 { (self.0.len() / SECTOR) as u64 }
    fn read_sectors(&mut self, lba: u64, b: &mut [u8]) -> Result<()> {
        if b.len() % SECTOR != 0 || lba.checked_add((b.len() / SECTOR) as u64).is_none_or(|end| end > self.sector_count()) { return Err(FsError::Io); }
        let o = lba as usize * SECTOR;
        b.copy_from_slice(&self.0[o..o + b.len()]); Ok(())
    }
    fn write_sectors(&mut self, lba: u64, b: &[u8]) -> Result<()> {
        if b.len() % SECTOR != 0 || lba.checked_add((b.len() / SECTOR) as u64).is_none_or(|end| end > self.sector_count()) { return Err(FsError::Io); }
        let o = lba as usize * SECTOR;
        self.0[o..o + b.len()].copy_from_slice(b); Ok(())
    }
}

// ------------------------------------------------------------------ volumes

/// One entry of a foreign volume.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry { pub name: String, pub dir: bool, pub size: u64, pub mtime: u64 }

/// A mounted file system other than the AuraFS root. Paths are absolute
/// within the volume (`/`, `/Photos/trip.txt`). Volumes do no access
/// control; [`Vfs`] does it per mount.
pub trait Volume {
    /// "FAT12", "FAT16", "FAT32", ...
    fn fs_name(&self) -> &'static str;
    fn label(&self) -> String;
    /// Volume serial number (used to remember its access rule).
    fn serial(&self) -> u32;
    /// (total bytes, free bytes).
    fn capacity(&self) -> (u64, u64);
    fn read_only(&self) -> bool { false }
    /// Runtime mount incarnation and conservative mutation generation. Untracked volumes fail closed.
    fn move_revision(&self) -> Option<(u64, u64)> { None }
    /// Whether nothing was changed since `revision` at `path`, in it or above it. False too where that cannot be told.
    fn untouched_since(&self, _revision: (u64, u64), _path: &str) -> bool { false }
    /// Backend incarnation, including independent daemon restarts. None means unavailable.
    fn move_backend_epoch(&self) -> Option<u64> { Some(0) }
    /// During a checked transfer slice, do not silently reconnect to a different backend.
    fn transfer_fence(&mut self, _on: bool) {}

    /// The time, in seconds since 1970 (UTC), and how many minutes the clocks on the wall are ahead of UTC: some disks
    /// keep the time of files as those show it.
    fn set_clock(&mut self, _epoch: u64, _zone: i32) {}
    fn list(&mut self, path: &str) -> Result<Vec<Entry>>;
    fn stat(&mut self, path: &str) -> Result<Entry>;
    /// Native pathname semantics and a stable inode incarnation. Foreign
    /// formats must not opt in just by naming themselves AuraFS.
    fn native_mapping(&self) -> bool { false }
    fn mapping_identity(&mut self, _path: &str) -> Result<(u32, u64)> { Err(FsError::Unsupported) }
    fn read(&mut self, path: &str) -> Result<Vec<u8>>;
    /// Holds a file as it is now, to be read in parts: its number and size. `Unsupported`: read it whole.
    fn hold(&mut self, _path: &str) -> Result<(u32, u64)> { Err(FsError::Unsupported) }
    fn held_read(&mut self, _id: u32, _off: u64, _len: usize) -> Result<Vec<u8>> { Err(FsError::NotFound) }
    fn release(&mut self, _id: u32) {}
    /// Begins a new version of a file, which need not exist, to be written in parts: its number. `size`: how long it
    /// will be, or 0. Nothing of it shows before `finish`, and a power cut leaves the old version or the new one.
    /// `Unsupported`: write it whole. After an error of `put` or `finish` it is gone.
    fn begin(&mut self, _path: &str, _size: u64) -> Result<u32> { Err(FsError::Unsupported) }
    fn put(&mut self, _id: u32, _data: &[u8]) -> Result<()> { Err(FsError::NotFound) }
    fn finish(&mut self, _id: u32, _path: &str) -> Result<()> { Err(FsError::NotFound) }
    fn abandon(&mut self, _id: u32) {}
    /// Contents up to this length are better written as a whole.
    fn whole_up_to(&self) -> usize { PART }
    /// Creates the file if needed; replaces or appends.
    fn write(&mut self, path: &str, data: &[u8], append: bool) -> Result<()>;
    fn make_dir(&mut self, path: &str) -> Result<()>;
    /// Removes a file or an empty folder.
    fn remove(&mut self, path: &str) -> Result<()>;
    fn rename(&mut self, from: &str, to: &str) -> Result<()>;
    /// Everything changed so far is on the disk, and the volume is closed as for taking it out.
    fn sync(&mut self) -> Result<()>;
    /// After each change: it is on the disk. More is to come, so a volume that keeps a journal may leave it open.
    fn keep(&mut self) -> Result<()> { self.sync() }
    fn restart(&mut self) -> bool { true }
    /// Consistency check; returns problems found (empty = clean).
    fn check(&mut self) -> Result<Vec<String>> { Ok(Vec::new()) }
    /// Fixes what [`Volume::check`] finds, where the format allows it; returns what was changed.
    fn repair(&mut self) -> Result<Vec<String>> { Err(FsError::Unsupported) }
    /// Discards the free space on the device (TRIM); returns (blocks, ranges).
    fn trim(&mut self) -> Result<(u64, u64)> { Err(FsError::Unsupported) }
    /// Background work (a key rotation); true while there is more to do.
    fn maintain(&mut self) -> bool { false }
    /// Key management, for an encrypted volume.
    fn crypto(&mut self) -> Option<&mut dyn aura::Crypto> { None }
    /// Unmounts an encrypted volume back to its locked state (None for any other volume).
    fn relock(self: Box<Self>) -> Option<Box<dyn aura::Lockbox>> { None }
}

/// Who may use a foreign volume. The admin always may.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access { Admin, User(u32), Everyone }

impl Access {
    pub fn parse(s: &str) -> Option<Access> {
        match s {
            "admin" => Some(Access::Admin),
            "everyone" => Some(Access::Everyone),
            _ => s.strip_prefix("user:").and_then(|u| u.parse().ok()).map(Access::User),
        }
    }
    pub fn key(&self) -> String {
        match self { Access::Admin => "admin".into(), Access::Everyone => "everyone".into(), Access::User(u) => format!("user:{}", u) }
    }
    fn sphere(&self) -> Sphere { if *self == Access::Everyone { Sphere::Public } else { Sphere::Private } }
    fn owner(&self) -> u32 { match self { Access::User(u) => *u, Access::Admin => ADMIN_UID, Access::Everyone => SYSTEM_UID } }
    pub fn allows(&self, c: &Cred) -> bool {
        c.admin || match self { Access::Everyone => true, Access::User(u) => *u == c.uid, Access::Admin => false }
    }
}

pub struct Mount {
    /// Folder name under /media.
    pub name: String,
    /// Where it came from, e.g. "nvme0n1p1".
    pub source: String,
    pub access: Access,
    /// Mounted read-only by policy (the volume may also be read-only itself).
    pub ro: bool,
    pub vol: Box<dyn Volume>,
    /// Tells this mount from an earlier one in the same place.
    nr: u32,
}

/// A file held open (`Vfs::hold`), as it was then. It goes back with `Vfs::release`.
#[derive(Debug)]
pub struct Held { mount: Option<u32>, id: u32, pub size: u64 }

/// A new version of a file, being written in parts (`Vfs::begin`). It ends with `finish` or `abandon`.
#[derive(Debug)]
pub struct Coming { mount: Option<u32>, id: u32, path: String }

/// Long files are read and written in parts of this size.
pub const PART: usize = 1 << 20;
/// Bounds for untrusted directory enumeration and tree operations.
pub const DIR_ENTRIES_MAX: usize = 65_536;
const TREE_VISITS_MAX: usize = 1_000_000;
const TREE_DEPTH_MAX: usize = 128;
const TREE_PATH_MAX: usize = 4096;

/// An entry returned by a foreign filesystem is a leaf, never a path or a navigation command.
pub fn valid_leaf_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 1024 && !matches!(name, "." | "..") &&
        !name.chars().any(|ch| ch == '/' || ch.is_control())
}

/// Joins a validated component without giving the volume another chance to interpret it as a path.
fn tree_child(parent: &str, name: &str) -> Result<String> {
    if !valid_leaf_name(name) { return Err(FsError::Corrupt); }
    let parent = parent.trim_end_matches('/');
    if parent.bytes().filter(|&b| b == b'/').count() >= TREE_DEPTH_MAX { return Err(FsError::TooLarge); }
    let len = parent.len().checked_add(1).and_then(|n| n.checked_add(name.len())).filter(|&n| n <= TREE_PATH_MAX).ok_or(FsError::TooLarge)?;
    let mut path = String::new();
    path.try_reserve_exact(len).map_err(|_| FsError::NoMemory)?;
    path.push_str(parent);
    path.push('/');
    path.push_str(name);
    Ok(path)
}

fn tree_reserve<T>(todo: &mut Vec<T>, count: usize) -> Result<()> {
    if count > DIR_ENTRIES_MAX.saturating_sub(todo.len()) { return Err(FsError::TooLarge); }
    todo.try_reserve(count).map_err(|_| FsError::NoMemory)
}

impl Mount {
    /// A number that no other mount has had since the start.
    pub fn number(&self) -> u32 { self.nr }
    pub fn point(&self) -> String { format!("{}/{}", MEDIA, self.name) }
    pub fn read_only(&self) -> bool { self.ro || self.vol.read_only() }
    /// Key used in VOLUMES_FILE.
    pub fn key(&self) -> String { format!("{}-{:08x}", self.vol.fs_name().to_ascii_lowercase(), self.vol.serial()) }
}

/// Folder name for a volume label: lower case, spaces to dashes.
pub fn slug(label: &str, fallback: &str) -> String {
    let mut s = String::new();
    for ch in label.trim().chars() {
        if ch.is_ascii_alphanumeric() { s.push(ch.to_ascii_lowercase()); }
        else if (ch == ' ' || ch == '-' || ch == '_' || ch == '.') && !s.ends_with('-') && !s.is_empty() { s.push('-'); }
    }
    while s.ends_with('-') { s.pop(); }
    if s.is_empty() { fallback.to_ascii_lowercase() } else { s }
}

/// Bytes that a check of a volume of `sectors` sectors may need for its maps, beyond what every volume may have: a bit for
/// each block, and three bytes for each file there can be, up to 256 MiB (some 2 TB with 4 KiB blocks).
pub fn check_memory(sectors: u64) -> u64 { (sectors / 16).min(256 << 20) }

/// Why a volume that could be written is only read.
pub(crate) const DAMAGED: &str = "it is damaged (an administrator can repair it with \"check repair\")";

/// File systems AuroraOS can open, as named by [`part::identify`].
pub fn readable(kind: &str) -> bool {
    matches!(kind, "FAT12" | "FAT16" | "FAT32" | "exFAT" | "ext2" | "ext3" | "ext4" | "NTFS" | "APFS" | "ISO 9660" | "AuraFS")
}

/// Opens the file system `kind` on `dev`. An APFS container gives one
/// volume per APFS volume. `notes` collects volumes that were found but
/// cannot be opened (encrypted APFS, for example).
pub fn open_volumes<S: Sectors + Clone + 'static>(dev: S, kind: &str, ro: bool, notes: &mut Vec<String>) -> Result<Vec<Box<dyn Volume>>> {
    let one = |v: Box<dyn Volume>| Ok(vec![v]);
    match kind {
        "FAT12" | "FAT16" | "FAT32" => {
            let f = fat::Fat::mount(dev, ro)?;
            if !f.read_only_reason().is_empty() { notes.push(format!("{} read-only: {}", kind, f.read_only_reason())); }
            one(Box::new(f))
        }
        "exFAT" => one(Box::new(exfat::ExFat::mount(dev, ro)?)),
        "ext2" | "ext3" | "ext4" => {
            let e = ext::Ext::mount(dev, ro)?;
            if !ro && !e.read_only_reason().is_empty() { notes.push(format!("{} read-only: {}", kind, e.read_only_reason())); }
            one(Box::new(e))
        }
        "NTFS" => one(Box::new(ntfs::Ntfs::mount(dev)?)),
        "ISO 9660" => one(Box::new(iso::Iso::mount(dev)?)),
        "AuraFS" => {
            let v = aura::AuraVol::mount_plain(dev, 0)?;
            notes.extend(v.found().iter().map(|l| format!("AuraFS: {l}")));
            one(Box::new(v))
        }
        "APFS" => {
            let (vols, skipped) = apfs::open(dev)?;
            for s in skipped { notes.push(format!("APFS volume \"{}\" is encrypted or sealed (not readable)", s)); }
            Ok(vols.into_iter().map(|v| Box::new(v) as Box<dyn Volume>).collect())
        }
        _ => Err(FsError::Unsupported),
    }
}

enum At { Root, Media, Vol(usize, String) }

/// The single tree every app uses.
pub struct Vfs<D: BlockDevice> {
    pub root: AuraFs<D>,
    pub mounts: Vec<Mount>,
    /// Encrypted partitions not unlocked yet: (source, e.g. "ahci1p2", and the partition).
    pub locked: Vec<(String, Box<dyn aura::Lockbox>)>,
    /// Blank partitions the admin may make encrypted volumes: (source, partition).
    pub spare: Vec<(String, Box<dyn aura::Blank>)>,
    /// Whole disks other than the system disk, by device name (for health reports and removal).
    pub disks: Vec<(String, Box<dyn Sectors>)>,
    /// The kernel's page cache, if it has one: files held there (because they are mapped) are read from it and
    /// kept up to date by every write, so `read`, `put` and mappings see the same bytes.
    pub cache: Option<&'static dyn PageCache>,
    mounted: u32,
    log: changes::Log,
    bindings: binding::Bindings,
    move_mapping_revision: Option<u64>,
    /// What the newest of those were.
    mapped: aurafs::touched::Touched,
    boot_slots: Option<(u32, [u8; 32])>,
}

/// Whether volume source `s` ("nvme1n1", "nvme1n1p2") lives on disk `disk`.
pub fn on_disk(s: &str, disk: &str) -> bool {
    s == disk || s.strip_prefix(disk).and_then(|r| r.strip_prefix('p')).is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// Files the page cache holds, by normalised absolute path. The file system still does every permission check:
/// a read goes to the volume first and only its bytes are replaced from the cache.
pub trait PageCache {
    /// Whether the cache holds `path`.
    fn holds(&self, path: &str) -> bool;
    /// Whether a mapped or pending cache entry exists under `path`, including the path itself.
    fn holds_tree(&self, path: &str) -> bool;
    /// Whether writable mappings or pending writeback data exist under `path`,
    /// including the exact path. Caches that cannot distinguish read-only
    /// from writable state must conservatively report any mapped entry.
    fn writable_holds_tree(&self, path: &str) -> bool { self.holds_tree(path) }
    /// Whether writable mapping state exists anywhere in the case-insensitive
    /// /media mount-name domain. Without a mount-aware query, conservatively
    /// block while any writable mapping state under /media exists.
    fn writable_holds_media(&self, _name: &str) -> bool { self.writable_holds_tree(MEDIA) }
    /// The cached contents of `path`, if the cache holds it.
    /// Failure to copy cached data must not fall back to older disk contents.
    fn read(&self, path: &str) -> Result<Option<Vec<u8>>>;
    /// `path` was written (replaced, or `append`ed to) with `data`.
    fn wrote(&self, path: &str, data: &[u8], append: bool);
    /// `path`, or everything under it, was removed or renamed: drop it from the cache.
    fn gone(&self, path: &str);
}

impl<D: BlockDevice> Deref for Vfs<D> { type Target = AuraFs<D>; fn deref(&self) -> &AuraFs<D> { &self.root } }
impl<D: BlockDevice> DerefMut for Vfs<D> { fn deref_mut(&mut self) -> &mut AuraFs<D> { &mut self.root } }

fn dir_listing(name: &str, a: Access) -> Listing {
    Listing { name: name.to_string(), ino: 0, kind: NodeKind::Dir, sphere: a.sphere(), owner: a.owner(), size: 0, mtime: 0, attrs: false }
}

impl<D: BlockDevice> Vfs<D> {
    pub fn new(root: AuraFs<D>) -> Self { Self { root, mounts: Vec::new(), locked: Vec::new(), spare: Vec::new(), disks: Vec::new(), cache: None, mounted: 0, log: changes::Log::default(), bindings: binding::Bindings::new(), move_mapping_revision: Some(0), mapped: aurafs::touched::Touched::new(true), boot_slots: None } }

    /// Only native AuraFS uses the pathname/inode rules the mapping cache can currently enforce.
    /// Other volumes can still be read privately; shared/explicit writeback needs alias-aware identity.
    pub fn mapping_supported(&self, path: &str) -> bool {
        match self.at(&normalize("/", path)) {
            At::Root => true,
            At::Vol(i, _) => self.mounts[i].vol.native_mapping(),
            At::Media => false,
        }
    }

    fn mapping_origin(&mut self, c: &Cred, path: &str) -> Result<binding::Origin> {
        if !self.mapping_supported(path) { return Err(FsError::Unsupported); }
        let stat = self.stat(c, path)?;
        if stat.kind == NodeKind::Dir { return Err(FsError::IsDir); }
        Ok(match self.at(path) {
            At::Root => binding::Origin::Root(stat.ino, stat.ctime),
            At::Vol(i, rel) => {
                let m = self.vol_for(c, i, false)?;
                let (ino, ctime) = m.vol.mapping_identity(&rel)?;
                binding::Origin::Mount(m.nr, ino, ctime)
            },
            At::Media => return Err(FsError::IsDir),
        })
    }

    pub fn bind_writeback(&mut self, c: &Cred, path: &str) -> Result<MappingBinding> {
        let path = normalize("/", path);
        let origin = self.mapping_origin(c, &path)?;
        self.check_write(c, &path)?;
        let binding = self.bindings.get(&path, origin)?;
        let before = self.move_mapping_revision;
        self.move_mapping_revision = before.and_then(|n| n.checked_add(1));
        if let (Some(a), Some(b)) = (before, self.move_mapping_revision) { self.mapped.note(a, b, &[&path]); }
        Ok(binding)
    }

    pub fn verify_writeback(&mut self, c: &Cred, path: &str, binding: &MappingBinding) -> Result<()> {
        let path = normalize("/", path);
        if !binding.live() || binding.path() != path { return Err(FsError::NotFound); }
        let origin = match self.mapping_origin(c, &path) {
            Ok(o) => o,
            Err(e @ (FsError::NotFound | FsError::NotDir | FsError::IsDir | FsError::Unsupported)) => {
                binding.revoke();
                return Err(e);
            }
            Err(e) => return Err(e),
        };
        if !binding.agrees(origin) { binding.revoke(); return Err(FsError::NotFound); }
        self.check_write(c, &path)
    }

    fn retire_mappings(&mut self, path: &str) {
        self.bindings.invalidate(path);
        if let Some(pc) = self.cache { pc.gone(path); }
    }

    fn mapped_tree(&self, path: &str) -> bool {
        self.bindings.holds_tree(path) || self.cache.is_some_and(|pc| pc.holds_tree(path))
    }

    /// Whether `path` or any descendant has an active explicit-writeback
    /// binding, writable shared mapping, or unpersisted shared writeback.
    /// Lock admission must use this check in the same serialized VFS service
    /// turn as granting an exclusive lock; mapping admission must likewise
    /// respect the lock domain. This is a state query, not a reservation.
    pub fn writable_mapping_tree(&self, path: &str) -> bool {
        let path = normalize("/", path);
        self.bindings.holds_tree(&path) || self.cache.is_some_and(|pc| pc.writable_holds_tree(&path))
    }

    /// Whether an exclusive-file-lock domain overlaps writable mapping state.
    /// /media mount-name domains are case-insensitive and cover the whole
    /// mount; on native files, descendants are conservatively included.
    pub fn writable_mapping_lock_domain(&self, path: &str) -> bool {
        let path = normalize("/", path);
        if let Some(name) = media_lock_domain(&path) {
            self.bindings.holds_where(|p| media_lock_domain(p).is_some_and(|n| n.eq_ignore_ascii_case(name)))
                || self.cache.is_some_and(|pc| pc.writable_holds_media(name))
        } else {
            self.writable_mapping_tree(&path)
        }
    }

    /// Online repair can replace inodes and rebuild allocators. Do not run it
    /// while mapped, dirty or held file data might refer to the old metadata.
    /// A root repair conservatively requires no outstanding mapping anywhere
    /// in the visible tree, including mounted volumes.
    pub fn repair_root(&mut self, c: &Cred) -> Result<Vec<String>> {
        if !c.admin { return Err(FsError::Denied); }
        if self.mapped_tree("/") || self.root.held().0 != 0 { return Err(FsError::Busy); }
        self.root.repair(c)
    }

    /// Repair of a single mounted volume does not affect unrelated mounts.
    /// A volume read-only because of damage may be repaired; an explicitly
    /// read-only mount remains read-only.
    pub fn repair_mount(&mut self, c: &Cred, name: &str) -> Result<Vec<String>> {
        if !c.admin { return Err(FsError::Denied); }
        let i = self.find_mount(name).ok_or(FsError::NotFound)?;
        if self.mounts[i].ro { return Err(FsError::ReadOnly); }
        let point = self.mounts[i].point();
        if self.mapped_tree(&point) { return Err(FsError::Busy); }
        self.mounts[i].vol.repair()
    }

    /// Runs background work of mounted volumes (key rotations). True while some is left.
    pub fn maintain(&mut self) -> bool {
        let mut more = false;
        for m in &mut self.mounts { more |= m.vol.maintain(); }
        more
    }

    /// Unlocks the encrypted partition `source` (admin only) and mounts it, admin-only until shared.
    pub fn unlock_volume(&mut self, c: &Cred, source: &str, pass: &[u8], now: u64) -> Result<String> {
        if !c.admin { return Err(FsError::Denied); }
        let i = self.locked.iter().position(|(s, _)| s == source).ok_or(FsError::NotFound)?;
        let vol = self.locked[i].1.unlock(pass, now)?;
        let (src, _) = self.locked.remove(i);
        Ok(self.mount(vol, &src, false, Access::Admin))
    }

    /// Unmounts encrypted volume `name` and keeps it locked (admin only); its keys leave memory.
    pub fn lock_volume(&mut self, c: &Cred, name: &str) -> Result<String> {
        if !c.admin { return Err(FsError::Denied); }
        let i = self.find_mount(name).ok_or(FsError::NotFound)?;
        if self.mounts[i].vol.crypto().is_none() { return Err(FsError::Unsupported); }
        let point = self.mounts[i].point();
        if self.mapped_tree(&point) { return Err(FsError::Busy); }
        self.mounts[i].vol.sync()?;
        let m = self.mounts.remove(i);
        self.retire_mappings(&point);
        self.note_mount(ChangeKind::Remove, &m.name, m.access);
        let src = m.source.clone();
        match m.vol.relock() {
            Some(lb) => { self.locked.push((src.clone(), lb)); Ok(src) }
            None => Err(FsError::Unsupported),
        }
    }

    /// Makes blank partition `source` an encrypted AuraFS volume and mounts it (admin only).
    pub fn encrypt_volume(&mut self, c: &Cred, source: &str, pass: &[u8], cost: aurora_crypto::kdf::Cost, label: &str, now: u64) -> Result<String> {
        if !c.admin { return Err(FsError::Denied); }
        let i = self.spare.iter().position(|(s, _)| s == source).ok_or(FsError::NotFound)?;
        let vol = self.spare[i].1.encrypt(pass, cost, label, now)?;
        let (src, _) = self.spare.remove(i);
        Ok(self.mount(vol, &src, false, Access::Admin))
    }

    /// Destroys the keys of locked partition `source` (admin only): its contents are gone for good.
    pub fn erase_volume(&mut self, c: &Cred, source: &str) -> Result<()> {
        if !c.admin { return Err(FsError::Denied); }
        let i = self.locked.iter().position(|(s, _)| s == source).ok_or(FsError::NotFound)?;
        self.locked[i].1.erase()?;
        self.locked.remove(i);
        Ok(())
    }
    /// Syncs every mount and returns the root's device.
    pub fn into_device(mut self) -> D { let _ = self.sync_all(); self.root.into_device() }

    fn at(&self, p: &str) -> At {
        if p == MEDIA { return At::Media; }
        if let Some(rest) = p.strip_prefix("/media/") {
            let (name, tail) = match rest.split_once('/') { Some((n, t)) => (n, t), None => (rest, "") };
            if let Some(i) = self.mounts.iter().position(|m| m.name == name) {
                return At::Vol(i, format!("/{}", tail));
            }
        }
        At::Root
    }

    /// The mount holding absolute path `p`, if any.
    pub fn mount_of(&self, p: &str) -> Option<&Mount> {
        match self.at(&normalize("/", p)) { At::Vol(i, _) => Some(&self.mounts[i]), _ => None }
    }
    pub fn find_mount(&self, name: &str) -> Option<usize> {
        let n = name.trim_start_matches("/media/").trim_end_matches('/');
        self.mounts.iter().position(|m| m.name == n)
    }

    fn vol_for(&mut self, c: &Cred, i: usize, write: bool) -> Result<&mut Mount> {
        let m = &mut self.mounts[i];
        if !m.access.allows(c) { return Err(FsError::NotFound); }
        if write && m.read_only() { return Err(FsError::ReadOnly); }
        Ok(m)
    }

    /// Adds a volume under /media. A saved rule for this volume wins over
    /// `access`. Returns the mount's folder name.
    pub fn mount(&mut self, vol: Box<dyn Volume>, source: &str, ro: bool, access: Access) -> String {
        if !self.root.exists(&Cred::KERNEL, MEDIA) { let _ = self.root.provision_dir(MEDIA, SYSTEM_UID, Sphere::System); }
        let base = slug(&vol.label(), vol.fs_name());
        let mut name = base.clone();
        let mut n = 2;
        while self.mounts.iter().any(|m| m.name == name) || (self.root.exists(&Cred::KERNEL, &format!("{}/{}", MEDIA, name))) {
            name = format!("{}-{}", base, n); n += 1;
        }
        self.mounted += 1;
        let mut m = Mount { name: name.clone(), source: source.to_string(), access, ro, vol: tracked::TrackedVolume::wrap(vol), nr: self.mounted };
        if let Some(a) = self.saved_access(&m.key()) { m.access = a; }
        // A mount point can reuse a former disk's name. Retire any stale cached pages before
        // a read of the new volume can consult the cache.
        self.retire_mappings(&m.point());
        self.note_mount(ChangeKind::Create, &name, m.access);
        self.mounts.push(m);
        name
    }

    /// Writes (or with None removes) one of `BOOT_SETTINGS` on a mounted boot partition, which is otherwise
    /// read-only to everyone. The caller has checked that the person asking is the admin.
    pub fn write_boot_setting(&mut self, mount: &str, path: &str, data: Option<&[u8]>) -> Result<()> {
        if !BOOT_SETTINGS.contains(&path) { return Err(FsError::Denied); }
        let i = self.find_mount(mount).ok_or(FsError::NotFound)?;
        let v = &mut self.mounts[i].vol;
        if v.read_only() { return Err(FsError::ReadOnly); }
        match data {
            Some(d) => v.write(path, d, false)?,
            None => match v.remove(path) { Ok(()) | Err(FsError::NotFound) => {}, Err(e) => return Err(e) },
        }
        v.sync()
    }

    /// Writes the boot selector's trial health proof (`BOOT_HEALTH`) on the read-only boot partition that holds
    /// the A/B slots. Kernel only: no shell call reaches it. Returns the mount's name.
    pub fn write_boot_health(&mut self, data: &[u8]) -> Result<String> {
        if data.len() != 32 { return Err(FsError::Denied); }
        let i = self.slots()?;
        let v = &mut self.mounts[i].vol;
        if v.read_only() { return Err(FsError::ReadOnly); }
        v.write(BOOT_HEALTH, data, false)?;
        v.sync()?;
        if v.stat(BOOT_HEALTH)?.size != 32 || v.read(BOOT_HEALTH)?.as_slice() != data {
            return Err(FsError::Io);
        }
        Ok(self.mounts[i].name.clone())
    }

    fn boot_marker(m: &mut Mount, token: &[u8; 32]) -> bool {
        m.ro && m.vol.fs_name().starts_with("FAT")
            && m.vol.stat(BOOT_VOLUME_MARKER).is_ok_and(|e| !e.dir && e.size == 32)
            && m.vol.read(BOOT_VOLUME_MARKER).is_ok_and(|b| b.as_slice() == token)
    }

    /// Binds the selector's per-boot marker to exactly one boot-time mount, never to a
    /// directory merely named /aurora/slots. Duplicate markers fail closed.
    pub fn bind_boot_slots(&mut self, token: [u8; 32]) -> Result<String> {
        if self.boot_slots.is_some() || token == [0; 32] { return Err(FsError::Denied); }
        let mut found = None;
        for (i, m) in self.mounts.iter_mut().enumerate() {
            if Self::boot_marker(m, &token) && found.replace(i).is_some() { return Err(FsError::Busy); }
        }
        let i = found.ok_or(FsError::NotFound)?;
        self.boot_slots = Some((self.mounts[i].nr, token));
        Ok(self.mounts[i].name.clone())
    }

    /// Never rebind to a replacement or later hotplug mount, even if its label and marker match.
    fn slots(&mut self) -> Result<usize> {
        let (nr, token) = self.boot_slots.ok_or(FsError::Denied)?;
        self.mounts.iter_mut().position(|m| m.nr == nr && Self::boot_marker(m, &token)).ok_or(FsError::NotFound)
    }

    /// The size of one of `SLOT_FILES`, and what is in it if it is a manifest. Kernel only, as is `write_slot`.
    pub fn slot(&mut self, name: &str) -> Result<(u64, Vec<u8>)> {
        if !SLOT_FILES.contains(&name) { return Err(FsError::Denied); }
        let (i, path) = (self.slots()?, format!("/aurora/slots/{}", name));
        let v = &mut self.mounts[i].vol;
        let size = v.stat(&path)?.size;
        Ok((size, if name.ends_with(".man") && size <= 4096 { v.read(&path)? } else { Vec::new() }))
    }

    /// Streams a bound boot image without loading it into memory. The caller supplies the signed
    /// length and consumes only exact reads from the held file; always release on failure.
    pub fn visit_slot_image(&mut self, name: &str, expected: u64, mut visit: impl FnMut(&[u8])) -> Result<()> {
        if !matches!(name, "a.efi" | "b.efi") { return Err(FsError::Denied); }
        let (i, path) = (self.slots()?, format!("/aurora/slots/{}", name));
        let v = &mut self.mounts[i].vol;
        let (id, size) = v.hold(&path)?;
        let result = (|| {
            if size != expected { return Err(FsError::Corrupt); }
            let mut at = 0;
            while at < size {
                let n = (size - at).min(64 << 10) as usize;
                let bytes = v.held_read(id, at, n)?;
                if bytes.len() != n { return Err(FsError::Corrupt); }
                visit(&bytes);
                at += n as u64;
            }
            Ok(())
        })();
        v.release(id);
        result
    }

    /// Writes one of `SLOT_FILES`, or adds to it, or (with None) removes it: it is on the disk once this returns. The
    /// caller sees to it that the slot is not the one in use.
    pub fn write_slot(&mut self, name: &str, data: Option<&[u8]>, append: bool) -> Result<()> {
        if !SLOT_FILES.contains(&name) { return Err(FsError::Denied); }
        let (i, path) = (self.slots()?, format!("/aurora/slots/{}", name));
        let v = &mut self.mounts[i].vol;
        if v.read_only() { return Err(FsError::ReadOnly); }
        match data {
            Some(d) => v.write(&path, d, append)?,
            None => match v.remove(&path) { Ok(()) | Err(FsError::NotFound) => {}, Err(e) => return Err(e) },
        }
        v.sync()
    }

    /// Free bytes on the partition with the slots.
    pub fn slots_free(&mut self) -> Result<u64> { let i = self.slots()?; Ok(self.mounts[i].vol.capacity().1) }

    /// Reads the boot selector's update history (`BOOT_HISTORY`) from the read-only boot partition that holds the
    /// A/B slots: (mount name, text).
    pub fn boot_history(&mut self) -> Result<(String, Vec<u8>)> {
        let i = self.slots()?;
        let v = &mut self.mounts[i].vol;
        let e = v.stat(BOOT_HISTORY)?;
        if e.dir || e.size > 8192 { return Err(FsError::Denied); }
        let data = v.read(BOOT_HISTORY)?;
        Ok((self.mounts[i].name.clone(), data))
    }

    /// Syncs and detaches a volume.
    pub fn eject(&mut self, c: &Cred, name: &str) -> Result<Mount> {
        let i = self.find_mount(name).ok_or(FsError::NotFound)?;
        if !self.mounts[i].access.allows(c) { return Err(FsError::NotFound); }
        if !c.admin && self.mounts[i].access == Access::Everyone { return Err(FsError::Denied); }
        let point = self.mounts[i].point();
        if self.mapped_tree(&point) { return Err(FsError::Busy); }
        self.mounts[i].vol.sync()?;
        let m = self.mounts.remove(i);
        self.retire_mappings(&point);
        self.note_mount(ChangeKind::Remove, &m.name, m.access);
        Ok(m)
    }

    /// A disk went away (unplugged): drops every mount from `source` or its
    /// partitions (`source`p1, ...) without syncing. Returns their names.
    pub fn unplug(&mut self, source: &str) -> Vec<String> {
        let mut gone = Vec::new();
        self.mounts.retain(|m| {
            let hit = on_disk(&m.source, source);
            if hit { gone.push((m.name.clone(), m.access)); }
            !hit
        });
        self.locked.retain(|(s, _)| !on_disk(s, source));
        self.spare.retain(|(s, _)| !on_disk(s, source));
        self.disks.retain(|(s, _)| s != source);
        gone.into_iter().map(|(name, who)| {
            self.retire_mappings(&format!("{}/{}", MEDIA, name));
            self.note_mount(ChangeKind::Remove, &name, who);
            name
        }).collect()
    }

    /// Orderly removal of disk `source`: every volume on it is synced, then unmounted as by [`Vfs::unplug`].
    /// Returns the mounts removed and the ones whose sync failed or still had cached mappings
    /// (physical eject cannot keep a volume mounted; their last changes may be lost).
    pub fn eject_disk(&mut self, source: &str) -> (Vec<String>, Vec<String>) {
        let mut failed = Vec::new();
        let cache = self.cache;
        let bindings = &self.bindings;
        for m in self.mounts.iter_mut().filter(|m| on_disk(&m.source, source)) {
            let point = m.point();
            let cached = bindings.holds_tree(&point) || cache.is_some_and(|pc| pc.holds_tree(&point));
            if m.vol.sync().is_err() || cached { failed.push(m.name.clone()); }
        }
        (self.unplug(source), failed)
    }

    fn saved_access(&mut self, key: &str) -> Option<Access> {
        let b = self.root.read_file(&Cred::KERNEL, VOLUMES_FILE).ok()?;
        let t = String::from_utf8_lossy(&b).into_owned();
        t.lines().filter_map(|l| l.split_once(' ')).find(|(k, _)| *k == key).and_then(|(_, a)| Access::parse(a.trim()))
    }

    /// Admin only: who may use mount `name`. Remembered for this volume.
    pub fn set_access(&mut self, c: &Cred, name: &str, a: Access) -> Result<()> {
        if !c.admin { return Err(FsError::Denied); }
        let i = self.find_mount(name).ok_or(FsError::NotFound)?;
        let had = core::mem::replace(&mut self.mounts[i].access, a);
        let name = self.mounts[i].name.clone();
        if had != a { self.note_mount(ChangeKind::Attrib, &name, had); }
        self.note_mount(ChangeKind::Attrib, &name, a);
        let key = self.mounts[i].key();
        let old = self.root.read_file(&Cred::KERNEL, VOLUMES_FILE).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
        let mut body: String = old.lines().filter(|l| !l.starts_with(&format!("{} ", key))).map(|l| format!("{}\n", l)).collect();
        body.push_str(&format!("{} {}\n", key, a.key()));
        if self.root.exists(&Cred::KERNEL, VOLUMES_FILE) { self.root.write_file(&Cred::KERNEL, VOLUMES_FILE, body.as_bytes(), false) }
        else { self.root.provision_file(VOLUMES_FILE, SYSTEM_UID, Sphere::System, NodeKind::File, body.as_bytes()) }
    }

    /// Tells every volume the time (see [`Volume::set_clock`]): what is written is dated by it.
    pub fn set_clock_all(&mut self, epoch: u64, zone: i32) {
        self.root.set_clock(epoch);
        for m in &mut self.mounts { m.vol.set_clock(epoch, zone); }
    }

    /// Flushes the root and every writable mount.
    pub fn sync_all(&mut self) -> Result<()> {
        let mut first = Ok(());
        for m in &mut self.mounts { if let Err(e) = m.vol.sync() { if first.is_ok() { first = Err(e); } } }
        self.root.sync()?;
        first
    }

    /// After S3: restarts the controllers below every mount.
    pub fn restart_mounts(&mut self) -> Vec<(String, bool)> {
        self.mounts.iter_mut().map(|m| (m.name.clone(), m.vol.restart())).collect()
    }

    /// The mounts `c` may see.
    pub fn visible(&self, c: &Cred) -> Vec<&Mount> { self.mounts.iter().filter(|m| m.access.allows(c)).collect() }

    fn to_listing(e: Entry, m: &Mount) -> Listing {
        Listing { name: e.name, ino: 0, kind: if e.dir { NodeKind::Dir } else { NodeKind::File }, sphere: m.access.sphere(), owner: m.access.owner(), size: e.size, mtime: e.mtime, attrs: false }
    }

    // ---- the same calls as AuraFS, for every volume

    pub fn list(&mut self, c: &Cred, path: &str) -> Result<Vec<Listing>> {
        let p = normalize("/", path);
        match self.at(&p) {
            At::Root => self.root.list(c, &p),
            At::Media => {
                let mut v: Vec<Listing> = self.root.list(c, MEDIA).unwrap_or_default();
                for m in self.mounts.iter().filter(|m| m.access.allows(c)) { v.push(dir_listing(&m.name, m.access)); }
                v.sort_by(|a, b| a.name.cmp(&b.name));
                Ok(v)
            }
            At::Vol(i, rel) => {
                let m = self.vol_for(c, i, false)?;
                let entries = m.vol.list(&rel)?;
                if entries.len() > DIR_ENTRIES_MAX { return Err(FsError::TooLarge); }
                let mut v = Vec::new();
                v.try_reserve_exact(entries.len()).map_err(|_| FsError::NoMemory)?;
                for e in entries {
                    if !valid_leaf_name(&e.name) { return Err(FsError::Corrupt); }
                    v.push(Self::to_listing(e, m));
                }
                v.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
                Ok(v)
            }
        }
    }

    pub fn stat(&mut self, c: &Cred, path: &str) -> Result<Stat> {
        let p = normalize("/", path);
        match self.at(&p) {
            At::Root => self.root.stat(c, &p),
            At::Media => self.root.stat(c, MEDIA).or(Ok(Stat { ino: 0, kind: NodeKind::Dir, sphere: Sphere::System, owner: SYSTEM_UID, size: 0, blocks: 0, extents: 0, ctime: 0, mtime: 0 })),
            At::Vol(i, rel) => {
                let m = self.vol_for(c, i, false)?;
                let e = m.vol.stat(&rel)?;
                Ok(Stat { ino: 0, kind: if e.dir { NodeKind::Dir } else { NodeKind::File }, sphere: m.access.sphere(), owner: m.access.owner(),
                    size: e.size, blocks: e.size.div_ceil(4096), extents: 0, ctime: e.mtime, mtime: e.mtime })
            }
        }
    }

    pub fn exists(&mut self, c: &Cred, path: &str) -> bool { self.stat(c, path).is_ok() }

    pub fn read_file(&mut self, c: &Cred, path: &str) -> Result<Vec<u8>> {
        let p = normalize("/", path);
        let disk = match self.at(&p) {
            At::Root => self.root.read_file(c, &p),
            At::Media => Err(FsError::IsDir),
            At::Vol(i, rel) => self.vol_for(c, i, false)?.vol.read(&rel),
        }?;
        match self.cache { Some(pc) => Ok(pc.read(&p)?.unwrap_or(disk)), None => Ok(disk) }
    }

    /// Holds the file at `path` as it is now, to be read in parts. `Unsupported`: only `read_file` reads it (a volume or
    /// a form of file that cannot, or one the page cache holds).
    pub fn hold(&mut self, c: &Cred, path: &str) -> Result<Held> {
        let p = normalize("/", path);
        if self.cache.is_some_and(|pc| pc.holds(&p)) { return Err(FsError::Unsupported); }
        let (mount, (id, size)) = match self.at(&p) {
            At::Root => (None, self.root.hold(c, &p)?),
            At::Media => return Err(FsError::IsDir),
            At::Vol(i, rel) => { let m = self.vol_for(c, i, false)?; (Some(m.nr), m.vol.hold(&rel)?) }
        };
        Ok(Held { mount, id, size })
    }
    /// Up to `len` bytes from `off` on. `NotFound`: its volume, or its key, is gone, or it was shredded.
    pub fn held_read(&mut self, h: &Held, off: u64, len: usize) -> Result<Vec<u8>> {
        match h.mount {
            None => self.root.held_read(h.id, off, len),
            Some(nr) => self.mounts.iter_mut().find(|m| m.nr == nr).ok_or(FsError::NotFound)?.vol.held_read(h.id, off, len),
        }
    }
    /// Begins to make a damaged file on the system volume readable (`AuraFs::salvage`).
    pub fn salvage(&mut self, c: &Cred, path: &str, fill: u8) -> Result<aurafs::Salvage> {
        let p = normalize("/", path);
        if !matches!(self.at(&p), At::Root) { return Err(FsError::Unsupported); }
        if self.cache.is_some_and(|pc| pc.holds(&p)) { return Err(FsError::Busy); }
        self.root.salvage(c, &p, fill)
    }
    pub fn release(&mut self, h: Held) {
        match h.mount {
            None => self.root.release(h.id),
            Some(nr) => if let Some(m) = self.mounts.iter_mut().find(|m| m.nr == nr) { m.vol.release(h.id); }
        }
    }

    /// The first bytes of a file, at most `most`, and how long all of it is.
    pub fn read_first(&mut self, c: &Cred, path: &str, most: usize) -> Result<(Vec<u8>, u64)> {
        // The size of a symbolic link is its own: where it leads there can still be too much.
        let short = if self.stat(c, path)?.size > most as u64 { Err(FsError::TooLarge) } else { self.read_file(c, path) };
        if short == Err(FsError::TooLarge) {
            match self.hold(c, path) {
                Ok(h) => { let (r, size) = (self.held_read(&h, 0, most), h.size); self.release(h); return Ok((r?, size)); }
                Err(FsError::Unsupported) => {}
                Err(e) => return Err(e),
            }
        }
        let mut d = if short == Err(FsError::TooLarge) { self.read_file(c, path) } else { short }?;
        let size = d.len() as u64;
        d.truncate(most);
        Ok((d, size))
    }
    /// Hands over all of a file, in order and in parts.
    pub fn each_part(&mut self, c: &Cred, path: &str, mut f: impl FnMut(&[u8])) -> Result<()> {
        let h = match self.hold(c, path) { Ok(h) => h, Err(FsError::Unsupported) => return self.read_file(c, path).map(|d| f(&d)), Err(e) => return Err(e) };
        let (mut r, mut at) = (Ok(()), 0);
        while r.is_ok() && at < h.size {
            r = self.held_read(&h, at, PART).and_then(|b| { f(&b); at += b.len() as u64; if b.is_empty() { Err(FsError::Corrupt) } else { Ok(()) } });
        }
        self.release(h);
        r
    }
    /// All of a file that is not to be longer than `most`; `TooLarge` if it is.
    pub fn read_small(&mut self, c: &Cred, path: &str, most: usize) -> Result<Vec<u8>> {
        if self.stat(c, path)?.size > most as u64 { return Err(FsError::TooLarge); }
        self.read_file(c, path)
    }

    /// Begins a new version of the file at `path`, which need not exist, to be written in parts. `size`: how long it will
    /// be, or 0. Nothing of it shows before `finish`. `Unsupported`: only `write_file` writes there.
    pub fn begin(&mut self, c: &Cred, path: &str, size: u64) -> Result<Coming> {
        let p = normalize("/", path);
        if self.cache.is_some_and(|pc| pc.holds(&p)) { return Err(FsError::Unsupported); }
        let (mount, id) = match self.at(&p) {
            At::Root => (None, self.root.begin(c, &p, size)?),
            At::Media => return Err(FsError::IsDir),
            At::Vol(i, rel) => { if rel == "/" { return Err(FsError::IsDir); } let m = self.vol_for(c, i, true)?; (Some(m.nr), m.vol.begin(&rel, size)?) }
        };
        Ok(Coming { mount, id, path: p })
    }
    /// The next bytes. After an error all of it is gone. `NotFound`: its volume is, or its key.
    pub fn put(&mut self, w: &Coming, data: &[u8]) -> Result<()> {
        match w.mount {
            None => self.root.put(w.id, data),
            Some(nr) => self.mounts.iter_mut().find(|m| m.nr == nr).ok_or(FsError::NotFound)?.vol.put(w.id, data),
        }
    }
    /// It takes the place of the file at its path.
    pub fn finish(&mut self, c: &Cred, w: Coming) -> Result<()> {
        match w.mount {
            None => self.root.finish(c, w.id, &w.path)?,
            Some(nr) => match self.at(&w.path) {
                At::Vol(i, rel) if self.mounts[i].nr == nr && self.mounts[i].access.allows(c) && !self.mounts[i].read_only() => {
                    let what = self.wrote(i, &rel);
                    self.mounts[i].vol.finish(w.id, &rel)?;
                    self.note(what, i, &w.path);
                    self.mounts[i].vol.keep()?;
                }
                _ => { self.abandon(w); return Err(FsError::NotFound); }
            },
        }
        // Mapped meanwhile: the mappings show what is written, as after `write_file`.
        if let Some(pc) = self.cache.filter(|pc| pc.holds(&w.path)) {
            let now = match self.at(&w.path) { At::Vol(i, rel) => self.mounts[i].vol.read(&rel), _ => self.root.read_file(&Cred::KERNEL, &w.path) };
            match now { Ok(d) => pc.wrote(&w.path, &d, false), Err(_) => pc.gone(&w.path) }
        }
        Ok(())
    }
    pub fn abandon(&mut self, w: Coming) {
        match w.mount {
            None => self.root.abandon(w.id),
            Some(nr) => if let Some(m) = self.mounts.iter_mut().find(|m| m.nr == nr) { m.vol.abandon(w.id); }
        }
    }
    /// What is written to `path` is better written as a whole up to this length, and in parts beyond.
    pub fn whole_up_to(&self, path: &str) -> usize {
        match self.at(&normalize("/", path)) { At::Vol(i, _) => self.mounts[i].vol.whole_up_to(), _ => self.root.whole_up_to() }
    }

    /// Writes `start` over the beginning of a file, which may get longer by it; what is behind stays.
    pub fn write_start(&mut self, c: &Cred, path: &str, start: &[u8]) -> Result<()> {
        let had = match self.stat(c, path) { Ok(st) => st.size, Err(FsError::NotFound) => 0, Err(e) => return Err(e) };
        if had <= start.len() as u64 { return self.write_file(c, path, start, false); }
        match self.hold(c, path) {
            Ok(h) => {
                let r = self.begin(c, path, h.size).and_then(|w| self.fill(c, w, start, &h, start.len() as u64));
                self.release(h);
                if r != Err(FsError::Unsupported) { return r; }
            }
            Err(FsError::Unsupported) => {}
            Err(e) => return Err(e),
        }
        let mut all = self.read_file(c, path)?;
        if all.len() < start.len() { return self.write_file(c, path, start, false); }
        all[..start.len()].copy_from_slice(start);
        self.write_file(c, path, &all, false)
    }
    /// Writes `start` to `w`, then what `from` has from `at` on, and finishes it.
    fn fill(&mut self, c: &Cred, w: Coming, start: &[u8], from: &Held, mut at: u64) -> Result<()> {
        let mut r = if start.is_empty() { Ok(()) } else { self.put(&w, start) };
        while r.is_ok() && at < from.size {
            r = self.held_read(from, at, PART).and_then(|b| { if b.is_empty() { return Err(FsError::Corrupt); } at += b.len() as u64; self.put(&w, &b) });
        }
        if r.is_err() { self.abandon(w); return r; }
        self.finish(c, w)
    }
    pub fn write_file(&mut self, c: &Cred, path: &str, data: &[u8], append: bool) -> Result<()> {
        let p = normalize("/", path);
        match self.at(&p) {
            At::Root => self.root.write_file(c, &p, data, append),
            At::Media => Err(FsError::IsDir),
            At::Vol(i, rel) => {
                if rel == "/" { return Err(FsError::IsDir); }
                self.vol_for(c, i, true)?;
                let what = self.wrote(i, &rel);
                self.mounts[i].vol.write(&rel, data, append)?;
                self.note(what, i, &p);
                self.mounts[i].vol.keep()
            }
        }?;
        if let Some(pc) = self.cache { pc.wrote(&p, data, append); }
        Ok(())
    }

    /// Prepares an output file for an operation whose work may fail before
    /// it has anything to publish. Leave existing contents untouched and
    /// validate write permission; create an empty file only if missing.
    /// True means this call created it (and may remove it on immediate
    /// failure). This is not a reservation across later VFS operations.
    pub fn prepare_file_write(&mut self, c: &Cred, path: &str) -> Result<bool> {
        let p = normalize("/", path);
        let present = match self.at(&p) {
            At::Root => self.root.check_file_write(c, &p),
            At::Media => return Err(FsError::IsDir),
            At::Vol(i, rel) => {
                if rel == "/" { return Err(FsError::IsDir); }
                let m = self.vol_for(c, i, true)?;
                m.vol.stat(&rel).and_then(|st| if st.dir { Err(FsError::IsDir) } else { Ok(()) })
            }
        };
        match present {
            Ok(()) => Ok(false),
            Err(FsError::NotFound) => { self.write_file(c, &p, b"", false)?; Ok(true) }
            Err(e) => Err(e),
        }
    }

    /// Whether `c` may write the existing file `path` (the check `write_file` would make), without writing.
    pub fn check_write(&mut self, c: &Cred, path: &str) -> Result<()> {
        let p = normalize("/", path);
        match self.at(&p) {
            At::Root => {
                let st = self.root.stat(c, &p)?;
                if st.kind == NodeKind::Dir { return Err(FsError::IsDir); }
                if c.admin || (st.sphere != Sphere::System && st.owner == c.uid) { Ok(()) } else { Err(FsError::Denied) }
            }
            At::Media => Err(FsError::IsDir),
            At::Vol(i, rel) => {
                if rel == "/" { return Err(FsError::IsDir); }
                let m = self.vol_for(c, i, true)?;
                if m.vol.stat(&rel)?.dir { Err(FsError::IsDir) } else { Ok(()) }
            }
        }
    }

    pub fn touch(&mut self, c: &Cred, path: &str) -> Result<()> {
        let p = normalize("/", path);
        match self.at(&p) {
            At::Vol(i, rel) => {
                let m = self.vol_for(c, i, true)?;
                match m.vol.stat(&rel) {
                    Ok(_) => Ok(()),
                    Err(FsError::NotFound) => { m.vol.write(&rel, &[], false)?; self.note(ChangeKind::Create, i, &p); self.mounts[i].vol.keep() }
                    Err(e) => Err(e),
                }
            }
            At::Media => Err(FsError::Exists),
            At::Root => self.root.touch(c, &p),
        }
    }

    pub fn make_dir(&mut self, c: &Cred, path: &str) -> Result<()> {
        let p = normalize("/", path);
        match self.at(&p) {
            At::Root => self.root.make_dir(c, &p),
            At::Media => Err(FsError::Exists),
            At::Vol(i, rel) => { if rel == "/" { return Err(FsError::Exists); } self.vol_for(c, i, true)?.vol.make_dir(&rel)?; self.note(ChangeKind::Create, i, &p); self.mounts[i].vol.keep() }
        }
    }

    pub fn remove(&mut self, c: &Cred, path: &str) -> Result<()> {
        let p = normalize("/", path);
        match self.at(&p) {
            At::Root => self.root.remove(c, &p),
            At::Media => Err(FsError::Denied),
            At::Vol(i, rel) => {
                if rel == "/" { return Err(FsError::Busy); }
                self.vol_for(c, i, true)?.vol.remove(&rel)?;
                self.note(ChangeKind::Remove, i, &p);
                // Invalidate even if the mutation's subsequent durability barrier fails.
                self.retire_mappings(&p);
                return self.mounts[i].vol.keep();
            }
        }?;
        self.retire_mappings(&p);
        Ok(())
    }

    /// Removes a folder and everything in it.
    pub fn remove_tree(&mut self, c: &Cred, path: &str) -> Result<()> {
        // Post-order, without kernel stack recursion or trusting a volume's returned names.
        let mut todo = vec![(normalize("/", path), false)];
        let mut visited = 0;
        while let Some((p, seen)) = todo.pop() {
            visited += 1;
            if visited > TREE_VISITS_MAX { return Err(FsError::TooLarge); }
            if !seen && self.stat(c, &p)?.kind == NodeKind::Dir {
                let entries = self.list(c, &p)?;
                tree_reserve(&mut todo, entries.len().checked_add(1).ok_or(FsError::TooLarge)?)?;
                // The directory itself is removed after its children.
                todo.push((p.clone(), true));
                for it in entries.into_iter().rev() { todo.push((tree_child(&p, &it.name)?, false)); }
            } else { self.remove(c, &p)?; }
        }
        Ok(())
    }

    pub fn set_sphere(&mut self, c: &Cred, path: &str, s: Sphere) -> Result<()> {
        let p = normalize("/", path);
        match self.at(&p) { At::Root => self.root.set_sphere(c, &p, s), _ => Err(FsError::Unsupported) }
    }

    /// Gives `path` to `owner`, and of a folder all in it that belonged to the same person. Returns how many were given.
    pub fn give(&mut self, c: &Cred, path: &str, owner: u32) -> Result<usize> {
        let p = normalize("/", path);
        if !matches!(self.at(&p), At::Root) { return Err(FsError::Unsupported); }
        let had = self.root.stat(c, &p)?;
        let mut all = vec![p.clone()];
        if had.kind == NodeKind::Dir { self.root.walk(c, &p, &mut |p, l| if l.owner == had.owner && l.sphere != Sphere::System { all.push(String::from(p)); })?; }
        // The folder at last: what was not given can be found by the one who gives.
        for q in all.iter().rev() { self.root.give(c, q, owner)?; }
        Ok(all.len())
    }

    /// Access lists, extended attributes and quotas live on the AuraFS root
    /// volume only; other mounts answer `Unsupported`.
    pub fn attrs(&mut self, c: &Cred, path: &str) -> Result<aurafs::Attrs> {
        let p = normalize("/", path);
        match self.at(&p) { At::Root => self.root.attrs(c, &p), _ => Err(FsError::Unsupported) }
    }
    pub fn set_acl(&mut self, c: &Cred, path: &str, uid: u32, rights: u8) -> Result<()> {
        let p = normalize("/", path);
        match self.at(&p) { At::Root => self.root.set_acl(c, &p, uid, rights), _ => Err(FsError::Unsupported) }
    }
    pub fn xattr_get(&mut self, c: &Cred, path: &str, name: &str) -> Result<Vec<u8>> {
        let p = normalize("/", path);
        match self.at(&p) { At::Root => self.root.xattr_get(c, &p, name), _ => Err(FsError::Unsupported) }
    }
    pub fn xattr_set(&mut self, c: &Cred, path: &str, name: &str, value: Option<&[u8]>) -> Result<()> {
        let p = normalize("/", path);
        match self.at(&p) { At::Root => self.root.xattr_set(c, &p, name, value), _ => Err(FsError::Unsupported) }
    }
    pub fn set_quota(&mut self, c: &Cred, uid: u32, blocks: u64) -> Result<()> { self.root.set_quota(c, uid, blocks) }
    pub fn quota(&self, uid: u32) -> (u64, Option<u64>) { self.root.quota(uid) }
    pub fn quotas(&self) -> Vec<(u32, u64, u64)> { self.root.quotas() }

    /// Depth-first walk of everything `c` may see under `path`, across volumes.
    pub fn walk(&mut self, c: &Cred, path: &str, f: &mut dyn FnMut(&str, &Listing)) -> Result<()> {
        let base = normalize("/", path);
        // Not by calls of itself: how deep a disk's folders go is not ours to say. What comes next is at the end.
        let entries = self.list(c, &base)?;
        let mut todo = Vec::new();
        tree_reserve(&mut todo, entries.len())?;
        for it in entries.into_iter().rev() { todo.push((tree_child(&base, &it.name)?, it)); }
        let mut visited = 0;
        while let Some((p, it)) = todo.pop() {
            visited += 1;
            if visited > TREE_VISITS_MAX { return Err(FsError::TooLarge); }
            f(&p, &it);
            if it.kind == NodeKind::Dir {
                let entries = match self.list(c, &p) {
                    Ok(entries) => entries,
                    Err(FsError::Denied | FsError::NotFound | FsError::Locked) => continue,
                    Err(e) => return Err(e),
                };
                tree_reserve(&mut todo, entries.len())?;
                for it in entries.into_iter().rev() { todo.push((tree_child(&p, &it.name)?, it)); }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_fs;
#[cfg(test)]
mod tests_model;
#[cfg(test)]
mod tests_cut;
#[cfg(test)]
mod tests_cost;
#[cfg(test)]
mod tests_parts;
#[cfg(test)]
mod tests_damage;

// Exercise the same filesystem IPC parser used by the kernel, not a test-only replica.
#[cfg(test)]
#[path = "../../abi/fsipc.rs"]
#[allow(dead_code)]
mod fsipc_validation_tests;
