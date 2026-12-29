//! AuraFS volumes under `/media`, plain or fully encrypted ([`aurafs::fde`]).
//!
//! An encrypted partition is found locked: it is kept as a [`Lockbox`] until someone gives one of its
//! passphrases, then mounted like any other disk (admin-only until shared). While it is mounted, a key
//! rotation runs a little at a time from [`Volume::maintain`].

use crate::{Entry, Result, Sectors, Volume, SECTOR};
use alloc::boxed::Box;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use aurafs::fde::{self, Fde};
use aurafs::{AuraFs, BlockDevice, Cred, FsError, NodeKind};
use aurora_crypto::kdf::Cost;

const PER: u64 = (aurafs::BLOCK / SECTOR) as u64;

/// A 4 KiB block view of 512-byte sectors.
pub struct SectorBlocks<S: Sectors>(pub S);

impl<S: Sectors> SectorBlocks<S> {
    /// Validate the entire request in block units before converting to sectors.
    fn span(&self, n: u64, count: u64) -> Result<(u64, u64)> {
        if n.checked_add(count).is_none_or(|end| end > self.0.sector_count() / PER) { return Err(FsError::Io); }
        Ok((n * PER, count * PER))
    }
}

impl<S: Sectors> BlockDevice for SectorBlocks<S> {
    fn block_count(&self) -> u64 { self.0.sector_count() / PER }
    fn read_block(&mut self, n: u64, buf: &mut [u8]) -> Result<()> {
        let (lba, _) = self.span(n, 1)?;
        self.0.read_sectors(lba, buf.get_mut(..aurafs::BLOCK).ok_or(FsError::Io)?)
    }
    fn write_block(&mut self, n: u64, buf: &[u8]) -> Result<()> {
        let (lba, _) = self.span(n, 1)?;
        self.0.write_sectors(lba, buf.get(..aurafs::BLOCK).ok_or(FsError::Io)?)
    }
    fn write_run(&mut self, n: u64, blocks: &[&[u8]]) -> Result<()> {
        if let [one] = blocks { return self.write_block(n, one); }
        let (lba, _) = self.span(n, blocks.len() as u64)?;
        if blocks.iter().any(|b| b.len() < aurafs::BLOCK) { return Err(FsError::Io); }
        let bytes = blocks.len().checked_mul(aurafs::BLOCK).ok_or(FsError::Io)?;
        let mut all = Vec::new();
        all.try_reserve_exact(bytes).map_err(|_| FsError::NoMemory)?;
        for b in blocks { all.extend_from_slice(&b[..aurafs::BLOCK]); }
        self.0.write_sectors(lba, &all)
    }
    fn max_run(&self) -> usize { (self.0.max_sectors() / PER as usize).max(1) }
    fn will_read(&mut self, n: u64, count: u64) -> u64 {
        let count = count.min(self.block_count().saturating_sub(n));
        if count == 0 { return 1; }
        self.span(n, count).map_or(1, |(lba, sectors)| (self.0.will_read_sectors(lba, sectors) / PER).max(1))
    }
    fn flush(&mut self) -> Result<()> { self.0.flush() }
    fn discard(&mut self, n: u64, count: u64) -> Result<()> { let (lba, sectors) = self.span(n, count)?; self.0.discard_sectors(lba, sectors) }
}

/// Blocks re-encrypted per [`Volume::maintain`] call while a key rotation runs.
pub const REKEY_STEP: u64 = 256;

/// An AuraFS volume mounted under `/media`. Owners and spheres inside it are not used: the mount's access
/// rule decides, as for every foreign disk.
pub struct AuraVol<S: Sectors + Clone + 'static> {
    fs: AuraFs<Dev<S>>,
    sectors: S,
}

/// The device under a mounted AuraFS volume: encrypted or not.
pub enum Dev<S: Sectors> { Plain(SectorBlocks<S>), Sealed(Fde<SectorBlocks<S>>) }

impl<S: Sectors> BlockDevice for Dev<S> {
    fn block_count(&self) -> u64 { match self { Dev::Plain(d) => d.block_count(), Dev::Sealed(d) => d.block_count() } }
    fn read_block(&mut self, n: u64, b: &mut [u8]) -> Result<()> { match self { Dev::Plain(d) => d.read_block(n, b), Dev::Sealed(d) => d.read_block(n, b) } }
    fn write_block(&mut self, n: u64, b: &[u8]) -> Result<()> { match self { Dev::Plain(d) => d.write_block(n, b), Dev::Sealed(d) => d.write_block(n, b) } }
    fn write_run(&mut self, n: u64, b: &[&[u8]]) -> Result<()> { match self { Dev::Plain(d) => d.write_run(n, b), Dev::Sealed(d) => d.write_run(n, b) } }
    fn max_run(&self) -> usize { match self { Dev::Plain(d) => d.max_run(), Dev::Sealed(d) => d.max_run() } }
    fn will_read(&mut self, n: u64, count: u64) -> u64 { match self { Dev::Plain(d) => d.will_read(n, count), Dev::Sealed(d) => d.will_read(n, count) } }
    fn flush(&mut self) -> Result<()> { match self { Dev::Plain(d) => d.flush(), Dev::Sealed(d) => d.flush() } }
    /// Not on an encrypted disk: discarded blocks would show which parts of it are in use.
    fn discard(&mut self, n: u64, count: u64) -> Result<()> { match self { Dev::Plain(d) => d.discard(n, count), Dev::Sealed(_) => Err(FsError::Unsupported) } }
}

impl<S: Sectors + Clone + 'static> AuraVol<S> {
    pub fn mount_plain(s: S, now: u64) -> Result<Self> {
        Ok(Self { fs: AuraFs::mount(Dev::Plain(SectorBlocks(s.clone())), now)?, sectors: s })
    }
    /// What the mount found damaged. Nothing in it names a file.
    pub fn found(&self) -> &[String] { self.fs.found() }
    fn fde(&mut self) -> Option<&mut Fde<SectorBlocks<S>>> { match self.fs.device() { Dev::Sealed(f) => Some(f), _ => None } }
}

fn entry(name: &str, kind: NodeKind, size: u64, mtime: u64) -> Entry { Entry { name: name.to_string(), dir: kind == NodeKind::Dir, size, mtime } }

impl<S: Sectors + Clone + 'static> Volume for AuraVol<S> {
    fn fs_name(&self) -> &'static str { if matches!(self.fs_dev(), Dev::Sealed(_)) { "AuraFS encrypted" } else { "AuraFS" } }
    fn label(&self) -> String { self.fs.label() }
    fn serial(&self) -> u32 { self.fs.serial() as u32 }
    fn capacity(&self) -> (u64, u64) { let u = self.fs.usage(); (u.blocks * aurafs::BLOCK as u64, u.free_blocks * aurafs::BLOCK as u64) }
    fn set_clock(&mut self, epoch: u64, _: i32) { self.fs.set_clock(epoch); }
    fn list(&mut self, path: &str) -> Result<Vec<Entry>> {
        Ok(self.fs.list(&Cred::KERNEL, path)?.into_iter().map(|l| entry(&l.name, l.kind, l.size, l.mtime)).collect())
    }
    fn stat(&mut self, path: &str) -> Result<Entry> {
        let s = self.fs.stat(&Cred::KERNEL, path)?;
        Ok(entry(path.rsplit('/').next().unwrap_or(""), s.kind, s.size, s.mtime))
    }
    fn native_mapping(&self) -> bool { true }
    fn mapping_identity(&mut self, path: &str) -> Result<(u32, u64)> {
        let s = self.fs.stat(&Cred::KERNEL, path)?;
        if s.kind == NodeKind::Dir { return Err(FsError::IsDir); }
        Ok((s.ino, s.ctime))
    }
    fn read(&mut self, path: &str) -> Result<Vec<u8>> { self.fs.read_file(&Cred::KERNEL, path) }
    fn hold(&mut self, path: &str) -> Result<(u32, u64)> { self.fs.hold(&Cred::KERNEL, path) }
    fn held_read(&mut self, id: u32, off: u64, len: usize) -> Result<Vec<u8>> { self.fs.held_read(id, off, len) }
    fn release(&mut self, id: u32) { self.fs.release(id); }
    fn begin(&mut self, path: &str, size: u64) -> Result<u32> { self.fs.begin(&Cred::KERNEL, path, size) }
    fn put(&mut self, id: u32, data: &[u8]) -> Result<()> { self.fs.put(id, data) }
    fn finish(&mut self, id: u32, path: &str) -> Result<()> { self.fs.finish(&Cred::KERNEL, id, path) }
    fn abandon(&mut self, id: u32) { self.fs.abandon(id); }
    fn whole_up_to(&self) -> usize { self.fs.whole_up_to() }
    fn write(&mut self, path: &str, data: &[u8], append: bool) -> Result<()> { self.fs.write_file(&Cred::KERNEL, path, data, append) }
    fn make_dir(&mut self, path: &str) -> Result<()> { self.fs.make_dir(&Cred::KERNEL, path) }
    fn remove(&mut self, path: &str) -> Result<()> { self.fs.remove(&Cred::KERNEL, path) }
    fn rename(&mut self, from: &str, to: &str) -> Result<()> { self.fs.rename(&Cred::KERNEL, from, to) }
    fn sync(&mut self) -> Result<()> { self.fs.sync() }
    fn check(&mut self) -> Result<Vec<String>> { Ok(self.fs.check()?.errors) }
    fn trim(&mut self) -> Result<(u64, u64)> { self.fs.trim_free(&Cred::KERNEL) }
    fn repair(&mut self) -> Result<Vec<String>> {
        if self.fs.held().0 != 0 { return Err(FsError::Busy); }
        self.fs.repair(&Cred::KERNEL)
    }
    fn maintain(&mut self) -> bool {
        match self.fde() { Some(f) if f.info().rekey.is_some() => { let _ = f.rekey_step(REKEY_STEP); true } _ => false }
    }
    fn crypto(&mut self) -> Option<&mut dyn Crypto> { if self.fde().is_some() { Some(self) } else { None } }
    fn relock(self: Box<Self>) -> Option<Box<dyn Lockbox>> {
        if !matches!(self.fs_dev(), Dev::Sealed(_)) { return None; }
        let mut me = *self;
        let _ = me.fs.sync();
        let src = me.sectors.clone();
        drop(me);
        Some(Box::new(Sealed { disk: src }))
    }
}

impl<S: Sectors + Clone + 'static> AuraVol<S> {
    fn fs_dev(&self) -> &Dev<S> { self.fs.device_ref() }
}

/// Key management of a mounted encrypted volume.
pub trait Crypto {
    fn info(&mut self) -> fde::Info;
    fn add_passphrase(&mut self, pass: &[u8], cost: Cost) -> Result<usize>;
    fn remove_passphrase(&mut self, pass: &[u8]) -> Result<usize>;
    /// Starts rotating the data key; the volume stays in use while [`Volume::maintain`] re-encrypts it.
    fn rekey(&mut self) -> Result<()>;
}

impl<S: Sectors + Clone + 'static> Crypto for AuraVol<S> {
    fn info(&mut self) -> fde::Info { self.fde().map(|f| f.info()).unwrap_or(fde::Info { slots: 0, generation: 0, serial: 0, blocks: 0, rekey: None }) }
    fn add_passphrase(&mut self, pass: &[u8], cost: Cost) -> Result<usize> { self.fde().ok_or(FsError::Unsupported)?.add_passphrase(pass, cost) }
    fn remove_passphrase(&mut self, pass: &[u8]) -> Result<usize> { self.fde().ok_or(FsError::Unsupported)?.remove_passphrase(pass) }
    fn rekey(&mut self) -> Result<()> {
        self.fs.sync()?;
        self.fde().ok_or(FsError::Unsupported)?.rekey_begin()
    }
}

/// An encrypted partition that is not unlocked.
pub trait Lockbox {
    /// Opens it with one of its passphrases (`Denied` if none matches) and mounts the AuraFS inside.
    fn unlock(&mut self, pass: &[u8], now: u64) -> Result<Box<dyn Volume>>;
    /// Destroys its keys: the contents can never be read again.
    fn erase(&mut self) -> Result<()>;
}

struct Sealed<S: Sectors + Clone + 'static> { disk: S }

impl<S: Sectors + Clone + 'static> Lockbox for Sealed<S> {
    fn unlock(&mut self, pass: &[u8], now: u64) -> Result<Box<dyn Volume>> {
        let f = Fde::unlock(SectorBlocks(self.disk.clone()), pass)?;
        Ok(Box::new(AuraVol { fs: AuraFs::mount(Dev::Sealed(f), now)?, sectors: self.disk.clone() }))
    }
    fn erase(&mut self) -> Result<()> { fde::erase(&mut SectorBlocks(self.disk.clone())) }
}

/// A blank partition that may be made an encrypted volume.
pub trait Blank {
    fn encrypt(&mut self, pass: &[u8], cost: Cost, label: &str, now: u64) -> Result<Box<dyn Volume>>;
}
struct Spare<S: Sectors + Clone + 'static> { disk: S }
impl<S: Sectors + Clone + 'static> Blank for Spare<S> {
    fn encrypt(&mut self, pass: &[u8], cost: Cost, label: &str, now: u64) -> Result<Box<dyn Volume>> { encrypt(self.disk.clone(), pass, cost, label, now) }
}
pub fn blank<S: Sectors + Clone + 'static>(s: S) -> Box<dyn Blank> { Box::new(Spare { disk: s }) }

/// A partition found locked.
pub fn lockbox<S: Sectors + Clone + 'static>(s: S) -> Box<dyn Lockbox> { Box::new(Sealed { disk: s }) }

/// Makes `s` an encrypted AuraFS volume (everything on it is lost) and mounts it.
pub fn encrypt<S: Sectors + Clone + 'static>(s: S, pass: &[u8], cost: Cost, label: &str, now: u64) -> Result<Box<dyn Volume>> {
    let serial = u64::from_le_bytes(aurora_crypto::rng::bytes::<8>());
    let f = Fde::format(SectorBlocks(s.clone()), pass, cost, serial)?;
    let fs = AuraFs::format(Dev::Sealed(f), label, now, serial)?;
    Ok(Box::new(AuraVol { fs, sectors: s }))
}

/// Does this first block start an encrypted AuraFS volume?
pub fn is_sealed(first: &[u8]) -> bool { fde::probe(first) }
