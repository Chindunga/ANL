//! Full-volume encryption: a [`BlockDevice`] that encrypts every block of the device under it, metadata and
//! free space included, with the BEAR wide-block cipher ([`aurora_crypto::wide`]) and the block number as tweak.
//!
//! Layout: block 0 holds the header, the last block a backup copy of it, and the blocks in between are the
//! volume the file system sees (inner block `n` is device block `n + 1`).
//!
//! Keys: a random 256-bit master key is wrapped (XChaCha20-Poly1305) in up to eight passphrase slots, each with
//! its own Argon2id salt and cost. The master key wraps the data key that encrypts the blocks. Changing a
//! passphrase rewrites one slot; rotating the data key re-encrypts the whole volume.
//!
//! Re-keying runs online, in steps, while the volume is in use: blocks below `progress` are under the new
//! key, the rest under the old one. Each batch of 64 blocks is read and decrypted first, the header then
//! records the batch's start and the CRC-32 of each plaintext block, and only then are the blocks written
//! under the new key. After a power cut the batch named in the header is finished by checking, block by
//! block, which key gives the recorded CRC.
//!
//! Erasing destroys both headers: without the wrapped keys the rest of the device is unreadable noise.

use crate::{crc32, rd32, rd64, wr32, wr64, BlockDevice, FsError, Result, BLOCK};
use alloc::vec;
use alloc::vec::Vec;
use aurora_crypto::kdf::Cost;
use aurora_crypto::{aead, kdf, wide};

pub const MAGIC: [u8; 8] = *b"AURAFDE1";
pub const SLOTS: usize = 8;
/// Blocks re-encrypted per batch (and per header write) while re-keying.
pub const BATCH: u64 = 64;
const SLOT_AT: usize = 64;
const SLOT_SIZE: usize = 160;
const WRAP: usize = 32 + aead::OVERHEAD;
const CUR_AT: usize = SLOT_AT + SLOTS * SLOT_SIZE;
const NEXT_AT: usize = CUR_AT + WRAP;
const CRCS_AT: usize = NEXT_AT + WRAP;
const NONE: u64 = u64::MAX;

/// Does block 0 start an encrypted volume?
pub fn probe(block0: &[u8]) -> bool { block0.len() >= 8 && block0[..8] == MAGIC }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Info { pub slots: usize, pub generation: u64, pub serial: u64, pub blocks: u64, pub rekey: Option<u64> }

/// A 256-bit key that is wiped when dropped.
struct Secret([u8; 32]);
impl Drop for Secret { fn drop(&mut self) { self.0.fill(0); } }

#[derive(Clone)]
struct Slot { m_kib: u32, t: u32, salt: [u8; 16], wrapped: Vec<u8> }

pub struct Fde<D: BlockDevice> {
    dev: D,
    master: Secret,
    cur: wide::Keys,
    cur_raw: Secret,
    next: Option<(wide::Keys, Secret)>,
    progress: u64,
    crcs: Vec<u32>,
    slots: [Option<Slot>; SLOTS],
    generation: u64,
    serial: u64,
    inner: u64,
}

/// Tight bounds for values loaded from an encrypted-volume header.
const FDE_MAX_MEMORY_KIB: u32 = 64 * 1024;
const FDE_MAX_ITERATIONS: u32 = 4;

fn sane_fde_cost(cost: Cost) -> bool {
    (8..=FDE_MAX_MEMORY_KIB).contains(&cost.m_kib)
        && (1..=FDE_MAX_ITERATIONS).contains(&cost.t)
        && cost.p == 1
}

fn slot_key(pass: &[u8], s: &Slot) -> Option<[u8; 32]> {
    let cost = Cost { m_kib: s.m_kib, t: s.t, p: 1 };
    if !sane_fde_cost(cost) { return None; }
    kdf::argon2id(pass, &s.salt, cost)
}

impl<D: BlockDevice> Fde<D> {
    /// Makes `dev` an encrypted volume with one passphrase. Everything on it is lost.
    pub fn format(dev: D, pass: &[u8], cost: Cost, serial: u64) -> Result<Self> {
        if dev.block_count() < 8 { return Err(FsError::NoSpace); }
        if pass.is_empty() || !sane_fde_cost(cost) { return Err(FsError::InvalidName); }
        let master = aurora_crypto::rng::bytes::<32>();
        let data = aurora_crypto::rng::bytes::<32>();
        let inner = dev.block_count() - 2;
        let mut f = Self { dev, master: Secret(master), cur: wide::Keys::new(&data), cur_raw: Secret(data), next: None, progress: NONE, crcs: Vec::new(),
                           slots: Default::default(), generation: 0, serial, inner };
        f.slots[0] = Some(f.make_slot(pass, cost)?);
        f.store_header()?;
        Ok(f)
    }

    /// Opens an encrypted volume with any of its passphrases (`Denied` if none matches), and finishes a
    /// re-key batch a power cut interrupted.
    pub fn unlock(mut dev: D, pass: &[u8]) -> Result<Self> {
        let h = read_header(&mut dev)?;
        let slots = parse_slots(&h);
        let master = slots.iter().flatten().find_map(|s| {
            let kek = slot_key(pass, s)?;
            aead::open(&kek, b"aurora fde master", &s.wrapped)?.try_into().ok()
        }).ok_or(FsError::Denied)?;
        let unwrap = |at: usize, what: &[u8]| -> Option<[u8; 32]> { aead::open(&master, what, &h[at..at + WRAP])?.try_into().ok() };
        let data = unwrap(CUR_AT, b"aurora fde data key").ok_or(FsError::Corrupt)?;
        let progress = rd64(&h, 24);
        let next = if progress == NONE { None } else {
            let k = unwrap(NEXT_AT, b"aurora fde next key").ok_or(FsError::Corrupt)?;
            Some((wide::Keys::new(&k), Secret(k)))
        };
        let inner = dev.block_count() - 2;
        if rd64(&h, 40) != inner || (progress != NONE && progress > inner) { return Err(FsError::Corrupt); }
        let crcs = (0..BATCH as usize).map(|i| rd32(&h, CRCS_AT + i * 4)).collect();
        let mut f = Self { dev, master: Secret(master), cur: wide::Keys::new(&data), cur_raw: Secret(data), next, progress, crcs, slots,
                           generation: rd64(&h, 16), serial: rd64(&h, 32), inner };
        if f.progress != NONE { f.recover_batch()?; }
        Ok(f)
    }

    fn make_slot(&self, pass: &[u8], cost: Cost) -> Result<Slot> {
        let salt = aurora_crypto::rng::bytes::<16>();
        let mut s = Slot { m_kib: cost.m_kib, t: cost.t, salt, wrapped: Vec::new() };
        let kek = slot_key(pass, &s).ok_or(FsError::InvalidName)?;
        s.wrapped = aead::seal(&kek, b"aurora fde master", &self.master.0);
        Ok(s)
    }

    pub fn info(&self) -> Info {
        Info { slots: self.slots.iter().flatten().count(), generation: self.generation, serial: self.serial, blocks: self.inner,
               rekey: (self.progress != NONE).then_some(self.progress) }
    }
    /// The device underneath; the keys are wiped.
    pub fn into_device(self) -> D { self.dev }

    /// Adds a passphrase; returns its slot. `TooLarge` when all eight are used.
    pub fn add_passphrase(&mut self, pass: &[u8], cost: Cost) -> Result<usize> {
        if pass.is_empty() || !sane_fde_cost(cost) { return Err(FsError::InvalidName); }
        let i = self.slots.iter().position(Option::is_none).ok_or(FsError::TooLarge)?;
        self.slots[i] = Some(self.make_slot(pass, cost)?);
        self.store_header()?;
        Ok(i)
    }

    /// Removes the slot `pass` opens. The last passphrase cannot be removed (`Busy`).
    pub fn remove_passphrase(&mut self, pass: &[u8]) -> Result<usize> {
        let i = (0..SLOTS).find(|&i| self.slots[i].as_ref().is_some_and(|s| {
            slot_key(pass, s).and_then(|k| aead::open(&k, b"aurora fde master", &s.wrapped)).is_some()
        })).ok_or(FsError::Denied)?;
        if self.slots.iter().flatten().count() == 1 { return Err(FsError::Busy); }
        self.slots[i] = None;
        self.store_header()?;
        Ok(i)
    }

    /// Starts rotating the data key. Re-encryption then runs in [`Fde::rekey_step`]s.
    pub fn rekey_begin(&mut self) -> Result<()> {
        if self.progress != NONE { return Err(FsError::Busy); }
        let k = aurora_crypto::rng::bytes::<32>();
        self.next = Some((wide::Keys::new(&k), Secret(k)));
        self.progress = 0;
        self.crcs = vec![0; BATCH as usize];
        self.store_header()
    }

    /// Re-encrypts up to `blocks` blocks (whole batches). Returns the blocks left; at 0 the new key has
    /// replaced the old one, which is forgotten.
    pub fn rekey_step(&mut self, blocks: u64) -> Result<u64> {
        let mut budget = blocks.max(1);
        while self.progress != NONE && self.progress < self.inner && budget > 0 {
            let start = self.progress;
            let end = (start + BATCH).min(self.inner);
            let mut plain = Vec::with_capacity((end - start) as usize);
            for b in start..end {
                let mut buf = vec![0u8; BLOCK];
                self.dev.read_block(b + 1, &mut buf)?;
                wide::decrypt(&self.cur, b, &mut buf);
                plain.push(buf);
            }
            self.crcs = plain.iter().map(|p| crc32(p)).chain(core::iter::repeat(0)).take(BATCH as usize).collect();
            self.store_header()?;
            self.write_batch(start, plain)?;
            self.progress = end;
            budget = budget.saturating_sub(end - start);
        }
        if self.progress == self.inner {
            let (k, raw) = self.next.take().ok_or(FsError::Corrupt)?;
            self.cur = k;
            self.cur_raw = raw;
            self.progress = NONE;
            self.crcs.clear();
            self.store_header()?;
        }
        Ok(if self.progress == NONE { 0 } else { self.inner - self.progress })
    }

    fn write_batch(&mut self, start: u64, plain: Vec<Vec<u8>>) -> Result<()> {
        let (k, _) = self.next.as_ref().ok_or(FsError::Corrupt)?;
        for (i, mut p) in plain.into_iter().enumerate() {
            let b = start + i as u64;
            wide::encrypt(k, b, &mut p);
            self.dev.write_block(b + 1, &p)?;
        }
        self.dev.flush()
    }

    /// Finishes the batch at `progress` after a power cut: each block is under the old or the new key; the
    /// recorded CRC says which.
    fn recover_batch(&mut self) -> Result<()> {
        let start = self.progress;
        let end = (start + BATCH).min(self.inner);
        let (next, _) = self.next.as_ref().ok_or(FsError::Corrupt)?;
        let mut plain = Vec::new();
        for (i, b) in (start..end).enumerate() {
            let mut raw = vec![0u8; BLOCK];
            self.dev.read_block(b + 1, &mut raw)?;
            let mut old = raw.clone();
            wide::decrypt(&self.cur, b, &mut old);
            if crc32(&old) == self.crcs[i] { plain.push(old); continue; }
            wide::decrypt(next, b, &mut raw);
            if crc32(&raw) != self.crcs[i] { return Err(FsError::Corrupt); }
            plain.push(raw);
        }
        self.write_batch(start, plain)?;
        self.progress = end;
        // Records the move past the batch (and finishes the rotation if it was the last one).
        if self.progress == self.inner { self.rekey_step(0)?; } else { self.store_header()?; }
        Ok(())
    }

    fn key_for(&self, b: u64) -> &wide::Keys {
        match &self.next { Some((k, _)) if self.progress != NONE && b < self.progress => k, _ => &self.cur }
    }

    fn store_header(&mut self) -> Result<()> {
        self.generation += 1;
        let mut h = vec![0u8; BLOCK];
        h[..8].copy_from_slice(&MAGIC);
        wr32(&mut h, 8, 1);
        wr32(&mut h, 12, 1);
        wr64(&mut h, 16, self.generation);
        wr64(&mut h, 24, self.progress);
        wr64(&mut h, 32, self.serial);
        wr64(&mut h, 40, self.inner);
        for (i, s) in self.slots.iter().enumerate() {
            let Some(s) = s else { continue };
            let o = SLOT_AT + i * SLOT_SIZE;
            h[o] = 1;
            wr32(&mut h, o + 4, s.m_kib);
            wr32(&mut h, o + 8, s.t);
            h[o + 12..o + 28].copy_from_slice(&s.salt);
            h[o + 28..o + 28 + WRAP].copy_from_slice(&s.wrapped);
        }
        h[CUR_AT..CUR_AT + WRAP].copy_from_slice(&aead::seal(&self.master.0, b"aurora fde data key", &self.cur_raw.0));
        if let Some((_, k)) = &self.next { h[NEXT_AT..NEXT_AT + WRAP].copy_from_slice(&aead::seal(&self.master.0, b"aurora fde next key", &k.0)); }
        for (i, c) in self.crcs.iter().enumerate().take(BATCH as usize) { wr32(&mut h, CRCS_AT + i * 4, *c); }
        let c = crc32(&h[..BLOCK - 4]);
        wr32(&mut h, BLOCK - 4, c);
        let last = self.dev.block_count() - 1;
        self.dev.write_block(0, &h)?;
        self.dev.flush()?;
        self.dev.write_block(last, &h)?;
        self.dev.flush()
    }
}

fn read_header<D: BlockDevice>(dev: &mut D) -> Result<Vec<u8>> {
    if dev.block_count() < 8 { return Err(FsError::BadMagic); }
    let valid = |h: &[u8]| probe(h) && rd32(h, BLOCK - 4) == crc32(&h[..BLOCK - 4]);
    let mut h = vec![0u8; BLOCK];
    dev.read_block(0, &mut h)?;
    let primary_magic = probe(&h);
    if valid(&h) { return Ok(h); }
    let last = dev.block_count() - 1;
    dev.read_block(last, &mut h)?;
    if valid(&h) { return Ok(h); }
    Err(if primary_magic { FsError::Corrupt } else { FsError::BadMagic })
}

fn parse_slots(h: &[u8]) -> [Option<Slot>; SLOTS] {
    let mut out: [Option<Slot>; SLOTS] = Default::default();
    for (i, o) in out.iter_mut().enumerate() {
        let at = SLOT_AT + i * SLOT_SIZE;
        if h[at] != 1 { continue; }
        let mut salt = [0u8; 16];
        salt.copy_from_slice(&h[at + 12..at + 28]);
        *o = Some(Slot { m_kib: rd32(h, at + 4), t: rd32(h, at + 8), salt, wrapped: h[at + 28..at + 28 + WRAP].to_vec() });
    }
    out
}

/// Destroys the keys of an encrypted volume (both header copies are overwritten with random bytes). The data
/// blocks stay where they are but can no longer be decrypted by anyone.
pub fn erase<D: BlockDevice>(dev: &mut D) -> Result<()> {
    if dev.block_count() < 8 { return Err(FsError::BadMagic); }
    let last = dev.block_count() - 1;
    for b in [0, last] {
        let mut noise = vec![0u8; BLOCK];
        aurora_crypto::rng::fill(&mut noise);
        dev.write_block(b, &noise)?;
    }
    dev.flush()
}

impl<D: BlockDevice> BlockDevice for Fde<D> {
    fn block_count(&self) -> u64 { self.inner }
    fn read_block(&mut self, n: u64, buf: &mut [u8]) -> Result<()> {
        if n >= self.inner { return Err(FsError::Io); }
        self.dev.read_block(n + 1, buf)?;
        wide::decrypt(self.key_for(n), n, &mut buf[..BLOCK]);
        Ok(())
    }
    fn write_block(&mut self, n: u64, buf: &[u8]) -> Result<()> {
        if n >= self.inner { return Err(FsError::Io); }
        let mut c = buf[..BLOCK].to_vec();
        wide::encrypt(self.key_for(n), n, &mut c);
        self.dev.write_block(n + 1, &c)
    }
    fn max_run(&self) -> usize { self.dev.max_run() }
    fn write_run(&mut self, n: u64, blocks: &[&[u8]]) -> Result<()> {
        if n.checked_add(blocks.len() as u64).is_none_or(|end| end > self.inner) { return Err(FsError::Io); }
        let mut c = Vec::with_capacity(blocks.len() * BLOCK);
        for (n, b) in (n..).zip(blocks) {
            let from = c.len();
            c.extend_from_slice(&b[..BLOCK]);
            wide::encrypt(self.key_for(n), n, &mut c[from..]);
        }
        self.dev.write_run(n + 1, &c.chunks_exact(BLOCK).collect::<Vec<_>>())
    }
    fn will_read(&mut self, n: u64, count: u64) -> u64 {
        if n < self.inner { self.dev.will_read(n + 1, count.min(self.inner - n)) } else { count.max(1) }
    }
    fn flush(&mut self) -> Result<()> { self.dev.flush() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AuraFs, Cred, RamDisk};
    extern crate std;

    const COST: Cost = Cost { m_kib: 64, t: 1, p: 1 };

    fn volume() -> (Fde<RamDisk>, Vec<u8>) {
        let fde = Fde::format(RamDisk::new(600), b"correct horse", COST, 42).unwrap();
        let mut fs = AuraFs::format(fde, "secret", 1, 9).unwrap();
        let body: Vec<u8> = (0..300_000u32).map(|i| (i % 253) as u8).collect();
        fs.write_file(&Cred::KERNEL, "/plans.txt", &body, false).unwrap();
        fs.make_dir(&Cred::KERNEL, "/folder").unwrap();
        (fs.into_device(), body)
    }

    #[test]
    fn encrypted_volume_kdf_costs_are_bounded_before_argon2() {
        let salt = [0u8; 16];
        for cost in [
            Cost { m_kib: 0, t: 1, p: 1 },
            Cost { m_kib: 7, t: 1, p: 1 },
            Cost { m_kib: u32::MAX, t: 1, p: 1 },
            Cost { m_kib: 64, t: 0, p: 1 },
            Cost { m_kib: 64, t: u32::MAX, p: 1 },
            Cost { m_kib: 64, t: 1, p: 2 },
            Cost { m_kib: FDE_MAX_MEMORY_KIB + 1, t: 1, p: 1 },
            Cost { m_kib: 64, t: FDE_MAX_ITERATIONS + 1, p: 1 },
        ] {
            assert!(!sane_fde_cost(cost));
            // Parallelism is not stored in the on-disk slot: it is fixed at 1 when
            // reading a slot. Only reject costs that can actually be represented
            // by the header here; the public formatter separately rejects p != 1.
            if cost.p == 1 {
                let slot = Slot { m_kib: cost.m_kib, t: cost.t, salt, wrapped: vec![0; WRAP] };
                assert!(slot_key(b"password", &slot).is_none());
            }
        }
        assert!(Fde::format(RamDisk::new(8), b"password", Cost { m_kib: 64, t: 1, p: 2 }, 0).is_err());
        assert!(sane_fde_cost(Cost { m_kib: 64, t: 1, p: 1 }));
        assert!(sane_fde_cost(Cost { m_kib: FDE_MAX_MEMORY_KIB, t: FDE_MAX_ITERATIONS, p: 1 }));
    }

    #[test]
    fn nothing_readable_without_a_passphrase() {
        let (fde, body) = volume();
        assert_eq!(fde.info().slots, 1);
        let raw = fde.into_device().into_bytes();
        let has = |needle: &[u8]| raw.windows(needle.len()).any(|w| w == needle);
        assert!(!has(b"plans.txt") && !has(b"AURAFS") && !has(b"folder") && !has(&body[1000..1032]));
        let mut disk = RamDisk::from_bytes(raw);
        assert!(probe(&{ let mut b = vec![0u8; BLOCK]; disk.read_block(0, &mut b).unwrap(); b }));
        assert_eq!(Fde::unlock(disk, b"wrong").err(), Some(FsError::Denied));
    }

    #[test]
    fn passphrases_and_erase() {
        let (mut fde, body) = volume();
        assert_eq!(fde.add_passphrase(b"second one", COST).unwrap(), 1);
        assert_eq!(fde.remove_passphrase(b"nope"), Err(FsError::Denied));
        fde.remove_passphrase(b"correct horse").unwrap();
        assert_eq!(fde.remove_passphrase(b"second one"), Err(FsError::Busy), "the last one stays");
        let disk = fde.into_device();
        assert_eq!(Fde::unlock(RamDisk::from_bytes(disk.data.clone()), b"correct horse").err(), Some(FsError::Denied));
        let fde = Fde::unlock(disk, b"second one").unwrap();
        let mut fs = AuraFs::mount(fde, 2).unwrap();
        assert_eq!(fs.read_file(&Cred::KERNEL, "/plans.txt").unwrap(), body);
        // A damaged primary header falls back to the copy at the end.
        let mut disk = fs.into_device().into_device();
        disk.data[100] ^= 0xFF;
        let mut disk = Fde::unlock(disk, b"second one").unwrap().into_device();
        erase(&mut disk).unwrap();
        assert!(Fde::unlock(disk, b"second one").is_err());
    }

    #[test]
    fn online_rekey_changes_every_block_and_survives_a_power_cut() {
        let (mut fde, body) = volume();
        let before = fde.dev.data.clone();
        fde.rekey_begin().unwrap();
        assert_eq!(fde.rekey_begin(), Err(FsError::Busy));
        let left = fde.rekey_step(200).unwrap();
        assert!(left > 0 && fde.info().rekey == Some(256));
        // The volume is in use halfway: a write lands under whichever key its block has now.
        let mut fs = AuraFs::mount(fde, 2).unwrap();
        fs.write_file(&Cred::KERNEL, "/during.txt", b"written mid-rotation", false).unwrap();
        let mut fde = fs.into_device();
        // A power cut after the header names a batch and part of its blocks are rewritten.
        let start = fde.progress;
        let plain: Vec<Vec<u8>> = (start..start + BATCH).map(|b| { let mut v = vec![0u8; BLOCK]; fde.read_block(b, &mut v).unwrap(); v }).collect();
        fde.crcs = plain.iter().map(|p| crc32(p)).collect();
        fde.store_header().unwrap();
        let half: Vec<Vec<u8>> = plain.into_iter().take(20).collect();
        fde.write_batch(start, half).unwrap();
        let disk = fde.into_device();
        let mut fde = Fde::unlock(disk, b"correct horse").unwrap();
        assert_eq!(fde.info().rekey, Some(start + BATCH), "the interrupted batch was finished");
        while fde.rekey_step(100).unwrap() > 0 {}
        assert_eq!(fde.info().rekey, None);
        let after = fde.dev.data.clone();
        let changed = (1..599).filter(|&b| before[b * BLOCK..(b + 1) * BLOCK] != after[b * BLOCK..(b + 1) * BLOCK]).count();
        assert_eq!(changed, 598, "every data block was rewritten under the new key");
        let mut fs = AuraFs::mount(Fde::unlock(fde.into_device(), b"correct horse").unwrap(), 3).unwrap();
        assert_eq!(fs.read_file(&Cred::KERNEL, "/plans.txt").unwrap(), body);
        assert_eq!(fs.read_file(&Cred::KERNEL, "/during.txt").unwrap(), b"written mid-rotation");
        assert!(fs.check().unwrap().errors.is_empty());
    }
}
