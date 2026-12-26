//! What the file system asks of the disk for everyday work: requests, blocks and flushes, counted. A request costs
//! a disk far more than one block more in it, so these numbers are what makes a computer feel quick or slow.
use aurafs::cache::Cached;
use aurafs::{AuraFs, BlockDevice, Cred, RamDisk, Result, Sphere, BLOCK};

const ALICE: Cred = Cred { uid: 1000, admin: false };

#[derive(Clone, Copy, Default, Debug)]
struct Cost { reads: u64, read_blocks: u64, writes: u64, written: u64, flushes: u64 }
impl Cost {
    fn since(self, b: Cost) -> Cost {
        Cost { reads: self.reads - b.reads, read_blocks: self.read_blocks - b.read_blocks, writes: self.writes - b.writes, written: self.written - b.written, flushes: self.flushes - b.flushes }
    }
}
struct Counting { disk: RamDisk, cost: Cost }
impl BlockDevice for Counting {
    fn block_count(&self) -> u64 { self.disk.block_count() }
    fn read_block(&mut self, n: u64, b: &mut [u8]) -> Result<()> { self.read_blocks(n, &mut b[..BLOCK]) }
    fn read_blocks(&mut self, n: u64, b: &mut [u8]) -> Result<()> {
        assert!(b.len() <= 32 * BLOCK);
        self.cost.reads += 1; self.cost.read_blocks += (b.len() / BLOCK) as u64;
        self.disk.read_blocks(n, b)
    }
    fn write_block(&mut self, n: u64, b: &[u8]) -> Result<()> { self.cost.writes += 1; self.cost.written += 1; self.disk.write_block(n, b) }
    fn write_run(&mut self, n: u64, b: &[&[u8]]) -> Result<()> {
        assert!(b.len() <= 32);
        self.cost.writes += 1; self.cost.written += b.len() as u64;
        self.disk.write_run(n, b)
    }
    fn flush(&mut self) -> Result<()> { self.cost.flushes += 1; Ok(()) }
    fn max_run(&self) -> usize { 32 }
}

type Fs = AuraFs<Cached<Counting>>;
fn fresh(cache: usize) -> Fs {
    let mut fs = AuraFs::format(Cached::new(Counting { disk: RamDisk::new(16384), cost: Cost::default() }, cache), "t", 1, 7).unwrap();
    fs.provision_dir("/public", 0, Sphere::Public).unwrap();
    fs.commit().unwrap();
    fs
}
fn cost(fs: &mut Fs) -> Cost { fs.device().dev.cost }
fn noise(seed: u64, n: usize) -> Vec<u8> {
    let mut x = seed | 1;
    (0..n).map(|_| { x ^= x << 13; x ^= x >> 7; x ^= x << 17; x as u8 }).collect()
}
fn write(fs: &mut Fs, path: &str, data: &[u8]) { fs.write_file(&ALICE, path, data, false).unwrap(); }

/// Counted before (2026-12-26) and after: 1040 and 41 requests to write 4 MiB (one for each block, then); 1146 and 741, and 400
/// and 300 flushes, for a hundred small files; 102 and 10 to read those; 43 and 0 after a long file was read through.
#[test]
fn everyday_work() {
    let mut fs = fresh(1024);
    let did = |fs: &mut Fs, what: &str, f: &mut dyn FnMut(&mut Fs)| { let a = cost(fs); f(fs); let c = cost(fs).since(a); println!("{what:<34} {c:?}"); c };
    let c = did(&mut fs, "write 4 MiB", &mut |fs| write(fs, "/public/long.bin", &noise(1, 4 << 20)));
    assert!(c.writes <= 45 && c.flushes == 3, "{c:?}");
    let c = did(&mut fs, "write 4 MiB in parts", &mut |fs| {
        let data = noise(2, 4 << 20);
        let id = fs.begin(&ALICE, "/public/other.bin", data.len() as u64).unwrap();
        for d in data.chunks(256 << 10) { fs.put(id, d).unwrap(); }
        fs.finish(&ALICE, id, "/public/other.bin").unwrap();
    });
    assert!(c.writes <= 60 && c.flushes == 3, "{c:?}");
    let c = did(&mut fs, "write 100 files of 2 KB", &mut |fs| for i in 0..100 { write(fs, &format!("/public/s{i:03}.txt"), &noise(i + 10, 2000)); });
    assert!(c.writes <= 800 && c.flushes == 300, "{c:?}");
    let c = did(&mut fs, "nothing to write", &mut |fs| fs.sync().unwrap());
    assert!(c.writes == 0 && c.flushes == 1, "{c:?}");

    let long = noise(1, 4 << 20);
    fs.device().cache.clear();
    let c = did(&mut fs, "read 4 MiB", &mut |fs| assert!(fs.read_file(&ALICE, "/public/long.bin").unwrap() == long));
    assert!(c.reads <= 40 && c.read_blocks < 1024 + 64, "{c:?}");
    fs.device().cache.clear();
    let ids = ["/public/long.bin", "/public/other.bin"].map(|p| fs.hold(&ALICE, p).unwrap().0);
    let c = did(&mut fs, "two readers in turn", &mut |fs| for i in 0..256 { for id in ids { assert_eq!(fs.held_read(id, i * 16384, 16384).unwrap().len(), 16384); } });
    assert!(c.reads <= 80 && c.read_blocks < 2048 + 128, "{c:?}");
    // Here and there: only what is read, one request for each.
    fs.device().cache.clear();
    let mut x = 7u64;
    let c = did(&mut fs, "200 reads anywhere", &mut |fs| for _ in 0..200 {
        x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        let at = (x >> 33) % (4 << 20) & !4095;
        assert!(fs.held_read(ids[0], at, 4096).unwrap() == long[at as usize..][..4096]);
    });
    assert!(c.reads <= 200 && c.read_blocks <= 440, "{c:?}");

    fs.device().cache.clear();
    let mut all = |fs: &mut Fs| for i in 0..100 { assert!(fs.read_file(&ALICE, &format!("/public/s{i:03}.txt")).unwrap() == noise(i + 10, 2000)); };
    let c = did(&mut fs, "read 100 small files", &mut all);
    assert!(c.reads <= 15 && c.read_blocks < 200, "{c:?}");
    all(&mut fs);
    // Two long files, twice what the cache holds, are read through: the small ones, used twice, are still there.
    for p in ["/public/long.bin", "/public/other.bin"] { fs.read_file(&ALICE, p).unwrap(); }
    let c = did(&mut fs, "again after 8 MiB of others", &mut all);
    assert_eq!(c.reads, 0, "{c:?}");
}
