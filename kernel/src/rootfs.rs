//! Disks as file systems: the block cache, the root volume, the other volumes, and the swap partition.
use super::*;

pub(crate) fn populate_accounts<D: BlockDevice>(fs: &mut AuraFs<D>, verifier: Option<PendingEnrollment>) -> aurafs::Result<()> {
    #[cfg(feature = "test-accounts")]
    { let _ = verifier; aush::seed::populate_fixture(fs) }
    #[cfg(not(feature = "test-accounts"))]
    { aush::seed::populate(fs, verifier) }
}

/// Only accept a verifier from the volume that booted this EFI executable.
/// The verifier can authorize provisioning a blank disk, never an existing root.
pub(crate) fn read_enrollment_verifier() -> Option<PendingEnrollment> {
    use uefi::proto::media::file::{File, FileAttribute, FileMode};
    let mut fs = boot::get_image_file_system(boot::image_handle()).ok()?;
    let mut file = fs.open_volume().ok()?
        .open(uefi::cstr16!("\\aurora\\enrollment.sha256"), FileMode::Read, FileAttribute::empty()).ok()?
        .into_regular_file()?;
    let mut bytes = [0; 65];
    let n = file.read(&mut bytes).ok()?;
    let recovery = match n {
        32 => None,
        64 => Some(bytes[32..64].try_into().ok()?),
        _ => return None,
    };
    PendingEnrollment::from_verifiers(bytes[..32].try_into().ok()?, recovery)
}

/// A disk the kernel could not find: AuraFS lives in RAM for this boot.
pub(crate) struct Volatile(aurafs::RamDisk);

impl BlockDevice for Volatile {
    fn block_count(&self) -> u64 { self.0.block_count() }
    fn read_block(&mut self, n: u64, b: &mut [u8]) -> Result<(), aurafs::FsError> { self.0.read_block(n, b) }
    fn write_block(&mut self, n: u64, b: &[u8]) -> Result<(), aurafs::FsError> { self.0.write_block(n, b) }
    fn flush(&mut self) -> Result<(), aurafs::FsError> { Ok(()) }
}

pub(crate) enum Dev { Ata(ata::Ata), User(ublk::UserBlock), Ram(Volatile) }

macro_rules! each { ($s:expr, $d:ident => $e:expr) => { match $s { Dev::Ata($d) => $e, Dev::User($d) => $e, Dev::Ram($d) => $e } }; }

/// A disk with the block cache in front of it (none for a RAM volume).
pub(crate) struct Disk { dev: Dev, cache: Option<aurafs::cache::BlockCache> }

impl Disk {
    pub(crate) fn new(dev: Dev) -> Disk {
        let cache = if matches!(dev, Dev::Ram(_)) { None } else { Some(aurafs::cache::BlockCache::new(bcache_target())) };
        Disk { dev, cache }
    }
    pub(crate) fn persistent(&self) -> bool { !matches!(self.dev, Dev::Ram(_)) }
}

impl BlockDevice for Dev {
    fn block_count(&self) -> u64 { each!(self, d => d.block_count()) }
    fn read_block(&mut self, n: u64, b: &mut [u8]) -> Result<(), aurafs::FsError> { each!(self, d => d.read_block(n, b)) }
    fn write_block(&mut self, n: u64, b: &[u8]) -> Result<(), aurafs::FsError> { self.write_run(n, &[b]) }
    fn write_run(&mut self, n: u64, b: &[&[u8]]) -> Result<(), aurafs::FsError> {
        DEV_WRITES.fetch_add(1, Ordering::Relaxed);
        DEV_WRITTEN.fetch_add(b.len() as u64, Ordering::Relaxed);
        each!(self, d => d.write_run(n, b))
    }
    fn flush(&mut self) -> Result<(), aurafs::FsError> {
        DEV_FLUSHES.fetch_add(1, Ordering::Relaxed);
        each!(self, d => d.flush())
    }
    fn max_run(&self) -> usize { each!(self, d => d.max_run()) }
    fn discard(&mut self, n: u64, count: u64) -> Result<(), aurafs::FsError> { each!(self, d => d.discard(n, count)) }
    fn health(&mut self) -> Option<Vec<String>> {
        match self { Dev::User(d) => d.health(), Dev::Ata(_) | Dev::Ram(_) => None }
    }
    fn read_blocks(&mut self, n: u64, b: &mut [u8]) -> Result<(), aurafs::FsError> {
        let io = telemetry::BlockIo::begin(!matches!(self, Dev::Ram(_)));
        each!(self, d => d.read_blocks(n, b))?;
        io.complete(b.len(), false);
        BC_DEV_READS.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }
}

/// Block cache counters across all disks, for `mem_stat` (ABI 1.7).
pub(crate) static BC_HITS: AtomicU64 = AtomicU64::new(0);

pub(crate) static BC_MISSES: AtomicU64 = AtomicU64::new(0);

pub(crate) static BC_AHEAD: AtomicU64 = AtomicU64::new(0);

pub(crate) static BC_AHEAD_USED: AtomicU64 = AtomicU64::new(0);

pub(crate) static BC_BLOCKS: AtomicU64 = AtomicU64::new(0);

pub(crate) static BC_DEV_READS: AtomicU64 = AtomicU64::new(0);

/// Write requests to all disks, the blocks in them, and flushes, for `mem_stat` (ABI 1.34).
static DEV_WRITES: AtomicU64 = AtomicU64::new(0);
static DEV_WRITTEN: AtomicU64 = AtomicU64::new(0);
static DEV_FLUSHES: AtomicU64 = AtomicU64::new(0);
pub fn dev_write_stats() -> [u64; 3] { [&DEV_WRITES, &DEV_WRITTEN, &DEV_FLUSHES].map(|c| c.load(Ordering::Relaxed)) }

/// The block cache's capacity, in blocks, from free kernel memory: an eighth of what is free, between 64 blocks
/// (256 KiB) and 8192 (32 MiB). It shrinks as programs take memory and grows back when they let it go.
pub(crate) fn bcache_target() -> usize {
    let (used, total) = heap::stats();
    (total.saturating_sub(used) / aurafs::BLOCK / 8).clamp(64, 8192)
}

/// Copies one cache's counters into the totals (each disk adds what changed since its last report).
pub(crate) fn bcache_report(before: aurafs::cache::Stats, after: aurafs::cache::Stats, len_before: usize, len_after: usize) {
    BC_HITS.fetch_add(after.hits - before.hits, Ordering::Relaxed);
    BC_MISSES.fetch_add(after.misses - before.misses, Ordering::Relaxed);
    BC_AHEAD.fetch_add(after.ahead - before.ahead, Ordering::Relaxed);
    BC_AHEAD_USED.fetch_add(after.ahead_used - before.ahead_used, Ordering::Relaxed);
    if len_after >= len_before { BC_BLOCKS.fetch_add((len_after - len_before) as u64, Ordering::Relaxed); } else { BC_BLOCKS.fetch_sub((len_before - len_after) as u64, Ordering::Relaxed); }
}

/// (hits, misses, blocks read ahead, read-ahead blocks used, blocks held, device read requests).
pub fn bcache_stats() -> [u64; 6] {
    [BC_HITS.load(Ordering::Relaxed), BC_MISSES.load(Ordering::Relaxed), BC_AHEAD.load(Ordering::Relaxed),
     BC_AHEAD_USED.load(Ordering::Relaxed), BC_BLOCKS.load(Ordering::Relaxed), BC_DEV_READS.load(Ordering::Relaxed)]
}

impl Disk {
    /// Re-initializes the controller after S3 (QEMU and real boards reset it).
    pub fn restart(&mut self) -> bool {
        // What the disk holds may have changed while the machine slept (another system, a firmware tool).
        if let Some(c) = self.cache.as_mut() { let len = c.len(); c.clear(); BC_BLOCKS.fetch_sub(len as u64, Ordering::Relaxed); }
        match &mut self.dev { Dev::User(d) => d.restart(), Dev::Ata(_) | Dev::Ram(_) => true }
    }
}

impl BlockDevice for Disk {
    fn block_count(&self) -> u64 { self.dev.block_count() }
    fn read_block(&mut self, n: u64, b: &mut [u8]) -> Result<(), aurafs::FsError> {
        if b.len() < aurafs::BLOCK || n >= self.block_count() { return Err(aurafs::FsError::Io); }
        match self.cache.as_mut() {
            Some(c) => {
                let (before, len) = (c.stats, c.len());
                c.set_capacity(bcache_target());
                let r = c.read(&mut self.dev, n, b);
                bcache_report(before, c.stats, len, c.len());
                r
            }
            None => self.dev.read_blocks(n, &mut b[..aurafs::BLOCK]),
        }
    }
    fn write_block(&mut self, n: u64, b: &[u8]) -> Result<(), aurafs::FsError> { self.write_run(n, &[b]) }
    fn write_run(&mut self, n: u64, b: &[&[u8]]) -> Result<(), aurafs::FsError> {
        if b.iter().any(|b| b.len() < aurafs::BLOCK) || n.checked_add(b.len() as u64).is_none_or(|end| end > self.block_count()) { return Err(aurafs::FsError::Io); }
        let io = telemetry::BlockIo::begin(!matches!(self.dev, Dev::Ram(_)));
        match self.cache.as_mut() {
            Some(c) => c.write(&mut self.dev, n, b)?,
            None => self.dev.write_run(n, b)?,
        }
        io.complete(b.len() * aurafs::BLOCK, true);
        Ok(())
    }
    fn max_run(&self) -> usize { self.dev.max_run() }
    fn will_read(&mut self, n: u64, count: u64) -> u64 {
        let Some(c) = self.cache.as_mut() else { return count.max(1) };
        let (before, len) = (c.stats, c.len());
        c.set_capacity(bcache_target());
        let took = c.will_read(&mut self.dev, n, count);
        bcache_report(before, c.stats, len, c.len());
        took
    }
    fn flush(&mut self) -> Result<(), aurafs::FsError> {
        let _io = telemetry::BlockIo::begin(!matches!(self.dev, Dev::Ram(_)));
        self.dev.flush()
    }
    fn discard(&mut self, n: u64, count: u64) -> Result<(), aurafs::FsError> {
        if n + count > self.block_count() { return Err(aurafs::FsError::Io); }
        self.dev.discard(n, count)?;
        if let Some(c) = self.cache.as_mut() { let len = c.len(); c.forget(n, count); BC_BLOCKS.fetch_sub((len - c.len()) as u64, Ordering::Relaxed); }
        Ok(())
    }
    fn health(&mut self) -> Option<Vec<String>> { self.dev.health() }
    fn read_from_disk(&mut self, n: u64, b: &mut [u8]) -> Result<(), aurafs::FsError> {
        if n + (b.len() / aurafs::BLOCK) as u64 > self.block_count() { return Err(aurafs::FsError::Io); }
        let most = self.dev.max_run().max(1);
        for (i, part) in b.chunks_mut(most * aurafs::BLOCK).enumerate() { self.dev.read_blocks(n + (i * most) as u64, part)?; }
        Ok(())
    }
    fn drop_cache(&mut self) -> usize {
        let Some(c) = self.cache.as_mut() else { return 0 };
        let len = c.len();
        c.clear();
        BC_BLOCKS.fetch_sub(len as u64, Ordering::Relaxed);
        len
    }
}

/// An administrator has yet to be told that the system disk was repaired, or that it is failing.
static NEWS: AtomicBool = AtomicBool::new(false);
static FAILING: AtomicBool = AtomicBool::new(false);
/// Lines of the repair at this start (for the audit log).
pub(crate) static REPAIRS: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);
pub(crate) fn news_waits() -> bool { NEWS.load(Ordering::Relaxed) }
/// All files were read through: what that found is told.
pub(crate) fn read_through(e: &aush::rounds::Ended) {
    let bad = e.damaged > 0 || e.unsaid.is_some();
    klog!("[{}] aurafs: all {} files were read, {} MiB: {}{}{}", if bad { "warn" } else { " ok " }, e.files, e.bytes >> 20,
        if e.damaged > 0 { format!("{} damaged, named in {}", e.damaged, aush::mended::LOG) } else { String::from("nothing damaged") },
        if e.healed > 0 { format!("; {} wrong bit(s) put right", e.healed) } else { String::new() },
        e.unsaid.map_or(String::new(), |e| format!("; the report could not be written ({})", e.as_str())));
    if e.failing { FAILING.store(true, Ordering::Relaxed); }
    if e.damaged > 0 || e.failing { NEWS.store(true, Ordering::Relaxed); }
}
/// Titles and texts of the notices about it, once. Only for an administrator: the report names everybody's files.
pub(crate) fn news(s: &mut Sess) -> Vec<(String, String)> {
    let mut out = Vec::new();
    if !NEWS.swap(false, Ordering::Relaxed) { return out; }
    let w = aurora_gfx::intl::mended::words(&crate::rtc::locale());
    let what = aush::mended::news(&mut s.fs.root);
    if what != 0 { aush::mended::told(&mut s.fs.root); }
    for (bit, title, text) in [(aush::mended::REPAIRED, w.repaired, w.repaired_text), (aush::mended::DAMAGED, w.damaged, w.damaged_text)] {
        if what & bit != 0 { out.push((String::from(title), text.replace("{}", aush::mended::LOG))); }
    }
    // (Again after each start, as long as it is so.)
    if FAILING.load(Ordering::Relaxed) { out.push((String::from(w.failing), String::from(w.failing_text))); }
    out
}

/// Mounts AuraFS on `d`, or formats it if blank.
pub(crate) fn try_root(d: Disk, existing: bool, desc: &str, now: u64, verifier: Option<PendingEnrollment>) -> Option<AuraFs<Disk>> {
    if existing {
        match AuraFs::mount(d, now) {
            Ok(mut fs) => {
                klog!("[ ok ] aurafs: mounted \"{}\" v{}, mount #{}, journal {} blocks{}", fs.label(), fs.version(), fs.mounts(),
                    fs.journal_blocks(), if fs.replays() > 0 { format!(", {} replays", fs.replays()) } else { String::new() });
                // (Without a zone: the setting for that is on this disk.)
                let seen = aush::mended::at_start(&mut fs, &format!("{} UTC  at the start of the computer", crate::rtc::Time::at(now).iso()));
                for l in &seen.said { klog!("[warn] aurafs: {}", l); }
                if seen.failing { klog!("[warn] aurafs: parts of {} cannot be read; it is failing", desc); FAILING.store(true, Ordering::Relaxed); }
                REPAIRS.store(seen.repairs, Ordering::Relaxed);
                NEWS.store(seen.failing || aush::mended::news(&mut fs) != 0, Ordering::Relaxed);
                Some(fs)
            }
            Err(e) => { klog!("[fail] aurafs: mount of {} failed: {:?}", desc, e); None }
        }
    } else {
        let serial = aurora_crypto::rng::u64();
        match AuraFs::format(d, "Aurora Disk", now, serial) {
            Ok(mut fs) => {
                populate_accounts(&mut fs, verifier).expect("failed to provision the root disk");
                fs.sync().expect("failed to sync the newly provisioned root disk");
                let u = fs.usage();
                klog!("[ ok ] aurafs: formatted blank {}, {} KiB free, journal {} blocks, seeded FHS tree", desc, u.free_blocks * 4, fs.journal_blocks());
                Some(fs)
            }
            Err(e) => { klog!("[fail] aurafs: format failed: {:?}", e); None }
        }
    }
}

/// Picks the root volume: the first AuraFS disk (SATA, then NVMe, then IDE),
/// else the first blank one (formatted), else a RAM volume.
pub(crate) fn mount_root(now: u64, probes: Vec<hw::Probe>, drives: &mut Vec<String>, verifier: Option<PendingEnrollment>) -> (AuraFs<Disk>, String, Vec<(Disk, String)>) {
    let mut cands: Vec<(Disk, Vec<u8>, String)> = Vec::new();
    for mut p in probes {
        let desc = p.describe();
        let b0 = p.first_block();
        let what = b0.as_deref().map(hw::content_of).unwrap_or("unreadable");
        drives.push(format!("{}  [{}]", desc, what));
        if let Some(b0) = b0 {
            let d = Disk::new(match p { hw::Probe::User(x) => Dev::User(x) });
            cands.push((d, b0, desc));
        }
    }
    if cands.is_empty() {
        if let Some(mut d) = ata::Ata::probe(0x170, 0x376) {
            let desc = format!("hdc  {}  {} MiB  ATA PIO", d.model, d.mib());
            let mut b0 = alloc::vec![0u8; aurafs::BLOCK];
            if d.read_block(0, &mut b0).is_ok() {
                drives.push(format!("{}  [{}]", desc, hw::content_of(&b0)));
                cands.push((Disk::new(Dev::Ata(d)), b0, desc));
            }
        }
    }
    // Don't format if the header is zero but early metadata, a recovery
    // block, an ISO descriptor or a Btrfs superblock still exists. A lost
    // primary GPT can also leave its backup at the end of the disk.
    let blank = |d: &mut Disk, b0: &[u8]| b0.iter().all(|&x| x == 0) && (1..=16u64).all(|n| {
        let mut b = alloc::vec![0u8; aurafs::BLOCK];
        n >= d.block_count() || (d.read_block(n, &mut b).is_ok() && b.iter().all(|&x| x == 0))
    }) && d.block_count().checked_sub(1).is_some_and(|last| {
        let mut b = alloc::vec![0u8; aurafs::BLOCK];
        d.read_block(last, &mut b).is_ok() && b.iter().all(|&x| x == 0)
    });
    let existing = cands.iter_mut().position(|(disk, b0, _)| {
        if aurafs::probe(b0) { return true; }
        let mut backup = [0; aurafs::BLOCK];
        disk.read_block(1, &mut backup).is_ok() && aurafs::probe_recovery(&backup, disk.block_count())
    });
    let pick = existing.map(|i| (i, true)).or_else(|| {
        if verifier.is_some() || cfg!(feature = "test-accounts") {
            cands.iter_mut().position(|c| blank(&mut c.0, &c.1)).map(|i| (i, false))
        } else { None }
    });
    if let Some((i, existing)) = pick {
        let (d, _, desc) = cands.swap_remove(i);
        if let Some(fs) = try_root(d, existing, &desc, now, verifier) {
            for l in drives.iter_mut() { if l.starts_with(&desc) { *l = format!("{}  [AuraFS]  root /", desc); } }
            return (fs, desc, cands.into_iter().map(|c| (c.0, c.2)).collect());
        }
    } else {
        klog!("[warn] no AuraFS root or authorized blank install target; other disks are left untouched");
    }
    let (fs, label) = ram_root(now, drives);
    (fs, label, cands.into_iter().map(|c| (c.0, c.2)).collect())
}

pub(crate) fn ram_root(now: u64, drives: &mut Vec<String>) -> (AuraFs<Disk>, String) {
    let mut fs = AuraFs::format(Disk::new(Dev::Ram(Volatile(aurafs::RamDisk::new(4096)))), "Aurora RAM", now, 1).expect("ramfs");
    populate_accounts(&mut fs, None).expect("failed to provision RAM root");
    klog!("[warn] aurafs: using a 16 MiB RAM volume (changes are lost at power off)");
    drives.push(String::from("ram0  16 MiB RAM volume  root /"));
    (fs, String::from("RAM volume (no disk)"))
}

/// A non-root disk in 512-byte sectors for the file system layer.
pub(crate) struct Raw(pub(crate) vfs::Blocks<Disk>);

impl vfs::Sectors for Raw {
    fn sector_count(&self) -> u64 { self.0.sector_count() }
    fn read_sectors(&mut self, lba: u64, b: &mut [u8]) -> aurafs::Result<()> { self.0.read_sectors(lba, b) }
    fn write_sectors(&mut self, lba: u64, b: &[u8]) -> aurafs::Result<()> { self.0.write_sectors(lba, b) }
    fn flush(&mut self) -> aurafs::Result<()> { vfs::Sectors::flush(&mut self.0) }
    fn restart(&mut self) -> bool { self.0.invalidate(); self.0.inner.restart() }
    fn discard_sectors(&mut self, lba: u64, count: u64) -> aurafs::Result<()> { self.0.discard_sectors(lba, count) }
    fn health(&mut self) -> Option<Vec<String>> { self.0.inner.health() }
    fn will_read_sectors(&mut self, lba: u64, count: u64) -> u64 { self.0.will_read_sectors(lba, count) }
    fn max_sectors(&self) -> usize { self.0.max_sectors() }
}

/// A swap partition the kernel claimed at boot. Sector 0 is a header ("AURASWAP"); after 8 sectors come fixed
/// slots, one sealed cluster each (length and cluster id, then the blob). The contents are meaningless after a
/// restart: the key lives only in memory.
pub(crate) struct SwapPart { dev: vfs::Shared<Raw>, start: u64, slots: u32, free: Vec<u32>, at: alloc::collections::BTreeMap<u32, u32> }

pub(crate) const SWAP_SLOT_SECTORS: u64 = 264;

impl SwapPart {
    /// Claims a partition only if it is blank, set up by mkswap, or already an AuroraOS swap partition.
    fn claim(mut dev: vfs::Shared<Raw>, start: u64, count: u64, src: &str) -> Result<SwapPart, &'static str> {
        use vfs::Sectors;
        let slots = (count.saturating_sub(8) / SWAP_SLOT_SECTORS).min(4096) as u32;
        if slots == 0 { return Err("too small"); }
        let mut b = alloc::vec![0u8; 4096];
        dev.read_sectors(start, &mut b).map_err(|_| "unreadable")?;
        let ours = &b[0..8] == b"AURASWAP";
        if !(ours || &b[4086..4096] == b"SWAPSPACE2" || b.iter().all(|&x| x == 0)) { return Err("it holds data (only blank, mkswap or AuroraOS swap partitions are used)"); }
        let mut h = alloc::vec![0u8; 512];
        h[0..8].copy_from_slice(b"AURASWAP");
        let note = format!("
AuroraOS swap on {}: sealed with a key that lives only in memory; nothing here survives a restart.
", src);
        let n = note.len().min(400);
        h[16..16 + n].copy_from_slice(&note.as_bytes()[..n]);
        dev.write_sectors(start, &h).map_err(|_| "write failed")?;
        let _ = dev.flush();
        Ok(SwapPart { dev, start, slots, free: (0..slots).rev().collect(), at: Default::default() })
    }
    fn lba(&self, slot: u32) -> u64 { self.start + 8 + slot as u64 * SWAP_SLOT_SECTORS }
    pub(crate) fn write(&mut self, id: u32, blob: &[u8]) -> Result<(), ()> {
        use vfs::Sectors;
        if blob.len() + 8 > (SWAP_SLOT_SECTORS * 512) as usize { return Err(()); }
        let slot = self.free.pop().ok_or(())?;
        let mut buf = alloc::vec![0u8; (blob.len() + 8).div_ceil(512) * 512];
        buf[0..4].copy_from_slice(&(blob.len() as u32).to_le_bytes());
        buf[4..8].copy_from_slice(&id.to_le_bytes());
        buf[8..8 + blob.len()].copy_from_slice(blob);
        let lba = self.lba(slot);
        if self.dev.write_sectors(lba, &buf).is_err() { self.free.push(slot); return Err(()); }
        let _ = self.dev.flush();
        if let Some(old) = self.at.insert(id, slot) { self.free.push(old); }
        Ok(())
    }
    pub(crate) fn read(&mut self, id: u32) -> Result<Vec<u8>, ()> {
        use vfs::Sectors;
        let slot = *self.at.get(&id).ok_or(())?;
        let lba = self.lba(slot);
        let mut first = alloc::vec![0u8; 512];
        self.dev.read_sectors(lba, &mut first).map_err(|_| ())?;
        let len = u32::from_le_bytes(first[0..4].try_into().unwrap()) as usize;
        if u32::from_le_bytes(first[4..8].try_into().unwrap()) != id || len + 8 > (SWAP_SLOT_SECTORS * 512) as usize { return Err(()); }
        let mut buf = alloc::vec![0u8; (len + 8).div_ceil(512) * 512];
        self.dev.read_sectors(lba, &mut buf).map_err(|_| ())?;
        Ok(buf[8..8 + len].to_vec())
    }
    pub(crate) fn delete(&mut self, id: u32) { if let Some(s) = self.at.remove(&id) { self.free.push(s); } }
}

/// Mounts every readable partition on the other disks under /media. New
/// disks are admin-only until the admin shares them (`grant`); the boot
/// partition (an ESP, or any FAT volume holding /EFI/BOOT) is read-only.
pub(crate) fn mount_others(v: &mut vfs::Vfs<Disk>, others: Vec<(Disk, String)>, drives: &mut Vec<String>, epoch: u64, swap: &mut Option<SwapPart>) {
    use vfs::Shared;
    for (d, desc) in others {
        let dev = String::from(desc.split_whitespace().next().unwrap_or("disk"));
        let sh = Shared::new(Raw(vfs::Blocks::new(d)));
        // Scan once before claiming swap or exposing any writable volume view.
        // The same validated, non-overlapping ranges must be used for both.
        let parts = vfs::part::scan_checked(&mut sh.clone());
        // The first swap partition that holds nothing else becomes the disk swap area.
        if swap.is_none() {
            for p in parts.as_ref().into_iter().flatten() {
                if p.kind != "Linux swap" { continue; }
                let src = format!("{}p{}", dev, p.index);
                match SwapPart::claim(sh.clone(), p.start, p.count, &src) {
                    Ok(sp) => {
                        klog!("[ ok ] swap: using partition {} ({} MiB, {} slots of {} pages), sealed with a per-boot key", src, p.count / 2048, sp.slots, swap::CLUSTER_PAGES);
                        swap::DISK_CAPACITY.store(sp.slots as u64 * swap::CLUSTER_PAGES as u64, Ordering::Relaxed);
                        *swap = Some(sp);
                        break;
                    }
                    Err(why) => klog!("[info] swap: partition {} not used: {}", src, why),
                }
            }
        }
        v.disks.push((dev.clone(), alloc::boxed::Box::new(sh.clone())));
        let notes = match parts {
            Ok(parts) => mount_parts(v, sh, &dev, epoch, parts),
            Err(e) => bad_partition_table(&dev, e),
        };
        if !notes.is_empty() {
            for l in drives.iter_mut() { if l.starts_with(&desc) { *l = format!("{}  {}", l, notes.join(", ")); } }
        }
    }
}

/// Scans one disk's partitions and mounts every file system Aurora reads
/// (FAT, exFAT, ext2/3/4, NTFS, APFS, ISO 9660). New disks are admin-only
/// until the admin shares them. Returns one note per partition.
pub(crate) fn mount_disk<S: vfs::Sectors + Clone + 'static>(v: &mut vfs::Vfs<Disk>, mut sh: S, dev: &str, epoch: u64) -> Vec<String> {
    match vfs::part::scan_checked(&mut sh) {
        Ok(parts) => mount_parts(v, sh, dev, epoch, parts),
        Err(e) => bad_partition_table(dev, e),
    }
}

fn bad_partition_table(dev: &str, e: vfs::FsError) -> Vec<String> {
    klog!("[warn] vfs: {} partition table not usable: {:?}", dev, e);
    alloc::vec![format!("{} partition table not usable", dev)]
}

fn mount_parts<S: vfs::Sectors + Clone + 'static>(v: &mut vfs::Vfs<Disk>, sh: S, dev: &str, epoch: u64, parts: Vec<vfs::part::Part>) -> Vec<String> {
    use vfs::{part, Access, Partition};
    let mut notes: Vec<String> = Vec::new();
    for p in parts {
        let src = if p.index == 0 { String::from(dev) } else { format!("{}p{}", dev, p.index) };
        let pd = Partition { disk: sh.clone(), start: p.start, count: p.count };
        // Identification must also stay within the validated partition range
        // (a short partition must not be classified using its neighbour).
        let kind = part::identify(&mut pd.clone(), 0);
        // An encrypted AuraFS disk waits locked for its passphrase; a blank one may become one.
        if kind == "AuraFS encrypted" {
            klog!("[ ok ] vfs: {} is an encrypted AuraFS disk, locked (`volumes unlock {} <passphrase>`)", src, src);
            notes.push(format!("{} encrypted (locked)", src));
            v.locked.push((src, vfs::aura::lockbox(pd)));
            continue;
        }
        if kind == "blank" && p.count >= 64 * 8 { v.spare.push((src.clone(), vfs::aura::blank(pd.clone()))); }
        if !vfs::readable(kind) {
            if kind != "blank" {
                klog!("[info] vfs: {} holds {} ({} table{}) - found, not readable", src, kind, p.table, if p.kind.is_empty() { String::new() } else { format!(", {}", p.kind) });
                notes.push(format!("{} {} (not readable)", src, kind));
            }
            continue;
        }
        let mut why = Vec::new();
        match ufs::open_volumes(pd, kind, false, &mut why) {
            Ok(vols) => {
                for w in why { klog!("[info] vfs: {}: {}", src, w); }
                for mut f in vols {
                    let boot = p.kind == "EFI System" || (kind.starts_with("FAT") && f.stat("/EFI/BOOT").map(|e| e.dir).unwrap_or(false));
                    f.set_clock(epoch, tz_offset_min() as i32);
                    let (label, fsn, ro) = (f.label(), f.fs_name(), f.read_only());
                    let name = v.mount(f, &src, boot, Access::Admin);
                    let i = v.find_mount(&name).unwrap_or(0);
                    let acc = v.mounts[i].access.key();
                    klog!("[ ok ] vfs: mounted {} \"{}\" {} at /media/{} ({}{})", fsn, label, src, name, acc,
                        if boot { ", read-only boot partition" } else if ro { ", read-only" } else { "" });
                    notes.push(format!("{} {} -> /media/{}", src, fsn, name));
                }
            }
            Err(e) => { klog!("[warn] vfs: {} looks like {} but did not mount: {:?}", src, kind, e); notes.push(format!("{} {} (mount failed)", src, kind)); }
        }
    }
    notes
}
