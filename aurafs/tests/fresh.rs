//! Files written in parts: nothing of them shows until they are complete, whatever else happens meanwhile, and what they
//! need of memory does not depend on their length.
use aurafs::{AuraFs, BlockDevice, Compression, Cred, FsError, Keys, RamDisk, Sphere, BLOCK, WHOLE_MAX};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

const ALICE: Cred = Cred { uid: 1000, admin: false };
const BOB: Cred = Cred { uid: 1001, admin: false };
const K: Cred = Cred::KERNEL;

// ---- how much memory this thread has, and had at most
thread_local! { static NOW: Cell<isize> = const { Cell::new(0) }; static MOST: Cell<isize> = const { Cell::new(0) }; }
struct Counted;
#[global_allocator]
static ALLOC: Counted = Counted;
fn count(n: isize) { let _ = NOW.try_with(|c| { c.set(c.get() + n); let _ = MOST.try_with(|m| m.set(m.get().max(c.get()))); }); }
// SAFETY: every call goes to the system's allocator as it came.
unsafe impl GlobalAlloc for Counted {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 { count(l.size() as isize); unsafe { System.alloc(l) } }
    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 { count(l.size() as isize); unsafe { System.alloc_zeroed(l) } }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) { count(-(l.size() as isize)); unsafe { System.dealloc(p, l) } }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
        // Both are there while it is copied.
        count(n as isize); count(-(l.size() as isize));
        unsafe { System.realloc(p, l, n) }
    }
}
/// The bytes that `f` had more than there were before, at most.
fn most<T>(f: impl FnOnce() -> T) -> (T, usize) {
    let before = NOW.with(Cell::get);
    MOST.with(|m| m.set(before));
    let r = f();
    (r, (MOST.with(Cell::get) - before) as usize)
}

struct Dice(u64);
impl Dice {
    fn next(&mut self) -> u64 { self.0 ^= self.0 << 13; self.0 ^= self.0 >> 7; self.0 ^= self.0 << 17; self.0 }
    fn roll(&mut self, n: u64) -> u64 { self.next() % n }
    fn bytes(&mut self, n: usize) -> Vec<u8> { let s = self.next(); (0..n).map(|i| (s as usize + i * 7 + i / 251) as u8).collect() }
}

fn dress<D: BlockDevice>(mut fs: AuraFs<D>) -> AuraFs<D> {
    fs.provision_dir("/home", 0, Sphere::System).unwrap();
    fs.provision_dir("/home/alice", 1000, Sphere::Private).unwrap();
    fs.provision_dir("/home/bob", 1001, Sphere::Private).unwrap();
    fs.provision_dir("/public", 0, Sphere::Public).unwrap();
    fs.upgrade(&K).unwrap();
    fs.unlock(1000, [7; 32]);
    fs.unlock(1001, [8; 32]);
    fs
}
fn volume(blocks: usize) -> AuraFs<RamDisk> { dress(AuraFs::format(RamDisk::new(blocks), "t", 1, 7).unwrap()) }

fn put_all<D: BlockDevice>(fs: &mut AuraFs<D>, c: &Cred, path: &str, body: &[u8], part: usize) -> Result<(), FsError> {
    let id = fs.begin(c, path, 0)?;
    for p in body.chunks(part) { fs.put(id, p)?; }
    fs.finish(c, id, path)
}
#[test]
fn of_every_length_and_in_every_part() {
    let mut fs = volume(1500);
    let mut d = Dice(0x9E37_79B9);
    let free = fs.usage().free_blocks;
    for path in ["/public/f", "/home/alice/f"] {
        for size in [0, 1, 4055, 4056, 4057, 4095, 4096, 4097, 8111, 8112, 8113, 8192, 40_960, 40_561, 1_000_000] {
            for part in [1usize, 4056, 4096, 5000, 1 << 20] {
                if part == 1 && size > 9000 { continue; }
                let body = d.bytes(size);
                put_all(&mut fs, &ALICE, path, &body, part).unwrap();
                assert!(fs.read_file(&ALICE, path).unwrap() == body && fs.stat(&ALICE, path).unwrap().size == size as u64, "{path} {size} {part}");
                // An append goes on where it ends.
                fs.write_file(&ALICE, path, b"and more", true).unwrap();
                assert!(fs.read_file(&ALICE, path).unwrap() == [&body[..], b"and more"].concat(), "{path} {size} {part}");
            }
        }
        assert!(fs.check().unwrap().errors.is_empty());
        fs.remove(&ALICE, path).unwrap();
    }
    assert!(fs.read_raw(&K, "/home/alice").is_ok());
    assert_eq!((fs.usage().free_blocks, fs.being_written()), (free, 0));
}

/// A new version is not seen before it is complete, and is then what was written, whatever became of the file meanwhile.
#[test]
fn random_changes_meanwhile() {
    let runs = std::env::var("FRESH_RUNS").ok().and_then(|n| n.parse().ok()).unwrap_or(if cfg!(debug_assertions) { 12u64 } else { 60 });
    for seed in 1..=runs {
        let mut d = Dice(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let mut fs = volume(900);
        // What each file holds; and what is being written: who, for which file, and what so far.
        let mut now: Vec<Option<Vec<u8>>> = vec![None; 4];
        let mut coming: Vec<(u32, usize, Vec<u8>)> = Vec::new();
        let (mut keys, mut nr) = (Keys::from([7; 32]), 7);
        for step in 0..400 {
            let at = format!("seed {seed} step {step}");
            let i = d.roll(4) as usize;
            // The first two are private and sealed, the others public.
            let path = |i: usize| format!("{}/f{i}", if i < 2 { "/home/alice" } else { "/public" });
            let p = path(i);
            match d.roll(12) {
                0 | 1 => { let id = fs.begin(&ALICE, &p, 0).expect(&at); coming.push((id, i, Vec::new())); }
                2..=5 => if !coming.is_empty() {
                    let k = d.roll(coming.len() as u64) as usize;
                    let most = if d.roll(3) == 0 { 300_000 } else { 9000 };
                    let n = d.roll(most) as usize;
                    let b = d.bytes(n);
                    match fs.put(coming[k].0, &b) {
                        Ok(()) => coming[k].2.extend_from_slice(&b),
                        Err(FsError::NoSpace) => { let c = coming.remove(k); assert_eq!(fs.put(c.0, b"x"), Err(FsError::NotFound), "{at}"); }
                        Err(e) => panic!("{at}: {e:?}"),
                    }
                }
                6 | 7 => if !coming.is_empty() {
                    let k = d.roll(coming.len() as u64) as usize;
                    let c = coming.remove(k);
                    // It may as well become another file than it was begun for.
                    let i = if d.roll(4) == 0 { d.roll(4) as usize } else { c.1 };
                    match fs.finish(&ALICE, c.0, &path(i)) { Ok(()) => now[i] = Some(c.2), Err(FsError::NoSpace) => {} Err(e) => panic!("{at}: {e:?}") }
                }
                8 => if now[i].take().is_some() { fs.remove(&ALICE, &p).expect(&at); }
                9 => {
                    let n = d.roll(20_000) as usize;
                    let b = d.bytes(n);
                    let more = d.roll(2) == 0;
                    match fs.write_file(&ALICE, &p, &b, more) {
                        Ok(()) => { let f = now[i].get_or_insert_default(); if !more { f.clear(); } f.extend_from_slice(&b); }
                        // (A new one is empty then, or is not there.)
                        Err(FsError::NoSpace) => { if now[i].is_none() { let _ = fs.remove(&ALICE, &p); } }
                        Err(e) => panic!("{at}: {e:?}"),
                    }
                }
                10 => {
                    let j = d.roll(4) as usize;
                    if i != j && now[i].is_some() && now[j].is_none() {
                        match fs.rename(&ALICE, &p, &path(j)) { Ok(()) => now[j] = now[i].take(), Err(FsError::NoSpace) => {} Err(e) => panic!("{at}: {e:?}") }
                    }
                }
                _ => match d.roll(3) {
                    0 => if !coming.is_empty() { let k = d.roll(coming.len() as u64) as usize; fs.abandon(coming.remove(k).0); }
                    1 => {
                        // The key changes; not always for all files at once, and the disk may be too full.
                        if keys.before.is_none() {
                            nr += 1;
                            // (It does not begin when a second version of the longest file has no room.)
                            match fs.rekey_begin(1000, [nr; 32]) { Ok(_) => keys = Keys { now: [nr; 32], before: Some(keys.now) }, Err(FsError::NoSpace) => {} Err(e) => panic!("{at}: {e:?}") }
                        }
                        if d.roll(2) == 0 && fs.rekey_rest(1000).expect(&at).1 == 0 { fs.rekey_end(1000); keys.before = None; }
                        assert_eq!(fs.key_of(1000), Some(keys), "{at}");
                    }
                    _ => {
                        // Everything being written is gone after a restart, and has left nothing behind.
                        fs = AuraFs::mount(fs.into_device(), 9).expect(&at);
                        fs.unlock(1000, keys);
                        fs.unlock(1001, [8; 32]);
                        coming.clear();
                    }
                },
            }
            if step % 20 == 0 { let r = fs.check().unwrap(); assert!(r.errors.is_empty(), "{at}: {:?}", r.errors); }
            for (i, f) in now.iter().enumerate() {
                match f { Some(f) => assert!(fs.read_file(&ALICE, &path(i)).expect(&at) == *f, "{at}: file {i}"), None => assert!(!fs.exists(&ALICE, &path(i)), "{at}: file {i}") }
            }
        }
        for c in coming { fs.abandon(c.0); }
        assert!(fs.check().unwrap().errors.is_empty());
    }
}

#[test]
fn whose_it_is_and_who_may() {
    let mut fs = volume(900);
    assert_eq!(fs.begin(&BOB, "/home/alice/x", 0), Err(FsError::Denied));
    assert_eq!(fs.begin(&ALICE, "/nowhere/x", 0), Err(FsError::NotFound));
    assert_eq!(fs.begin(&ALICE, "/home/alice", 0), Err(FsError::IsDir));
    fs.write_file(&BOB, "/public/his", b"bob's", false).unwrap();
    assert_eq!(fs.begin(&ALICE, "/public/his", 0), Err(FsError::Denied));
    // Two at once, of files that are not there yet, and one that somebody else made meanwhile.
    let (a, b) = (fs.begin(&ALICE, "/public/a", 0).unwrap(), fs.begin(&BOB, "/public/a", 0).unwrap());
    fs.put(a, b"alice's").unwrap();
    fs.put(b, b"bob's").unwrap();
    assert!(!fs.exists(&K, "/public/a"));
    fs.finish(&BOB, b, "/public/a").unwrap();
    assert_eq!(fs.finish(&ALICE, a, "/public/a"), Err(FsError::Denied));
    assert_eq!((fs.read_file(&ALICE, "/public/a").unwrap(), fs.being_written()), (b"bob's".to_vec(), 0));
    // The key goes: so does what is written with it, and nothing can be begun.
    let a = fs.begin(&ALICE, "/home/alice/x", 0).unwrap();
    fs.put(a, b"secret").unwrap();
    fs.lock(1000);
    assert_eq!((fs.put(a, b"more"), fs.begin(&ALICE, "/home/alice/x", 0)), (Err(FsError::NotFound), Err(FsError::Locked)));
    // A quota counts what is on its way, of all that is.
    fs.set_quota(&K, 1001, fs.owner_usage(1001) + 20).unwrap();
    let (a, b) = (fs.begin(&BOB, "/public/one", 0).unwrap(), fs.begin(&BOB, "/public/two", 0).unwrap());
    fs.put(a, &[1; 12 * BLOCK]).unwrap();
    assert_eq!(fs.put(b, &[2; 12 * BLOCK]), Err(FsError::Quota));
    assert_eq!(fs.begin(&BOB, "/public/two", 12 * BLOCK as u64), Err(FsError::Quota));
    fs.finish(&BOB, a, "/public/one").unwrap();
    // What there is no room for is refused at once, if it is known how long it will be.
    assert_eq!(fs.begin(&K, "/public/big", 1 << 40), Err(FsError::NoSpace));
    // On a volume that keeps snapshots, only whole.
    let mut v4 = AuraFs::format_shared(RamDisk::new(900), "t", 1, 7, Compression::None).unwrap();
    assert_eq!(v4.begin(&K, "/x", 0), Err(FsError::Unsupported));
}

/// Power fails at the write that uses the budget up.
struct Cut { disk: RamDisk, budget: usize }
impl BlockDevice for Cut {
    fn block_count(&self) -> u64 { self.disk.block_count() }
    fn read_block(&mut self, n: u64, b: &mut [u8]) -> Result<(), FsError> { self.disk.read_block(n, b) }
    fn write_block(&mut self, n: u64, b: &[u8]) -> Result<(), FsError> {
        if self.budget == 0 { return Err(FsError::Io); }
        self.budget -= 1;
        self.disk.write_block(n, b)
    }
}

#[test]
fn a_power_cut_leaves_the_old_or_the_new_one() {
    let mut d = Dice(77);
    let (old, new) = (d.bytes(50_000), d.bytes(90_000));
    let open = |disk, budget| { let mut fs = AuraFs::mount(Cut { disk, budget }, 5)?; fs.unlock(1000, [7; 32]); Ok::<_, FsError>(fs) };
    for path in ["/home/alice/f", "/public/f"] {
        for there in [false, true] {
            let mut fs = volume(600);
            if there { fs.write_file(&ALICE, path, &old, false).unwrap(); }
            let disk = fs.into_device().into_bytes();
            let run = |budget| {
                let mut fs = match open(RamDisk::from_bytes(disk.clone()), budget) { Ok(fs) => fs, Err(_) => return (RamDisk::from_bytes(disk.clone()), false) };
                let done = put_all(&mut fs, &ALICE, path, &new, 30_000).is_ok();
                (fs.into_device().disk, done)
            };
            let (mut seen, mut cut) = ([0, 0], 0);
            loop {
                let (after, done) = run(cut);
                let mut fs = open(after, usize::MAX).unwrap();
                let got = fs.read_file(&ALICE, path);
                let is_new = got.as_deref() == Ok(&new[..]);
                assert!(is_new || !done && if there { got.as_deref() == Ok(&old[..]) } else { got == Err(FsError::NotFound) }, "{path}, cut at {cut}");
                assert!(fs.check().unwrap().errors.is_empty(), "{path}, cut at {cut}: {:?}", fs.check().unwrap().errors);
                seen[is_new as usize] += 1;
                if done { break; }
                cut += 1;
            }
            assert!(seen[0] > 20 && seen[1] > 1, "{seen:?}");
        }
    }
}

/// A file twice as long as what is read as a whole goes through everything that is done to files.
#[test]
fn a_long_file_takes_little_memory() {
    const LONG: usize = 2 * WHOLE_MAX as usize + 12_345;
    const LITTLE: usize = 6 << 20;
    let mut fs = volume(60_000);
    let part: Vec<u8> = Dice(5).bytes(1 << 20);
    // Every part begins with its number.
    let same = |fs: &mut AuraFs<RamDisk>, c: &Cred, path: &str, tail: &[u8]| {
        let (id, size) = fs.hold(c, path).unwrap();
        assert_eq!(size, (LONG + tail.len()) as u64);
        for i in 0..LONG.div_ceil(part.len()) {
            let b = fs.held_read(id, (i * part.len()) as u64, part.len().min(LONG - i * part.len())).unwrap();
            assert!(b[..4] == (i as u32).to_le_bytes() && b[4..] == part[4..b.len()], "{path}: part {i}");
        }
        assert_eq!(fs.held_read(id, LONG as u64, 100).unwrap(), tail);
        fs.release(id);
    };
    let step = |fs: &mut AuraFs<RamDisk>, what: &str, f: &mut dyn FnMut(&mut AuraFs<RamDisk>) -> Result<(), FsError>| {
        let (r, used) = most(|| f(fs));
        assert_eq!(r, Ok(()), "{what}");
        assert!(used < LITTLE, "{what}: {} KiB", used / 1024);
    };
    let sealed = |fs: &mut AuraFs<RamDisk>, p: &str| { let (id, _) = fs.hold(&K, p).unwrap(); fs.release(id); fs.crypto_stats().encrypted };
    step(&mut fs, "write", &mut |fs| {
        let id = fs.begin(&ALICE, "/home/alice/long", LONG as u64)?;
        let mut p = part.clone();
        for i in 0..LONG.div_ceil(p.len()) { p[..4].copy_from_slice(&(i as u32).to_le_bytes()); fs.put(id, &p[..part.len().min(LONG - i * part.len())])?; }
        fs.finish(&ALICE, id, "/home/alice/long")
    });
    same(&mut fs, &ALICE, "/home/alice/long", b"");
    assert_eq!(sealed(&mut fs, "/home/alice/long"), 1);
    assert_eq!(fs.stat(&ALICE, "/home/alice/long").unwrap().extents, 1);
    // As a whole it cannot be read, but that is all that happens.
    let (r, used) = most(|| fs.read_file(&ALICE, "/home/alice/long"));
    assert!(r == Err(FsError::TooLarge) && used < LITTLE);
    step(&mut fs, "append", &mut |fs| fs.write_file(&ALICE, "/home/alice/long", b"the end", true));
    step(&mut fs, "copy", &mut |fs| fs.copy(&ALICE, "/home/alice/long", "/home/alice/copy"));
    same(&mut fs, &ALICE, "/home/alice/copy", b"the end");
    fs.remove(&ALICE, "/home/alice/copy").unwrap();
    step(&mut fs, "new key", &mut |fs| { fs.rekey_begin(1000, [9; 32])?; assert_eq!(fs.rekey_rest(1000)?, (1, 0)); fs.rekey_end(1000); Ok(()) });
    same(&mut fs, &ALICE, "/home/alice/long", b"the end");
    step(&mut fs, "publish", &mut |fs| fs.rename(&ALICE, "/home/alice/long", "/public/long"));
    assert_eq!(sealed(&mut fs, "/public/long"), 0);
    same(&mut fs, &BOB, "/public/long", b"the end");
    step(&mut fs, "make private", &mut |fs| fs.set_sphere(&ALICE, "/public/long", Sphere::Private));
    assert_eq!(sealed(&mut fs, "/public/long"), 1);
    step(&mut fs, "give", &mut |fs| fs.give(&K, "/public/long", 1001));
    same(&mut fs, &BOB, "/public/long", b"the end");
    // One that is not sealed although it should be is at its owner's sign-in.
    step(&mut fs, "publish again", &mut |fs| fs.set_sphere(&BOB, "/public/long", Sphere::Public));
    let mut fs = AuraFs::mount(fs.into_device(), 3).unwrap();
    fs.set_sphere(&K, "/public/long", Sphere::Private).unwrap();
    fs.unlock(1001, [8; 32]);
    step(&mut fs, "encrypt at sign-in", &mut |fs| fs.encrypt_owned(1001).map(|n| assert_eq!(n, 1)));
    same(&mut fs, &BOB, "/public/long", b"the end");
    step(&mut fs, "check", &mut |fs| fs.check().map(|r| assert!(r.errors.is_empty(), "{:?}", r.errors)));
    let whole = Dice(6).bytes(WHOLE_MAX as usize);
    step(&mut fs, "write as a whole", &mut |fs| fs.write_file(&BOB, "/home/bob/whole", &whole, false));
    step(&mut fs, "append as much", &mut |fs| fs.write_file(&BOB, "/home/bob/whole", &whole, true));
    let (id, size) = fs.hold(&BOB, "/home/bob/whole").unwrap();
    assert!(size == 2 * WHOLE_MAX && fs.held_read(id, WHOLE_MAX - 9, 20).unwrap() == [&whole[whole.len() - 9..], &whole[..11]].concat());
}
