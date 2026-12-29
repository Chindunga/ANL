//! What is in files has sums: faults of the disk are noticed, one wrong bit is put right, and older volumes get them.
extern crate std;
use crate::*;
use std::format;

const ALICE: Cred = Cred { uid: 1000, admin: false };
const K: Cred = Cred::KERNEL;
const KEY: [u8; 32] = [7; 32];

/// A disk that loses all writes after so many.
#[derive(Clone)]
struct Cut { ram: RamDisk, left: usize }
impl BlockDevice for Cut {
    fn block_count(&self) -> u64 { self.ram.block_count() }
    fn read_block(&mut self, n: u64, b: &mut [u8]) -> Result<()> { self.ram.read_block(n, b) }
    fn write_block(&mut self, n: u64, b: &[u8]) -> Result<()> { if self.left == 0 { return Ok(()); } self.left -= 1; self.ram.write_block(n, b) }
}

fn body(id: usize, len: usize) -> Vec<u8> { (0..len).map(|i| (i.wrapping_mul(31) + i / 256 + id * 7) as u8).collect() }
/// Dull enough to be packed.
fn dull(id: usize, len: usize) -> Vec<u8> { (0..len).map(|i| (i / 700 + id) as u8).collect() }
fn volume(version: u32, c: Compression, blocks: usize) -> AuraFs<Cut> {
    let mut fs = AuraFs::format_version(Cut { ram: RamDisk::new(blocks), left: usize::MAX }, "t", 1, 7, c, version).unwrap();
    for (p, owner, s) in [("/home", 0, Sphere::System), ("/home/alice", 1000, Sphere::Private), ("/public", 0, Sphere::Public)] { fs.provision_dir(p, owner, s).unwrap(); }
    fs.commit().unwrap();
    fs
}
fn node(fs: &mut AuraFs<Cut>, p: &str) -> Inode { let i = fs.resolve(&K, p).unwrap(); fs.inode(i).unwrap() }
/// Where a file's blocks are on the disk.
fn blocks(fs: &mut AuraFs<Cut>, p: &str) -> Vec<usize> { node(fs, p).extents.iter().flat_map(|e| e.start as usize..(e.start + e.len) as usize).collect() }
fn at(b: usize) -> core::ops::Range<usize> { b * BLOCK..(b + 1) * BLOCK }

#[test]
fn damaged_contents_are_never_read_as_data() {
    for c in [Compression::None, Compression::Lz4] {
        let mut fs = volume(VERSION, c, 2048);
        for (i, len) in [1usize, 4087, 4088, 4089, 8176, 40_000, 1_300_000].into_iter().enumerate() {
            let p = format!("/public/{len}");
            let want = if c == Compression::None { body(i, len) } else { dull(i, len) };
            fs.write_file(&K, &p, &want, false).unwrap();
            assert_eq!(fs.stat(&K, &p).unwrap().size, len as u64);
            let n = node(&mut fs, &p);
            assert_eq!(n.flags & F_FORM, if c != Compression::None && len > 5000 { F_COMPRESSED | F_CHECKED } else { F_CHECKED }, "{len}");
            let all = blocks(&mut fs, &p);
            for (k, &b) in all.iter().enumerate().step_by(1 + all.len() / 6) {
                let good = fs.device().ram.data[at(b)].to_vec();
                // One wrong bit: nobody sees it, and it is right again on the disk.
                let used = if k + 1 == all.len() { (n.size as usize - 1) % BLOCK + 1 } else { BLOCK };
                for bit in [0, used * 4 + 3, used * 8 - 1, used * 8 - 40] {
                    let had = fs.healed();
                    fs.device().ram.data[b * BLOCK + bit / 8] ^= 1 << (bit % 8);
                    assert!(fs.read_file(&K, &p).unwrap() == want, "{len} block {k} bit {bit}");
                    assert!(fs.device().ram.data[at(b)] == good && fs.healed() == had + 1);
                }
                // More than that is an error: for all of the file, and for what is in that block; the rest can be read.
                fs.device().ram.data[b * BLOCK..b * BLOCK + used.min(512)].fill(0xA7);
                assert_eq!(fs.read_file(&K, &p), Err(FsError::Corrupt), "{len} block {k}");
                if c == Compression::None {
                    let (h, _) = fs.hold(&K, &p).unwrap();
                    for (i, part) in want.chunks(checked::BODY).enumerate().step_by(1 + all.len() / 9) {
                        assert_eq!(fs.held_read(h, (i * checked::BODY) as u64, part.len()), if i == k { Err(FsError::Corrupt) } else { Ok(part.to_vec()) }, "{len} block {i}, damaged {k}");
                    }
                    fs.release(h);
                }
                // Nothing is added behind a damaged end, which would make it look right.
                if k + 1 == all.len() && used < BLOCK { assert_eq!(fs.write_file(&K, &p, b"more", true), Err(FsError::Corrupt)); }
                fs.device().ram.data[at(b)].copy_from_slice(&good);
            }
            assert!(fs.read_file(&K, &p).unwrap() == want);
        }
        assert!(fs.check().unwrap().errors.is_empty());
    }
}

/// A disk that says it wrote a block and did not: what is there then may well have been this file's before, even the same
/// part of it.
#[test]
fn a_write_that_was_lost_is_noticed() {
    let mut fs = volume(VERSION, Compression::None, 160);
    fs.unlock(1000, KEY);
    let mut x = 99u32;
    let mut roll = |n: u32| { x ^= x << 13; x ^= x >> 17; x ^= x << 5; x % n };
    let (mut want, mut lost) = (vec![Vec::new(); 3], 0);
    for round in 0..260 {
        let i = roll(3) as usize;
        let p = format!("/public/{i}");
        let before = fs.device().ram.data.clone();
        if roll(3) == 0 || want[i].len() > 60_000 { want[i] = body(round, 1 + roll(20_000) as usize); fs.write_file(&K, &p, &want[i], false).unwrap(); }
        else { let more = body(round, 1 + roll(5000) as usize); want[i].extend_from_slice(&more); fs.write_file(&K, &p, &more, true).unwrap(); }
        for b in blocks(&mut fs, &p) {
            let now = fs.device().ram.data[at(b)].to_vec();
            if now == before[at(b)] { continue; }
            fs.device().ram.data[at(b)].copy_from_slice(&before[at(b)]);
            assert_eq!(fs.read_file(&K, &p), Err(FsError::Corrupt), "round {round}, block {b}");
            fs.device().ram.data[at(b)].copy_from_slice(&now);
            lost += 1;
        }
        // And one written to the place of another.
        let all = blocks(&mut fs, &p);
        if all.len() > 1 {
            let (a, b) = (all[0], all[all.len() - 1]);
            let now = fs.device().ram.data[at(b)].to_vec();
            fs.device().ram.data.copy_within(at(a), b * BLOCK);
            assert_eq!(fs.read_file(&K, &p), Err(FsError::Corrupt));
            fs.device().ram.data[at(b)].copy_from_slice(&now);
        }
        for (i, w) in want.iter().enumerate().filter(|(_, w)| !w.is_empty()) { assert!(fs.read_file(&K, &format!("/public/{i}")).unwrap() == *w); }
    }
    assert!(lost > 500, "{lost}");
}

/// What is left of a damaged file, in every form that says which blocks are damaged.
#[test]
fn a_damaged_file_is_salvaged() {
    for (version, c, private, unit) in [(VERSION, Compression::None, false, checked::BODY), (VERSION, Compression::None, true, sealed::BODY), (PLAIN_VERSION, Compression::None, true, sealed::BODY), (VERSION, Compression::Lz4, false, BLOCK)] {
        let mut fs = volume(version, c, 3000);
        if version == PLAIN_VERSION { fs.sb.chunked = true; }
        fs.unlock(1000, KEY);
        for len in [100usize, 60_000, 2_600_000] {
            let p = if private { "/home/alice/f" } else { "/public/f" };
            let want = if c == Compression::None { body(3, len) } else { dull(3, len) };
            fs.set_clock(77);
            if private { fs.write_file(&ALICE, p, &want, false).unwrap(); } else { fs.write_file(&K, p, &want, false).unwrap(); }
            fs.set_clock(99);
            let mut s = fs.salvage(&K, p, 0).unwrap();
            while !fs.salvage_step(&mut s).unwrap() {}
            assert_eq!((s.lost, s.size), (0, len as u64));
            let all = blocks(&mut fs, p);
            let hit = all[all.len() / 2];
            fs.device().ram.data[hit * BLOCK + 9..hit * BLOCK + 90].fill(0xEE);
            assert_eq!(fs.read_file(&K, p), Err(FsError::Corrupt));
            assert!(fs.salvage(&Cred { uid: 1001, admin: false }, p, 0).is_err());
            let mut s = fs.salvage(&K, p, b'.').unwrap();
            while !fs.salvage_step(&mut s).unwrap() {}
            let now = fs.read_file(&K, p).unwrap();
            assert_eq!((now.len(), fs.stat(&K, p).unwrap().mtime, fs.held(), fs.being_written()), (len, 77, (0, 0), 0));
            let bad: Vec<usize> = now.chunks(unit).zip(want.chunks(unit)).enumerate().filter(|(_, (a, b))| a != b).map(|(i, (a, _))| { assert!(a.iter().all(|&x| x == b'.')); i }).collect();
            // (Of a packed one it takes along what comes after it.)
            if c == Compression::None { assert_eq!(bad, [all.len() / 2]); } else { assert!(!bad.is_empty() && (all.len() < 3 || bad[0] > 0) && *bad.last().unwrap() == (len - 1) / unit, "{len}: {bad:?}"); }
            assert!(s.lost >= 100 && s.lost <= (bad.len() * unit) as u64);
            assert!(fs.check().unwrap().errors.is_empty());
        }
    }
    // A log goes on behind its damaged end.
    for c in [Compression::None, Compression::Lz4] {
        let mut fs = volume(VERSION, c, 1000);
        // (Packed, so many lines are a few blocks.)
        fs.log("/public/log", (0..4000).map(|i| format!("line {i}\n")).collect::<String>().as_bytes()).unwrap();
        for i in 4000..4040 { fs.log("/public/log", format!("line {i}\n").as_bytes()).unwrap(); }
        let b = *blocks(&mut fs, "/public/log").last().unwrap();
        fs.device().ram.data[b * BLOCK..b * BLOCK + 20].fill(0);
        fs.log("/public/log", b"after\n").unwrap();
        let t = String::from_utf8(fs.read_file(&K, "/public/log").unwrap()).unwrap();
        assert!(t.ends_with("\nafter\n") && t.starts_with("line 0\nline 1\n") && t.contains("..."), "{t}");
        assert!(t.lines().count() > 2000);
    }
}

fn files() -> Vec<(String, Vec<u8>)> {
    let mut f: Vec<(String, Vec<u8>)> = [0usize, 1, 4096, 5000, 70_000, 2_500_000].into_iter().enumerate().map(|(i, n)| (format!("/public/{i}"), body(i, n))).collect();
    f.extend((0..3).map(|i| (format!("/home/alice/{i}"), body(i + 20, 9000 * i))));
    f.push(("/public/dull".into(), dull(3, 300_000)));
    f
}
fn older(c: Compression) -> AuraFs<Cut> {
    let mut fs = volume(PLAIN_VERSION, c, 3000);
    fs.unlock(1000, KEY);
    for (i, (p, b)) in files().iter().enumerate() { fs.set_clock(100 + i as u64); fs.write_file(if p.contains("alice") { &ALICE } else { &K }, p, b, false).unwrap(); }
    fs.set_clock(5000);
    fs
}

#[test]
fn a_volume_from_before_gets_its_sums() {
    for c in [Compression::None, Compression::Lz4] {
        let mut fs = older(c);
        assert_eq!((fs.version(), fs.sums_files(), node(&mut fs, "/public/3").flags & F_CHECKED), (PLAIN_VERSION, false, 0));
        assert_eq!(fs.sum_step(&mut Summing::default()), Err(FsError::Unsupported));
        assert_eq!(fs.upgrade(&ALICE), Err(FsError::Denied));
        fs.upgrade(&K).unwrap();
        assert_eq!(fs.without_sums(), 6);
        // Both copies of the superblock say so: one is enough.
        let mut disk = fs.into_device();
        disk.ram.data[..BLOCK].fill(0);
        let mut fs = AuraFs::mount(disk, 5001).unwrap();
        fs.unlock(1000, KEY);
        assert_eq!((fs.version(), fs.without_sums()), (VERSION, 6));
        // What is added to gets them all, and so does what is written meanwhile.
        fs.write_file(&K, "/public/3", b"more", true).unwrap();
        assert_ne!(node(&mut fs, "/public/3").flags & F_CHECKED, 0);
        let (mut s, mut added) = (Summing::default(), false);
        while !fs.sum_step(&mut s).unwrap() {
            if s.now.is_some_and(|n| n.2 > 1 << 20) && !added { fs.write_file(&K, "/public/5", b"!", true).unwrap(); added = true; }
        }
        // (What may be packed is done in one step.)
        assert_eq!(added, c == Compression::None);
        assert_eq!((s.done, s.left, fs.without_sums(), fs.held(), fs.being_written()), (5, 0, 0, (0, 0), 0));
        for (i, (p, mut b)) in files().into_iter().enumerate() {
            let st = fs.stat(&K, &p).unwrap();
            match i { 3 => b.extend_from_slice(b"more"), 5 if added => b.push(b'!'), _ => assert_eq!(st.mtime, 100 + i as u64, "{p}: it was not changed") }
            assert!(fs.read_file(&K, &p).unwrap() == b, "{p}");
        }
        assert!(fs.check().unwrap().errors.is_empty());
        // One that is damaged already, or has no room for a second version, is left as it is.
        let mut fs = older(c);
        fs.upgrade(&K).unwrap();
        let free = fs.usage().free_blocks as usize;
        fs.write_file(&K, "/public/fill", &vec![0x5A; (free - 40) * checked::BODY], false).unwrap();
        let mut s = Summing::default();
        while !fs.sum_step(&mut s).unwrap() {}
        assert_eq!((s.done, s.left), if c == Compression::None { (4, 2) } else { (5, 1) });
        for (p, b) in files() { assert!(fs.read_file(&K, &p).unwrap() == b, "{p}"); }
        assert!(fs.check().unwrap().errors.is_empty());
    }
}

/// The power may go at any write of the upgrade, and of the work after it.
#[test]
fn an_upgrade_survives_a_power_cut() {
    let base = older(Compression::None).into_device();
    let mut fs = AuraFs::mount(base.clone(), 6000).unwrap();
    let start = fs.device_ref().left;
    fs.upgrade(&K).unwrap();
    let ups = start - fs.device_ref().left;
    let mut s = Summing::default();
    while !fs.sum_step(&mut s).unwrap() {}
    let end = start - fs.device_ref().left;
    let mut seen = BTreeSet::new();
    for most in (0..ups + 3).chain((ups + 3..end + 1).step_by(17)) {
        let mut fs = AuraFs::mount(base.clone(), 6000).unwrap();
        fs.device().left = most;
        fs.upgrade(&K).unwrap();
        let mut s = Summing::default();
        // Inspect remaining writes without taking a raw mutable device borrow.
        while !fs.sum_step(&mut s).unwrap() && fs.device_ref().left > 0 {}
        let mut disk = fs.into_device();
        disk.left = usize::MAX;
        let mut fs = AuraFs::mount(disk, 6001).unwrap_or_else(|e| panic!("cut after {most} of {end}: {e:?}"));
        fs.unlock(1000, KEY);
        seen.insert(fs.version());
        assert_eq!(fs.check().unwrap().errors, Vec::<String>::new(), "cut after {most}");
        for (i, (p, b)) in files().iter().enumerate() { assert!(fs.read_file(&K, p).unwrap() == *b && fs.stat(&K, p).unwrap().mtime == 100 + i as u64, "cut after {most}: {p}"); }
        fs.upgrade(&K).unwrap();
        let mut s = Summing::default();
        while !fs.sum_step(&mut s).unwrap() {}
        assert_eq!((s.left, fs.without_sums()), (0, 0));
    }
    assert_eq!(seen.into_iter().collect::<Vec<_>>(), [PLAIN_VERSION, VERSION]);
}

/// What is written once more without a change keeps its date: with another key, for another account, public or private.
#[test]
fn a_file_that_only_changes_its_form_keeps_its_date() {
    let mut fs = volume(VERSION, Compression::Lz4, 2048);
    fs.set_clock(50);
    for (p, b) in [("/home/alice/a", dull(1, 60_000)), ("/home/alice/b", body(2, 1_200_000))] {
        fs.write_file(&ALICE, p, &b, false).unwrap();
        fs.set_clock(900);
        assert_eq!(fs.stat(&K, p).unwrap().mtime, 50);
        fs.unlock(1000, KEY);
        fs.encrypt_owned(1000).unwrap();
        fs.rekey_begin(1000, [9; 32]).unwrap();
        fs.rekey_rest(1000).unwrap();
        fs.rekey_end(1000);
        assert_eq!((fs.stat(&K, p).unwrap().mtime, node(&mut fs, p).flags & F_FORM), (50, F_ENCRYPTED | F_CHUNKED), "{p}");
        fs.set_sphere(&ALICE, p, Sphere::Public).unwrap();
        fs.give(&K, p, 0).unwrap();
        assert_eq!((fs.stat(&K, p).unwrap().mtime, fs.read_file(&K, p).unwrap() == b), (50, true), "{p}");
        assert_ne!(node(&mut fs, p).flags & F_CHECKED, 0);
        fs.lock(1000);
        fs.sealed.clear();
        fs.set_clock(50);
    }
}

/// Nothing in it repeats, so that it is not packed.
fn noise(id: usize, len: usize) -> Vec<u8> {
    let mut x = id as u64 * 2 + 1;
    (0..len).map(|_| { x ^= x << 13; x ^= x >> 7; x ^= x << 17; (x >> 32) as u8 }).collect()
}

/// A round reads every file from the disk and tells which are damaged: a part at a time, going on after a restart, and
/// while files change.
#[test]
fn a_round_finds_what_is_damaged() {
    let mut fs = volume(VERSION, Compression::Lz4, 4096);
    fs.unlock(1000, KEY);
    for i in 0..30 { fs.write_file(&K, &format!("/public/{i}"), &noise(i, 1000 + i * 9000), false).unwrap(); }
    fs.write_file(&K, "/public/packed", &dull(3, 700_000), false).unwrap();
    fs.write_file(&ALICE, "/home/alice/long", &noise(40, 900_000), false).unwrap();
    fs.write_file(&ALICE, "/home/alice/short", b"dear diary", false).unwrap();
    let all = |fs: &mut AuraFs<Cut>, r: &mut Round| { let mut steps = 0; while !fs.round_step(r).unwrap() { steps += 1; } steps };
    let mut r = Round::default();
    assert!(all(&mut fs, &mut r) > 35);
    assert_eq!((r.files, r.bad.len(), r.more, r.healed), (33, 0, 0, 0));
    assert_eq!(fs.round_ends(&mut r).unwrap(), []);
    assert_eq!(fs.held(), (0, 0));

    let hit = |fs: &mut AuraFs<Cut>, p: &str, k: usize, how: u8| { let b = blocks(fs, p)[k]; fs.device().ram.data[b * BLOCK + 77] ^= how; };
    hit(&mut fs, "/public/7", 3, 0x10);
    hit(&mut fs, "/public/9", 3, 0x55);
    hit(&mut fs, "/public/12", 20, 0x55);
    hit(&mut fs, "/public/20", 0, 0x55);
    hit(&mut fs, "/public/packed", 1, 0x55);
    hit(&mut fs, "/home/alice/long", 100, 0x55);
    let mut r = Round::default();
    // The machine is turned off now and then on the way.
    while !fs.round_step(&mut r).unwrap() {
        let b = r.blocks;
        if b % 5 == 0 { let mut q = r.clone(); fs.round_stop(&mut q); r = Round::parse(&q.text()).unwrap(); assert_eq!(r, q); while r.blocks == b && !fs.round_step(&mut r).unwrap() {} }
    }
    assert_eq!((r.files, r.bad.len(), r.healed), (33, 5, 1));
    // One of them is written anew before it is over, and one is gone.
    fs.write_file(&K, "/public/12", b"new", false).unwrap();
    fs.remove(&K, "/public/20").unwrap();
    let named: Vec<(String, FsError)> = fs.round_ends(&mut r).unwrap().into_iter().map(|b| (b.path, b.why)).collect();
    assert_eq!(named, ["/home/alice/long", "/public/9", "/public/packed"].map(|p| (String::from(p), FsError::Corrupt)));
    assert_eq!(r.bad.len(), 3);

    // With nobody signed in the sealed one is only read, and nothing is said about it.
    fs.lock(1000);
    let mut r = Round::default();
    all(&mut fs, &mut r);
    assert_eq!((r.files, r.bad.len()), (32, 2));

    // Files that go, change or are shredded while they are read.
    let mut r = Round::default();
    let mut n = 0;
    while !fs.round_step(&mut r).unwrap() {
        n += 1;
        if n % 4 == 0 { let p = format!("/public/{}", 29 - n / 4 % 30); let _ = if n % 8 == 0 { fs.remove(&K, &p) } else { fs.shred(&K, &p).map(drop) }; }
        if n % 4 == 1 { let _ = fs.write_file(&K, &format!("/public/{}", 100 + n), &noise(n, 30_000), false); }
        assert!(n < 1000);
    }
    assert_eq!(fs.held(), (0, 0));
    assert!(r.bad.len() <= 2 && fs.check().unwrap().errors.is_empty());
    // Too many to remember each.
    let mut fs = volume(VERSION, Compression::None, 2048);
    for i in 0..80 { fs.write_file(&K, &format!("/public/{i}"), &noise(i, 3000), false).unwrap(); hit(&mut fs, &format!("/public/{i}"), 0, 0x55); }
    let mut r = Round::default();
    all(&mut fs, &mut r);
    assert_eq!((r.bad.len(), r.more), (64, 16));
    assert_eq!(Round::parse(&r.text()), Some(r.clone()));
    assert_eq!(fs.round_ends(&mut r).unwrap().len(), 64);
    for s in ["", "1 2 3", "1 2 3 4 x", &format!("{} 9", r.text())] { assert_eq!(Round::parse(s), None, "{s}"); }
}
