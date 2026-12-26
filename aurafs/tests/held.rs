//! Files held open: read in parts, they stay what they were when they were opened, whatever happens to them.
use aurafs::{AuraFs, Compression, Cred, FsError, NodeKind, RamDisk, Sphere, BLOCK};

const ALICE: Cred = Cred { uid: 1000, admin: false };

struct Dice(u64);
impl Dice {
    fn next(&mut self) -> u64 { self.0 ^= self.0 << 13; self.0 ^= self.0 >> 7; self.0 ^= self.0 << 17; self.0 }
    fn roll(&mut self, n: u64) -> u64 { self.next() % n }
}

fn dress(mut fs: AuraFs<RamDisk>) -> AuraFs<RamDisk> {
    fs.provision_dir("/home", 0, Sphere::System).unwrap();
    fs.provision_dir("/home/alice", 1000, Sphere::Private).unwrap();
    fs.provision_dir("/public", 0, Sphere::Public).unwrap();
    fs.commit().unwrap();
    fs
}
fn plain() -> AuraFs<RamDisk> { dress(AuraFs::format(RamDisk::new(1200), "t", 1, 7).unwrap()) }
fn sealed() -> AuraFs<RamDisk> {
    let mut fs = plain();
    fs.seal_by_block(&Cred::KERNEL).unwrap();
    fs.unlock(1000, [7; 32]);
    fs
}
/// Bytes that compress well, or not at all.
fn bytes(d: &mut Dice, n: usize) -> Vec<u8> {
    let dull = d.roll(2) == 0;
    (0..n).map(|i| if dull { (i / 100) as u8 } else { d.next() as u8 }).collect()
}

#[test]
fn a_held_file_stays_as_it_was() {
    type Make = fn() -> AuraFs<RamDisk>;
    let forms: [(&str, &str, Make); 5] = [
        ("plain", "/public", plain),
        ("sealed", "/home/alice", sealed),
        ("lz4", "/public", || dress(AuraFs::format_with_compression(RamDisk::new(1200), "t", 1, 7, Compression::Lz4).unwrap())),
        ("zstd", "/public", || dress(AuraFs::format_with_compression(RamDisk::new(1200), "t", 1, 7, Compression::Zstd).unwrap())),
        ("shared", "/public", || dress(AuraFs::format_shared(RamDisk::new(1200), "t", 1, 7, Compression::None).unwrap())),
    ];
    let mut full = 0;
    for (form, dir, make) in forms {
        let mut read = 0;
        for seed in 1..=4u64 {
            let (mut fs, mut d) = (make(), Dice(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15)));
            let who = if dir == "/public" { Cred::KERNEL } else { ALICE };
            let mut now: Vec<Option<Vec<u8>>> = vec![None; 6];
            let mut held: Vec<(u32, Vec<u8>)> = Vec::new();
            let steps = if cfg!(debug_assertions) { 150 } else { 700 } / if form == "zstd" { 5 } else { 1 }; // that one is slow to write
            for step in 0..steps {
                let i = d.roll(6) as usize;
                let path = format!("{dir}/f{i}");
                match d.roll(9) {
                    0..=2 => {
                        // Large files too, so that the volume fills up and freed blocks are wanted.
                        let n = match d.roll(4) { 0 => d.roll(50), 1 => d.roll(9000), 2 => d.roll(200_000), _ => d.roll(2_500_000) } as usize;
                        let new = bytes(&mut d, n);
                        if now[i].is_none() { fs.touch(&who, &path).unwrap(); now[i] = Some(Vec::new()); }
                        match fs.write_file(&who, &path, &new, false) { Ok(()) => now[i] = Some(new), Err(FsError::NoSpace) => full += 1, Err(e) => panic!("{form}: {e:?}") }
                    }
                    3 | 4 => if let Some(was) = &mut now[i] {
                        let n = d.roll(30_000) as usize;
                        let more = bytes(&mut d, n);
                        match fs.write_file(&who, &path, &more, true) { Ok(()) => was.extend(more), Err(FsError::NoSpace) => full += 1, Err(e) => panic!("{form}: {e:?}") }
                    }
                    5 => if now[i].is_some() { fs.remove(&who, &path).unwrap(); now[i] = None; }
                    6 => if let Some(was) = &now[i] {
                        if held.len() < 5 {
                            let (id, size) = fs.hold(&who, &path).unwrap();
                            assert_eq!(size, was.len() as u64);
                            held.push((id, was.clone()));
                        }
                    }
                    7 => if !held.is_empty() { let k = d.roll(held.len() as u64) as usize; fs.release(held.swap_remove(k).0); }
                    _ => {}
                }
                for (id, was) in &held {
                    let off = d.roll(was.len() as u64 + 20);
                    let len = match d.roll(3) { 0 => d.roll(20), 1 => d.roll(10_000), _ => d.roll(100_000) } as usize;
                    let got = fs.held_read(*id, off, len).unwrap();
                    let from = (off as usize).min(was.len());
                    assert!(got == was[from..(from + len).min(was.len())], "{form} seed {seed} step {step}: {len} bytes at {off} of {}", was.len());
                    read += got.len();
                }
            }
            for (id, was) in &held { assert!(fs.held_read(*id, 0, usize::MAX).unwrap() == *was); }
            for (i, was) in now.iter().enumerate() { if let Some(was) = was { assert!(fs.read_file(&who, &format!("{dir}/f{i}")).unwrap() == *was); } }
            assert_eq!(fs.check().unwrap().errors, Vec::<String>::new());
            for (id, _) in held { fs.release(id); }
            assert_eq!(fs.held(), (0, 0));
        }
        // Every form is really read (the slow one takes few steps).
        assert!(read > if cfg!(debug_assertions) { 64 << 10 } else { 1 << 20 }, "{form}: {read} bytes read");
    }
    assert!(full > 0, "no volume was ever full");
}

#[test]
fn only_what_is_asked_for_is_read() {
    // Counts the blocks read from the device.
    struct Count(RamDisk, std::rc::Rc<std::cell::Cell<usize>>);
    impl aurafs::BlockDevice for Count {
        fn block_count(&self) -> u64 { self.0.block_count() }
        fn read_block(&mut self, n: u64, buf: &mut [u8]) -> Result<(), FsError> { self.1.set(self.1.get() + 1); self.0.read_block(n, buf) }
        fn write_block(&mut self, n: u64, buf: &[u8]) -> Result<(), FsError> { self.0.write_block(n, buf) }
    }
    let mut fs = sealed();
    let body: Vec<u8> = (0..3_000_000u32).map(|i| (i / 7) as u8).collect();
    fs.provision_file("/home/alice/film", 1000, Sphere::Private, NodeKind::File, &body).unwrap();
    fs.commit().unwrap();
    let reads = std::rc::Rc::new(std::cell::Cell::new(0));
    let mut fs = AuraFs::mount(Count(fs.into_device(), reads.clone()), 2).unwrap();
    fs.unlock(1000, [7; 32]);
    reads.set(0);
    let (id, _) = fs.hold(&ALICE, "/home/alice/film").unwrap();
    assert!(fs.held_read(id, 2_000_000, 4096).unwrap() == body[2_000_000..2_004_096]);
    // Three folders on the way, the two blocks it lies in, and the one before.
    assert_eq!(reads.get(), 6);
}

#[test]
fn a_power_cut_leaves_nothing_behind() {
    let mut fs = sealed();
    let before = fs.usage().free_blocks;
    fs.touch(&ALICE, "/home/alice/f").unwrap();
    fs.write_file(&ALICE, "/home/alice/f", &[5; 100_000], false).unwrap();
    let (id, _) = fs.hold(&ALICE, "/home/alice/f").unwrap();
    fs.remove(&ALICE, "/home/alice/f").unwrap();
    assert_eq!(fs.held(), (1, 100_000u64.div_ceil(4056)));
    let mut cut = AuraFs::mount(RamDisk::from_bytes(fs.device_ref().data.clone()), 2).unwrap();
    assert!(cut.check().unwrap().errors.is_empty());
    assert_eq!((cut.usage().free_blocks, cut.held()), (before, (0, 0)));
    assert!(fs.held_read(id, 50_000, 10).unwrap() == [5; 10]);
    fs.release(id);
    assert_eq!(fs.held_read(id, 0, 1), Err(FsError::NotFound));
    assert_eq!(fs.held(), (0, 0));
}

#[test]
fn keys_and_destruction() {
    let mut fs = sealed();
    let body = vec![9u8; 60_000];
    for f in ["/home/alice/a", "/home/alice/b"] { fs.touch(&ALICE, f).unwrap(); fs.write_file(&ALICE, f, &body, false).unwrap(); }
    // Another key: what is held is read with the one it was written with.
    let (a, _) = fs.hold(&ALICE, "/home/alice/a").unwrap();
    fs.rekey_begin(1000, [8; 32]).unwrap();
    // (One that is opened now has the old key as well.)
    let (early, _) = fs.hold(&ALICE, "/home/alice/b").unwrap();
    assert_eq!(fs.rekey_rest(1000).unwrap(), (2, 0));
    fs.rekey_end(1000);
    assert!(fs.held_read(early, 100, 20_000).unwrap() == body[100..20_100]);
    fs.release(early);
    assert!(fs.held_read(a, 100, 20_000).unwrap() == body[100..20_100]);
    let (b, _) = fs.hold(&ALICE, "/home/alice/b").unwrap();
    assert!(fs.held_read(b, 100, 20_000).unwrap() == body[100..20_100]);
    // Shredded or scrubbed: gone for whoever has it open, too; other files stay.
    fs.shred(&ALICE, "/home/alice/b").unwrap();
    assert_eq!(fs.held_read(b, 0, 1), Err(FsError::NotFound));
    assert!(fs.held_read(a, 0, 1).is_ok());
    fs.scrub_free(&Cred::KERNEL).unwrap();
    assert_eq!(fs.held_read(a, 0, 1), Err(FsError::NotFound), "its blocks were free already");
    let (a, _) = fs.hold(&ALICE, "/home/alice/a").unwrap();
    fs.scrub_free(&Cred::KERNEL).unwrap();
    assert!(fs.held_read(a, 0, 1).is_ok());
    // Without the key there is nothing to read, and nothing to open.
    fs.lock(1000);
    assert_eq!(fs.held_read(a, 0, 1), Err(FsError::NotFound));
    assert_eq!(fs.hold(&ALICE, "/home/alice/a"), Err(FsError::Locked));
    assert_eq!(fs.hold(&Cred { uid: 1001, admin: false }, "/home/alice/a").unwrap_err(), fs.read_file(&Cred { uid: 1001, admin: false }, "/home/alice/a").unwrap_err());
    assert_eq!(fs.hold(&ALICE, "/home/alice"), Err(FsError::IsDir));
}

#[test]
fn what_is_kept_counts_towards_the_quota() {
    let mut fs = plain();
    fs.set_quota(&Cred::KERNEL, 1000, 60).unwrap();
    let mut open = Vec::new();
    let r = (0..10).try_for_each(|_| {
        fs.touch(&ALICE, "/home/alice/f")?;
        fs.write_file(&ALICE, "/home/alice/f", &[1; 20 * BLOCK], false)?;
        open.push(fs.hold(&ALICE, "/home/alice/f")?.0);
        fs.remove(&ALICE, "/home/alice/f")
    });
    assert_eq!((r, open.len()), (Err(FsError::Quota), 2));
    for id in open { fs.release(id); }
    fs.write_file(&ALICE, "/home/alice/f", &[1; 50 * BLOCK], false).unwrap();
}

#[test]
fn a_changed_block_is_noticed() {
    let mut fs = sealed();
    // No other block looks like these.
    let old: Vec<u8> = (0..40_000u32).map(|i| (i * 7 / 5) as u8).collect();
    fs.touch(&ALICE, "/home/alice/f").unwrap();
    fs.write_file(&ALICE, "/home/alice/f", &old, false).unwrap();
    let was = fs.device_ref().data.clone();
    let (id, _) = fs.hold(&ALICE, "/home/alice/f").unwrap();
    // Which blocks are its? Those that were free before it: found by breaking one after the other.
    let mut hit = Vec::new();
    for b in 0..was.len() / BLOCK {
        if was[b * BLOCK..(b + 1) * BLOCK].iter().all(|x| *x == 0) { continue; }
        fs.device().data[b * BLOCK + 2000] ^= 1;
        let bad: Vec<usize> = (0..10).filter(|i| fs.held_read(id, i * 4056 + 5, 50).is_err()).map(|i| i as usize).collect();
        fs.device().data[b * BLOCK + 2000] ^= 1;
        if !bad.is_empty() { assert_eq!(bad.len(), 1, "{bad:?}"); hit.push(b); }
    }
    assert_eq!(hit.len(), 10);
    // Two blocks exchanged, or one put where another belongs, do not open either.
    let (x, y) = (hit[2] * BLOCK, hit[5] * BLOCK);
    for i in 0..BLOCK { fs.device().data.swap(x + i, y + i); }
    assert!((0..10).filter(|i| fs.held_read(id, i * 4056 + 5, 50).is_err()).count() == 4, "both, and those behind them");
}
