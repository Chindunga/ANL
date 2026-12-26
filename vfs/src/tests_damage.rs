//! Damaged and hostile volumes of every format. A volume is walked once to see which sectors its own tables are in; then
//! bytes in those are changed at random, and everything a person can do with a volume is done with it. Whatever comes of
//! it, nothing may stop the driver, read without end, or take more memory than there is; and a volume that says it was
//! repaired is one that a check finds nothing wrong with.
//! `DAMAGE_RUNS=5000 DAMAGE_KIND=ext4 cargo test -p aurora-vfs damage` for longer.
use super::*;
use crate::tests::{have_tools, image};
use crate::tests_fs::{E2FSCK, ext_seed, pattern, run, sh, testdata, tmp, tools};
use alloc::collections::{BTreeMap, BTreeSet};
use core::cell::{Cell, RefCell};
extern crate std;
use std::eprintln;

/// Counts what each thread has of memory, so that a test can say that a driver took too much.
struct Counted;
std::thread_local! { static HAS: Cell<i64> = const { Cell::new(0) }; static MOST: Cell<i64> = const { Cell::new(0) }; }
fn count(n: i64) { let _ = HAS.try_with(|h| { h.set(h.get() + n); let _ = MOST.try_with(|m| m.set(m.get().max(h.get()))); }); }
/// The bytes that `f` had more than there were before, at most.
pub(crate) fn most<T>(f: impl FnOnce() -> T) -> (T, i64) {
    let before = HAS.get();
    MOST.set(before);
    let r = f();
    (r, MOST.get() - before)
}
unsafe impl std::alloc::GlobalAlloc for Counted {
    unsafe fn alloc(&self, l: std::alloc::Layout) -> *mut u8 { count(l.size() as i64); unsafe { std::alloc::System.alloc(l) } }
    unsafe fn alloc_zeroed(&self, l: std::alloc::Layout) -> *mut u8 { count(l.size() as i64); unsafe { std::alloc::System.alloc_zeroed(l) } }
    unsafe fn dealloc(&self, p: *mut u8, l: std::alloc::Layout) { count(-(l.size() as i64)); unsafe { std::alloc::System.dealloc(p, l) } }
    unsafe fn realloc(&self, p: *mut u8, l: std::alloc::Layout, n: usize) -> *mut u8 { /* Both are there while it is copied. */ count(n as i64); count(-(l.size() as i64)); unsafe { std::alloc::System.realloc(p, l, n) } }
}
#[global_allocator]
static COUNTED: Counted = Counted;
/// More than any of these volumes, of a few MiB each, may need.
const MEMORY: i64 = 128 << 20;

/// A disk that remembers what was read of it, and ends the test if that goes on for ever. (A folder that a damaged number
/// makes as large as the volume is read whole for each file in it: 9 million sectors in all, in the worst case seen.)
#[derive(Clone)]
struct Watched { data: Rc<RefCell<Vec<u8>>>, seen: Rc<RefCell<BTreeSet<u64>>>, left: Rc<Cell<u64>>, most: i64 }
impl Watched {
    fn new(data: Vec<u8>) -> Watched { Watched { data: Rc::new(RefCell::new(data)), seen: Rc::default(), left: Rc::new(Cell::new(16_000_000)), most: HAS.get() + MEMORY } }
}
impl Sectors for Watched {
    fn sector_count(&self) -> u64 { (self.data.borrow().len() / SECTOR) as u64 }
    fn read_sectors(&mut self, lba: u64, b: &mut [u8]) -> Result<()> {
        let (o, n) = (lba as usize * SECTOR, (b.len() / SECTOR) as u64);
        let data = self.data.borrow();
        b.copy_from_slice(data.get(o..o + b.len()).ok_or(FsError::Io)?);
        assert!(self.left.get() >= n, "it reads without end");
        assert!(HAS.get() < self.most, "it takes memory without end");
        self.left.set(self.left.get() - n);
        if n <= 64 { self.seen.borrow_mut().extend(lba..lba + n); }
        Ok(())
    }
    fn write_sectors(&mut self, lba: u64, b: &[u8]) -> Result<()> {
        let o = lba as usize * SECTOR;
        self.data.borrow_mut().get_mut(o..o + b.len()).ok_or(FsError::Io)?.copy_from_slice(b);
        Ok(())
    }
}

/// Every file and folder, up to a number. `read`: what is in them too.
fn look(v: &mut dyn Volume, read: bool) -> usize {
    let (mut todo, mut seen) = (vec![String::from("/")], 0);
    while let Some(dir) = todo.pop() {
        for e in v.list(&dir).unwrap_or_default() {
            seen += 1;
            if seen > 600 { return seen; }
            let p = if dir == "/" { format!("/{}", e.name) } else { format!("{}/{}", dir, e.name) };
            let size = v.stat(&p).map(|e| e.size);
            if e.dir { if p.matches('/').count() < 8 { todo.push(p); } } else if read {
                if size.is_ok_and(|s| s <= 4 << 20) { let _ = v.read(&p); }
                if let Ok((id, size)) = v.hold(&p) { for off in [0, size / 2, size.saturating_sub(5000)] { let _ = v.held_read(id, off, 300_000); } v.release(id); }
            }
        }
    }
    seen
}
/// `judge`: a program that says whether a volume is as it should be, and the disk, for after a repair.
fn use_it(v: &mut dyn Volume, d: &Watched, judge: Option<&str>) {
    let _ = (v.label(), v.serial(), v.capacity());
    look(v, true);
    let _ = v.check();
    if v.read_only() { mended(v, d, judge); return; }
    let _ = v.make_dir("/new");
    let _ = v.write("/new/a", &pattern(30_000, 3), false);
    let _ = v.write("/new/a", b"more", true);
    let _ = v.rename("/new/a", "/b");
    if let Ok(id) = v.begin("/b", 90_000) {
        let _ = v.put(id, &pattern(90_000, 7));
        let _ = v.write("/new/c", b"meanwhile", false);
        if v.finish(id, "/b").is_ok() { assert_eq!(v.read("/b"), Ok(pattern(90_000, 7))); }
    }
    for e in v.list("/").unwrap_or_default().into_iter().take(6) {
        let p = format!("/{}", e.name);
        if e.dir { let _ = v.write(&format!("{p}/more"), b"x", false); let _ = v.rename(&p, "/moved"); let _ = v.rename("/moved", &p); }
        else { let _ = v.write(&p, b"other", false); let _ = v.remove(&p); }
    }
    let _ = v.sync();
    mended(v, d, judge);
}
fn mended(v: &mut dyn Volume, d: &Watched, judge: Option<&str>) {
    let told = v.check();
    if let Ok(fixed) = v.repair() {
        if fixed.iter().any(|l| l.starts_with("NOT REPAIRED")) { return; }
        let left = v.check();
        assert!(left.as_ref().is_ok_and(|l| l.is_empty()), "repaired: {fixed:?}\nand then: {left:?}");
        assert_eq!(v.repair(), Ok(Vec::new()), "repaired: {fixed:?}\nand then again");
        assert!(judge.is_none() || told.as_ref().is_ok_and(|t| t.len() == fixed.len()), "a check: {told:?}\nrepaired: {fixed:?}");
        let judged = |v: &mut dyn Volume, when: &str| {
            let _ = v.sync();
            let Some(judge) = judge else { return };
            static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
            let p = tmp(&format!("judged-{}.img", NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
            std::fs::write(&p, &*d.data.borrow()).unwrap();
            let (ok, out) = run(&format!("{judge} {p}"));
            let _ = std::fs::remove_file(&p);
            assert!(ok, "{when}: {out}\nrepaired: {fixed:#?}");
        };
        judged(v, "after the repair");
        look(v, true);
        if v.read_only() { return; }
        let _ = (v.write("/after.txt", &pattern(9000, 5), false), v.make_dir("/after"), v.write("/after/more", b"more", false), v.remove("/after.txt"));
        judged(v, "used after the repair");
    }
}

/// `mend` puts checksums right after the damage, as whoever makes a volume on purpose would.
/// Returns whether all went well.
#[must_use]
fn damage(kind: &str, name: &str, good: Vec<u8>, mend: fn(&mut [u8], &[u8]), judge: Option<&str>) -> bool {
    if std::env::var("DAMAGE_KIND").is_ok_and(|k| !name.starts_with(&k)) { return true; }
    let runs: u32 = std::env::var("DAMAGE_RUNS").ok().and_then(|n| n.parse().ok()).unwrap_or(60);
    let open = |d: &Watched, ro| open_volumes(d.clone(), kind, ro, &mut Vec::new());
    let d = Watched::new(good.clone());
    let mut files = 0;
    for mut v in open(&d, true).unwrap() { files += look(&mut *v, false); assert_eq!(v.check().unwrap(), Vec::<String>::new(), "{name}"); }
    assert!(files > 3, "{name}: {files} files");
    let tables: Vec<u64> = d.seen.borrow().iter().copied().collect();
    let mut found: BTreeMap<String, (u32, u32)> = BTreeMap::new();
    let only = std::env::var("DAMAGE_SEED").ok().and_then(|n| n.parse().ok());
    let from: u32 = std::env::var("DAMAGE_FROM").ok().and_then(|n| n.parse().ok()).unwrap_or(1);
    for seed in from..from + runs {
        if only.is_some_and(|o: u32| o != seed) { continue; }
        let mut x = seed.wrapping_mul(0x9E37_79B9) | 1;
        let mut dice = |n: usize| { x ^= x << 13; x ^= x >> 17; x ^= x << 5; x as usize % n };
        let mut bytes = good.clone();
        for _ in 0..1 + dice(10) {
            let at = tables[dice(tables.len())] as usize * SECTOR + dice(SECTOR);
            // Most of a sector is empty: rather change what says something.
            let at = (at..at + 64).find(|&a| bytes.get(a).is_some_and(|&b| b != 0)).unwrap_or(at).min(bytes.len() - 8);
            match dice(6) {
                0 => bytes[at] = 0,
                1 => bytes[at] = 0xFF,
                2 => bytes[at] ^= 1 << dice(8),
                3 => { let to = at & !1; bytes[to..to + 2].copy_from_slice(&(dice(0x10000) as u16).to_le_bytes()); }
                4 => { let to = at & !3; bytes[to..to + 4].copy_from_slice(&[0xFF, 0xFF, 0xFF, dice(256) as u8]); }
                _ => { let from = tables[dice(tables.len())] as usize * SECTOR; let to = at / SECTOR * SECTOR; let n = [4, 32, SECTOR][dice(3)]; bytes.copy_within(from..from + n, to); }
            }
        }
        mend(&mut bytes, &good);
        let start = std::time::Instant::now();
        // One that never comes back without reading anything ends the tests; so does one that needs all memory at once.
        let (done, ended) = std::sync::mpsc::channel::<()>();
        let what = format!("{name}: seed {seed}");
        std::thread::spawn(move || if ended.recv_timeout(std::time::Duration::from_secs(60)) == Err(std::sync::mpsc::RecvTimeoutError::Timeout) { let _ = std::io::Write::write_all(&mut std::io::stderr(), format!("{what}: it does not come back\n").as_bytes()); std::process::abort(); });
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let d = Watched::new(bytes);
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
            for mut v in open(&d, false).unwrap_or_default() { v.set_clock(now, 60); if seed % 2 == 0 { mended(&mut *v, &d, judge); } else { use_it(&mut *v, &d, judge); } }
        }));
        drop(done);
        let took = start.elapsed().as_secs();
        let why = match r {
            Ok(()) if took < 20 => continue,
            Ok(()) => format!("{took} s"),
            Err(e) => e.downcast_ref::<String>().cloned().or(e.downcast_ref::<&str>().map(|s| String::from(*s))).unwrap_or_default(),
        };
        let e = found.entry(why.chars().filter(|c| !c.is_ascii_digit()).take(120).collect()).or_insert((seed, 0));
        e.1 += 1;
    }
    for (why, (seed, n)) in &found { eprintln!("{name}: {n} time(s), first with seed {seed}: {why}"); }
    found.is_empty()
}
fn as_it_is(_: &mut [u8], _: &[u8]) {}

#[test]
fn damage_to_fat() {
    if !have_tools() { return; }
    let mut good = true;
    for (bits, mib) in [(12, 1), (16, 9), (32, 34)] {
        let p = image(&format!("damage{bits}.img"), mib, bits);
        let mut v = fat::Fat::mount(MemDisk(std::fs::read(&p).unwrap()), false).unwrap();
        v.make_dir("/more").unwrap();
        for i in 0..40 { v.write(&format!("/more/a file with a long name {i}.txt"), &pattern(100 * i, 3), false).unwrap(); }
        v.sync().unwrap();
        good &= damage(&format!("FAT{bits}"), &format!("FAT{bits}"), v.into_device().0, as_it_is, None);
        let _ = std::fs::remove_file(&p);
    }
    assert!(good, "see above");
}

#[test]
fn damage_to_exfat() {
    if !tools(&["mkfs.exfat"]) { return; }
    let p = tmp("damage-exfat.img");
    sh(&format!("rm -f {p}; truncate -s 4M {p} && mkfs.exfat {p} >/dev/null"));
    let d = Shared::new(MemDisk(std::fs::read(&p).unwrap()));
    let mut v = exfat::ExFat::mount(d.clone(), false).unwrap();
    v.make_dir("/more").unwrap();
    for i in 0..60 { v.write(&format!("/more/a file with a long name {i}.txt"), &pattern(100 * i as usize, 3), false).unwrap(); }
    v.sync().unwrap();
    let bytes = d.0.borrow().0.clone();
    assert!(damage("exFAT", "exFAT", bytes, as_it_is, None), "see above");
    let _ = std::fs::remove_file(&p);
}

#[test]
fn damage_to_ext() {
    if !tools(&["mkfs.ext4", "mkfs.ext3", "mkfs.ext2"]) { return; }
    let (src, mut good) = (ext_seed("damage"), true);
    // One with several groups, and so with copies of the superblock and of the list of groups.
    for (kind, name, mib, opts) in [("ext4", "ext4-plain", 6, "-b 1024 -O metadata_csum -N 512"), ("ext4", "ext4-no-sums", 6, "-b 1024 -O ^metadata_csum,^uninit_bg -N 512"),
        ("ext4", "ext4-groups", 26, "-b 1024 -O metadata_csum,64bit"), ("ext4", "ext4-old-sums", 26, "-b 1024 -O ^metadata_csum,uninit_bg,^flex_bg,^64bit -I 128 -N 1024"),
        ("ext4", "ext4-orphans", 9, "-b 2048 -O metadata_csum,orphan_file"), ("ext4", "ext4-wide", 12, "-b 4096 -O metadata_csum,^resize_inode"),
        ("ext3", "ext3", 6, "-b 1024 -N 512"), ("ext2", "ext2", 6, "-b 1024 -N 512")] {
        let p = tmp(&format!("damage-{name}.img"));
        sh(&format!("rm -f {p}; truncate -s {mib}M {p} && mkfs.{kind} -q -F {opts} {} -d {src} {p}", match (kind, name) { ("ext2", _) => "", (_, "ext4-wide") => "-J size=4", (_, "ext4-orphans") => "-J size=2", _ => "-J size=1" }));
        good &= damage(kind, name, std::fs::read(&p).unwrap(), as_it_is, Some(E2FSCK));
        let _ = std::fs::remove_file(&p);
    }
    let _ = std::fs::remove_dir_all(&src);
    assert!(good, "see above");
}

/// The volume of a disk image that has a partition table, or all of it.
fn volume(name: &str) -> Vec<u8> {
    let bytes = std::fs::read(testdata(name)).unwrap();
    let parts = part::scan(&mut MemDisk(bytes.clone()));
    parts.first().map_or(bytes.clone(), |p| bytes[p.start as usize * SECTOR..(p.start + p.count) as usize * SECTOR].to_vec())
}

#[test]
fn damage_to_formats_that_are_read() {
    if !tools(&["gunzip"]) { return; }
    let mut good = damage("NTFS", "NTFS", volume("ntfs"), as_it_is, None);
    good &= damage("ISO 9660", "ISO", volume("iso9660"), as_it_is, None);
    good &= damage("APFS", "APFS", volume("apfs"), |bytes, good| {
        for (b, g) in bytes.chunks_exact_mut(4096).zip(good.chunks_exact(4096)) {
            if b != g && g[..8] == apfs::fletcher64(g).to_le_bytes() { let sum = apfs::fletcher64(b); b[..8].copy_from_slice(&sum.to_le_bytes()); }
        }
    }, None);
    assert!(good, "see above");
}

#[test]
fn damage_to_aurafs() {
    let mut fs = AuraFs::format(aurafs::RamDisk::new(1024), "disk", 1, 1).unwrap();
    fs.provision_dir("/home", ADMIN_UID, Sphere::System).unwrap();
    fs.provision_dir("/home/files", ADMIN_UID, Sphere::Public).unwrap();
    for i in 0..60 { fs.write_file(&Cred::KERNEL, &format!("/home/files/a file with a long name {i}.txt"), &pattern(200 * i as usize, 3), false).unwrap(); }
    assert!(damage("AuraFS", "AuraFS", fs.into_device().into_bytes(), as_it_is, None), "see above");
}
