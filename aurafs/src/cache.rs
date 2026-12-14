//! A block cache with adaptive read-ahead, for any [`BlockDevice`].
//!
//! Writes go through to the device at once (write-through) and update a cached copy, so the file system's ordering and flushes mean
//! exactly what they did without the cache, and a crash loses nothing the cache held. Reads are served from
//! memory when the block is there; otherwise the cache reads a run of blocks in one device request when the
//! reader is going forward: the window doubles on each sequential miss (up to `MAX_WINDOW`) and falls back to one
//! block on a random read. Read-ahead blocks that are never used shrink the window again.
//!
//! The least recently used block goes first. The owner sets the capacity, and may change it at any time (the
//! kernel follows free memory); a smaller capacity evicts at once.
use crate::{BlockDevice, Result, BLOCK};
use alloc::collections::BTreeMap;
use alloc::vec;
use alloc::vec::Vec;

/// Largest read-ahead window, in blocks (256 KiB).
pub const MAX_WINDOW: u64 = 64;

struct Entry { data: Vec<u8>, used: u64, ahead: bool }

/// Counters for `mem_stat` and the tests.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct Stats {
    pub hits: u64,
    pub misses: u64,
    /// Device requests made for reads, and blocks they brought in.
    pub requests: u64,
    pub read_blocks: u64,
    /// Blocks read ahead, and how many of them were used before being evicted.
    pub ahead: u64,
    pub ahead_used: u64,
    pub evicted: u64,
    pub writes: u64,
}

pub struct BlockCache {
    map: BTreeMap<u64, Entry>,
    lru: BTreeMap<u64, u64>,
    clock: u64,
    cap: usize,
    /// Where the last read ended, and the current read-ahead window.
    next: u64,
    window: u64,
    pub stats: Stats,
}

impl BlockCache {
    pub fn new(cap: usize) -> Self {
        Self { map: BTreeMap::new(), lru: BTreeMap::new(), clock: 0, cap: cap.max(1), next: u64::MAX, window: 1, stats: Stats::default() }
    }
    pub fn len(&self) -> usize { self.map.len() }
    pub fn is_empty(&self) -> bool { self.map.is_empty() }
    pub fn capacity(&self) -> usize { self.cap }
    pub fn window(&self) -> u64 { self.window }

    /// Changes the capacity (at least one block); evicts down to it.
    pub fn set_capacity(&mut self, cap: usize) {
        self.cap = cap.max(1);
        while self.map.len() > self.cap { self.evict_one(); }
    }

    /// Drops every block (after a device reset, or to give memory back).
    pub fn clear(&mut self) { self.map.clear(); self.lru.clear(); }
    /// Drops blocks `n..n + count` (after they were discarded).
    pub fn forget(&mut self, n: u64, count: u64) {
        let gone: Vec<u64> = self.map.range(n..n.saturating_add(count)).map(|(&k, _)| k).collect();
        for k in gone { if let Some(e) = self.map.remove(&k) { self.lru.remove(&e.used); } }
    }

    fn touch(&mut self, n: u64) {
        self.clock += 1;
        let c = self.clock;
        if let Some(e) = self.map.get_mut(&n) {
            self.lru.remove(&e.used);
            e.used = c;
            self.lru.insert(c, n);
        }
    }

    fn evict_one(&mut self) {
        let Some((&used, &n)) = self.lru.iter().next() else { return };
        self.lru.remove(&used);
        if let Some(e) = self.map.remove(&n) {
            self.stats.evicted += 1;
            // Read ahead and never used: the window was too large for this reader.
            if e.ahead && self.window > 1 { self.window /= 2; }
        }
    }

    fn insert(&mut self, n: u64, data: Vec<u8>, ahead: bool) {
        if let Some(old) = self.map.remove(&n) { self.lru.remove(&old.used); }
        while self.map.len() >= self.cap { self.evict_one(); }
        self.clock += 1;
        self.lru.insert(self.clock, n);
        self.map.insert(n, Entry { data, used: self.clock, ahead });
    }

    /// Reads block `n` into `buf`, from the cache or the device (with read-ahead).
    pub fn read<D: BlockDevice + ?Sized>(&mut self, dev: &mut D, n: u64, buf: &mut [u8]) -> Result<()> {
        let sequential = n == self.next;
        self.next = n + 1;
        if let Some(e) = self.map.get_mut(&n) {
            buf[..BLOCK].copy_from_slice(&e.data);
            if e.ahead { e.ahead = false; self.stats.ahead_used += 1; }
            self.stats.hits += 1;
            self.touch(n);
            return Ok(());
        }
        self.stats.misses += 1;
        self.window = if sequential { (self.window * 2).min(MAX_WINDOW) } else { 1 };
        // The run: from n up to the window, the end of the device or the first block already cached, and no more
        // than a quarter of the cache, so read-ahead never pushes out the whole working set.
        let limit = self.window.min((self.cap as u64 / 4).max(1)).min(dev.block_count().saturating_sub(n)).max(1);
        let mut run = 1;
        while run < limit && !self.map.contains_key(&(n + run)) { run += 1; }
        let mut done = 0;
        while done < run {
            let k = (run - done).min(dev.max_run().max(1) as u64);
            let mut big = vec![0u8; k as usize * BLOCK];
            dev.read_blocks(n + done, &mut big)?;
            self.stats.requests += 1;
            self.stats.read_blocks += k;
            for (i, chunk) in big.chunks_exact(BLOCK).enumerate() {
                let b = n + done + i as u64;
                if b == n { buf[..BLOCK].copy_from_slice(chunk); }
                let ahead = b != n;
                if ahead { self.stats.ahead += 1; }
                self.insert(b, chunk.to_vec(), ahead);
            }
            done += k;
        }
        // The requested block is the most recent one.
        self.touch(n);
        Ok(())
    }

    /// Writes block `n` through to the device and keeps the new contents.
    pub fn write<D: BlockDevice + ?Sized>(&mut self, dev: &mut D, n: u64, buf: &[u8]) -> Result<()> {
        match dev.write_block(n, buf) {
            Ok(()) => {
                self.stats.writes += 1;
                // Update a cached copy; a block nobody has read is not brought in (no write-allocate), so a stream
                // of writes (the journal, swap) does not push out what readers use.
                if let Some(e) = self.map.get_mut(&n) { e.data.copy_from_slice(&buf[..BLOCK]); e.ahead = false; self.touch(n); }
                Ok(())
            }
            Err(e) => {
                // What the device holds is unknown now: read it again next time.
                if let Some(old) = self.map.remove(&n) { self.lru.remove(&old.used); }
                Err(e)
            }
        }
    }
}

/// A device with a cache in front of it.
pub struct Cached<D: BlockDevice> { pub dev: D, pub cache: BlockCache }

impl<D: BlockDevice> Cached<D> {
    pub fn new(dev: D, cap: usize) -> Self { Self { dev, cache: BlockCache::new(cap) } }
}

impl<D: BlockDevice> BlockDevice for Cached<D> {
    fn block_count(&self) -> u64 { self.dev.block_count() }
    fn read_block(&mut self, n: u64, buf: &mut [u8]) -> Result<()> { self.cache.read(&mut self.dev, n, buf) }
    fn write_block(&mut self, n: u64, buf: &[u8]) -> Result<()> { self.cache.write(&mut self.dev, n, buf) }
    fn flush(&mut self) -> Result<()> { self.dev.flush() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AuraFs, Cred, FsError, RamDisk};

    /// Counts device requests.
    struct Counting { inner: RamDisk, reads: u64, runs: u64, fail_write: Option<u64> }
    impl BlockDevice for Counting {
        fn block_count(&self) -> u64 { self.inner.block_count() }
        fn read_block(&mut self, n: u64, b: &mut [u8]) -> Result<()> { self.reads += 1; self.inner.read_block(n, b) }
        fn write_block(&mut self, n: u64, b: &[u8]) -> Result<()> {
            if self.fail_write == Some(n) { return Err(FsError::Io); }
            self.inner.write_block(n, b)
        }
        fn read_blocks(&mut self, n: u64, buf: &mut [u8]) -> Result<()> {
            self.runs += 1;
            for (i, b) in buf.chunks_exact_mut(BLOCK).enumerate() { self.inner.read_block(n + i as u64, b)?; }
            Ok(())
        }
        fn max_run(&self) -> usize { 64 }
    }
    fn disk(blocks: usize) -> Counting {
        let mut d = RamDisk::new(blocks);
        for n in 0..blocks as u64 { let b = vec![n as u8; BLOCK]; d.write_block(n, &b).unwrap(); }
        Counting { inner: d, reads: 0, runs: 0, fail_write: None }
    }

    #[test]
    fn sequential_reads_grow_the_window_and_use_few_requests() {
        let mut c = Cached::new(disk(1024), 512);
        let mut b = vec![0; BLOCK];
        for n in 0..512 { c.read_block(n, &mut b).unwrap(); assert_eq!(b[0], n as u8); }
        assert!(c.dev.runs < 20, "{} requests for 512 blocks", c.dev.runs);
        assert_eq!(c.cache.window(), MAX_WINDOW);
        assert!(c.cache.stats.ahead_used >= 450);
    }

    #[test]
    fn random_reads_do_not_read_ahead() {
        let mut c = Cached::new(disk(1024), 512);
        let mut b = vec![0; BLOCK];
        let mut x = 7u64;
        for _ in 0..200 { x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407) % 1024; c.read_block(x, &mut b).unwrap(); assert_eq!(b[0], x as u8); }
        assert!(c.cache.stats.ahead <= 10, "{} read ahead", c.cache.stats.ahead);
    }

    #[test]
    fn hits_come_from_memory_and_writes_go_through() {
        let mut c = Cached::new(disk(64), 64);
        let mut b = vec![0; BLOCK];
        c.read_block(5, &mut b).unwrap();
        let runs = c.dev.runs;
        c.read_block(5, &mut b).unwrap();
        assert_eq!(c.dev.runs, runs);
        c.write_block(5, &vec![0xAB; BLOCK]).unwrap();
        c.read_block(5, &mut b).unwrap();
        assert_eq!(b[0], 0xAB);
        let mut raw = vec![0; BLOCK];
        c.dev.inner.read_block(5, &mut raw).unwrap();
        assert_eq!(raw[0], 0xAB, "write-through");
        // A failed write forgets the block, so the next read asks the device.
        c.dev.fail_write = Some(5);
        assert!(c.write_block(5, &vec![0xCD; BLOCK]).is_err());
        let runs = c.dev.runs;
        c.read_block(5, &mut b).unwrap();
        assert_eq!((b[0], c.dev.runs), (0xAB, runs + 1));
    }

    #[test]
    fn capacity_is_kept_and_can_shrink() {
        let mut c = Cached::new(disk(1024), 100);
        let mut b = vec![0; BLOCK];
        for n in 0..1024 { c.read_block(n, &mut b).unwrap(); }
        assert!(c.cache.len() <= 100);
        c.cache.set_capacity(10);
        assert!(c.cache.len() <= 10);
        // The most recently read blocks stay.
        let runs = c.dev.runs;
        c.read_block(1023, &mut b).unwrap();
        assert_eq!(c.dev.runs, runs);
    }

    #[test]
    fn a_file_system_on_the_cache_reads_back_what_it_wrote() {
        let fs = AuraFs::format(Cached::new(RamDisk::new(4096), 256), "cached", 0, 1).unwrap();
        let mut fs = fs;
        let data: Vec<u8> = (0..300_000u32).map(|i| (i * 31 % 251) as u8).collect();
        fs.write_file(&Cred::KERNEL, "/big", &data, false).unwrap();
        fs.sync().unwrap();
        assert_eq!(fs.read_file(&Cred::KERNEL, "/big").unwrap(), data);
        let dev = fs.into_device();
        let mut fs = AuraFs::mount(Cached::new(dev.dev, 64), 1).unwrap();
        assert_eq!(fs.read_file(&Cred::KERNEL, "/big").unwrap(), data);
        assert!(fs.device().cache.stats.ahead_used > 0);
    }
}
