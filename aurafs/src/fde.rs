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
//! block, which key gives the recorded CRC. A separate on-disk phase distinguishes a prepared batch from a
//! committed boundary. After flushing data, the boundary is persisted before returning to normal I/O.
//! An uncertain write/flush fails the mounted device closed; reopen it to recover from the durable header.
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
// Legacy writers used flags=1 for both an idle boundary and an interrupted batch.
// Explicit phase flags retain the layout, and distinguish a boundary from a prepared batch.
const LEGACY: u32 = 1;
const READY: u32 = 5;
const PREPARED: u32 = 7;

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
    prepared: bool,
    poisoned: bool,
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
        let mut f = Self { dev, master: Secret(master), cur: wide::Keys::new(&data), cur_raw: Secret(data), next: None, progress: NONE, crcs: Vec::new(), prepared: false, poisoned: false,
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
        if rd64(&h, 40) != inner || (progress != NONE && (progress >= inner || !progress.is_multiple_of(BATCH))) {
            return Err(FsError::Corrupt);
        }
        let crcs: Vec<u32> = (0..BATCH as usize).map(|i| rd32(&h, CRCS_AT + i * 4)).collect();
        let prepared = match rd32(&h, 12) {
            READY => false,
            PREPARED if progress != NONE => true,
            LEGACY if progress == NONE => false,
            // Old in-flight headers are recoverable only when they describe a real batch.
            // An all-zero list could mean a rotation that never prepared a batch; do not
            // guess which key protects those blocks. Finish legacy rotations before upgrade.
            LEGACY if crcs.iter().any(|&c| c != 0) => true,
            _ => return Err(FsError::Corrupt),
        };
        let mut f = Self { dev, master: Secret(master), cur: wide::Keys::new(&data), cur_raw: Secret(data), next, progress, crcs,
                           prepared, poisoned: false, slots, generation: rd64(&h, 16), serial: rd64(&h, 32), inner };
        if f.prepared { f.recover_batch()?; }
        Ok(f)
    }

    fn check_live(&self) -> Result<()> {
        if self.poisoned || self.prepared { Err(FsError::Io) } else { Ok(()) }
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
        self.check_live()?;
        if pass.is_empty() || !sane_fde_cost(cost) { return Err(FsError::InvalidName); }
        let i = self.slots.iter().position(Option::is_none).ok_or(FsError::TooLarge)?;
        self.slots[i] = Some(self.make_slot(pass, cost)?);
        self.store_header()?;
        Ok(i)
    }

    /// Removes the slot `pass` opens. The last passphrase cannot be removed (`Busy`).
    pub fn remove_passphrase(&mut self, pass: &[u8]) -> Result<usize> {
        self.check_live()?;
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
        self.check_live()?;
        if self.progress != NONE { return Err(FsError::Busy); }
        let k = aurora_crypto::rng::bytes::<32>();
        self.next = Some((wide::Keys::new(&k), Secret(k)));
        self.progress = 0;
        self.crcs.clear();
        self.store_header()
    }

    /// Re-encrypts up to `blocks` blocks (whole batches). Returns the blocks left; at 0 the new key has
    /// replaced the old one, which is forgotten.
    pub fn rekey_step(&mut self, blocks: u64) -> Result<u64> {
        self.check_live()?;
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
            self.prepared = true;
            self.store_header()?;
            self.write_batch(start, plain)?;
            self.commit_batch(end)?;
            budget = budget.saturating_sub(end - start);
        }
        Ok(if self.progress == NONE { 0 } else { self.inner - self.progress })
    }

    /// Data is durable. Publish a clean boundary (or the final key) before exposing it to writes.
    fn commit_batch(&mut self, end: u64) -> Result<()> {
        self.progress = end;
        self.prepared = false;
        self.crcs.clear();
        if end == self.inner {
            let (k, raw) = self.next.take().ok_or(FsError::Corrupt)?;
            self.cur = k;
            self.cur_raw = raw;
            self.progress = NONE;
        }
        self.store_header()
    }

    fn write_batch(&mut self, start: u64, plain: Vec<Vec<u8>>) -> Result<()> {
        // A partial write or failed flush leaves mixed keys; do not retry against the old key.
        // Only commit_batch may make the device live again.
        self.poisoned = true;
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
        self.commit_batch(end)
    }

    fn key_for(&self, b: u64) -> &wide::Keys {
        match &self.next { Some((k, _)) if self.progress != NONE && b < self.progress => k, _ => &self.cur }
    }

    fn store_header(&mut self) -> Result<()> {
        // An interrupted header update may have reached either copy even when it reports an
        // error. Never continue with an in-memory state whose durability is unknown.
        self.poisoned = true;
        self.generation = self.generation.checked_add(1).ok_or(FsError::Corrupt)?;
        let mut h = vec![0u8; BLOCK];
        h[..8].copy_from_slice(&MAGIC);
        wr32(&mut h, 8, 1);
        wr32(&mut h, 12, if self.prepared { PREPARED } else { READY });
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
        self.dev.flush()?;
        self.poisoned = false;
        Ok(())
    }
}

fn read_header<D: BlockDevice>(dev: &mut D) -> Result<Vec<u8>> {
    if dev.block_count() < 8 { return Err(FsError::BadMagic); }
    let valid = |h: &[u8]| probe(h) && rd32(h, BLOCK - 4) == crc32(&h[..BLOCK - 4]);
    let mut primary = vec![0u8; BLOCK];
    let mut backup = vec![0u8; BLOCK];
    let first = dev.read_block(0, &mut primary);
    let last = dev.block_count() - 1;
    let second = dev.read_block(last, &mut backup);
    let p = first.is_ok() && valid(&primary);
    let b = second.is_ok() && valid(&backup);
    let h = match (p, b) {
        (true, true) if rd64(&backup, 16) > rd64(&primary, 16) => backup,
        (true, _) => primary,
        (false, true) => backup,
        _ => return Err(if first.is_err() || second.is_err() { FsError::Io }
            else if probe(&primary) || probe(&backup) { FsError::Corrupt } else { FsError::BadMagic }),
    };
    if rd32(&h, 8) != 1 { return Err(FsError::Unsupported); }
    Ok(h)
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
        self.check_live()?;
        if n >= self.inner || buf.len() < BLOCK { return Err(FsError::Io); }
        self.dev.read_block(n + 1, buf)?;
        wide::decrypt(self.key_for(n), n, &mut buf[..BLOCK]);
        Ok(())
    }
    fn write_block(&mut self, n: u64, buf: &[u8]) -> Result<()> {
        self.check_live()?;
        if n >= self.inner || buf.len() < BLOCK { return Err(FsError::Io); }
        let mut c = buf[..BLOCK].to_vec();
        wide::encrypt(self.key_for(n), n, &mut c);
        self.dev.write_block(n + 1, &c)
    }
    fn max_run(&self) -> usize { self.dev.max_run() }
    fn write_run(&mut self, n: u64, blocks: &[&[u8]]) -> Result<()> {
        self.check_live()?;
        if n.checked_add(blocks.len() as u64).is_none_or(|end| end > self.inner)
            || blocks.iter().any(|b| b.len() < BLOCK) { return Err(FsError::Io); }
        let mut c = Vec::with_capacity(blocks.len() * BLOCK);
        for (n, b) in (n..).zip(blocks) {
            let from = c.len();
            c.extend_from_slice(&b[..BLOCK]);
            wide::encrypt(self.key_for(n), n, &mut c[from..]);
        }
        self.dev.write_run(n + 1, &c.chunks_exact(BLOCK).collect::<Vec<_>>())
    }
    fn will_read(&mut self, n: u64, count: u64) -> u64 {
        if !self.poisoned && !self.prepared && n < self.inner { self.dev.will_read(n + 1, count.min(self.inner - n)) } else { count.max(1) }
    }
    fn flush(&mut self) -> Result<()> { self.check_live()?; self.dev.flush() }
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

    /// A write/flush can fail after earlier operations have reached storage.
    struct FaultDisk { disk: RamDisk, fail_after: Option<usize>, unreadable: Option<u64> }
    impl FaultDisk {
        fn tick(&mut self) -> Result<()> {
            if let Some(n) = &mut self.fail_after {
                if *n == 0 { return Err(FsError::Io); }
                *n -= 1;
            }
            Ok(())
        }
    }
    impl BlockDevice for FaultDisk {
        fn block_count(&self) -> u64 { self.disk.block_count() }
        fn read_block(&mut self, n: u64, buf: &mut [u8]) -> Result<()> {
            if self.unreadable == Some(n) { return Err(FsError::Io); }
            self.disk.read_block(n, buf)
        }
        fn write_block(&mut self, n: u64, buf: &[u8]) -> Result<()> { self.tick()?; self.disk.write_block(n, buf) }
        fn flush(&mut self) -> Result<()> { self.tick() }
    }

    fn small_volume() -> Fde<RamDisk> {
        let mut f = Fde::format(RamDisk::new(70), b"pass", COST, 1).unwrap();
        for n in 0..f.inner {
            f.write_block(n, &vec![n as u8; BLOCK]).unwrap();
        }
        f
    }

    #[test]
    fn rekey_clean_boundaries_survive_repeated_unlocks_and_writes() {
        let mut f = small_volume();
        f.rekey_begin().unwrap();
        // Power loss before the first batch has been prepared.
        let mut f = Fde::unlock(f.into_device(), b"pass").unwrap();
        assert_eq!(f.info().rekey, Some(0));
        assert_eq!(f.rekey_step(1).unwrap(), 4);
        // Writes on either side of the durable boundary must never be checked
        // against the now obsolete CRCs of the completed batch.
        f.write_block(0, &vec![0xAB; BLOCK]).unwrap();
        f.write_block(66, &vec![0xCD; BLOCK]).unwrap();
        for _ in 0..2 {
            f = Fde::unlock(f.into_device(), b"pass").unwrap();
            assert_eq!(f.info().rekey, Some(BATCH));
            for (n, byte) in [(0, 0xAB), (66, 0xCD)] {
                let mut buf = vec![0; BLOCK];
                f.read_block(n, &mut buf).unwrap();
                assert_eq!(buf, vec![byte; BLOCK]);
            }
        }
        assert_eq!(f.rekey_step(1).unwrap(), 0);
        let mut f = Fde::unlock(f.into_device(), b"pass").unwrap();
        assert_eq!(f.info().rekey, None);
        for (n, byte) in [(0, 0xAB), (66, 0xCD)] {
            let mut buf = vec![0; BLOCK];
            f.read_block(n, &mut buf).unwrap();
            assert_eq!(buf, vec![byte; BLOCK]);
        }
    }

    #[test]
    fn failed_rekey_requires_reopen_and_preserves_completed_data() {
        let disk = small_volume().into_device();
        // Four operations prepare the headers, 64 data writes and one flush,
        // followed by four operations committing the new boundary.
        for fail_after in [0, 2, 4, 9, 68, 69, 71, 72] {
            let dev = FaultDisk { disk: disk.clone(), fail_after: None, unreadable: None };
            let mut f = Fde::unlock(dev, b"pass").unwrap();
            f.rekey_begin().unwrap();
            f.dev.fail_after = Some(fail_after);
            assert_eq!(f.rekey_step(1), Err(FsError::Io), "cut at {fail_after}");
            let mut buf = vec![0; BLOCK];
            assert_eq!(f.read_block(0, &mut buf), Err(FsError::Io));
            assert_eq!(f.write_block(0, &buf), Err(FsError::Io));
            assert_eq!(f.rekey_step(1), Err(FsError::Io));
            assert_eq!(f.add_passphrase(b"other", COST), Err(FsError::Io));
            let mut dev = f.into_device();
            dev.fail_after = None;
            let mut f = Fde::unlock(dev, b"pass").unwrap();
            // A second abrupt close before any further rotation must be safe.
            f = Fde::unlock(f.into_device(), b"pass").unwrap();
            for n in 0..f.inner {
                f.read_block(n, &mut buf).unwrap();
                assert_eq!(buf, vec![n as u8; BLOCK], "cut at {fail_after}, block {n}");
            }
            while f.rekey_step(1).unwrap() != 0 {}
            f = Fde::unlock(f.into_device(), b"pass").unwrap();
            for n in 0..f.inner {
                f.read_block(n, &mut buf).unwrap();
                assert_eq!(buf, vec![n as u8; BLOCK]);
            }
        }
    }

    #[test]
    fn header_selection_uses_newest_valid_copy_and_survives_read_error() {
        let mut f = small_volume();
        let stale = f.dev.data[..BLOCK].to_vec();
        f.add_passphrase(b"new", COST).unwrap();
        f.dev.write_block(0, &stale).unwrap();
        let dev = f.into_device();
        let f = Fde::unlock(dev.clone(), b"new").unwrap();
        assert_eq!(f.info().slots, 2);
        let dev = FaultDisk { disk: dev, fail_after: None, unreadable: Some(0) };
        let f = Fde::unlock(dev, b"new").unwrap();
        assert_eq!(f.info().slots, 2);
    }

    // Flag 1 is the original header layout. All other fields and CRCs retain their offsets.
    fn mark_legacy(disk: &mut RamDisk) {
        let last = disk.block_count() - 1;
        for n in [0, last] {
            let mut h = vec![0; BLOCK];
            disk.read_block(n, &mut h).unwrap();
            wr32(&mut h, 12, LEGACY);
            let crc = crc32(&h[..BLOCK - 4]);
            wr32(&mut h, BLOCK - 4, crc);
            disk.write_block(n, &h).unwrap();
        }
    }

    #[test]
    fn legacy_idle_and_prepared_headers_remain_recoverable() {
        let mut dev = small_volume().into_device();
        mark_legacy(&mut dev);
        let mut f = Fde::unlock(dev, b"pass").unwrap();
        assert_eq!(f.info().rekey, None);
        f.rekey_begin().unwrap();
        // Simulate the original writer persisting a prepared CRC list and a partial batch.
        let plain: Vec<Vec<u8>> = (0..BATCH).map(|n| {
            let mut p = vec![0; BLOCK];
            f.read_block(n, &mut p).unwrap();
            p
        }).collect();
        f.crcs = plain.iter().map(|p| crc32(p)).collect();
        f.prepared = true;
        f.store_header().unwrap();
        f.write_batch(0, plain.into_iter().take(20).collect()).unwrap();
        let mut dev = f.into_device();
        mark_legacy(&mut dev);
        let mut f = Fde::unlock(dev, b"pass").unwrap();
        assert_eq!(f.info().rekey, Some(BATCH));
        let mut buf = vec![0; BLOCK];
        for n in 0..f.inner {
            f.read_block(n, &mut buf).unwrap();
            assert_eq!(buf, vec![n as u8; BLOCK]);
        }
    }

    #[test]
    fn ambiguous_legacy_rotation_and_short_buffers_are_rejected() {
        let mut f = small_volume();
        assert_eq!(f.read_block(0, &mut [0; 1]), Err(FsError::Io));
        assert_eq!(f.write_block(0, &[0; 1]), Err(FsError::Io));
        f.rekey_begin().unwrap();
        let mut dev = f.into_device();
        mark_legacy(&mut dev);
        assert!(matches!(Fde::unlock(dev, b"pass"), Err(FsError::Corrupt)));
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
        fde.prepared = true;
        fde.store_header().unwrap();
        let half: Vec<Vec<u8>> = plain.into_iter().take(20).collect();
        fde.write_batch(start, half).unwrap();
        let disk = fde.into_device();
        let mut fde = Fde::unlock(disk, b"correct horse").unwrap();
        assert_eq!(fde.info().rekey, Some(start + BATCH), "the interrupted batch was finished");
        fde = Fde::unlock(fde.into_device(), b"correct horse").unwrap();
        assert_eq!(fde.info().rekey, Some(start + BATCH));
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
