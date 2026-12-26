//! What the file systems ask of a disk for everyday work, counted at the driver: requests, blocks and flushes. See
//! `aurafs/tests/io_cost.rs`.
use super::*;
use aurafs::cache::Cached;
extern crate std;
use std::println;

#[derive(Clone, Copy, Default, Debug)]
struct Cost { reads: u64, read_blocks: u64, writes: u64, written: u64, flushes: u64 }
struct Counting { disk: aurafs::RamDisk, cost: Rc<RefCell<Cost>> }
impl BlockDevice for Counting {
    fn block_count(&self) -> u64 { self.disk.block_count() }
    fn read_block(&mut self, n: u64, b: &mut [u8]) -> Result<()> { self.read_blocks(n, &mut b[..aurafs::BLOCK]) }
    fn read_blocks(&mut self, n: u64, b: &mut [u8]) -> Result<()> {
        let mut c = self.cost.borrow_mut();
        c.reads += 1; c.read_blocks += (b.len() / aurafs::BLOCK) as u64;
        self.disk.read_blocks(n, b)
    }
    fn write_block(&mut self, n: u64, b: &[u8]) -> Result<()> { self.write_run(n, &[b]) }
    fn write_run(&mut self, n: u64, b: &[&[u8]]) -> Result<()> {
        assert!(!b.is_empty() && b.len() <= 32);
        let mut c = self.cost.borrow_mut();
        c.writes += 1; c.written += b.len() as u64;
        self.disk.write_run(n, b)
    }
    fn flush(&mut self) -> Result<()> { self.cost.borrow_mut().flushes += 1; Ok(()) }
    fn max_run(&self) -> usize { 32 }
}

fn everyday(kind: &str, image: Vec<u8>) {
    let cost = Rc::new(RefCell::new(Cost::default()));
    let dev = Shared::new(Blocks::new(Cached::new(Counting { disk: aurafs::RamDisk::from_bytes(image), cost: cost.clone() }, 1024)));
    let disk = dev.clone();
    let mut v: Box<dyn Volume> = match kind { "ext4" => Box::new(ext::Ext::mount(dev, false).unwrap()), "exfat" => Box::new(exfat::ExFat::mount(dev, false).unwrap()), _ => Box::new(fat::Fat::mount(dev, false).unwrap()) };
    let long: Vec<u8> = (0..4 << 20u32).map(|i| (i % 251) as u8).collect();
    let did = |what: &str, f: &mut dyn FnMut(&mut dyn Volume)| {
        *cost.borrow_mut() = Cost::default();
        f(&mut *v);
        println!("{kind:<6} {what:<28} {:?}", cost.borrow());
        *cost.borrow()
    };
    let mut did = did;
    // 4 MiB are 1024 blocks, 32 requests of what one moves.
    let c = did("write 4 MiB", &mut |v| { v.write("/long.bin", &long, false).unwrap(); v.sync().unwrap(); });
    assert!(c.writes <= 50 && c.written <= 1060 && c.reads <= 8 && c.flushes <= 7, "{kind}: {c:?}");
    let c = did("write 30 files of 2 KB", &mut |v| for i in 0..30 { v.write(&std::format!("/s{i:02}.txt"), &[i as u8; 2000], false).unwrap(); v.sync().unwrap(); });
    assert!(c.writes <= if kind == "ext4" { 360 } else { 180 } && c.flushes <= if kind == "ext4" { 210 } else { 62 }, "{kind}: {c:?}");
    disk.0.borrow_mut().inner.cache.clear();
    let c = did("read 4 MiB", &mut |v| assert!(v.read("/long.bin").unwrap() == long));
    assert!(c.reads <= 45 && c.read_blocks <= 1150, "{kind}: {c:?}");
    disk.0.borrow_mut().inner.cache.clear();
    let c = did("read 30 small files", &mut |v| for i in 0..30 { assert_eq!(v.read(&std::format!("/s{i:02}.txt")).unwrap(), [i as u8; 2000]); });
    assert!(c.reads <= 10 && c.read_blocks <= 120, "{kind}: {c:?}");
}

#[test]
fn everyday_work() {
    for (kind, mk) in [("fat32", "mkfs.fat -F 32"), ("fat16", "mkfs.fat -F 16"), ("exfat", "mkfs.exfat"), ("ext4", "mkfs.ext4 -q -F -b 4096")] {
        let p = crate::tests_fs::tmp("cost");
        let ok = std::process::Command::new("sh").arg("-c").arg(std::format!("rm -f {p}; truncate -s 64M {p} && {mk} {p} >/dev/null 2>&1")).status().unwrap().success();
        if !ok { println!("{mk}: not here"); continue; }
        everyday(kind, std::fs::read(&p).unwrap());
    }
}

/// A disk that takes up to `most` blocks at once and fails when it is told to, having written part of them.
struct Moody { data: Rc<RefCell<Vec<u8>>>, most: usize, fail: Rc<RefCell<bool>> }
impl BlockDevice for Moody {
    fn block_count(&self) -> u64 { (self.data.borrow().len() / aurafs::BLOCK) as u64 }
    fn read_block(&mut self, n: u64, b: &mut [u8]) -> Result<()> { self.read_blocks(n, &mut b[..aurafs::BLOCK]) }
    fn read_blocks(&mut self, n: u64, b: &mut [u8]) -> Result<()> {
        if *self.fail.borrow() { return Err(FsError::Io); }
        let at = n as usize * aurafs::BLOCK;
        b.copy_from_slice(&self.data.borrow()[at..at + b.len()]);
        Ok(())
    }
    fn write_block(&mut self, n: u64, b: &[u8]) -> Result<()> { self.write_run(n, &[b]) }
    fn write_run(&mut self, n: u64, b: &[&[u8]]) -> Result<()> {
        assert!(!b.is_empty() && b.len() <= self.most);
        let bad = *self.fail.borrow();
        for (i, b) in b.iter().take(if bad { b.len() / 2 } else { b.len() }).enumerate() {
            let at = (n as usize + i) * aurafs::BLOCK;
            self.data.borrow_mut()[at..at + aurafs::BLOCK].copy_from_slice(&b[..aurafs::BLOCK]);
        }
        if bad { Err(FsError::Io) } else { Ok(()) }
    }
    fn flush(&mut self) -> Result<()> { Ok(()) }
    fn max_run(&self) -> usize { self.most }
}

/// Whatever is read and written through the sectors, with a cache or without, what is read is what the disk has, also
/// after requests that failed halfway.
#[test]
fn sectors_say_what_the_disk_has() {
    const BLOCKS: usize = 96;
    for (seed, cached) in (0..40u64).flat_map(|s| [(s, false), (s, true)]) {
        let mut x = seed * 77 + 1;
        let mut dice = |n: usize| { x ^= x << 13; x ^= x >> 7; x ^= x << 17; (x % n as u64) as usize };
        let (data, fail) = (Rc::new(RefCell::new(vec![9u8; BLOCKS * aurafs::BLOCK])), Rc::new(RefCell::new(false)));
        let dev = Moody { data: data.clone(), most: [1, 2, 7, 32, 100][dice(5)], fail: fail.clone() };
        let mut d: Box<dyn Sectors> = if cached { Box::new(Blocks::new(Cached::new(dev, 1 + dice(40)))) } else { Box::new(Blocks::new(dev)) };
        for step in 0..600 {
            let at = dice(BLOCKS * 8);
            let n = (1 + if dice(3) == 0 { dice(400) } else { dice(12) }).min(BLOCKS * 8 - at);
            *fail.borrow_mut() = dice(9) == 0;
            let place = at * SECTOR..(at + n) * SECTOR;
            if dice(2) == 0 {
                let new: Vec<u8> = (0..n * SECTOR).map(|i| (i * 31 + step) as u8).collect();
                if d.write_sectors(at as u64, &new).is_ok() { assert!(data.borrow()[place] == new, "{seed} {step}: not all of it was written"); }
            } else {
                if dice(4) == 0 { d.will_read_sectors(at as u64, n as u64); }
                let mut out = vec![0; n * SECTOR];
                if d.read_sectors(at as u64, &mut out).is_ok() { assert!(data.borrow()[place] == out, "{seed} {step}: what was read is not what the disk has"); }
            }
        }
        *fail.borrow_mut() = false;
        let mut all = vec![0; BLOCKS * aurafs::BLOCK];
        d.read_sectors(0, &mut all).unwrap();
        assert!(all == *data.borrow());
    }
}
