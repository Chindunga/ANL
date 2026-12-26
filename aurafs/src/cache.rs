//! A block cache with adaptive read-ahead, for any [`BlockDevice`].
//!
//! Writes go through to the device at once (write-through) and update a cached copy, so the file system's ordering and flushes mean
//! exactly what they did without the cache, and a crash loses nothing the cache held.
//!
//! **Reading ahead.** A request costs a disk far more than one block more in it, so blocks are read in runs. The file system says
//! which blocks it is about to read (`will_read`): those come in one run, with no guessing. Beyond that the cache follows up to
//! [`STREAMS`] readers at once, and for each that goes forward the window doubles on each miss (up to `MAX_WINDOW`); it starts at one
//! block for a reader nobody has seen. Blocks read ahead that nobody came for make the largest window smaller, and those that are used
//! make it larger again.
//!
//! **What goes first.** Blocks are in two groups: new ones, and those that were used again some time after their first use, which are
//! kept. The least recently used new block goes first, so a file read through once, however long, does not push out what is used
//! again and again. At most three quarters of the cache are kept ones; beyond that the least recently used of them is a new one again.
//! The numbers of as many blocks as fit that went lately are remembered: one that is wanted again so soon is kept at once, and so what
//! is used now takes the place of what was used once.
//!
//! The owner sets the capacity, and may change it at any time (the kernel follows free memory); a smaller capacity evicts at once.
use crate::{BlockDevice, FsError, Result, BLOCK};
use alloc::collections::BTreeMap;
use alloc::vec;
use alloc::vec::Vec;

/// Largest read-ahead window, in blocks (256 KiB).
pub const MAX_WINDOW: u64 = 64;
/// Readers followed at the same time.
pub const STREAMS: usize = 8;
/// A reader that leaves out so many blocks still goes forward: files side by side have a folder's block or two between them.
const GAP: u64 = 3;
/// Uses of a block within so many steps are one use: a program that reads a file in small pieces is not reading it again.
const TOGETHER: u64 = 64;

/// How a block came here, until it is read.
#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    /// Somebody said that it would be read.
    Asked,
    /// It was a guess.
    Ahead,
    /// It has been read, first at this step.
    Read(u64),
}
struct Entry { data: Vec<u8>, used: u64, state: State, kept: bool }

/// Counters for `mem_stat` and the tests.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct Stats {
    /// Reads of blocks that were here, and of those that the device was asked for (by the read, or shortly before it).
    pub hits: u64,
    pub misses: u64,
    /// Device requests made for reads, and blocks they brought in.
    pub requests: u64,
    pub read_blocks: u64,
    /// Blocks read ahead, and how many of them were used before being evicted.
    pub ahead: u64,
    pub ahead_used: u64,
    pub evicted: u64,
    /// Blocks written.
    pub writes: u64,
}

/// A reader: where it goes on, how much is read ahead of it, and when it was here last.
#[derive(Clone, Copy)]
struct Stream { next: u64, window: u64, seen: u64 }

pub struct BlockCache {
    map: BTreeMap<u64, Entry>,
    /// When a block was used last, and which it is: of the new ones, and of those kept.
    new: BTreeMap<u64, u64>,
    kept: BTreeMap<u64, u64>,
    /// Blocks that had been read and went lately: when, by number, and the other way round.
    gone: BTreeMap<u64, u64>,
    gone_at: BTreeMap<u64, u64>,
    clock: u64,
    cap: usize,
    streams: [Stream; STREAMS],
    /// The largest window now.
    most: u64,
    pub stats: Stats,
}

impl BlockCache {
    pub fn new(cap: usize) -> Self {
        Self { map: BTreeMap::new(), new: BTreeMap::new(), kept: BTreeMap::new(), gone: BTreeMap::new(), gone_at: BTreeMap::new(), clock: 0, cap: cap.max(1),
            streams: [Stream { next: u64::MAX, window: 1, seen: 0 }; STREAMS], most: MAX_WINDOW, stats: Stats::default() }
    }
    pub fn len(&self) -> usize { self.map.len() }
    pub fn is_empty(&self) -> bool { self.map.is_empty() }
    pub fn capacity(&self) -> usize { self.cap }
    /// The window of the reader that was here last.
    pub fn window(&self) -> u64 { self.streams.iter().max_by_key(|s| s.seen).map_or(1, |s| s.window) }

    /// Changes the capacity (at least one block); evicts down to it.
    pub fn set_capacity(&mut self, cap: usize) {
        self.cap = cap.max(1);
        while self.map.len() > self.cap { self.evict_one(); }
        self.settle();
    }

    /// Drops every block (after a device reset, or to give memory back).
    pub fn clear(&mut self) { for m in [&mut self.new, &mut self.kept, &mut self.gone, &mut self.gone_at] { m.clear(); } self.map.clear(); }
    /// Drops blocks `n..n + count` (after they were discarded).
    pub fn forget(&mut self, n: u64, count: u64) {
        let gone: Vec<u64> = self.map.range(n..n.saturating_add(count)).map(|(&k, _)| k).collect();
        for k in gone { self.drop_one(k); }
    }

    fn drop_one(&mut self, n: u64) -> Option<Entry> {
        let e = self.map.remove(&n)?;
        if e.kept { self.kept.remove(&e.used); } else { self.new.remove(&e.used); }
        Some(e)
    }

    /// Block `n` is used now; `keep`: it is one of those kept from here on.
    fn touch(&mut self, n: u64, keep: bool) {
        self.clock += 1;
        let Some(e) = self.map.get_mut(&n) else { return };
        if e.kept { self.kept.remove(&e.used); } else { self.new.remove(&e.used); }
        e.kept |= keep;
        e.used = self.clock;
        if e.kept { self.kept.insert(e.used, n); } else { self.new.insert(e.used, n); }
        self.settle();
    }

    /// No more than three quarters are kept ones.
    fn settle(&mut self) {
        while self.kept.len() > self.cap / 4 * 3 {
            let Some((_, n)) = self.kept.pop_first() else { return };
            self.clock += 1;
            if let Some(e) = self.map.get_mut(&n) { (e.used, e.kept, e.state) = (self.clock, false, State::Read(self.clock)); }
            self.new.insert(self.clock, n);
        }
    }

    fn evict_one(&mut self) {
        let Some((_, n)) = self.new.pop_first().or_else(|| self.kept.pop_first()) else { return };
        if let Some(e) = self.map.remove(&n) {
            self.stats.evicted += 1;
            // Nobody came for it: the windows are too large for these readers.
            if e.state == State::Ahead { self.most = (self.most / 2).max(4); }
            if matches!(e.state, State::Read(_)) {
                self.clock += 1;
                if let Some(at) = self.gone.insert(n, self.clock) { self.gone_at.remove(&at); }
                self.gone_at.insert(self.clock, n);
                while self.gone.len() > self.cap { if let Some((_, n)) = self.gone_at.pop_first() { self.gone.remove(&n); } }
            }
        }
    }
    /// Whether block `n` went lately; that is forgotten now.
    fn went_lately(&mut self, n: u64) -> bool {
        self.gone.remove(&n).is_some_and(|at| self.gone_at.remove(&at).is_some())
    }

    fn insert(&mut self, n: u64, data: Vec<u8>, state: State) {
        self.drop_one(n);
        while self.map.len() >= self.cap { self.evict_one(); }
        self.clock += 1;
        self.new.insert(self.clock, n);
        self.map.insert(n, Entry { data, used: self.clock, state, kept: false });
    }

    /// The reader who goes on at block `n`: the one that is nearest. Who reads in pieces may begin with the last block or two of
    /// the piece before.
    fn stream_at(&self, n: u64) -> Option<usize> {
        (0..STREAMS).filter(|&i| { let next = self.streams[i].next; n <= next.saturating_add(GAP) && next <= n + 2 }).min_by_key(|&i| n.abs_diff(self.streams[i].next))
    }

    /// Somebody misses block `n`, and is sure to read `sure` blocks from there: how many are read.
    fn window_for(&mut self, n: u64, sure: u64) -> u64 {
        let Some(i) = self.stream_at(n) else { return sure };
        let s = &mut self.streams[i];
        s.window = (s.window * 2).max(sure).min(self.most.max(sure)).min(MAX_WINDOW);
        s.window
    }

    /// Reads block `n`, which is not here, and those after it: `sure` of them because somebody will read them, and more up to
    /// `window`, the end of the device or the first block that is here; no more than a quarter of the cache, so that reading
    /// ahead never pushes out the whole working set.
    fn fill<D: BlockDevice + ?Sized>(&mut self, dev: &mut D, n: u64, sure: u64, window: u64) -> Result<()> {
        let limit = window.max(sure).min((self.cap as u64 / 4).max(1)).min(dev.block_count().saturating_sub(n)).max(1);
        let mut run = 1;
        while run < limit && !self.map.contains_key(&(n + run)) { run += 1; }
        let mut done = 0;
        while done < run {
            let k = (run - done).min(dev.max_run().max(1) as u64);
            let mut big = vec![0u8; k as usize * BLOCK];
            dev.read_blocks(n + done, &mut big)?;
            self.stats.requests += 1;
            self.stats.read_blocks += k;
            for (b, chunk) in (n + done..).zip(big.chunks_exact(BLOCK)) {
                let asked = b - n < sure;
                if !asked { self.stats.ahead += 1; }
                self.insert(b, chunk.to_vec(), if asked { State::Asked } else { State::Ahead });
            }
            done += k;
        }
        Ok(())
    }

    /// Blocks `n..n + count` will be read next: those that are not here are read, in as few requests as it takes. (What the
    /// device refuses is asked for again, and the error given, when they are read.)
    /// Answers how many blocks that is, one at least; it takes no more at once than it has room for.
    pub fn will_read<D: BlockDevice + ?Sized>(&mut self, dev: &mut D, n: u64, count: u64) -> u64 {
        let took = count.min(MAX_WINDOW).min(self.cap as u64 / 4).max(1);
        let end = n.saturating_add(took).min(dev.block_count());
        // Those that are here must be here still when their turn comes.
        for b in n..end { if self.map.contains_key(&b) { self.touch(b, false); } }
        let (mut at, mut first) = (n, true);
        while at < end {
            if self.map.contains_key(&at) { at += 1; continue; }
            let window = if first { self.window_for(at, end - at) } else { end - at };
            first = false;
            if self.fill(dev, at, end - at, window).is_err() { break; }
        }
        took
    }

    /// Reads block `n` into `buf`, from the cache or the device (with read-ahead).
    pub fn read<D: BlockDevice + ?Sized>(&mut self, dev: &mut D, n: u64, buf: &mut [u8]) -> Result<()> {
        if !self.map.contains_key(&n) {
            let window = self.window_for(n, 1);
            self.fill(dev, n, 1, window)?;
        }
        // Whose turn it was, or a reader nobody has seen, in the place of the one that was here longest ago.
        let i = self.stream_at(n).unwrap_or_else(|| {
            let i = (0..STREAMS).min_by_key(|&i| self.streams[i].seen).unwrap_or(0);
            self.streams[i].window = 1;
            i
        });
        (self.streams[i].next, self.streams[i].seen) = (n + 1, self.clock + 1);
        let e = self.map.get_mut(&n).ok_or(FsError::Io)?;
        buf[..BLOCK].copy_from_slice(&e.data);
        if e.state == State::Asked { self.stats.misses += 1; } else { self.stats.hits += 1; }
        if e.state == State::Ahead { self.stats.ahead_used += 1; self.most = (self.most + 1).min(MAX_WINDOW); }
        let again = if let State::Read(first) = e.state { self.clock - first > TOGETHER } else {
            e.state = State::Read(self.clock + 1);
            self.went_lately(n)
        };
        self.touch(n, again);
        Ok(())
    }

    /// Writes blocks from `n` on through to the device and keeps the new contents.
    pub fn write<D: BlockDevice + ?Sized>(&mut self, dev: &mut D, n: u64, blocks: &[&[u8]]) -> Result<()> {
        if let Err(e) = dev.write_run(n, blocks) {
            // What the device holds is unknown now: read it again next time.
            self.forget(n, blocks.len() as u64);
            return Err(e);
        }
        self.stats.writes += blocks.len() as u64;
        for (n, b) in (n..).zip(blocks) {
            // Update a cached copy; a block nobody has read is not brought in (no write-allocate), so a stream
            // of writes (the journal, swap) does not push out what readers use.
            if let Some(e) = self.map.get_mut(&n) {
                e.data.copy_from_slice(&b[..BLOCK]);
                if !matches!(e.state, State::Read(_)) { e.state = State::Read(self.clock + 1); }
                self.touch(n, false);
            }
        }
        Ok(())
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
    fn write_block(&mut self, n: u64, buf: &[u8]) -> Result<()> { self.cache.write(&mut self.dev, n, &[buf]) }
    fn write_run(&mut self, n: u64, blocks: &[&[u8]]) -> Result<()> { self.cache.write(&mut self.dev, n, blocks) }
    fn max_run(&self) -> usize { self.dev.max_run() }
    fn will_read(&mut self, n: u64, count: u64) -> u64 { self.cache.will_read(&mut self.dev, n, count) }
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
        let s = fs.device().cache.stats;
        // (The device takes one block at a time.)
        assert!(s.requests <= 110 && s.misses >= 74 && s.ahead <= 32, "asked for what was needed, and little else: {s:?}");
    }

    #[test]
    fn several_readers_in_turn_are_each_read_ahead_for() {
        let mut c = Cached::new(disk(4096), 1024);
        let mut b = vec![0; BLOCK];
        for i in 0..200 { for r in 0..STREAMS as u64 { c.read_block(r * 500 + i, &mut b).unwrap(); assert_eq!(b[0], (r * 500 + i) as u8); } }
        assert!(c.dev.runs < 14 * STREAMS as u64, "{} requests for {} blocks", c.dev.runs, 200 * STREAMS);
    }

    #[test]
    fn what_is_used_again_stays_when_much_is_read_through() {
        let mut c = Cached::new(disk(4096), 400);
        let mut b = vec![0; BLOCK];
        // Two hundred blocks used twice, some time apart; then ten times what fits, each block read in eight pieces.
        for _ in 0..2 { for n in 0..200 { c.read_block(n, &mut b).unwrap(); } }
        for n in 0..4000 { for _ in 0..8 { c.read_block(n % 3800 + 200, &mut b).unwrap(); } }
        let (runs, len) = (c.dev.runs, c.cache.len());
        for n in 0..200 { c.read_block(n, &mut b).unwrap(); assert_eq!(b[0], n as u8); }
        assert_eq!((c.dev.runs, len), (runs, 400));
        // But others take their place once they are used again and again.
        for _ in 0..4 { for n in 1000..1350 { c.read_block(n, &mut b).unwrap(); } }
        let runs = c.dev.runs;
        for n in 1000..1350 { c.read_block(n, &mut b).unwrap(); }
        assert_eq!(c.dev.runs, runs);
    }

    #[test]
    fn whatever_is_done_it_reads_what_the_device_holds() {
        /// A device that fails now and then, and says so.
        struct Moody { inner: RamDisk, x: u64, refused: u64 }
        impl Moody { fn fails(&mut self) -> bool { self.x = self.x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407); let f = (self.x >> 33) % 12 == 0; self.refused += u64::from(f); f } }
        impl BlockDevice for Moody {
            fn block_count(&self) -> u64 { self.inner.block_count() }
            fn read_block(&mut self, n: u64, b: &mut [u8]) -> Result<()> { if self.fails() { return Err(FsError::Io); } self.inner.read_block(n, b) }
            fn read_blocks(&mut self, n: u64, b: &mut [u8]) -> Result<()> { if self.fails() { return Err(FsError::Io); } self.inner.read_blocks(n, b) }
            fn write_block(&mut self, n: u64, b: &[u8]) -> Result<()> { self.write_run(n, &[b]) }
            fn write_run(&mut self, n: u64, b: &[&[u8]]) -> Result<()> {
                // (Some of it may have been written.)
                let fails = self.fails();
                for (i, b) in b.iter().enumerate() { if !fails || i % 2 == 0 { self.inner.write_block(n + i as u64, b)?; } }
                if fails { Err(FsError::Io) } else { Ok(()) }
            }
            fn max_run(&self) -> usize { 7 }
        }
        for seed in 1..60u64 {
            let mut x = seed;
            let mut roll = |n: u64| { x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407); (x >> 33) % n };
            let blocks = 300;
            let mut c = Cached::new(Moody { inner: disk(blocks as usize).inner, x: seed * 77, refused: 0 }, 1 + roll(200) as usize);
            let mut b = vec![0; BLOCK];
            let mut at = 0;
            for step in 0..3000u64 {
                match roll(20) {
                    0 => c.cache.set_capacity(roll(220) as usize),
                    1 => { let n = roll(blocks); c.cache.forget(n, roll(20)); }
                    2..=4 => {
                        let n = roll(blocks - 7);
                        let parts: Vec<Vec<u8>> = (0..1 + roll(7)).map(|i| vec![(step + i) as u8; BLOCK]).collect();
                        let _ = c.write_run(n, &parts.iter().map(|p| &p[..]).collect::<Vec<_>>());
                    }
                    5 | 6 => assert!(c.will_read(roll(blocks + 5), roll(100)) > 0),
                    7 => at = roll(blocks),
                    _ => {
                        at = if roll(4) == 0 { roll(blocks) } else { (at + 1) % blocks };
                        if c.read_block(at, &mut b).is_ok() {
                            let from = at as usize * BLOCK;
                            assert!(b == c.dev.inner.data[from..from + BLOCK], "seed {seed} step {step}: block {at}");
                        }
                    }
                }
                let k = &c.cache;
                assert!(k.len() <= k.capacity() && k.kept.len() <= k.capacity() / 4 * 3 && k.map.len() == k.new.len() + k.kept.len() && k.gone.len() == k.gone_at.len(), "seed {seed} step {step}");
                assert!(k.map.iter().all(|(n, e)| if e.kept { &k.kept } else { &k.new }.get(&e.used) == Some(n)), "seed {seed} step {step}");
            }
            assert!(c.dev.refused > 0 && c.cache.stats.hits > 0);
        }
    }
}
