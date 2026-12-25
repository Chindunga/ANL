//! Property-based model test (roadmap 8.1): random sequences of make-folder, write, append, truncate, remove
//! and rename run against AuraFS and against a plain in-memory tree. After every operation both must agree on
//! whether it succeeded; every few operations the whole tree (folder listings and file contents) is compared;
//! and the volume is regularly unmounted, remounted and checked (`check` must report no errors), so what was
//! committed is what comes back.
//!
//! Deterministic: each case is a seed, and a failure prints the seed and the operation that diverged.
//! `AURAFS_MODEL_CASES` sets the number of seeds (default 64).
use aurafs::{AuraFs, BlockDevice, Cred, FsError, NodeKind, RamDisk, Sphere, BLOCK};
use std::collections::BTreeMap;

const ROOT: &str = "/t";
const NAMES: [&str; 4] = ["a", "b", "c", "d"];

#[derive(Clone, Debug, PartialEq)]
enum Node { Dir, File(Vec<u8>) }

/// The model: every path under ROOT (ROOT itself is a folder that always exists).
#[derive(Default, Clone)]
struct Model { nodes: BTreeMap<String, Node> }

fn parent(p: &str) -> &str { &p[..p.rfind('/').unwrap()] }
fn name(p: &str) -> &str { &p[p.rfind('/').unwrap() + 1..] }

impl Model {
    fn is_dir(&self, p: &str) -> bool { p == ROOT || self.nodes.get(p) == Some(&Node::Dir) }
    fn exists(&self, p: &str) -> bool { p == ROOT || self.nodes.contains_key(p) }
    fn children(&self, p: &str) -> Vec<(String, bool)> {
        self.nodes.iter().filter(|(k, _)| parent(k) == p).map(|(k, v)| (name(k).to_string(), *v == Node::Dir)).collect()
    }
    fn mkdir(&mut self, p: &str) -> bool {
        if !self.is_dir(parent(p)) || self.exists(p) { return false; }
        self.nodes.insert(p.into(), Node::Dir); true
    }
    fn write(&mut self, p: &str, data: &[u8], append: bool) -> bool {
        if !self.is_dir(parent(p)) || self.is_dir(p) { return false; }
        let e = self.nodes.entry(p.into()).or_insert(Node::File(Vec::new()));
        if let Node::File(v) = e { if !append { v.clear(); } v.extend_from_slice(data); }
        true
    }
    fn remove(&mut self, p: &str) -> bool {
        if p == ROOT || !self.exists(p) || (self.is_dir(p) && !self.children(p).is_empty()) { return false; }
        self.nodes.remove(p); true
    }
    /// The same rules as `AuraFs::rename`: into an existing folder moves inside it; onto an existing file fails;
    /// onto itself succeeds; into its own subtree fails.
    fn rename(&mut self, from: &str, to: &str) -> bool {
        let mut to = to.to_string();
        if self.exists(&to) {
            if self.is_dir(&to) { to = format!("{}/{}", to, name(from)); } else { return false; }
        }
        if to == from { return self.exists(from); }
        if to.starts_with(&format!("{}/", from)) { return false; }
        if from == ROOT || !self.exists(from) || !self.is_dir(parent(&to)) || self.exists(&to) { return false; }
        let moved: Vec<(String, Node)> = self.nodes.iter().filter(|(k, _)| *k == from || k.starts_with(&format!("{}/", from)))
            .map(|(k, v)| (k.clone(), v.clone())).collect();
        for (k, _) in &moved { self.nodes.remove(k); }
        for (k, v) in moved { self.nodes.insert(format!("{}{}", to, &k[from.len()..]), v); }
        true
    }
}

struct Rng(u64, bool);
impl Rng {
    fn next(&mut self) -> u64 { self.0 ^= self.0 << 13; self.0 ^= self.0 >> 7; self.0 ^= self.0 << 17; self.0 }
    fn below(&mut self, n: u64) -> u64 { self.next() % n }
    fn path(&mut self) -> String {
        let depth = 1 + self.below(3);
        let mut p = String::from(ROOT);
        for _ in 0..depth { p.push('/'); p.push_str(NAMES[self.below(NAMES.len() as u64) as usize]); }
        p
    }
    fn data(&mut self) -> Vec<u8> {
        if self.1 && self.below(2) == 0 { return vec![self.next() as u8; self.below(24 * BLOCK as u64) as usize]; }
        let n = match self.below(10) { 0 => 0, 1..=5 => self.below(200), 6..=8 => self.below(3 * BLOCK as u64), _ => self.below(12 * BLOCK as u64) } as usize;
        let seed = self.next() as u8;
        (0..n).map(|i| seed.wrapping_add((i * 7 + i / 251) as u8)).collect()
    }
}

/// The tree belongs to this account. Its files are plain when the tree is public and sealed when it is private.
const C: Cred = Cred { uid: 1000, admin: false };
const KEY: [u8; 32] = [3; 32];

fn compare<D: BlockDevice>(fs: &mut AuraFs<D>, m: &Model, seed: u64, step: usize) {
    if let Err(e) = same(fs, m) { panic!("seed {} step {}: {}", seed, step, e); }
}

/// Whether the volume holds exactly the model's tree; else the first difference.
fn same<D: BlockDevice>(fs: &mut AuraFs<D>, m: &Model) -> Result<(), String> {
    let mut dirs = vec![ROOT.to_string()];
    dirs.extend(m.nodes.iter().filter(|(_, v)| **v == Node::Dir).map(|(k, _)| k.clone()));
    for d in dirs {
        let mut got: Vec<(String, bool)> = fs.list(&C, &d).map_err(|e| format!("list {}: {:?}", d, e))?
            .into_iter().map(|l| (l.name, l.kind == NodeKind::Dir)).collect();
        got.sort();
        if got != m.children(&d) { return Err(format!("listing of {}: {:?}, want {:?}", d, got, m.children(&d))); }
    }
    for (k, v) in &m.nodes {
        if let Node::File(want) = v {
            let got = fs.read_file(&C, k).map_err(|e| format!("read {}: {:?}", k, e))?;
            if got != *want { return Err(format!("contents of {} ({} bytes, want {})", k, got.len(), want.len())); }
        }
    }
    Ok(())
}

/// One random operation on both; returns what it was, its result, and whether the model did it.
fn one<D: BlockDevice>(rng: &mut Rng, fs: &mut AuraFs<D>, m: &mut Model) -> (String, Result<(), FsError>, bool) {
    match rng.below(12) {
        0 | 1 => { let p = rng.path(); (format!("mkdir {}", p), fs.make_dir(&C, &p), m.mkdir(&p)) }
        2..=4 => { let p = rng.path(); let d = rng.data(); (format!("write {} ({} bytes)", p, d.len()), fs.write_file(&C, &p, &d, false), m.write(&p, &d, false)) }
        5 => { let p = rng.path(); let d = rng.data(); (format!("append {} ({} bytes)", p, d.len()), fs.write_file(&C, &p, &d, true), m.write(&p, &d, true)) }
        6 => {
            // Truncate: rewrite a file with a prefix of what it holds.
            let p = rng.path();
            let cur = match m.nodes.get(&p) { Some(Node::File(v)) => v.clone(), _ => Vec::new() };
            let keep = if cur.is_empty() { 0 } else { rng.below(cur.len() as u64) as usize };
            (format!("truncate {} to {}", p, keep), fs.write_file(&C, &p, &cur[..keep], false), m.write(&p, &cur[..keep], false))
        }
        7 | 8 => { let p = rng.path(); (format!("remove {}", p), fs.remove(&C, &p), m.remove(&p)) }
        _ => { let (a, b) = (rng.path(), rng.path()); (format!("rename {} {}", a, b), fs.rename(&C, &a, &b), m.rename(&a, &b)) }
    }
}

fn run(seed: u64, steps: usize, blocks: usize, sphere: Sphere) -> usize {
    let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1, blocks < 1024);
    let mut fs = AuraFs::format(RamDisk::new(blocks), "model", 1, seed).unwrap();
    fs.unlock(C.uid, KEY);
    fs.provision_dir(ROOT, C.uid, sphere).unwrap();
    let mut m = Model::default();
    let mut full = 0;
    for step in 0..steps {
        let before = m.clone();
        let (what, res, want) = one(&mut rng, &mut fs, &mut m);
        // A full disk may refuse what the model allows; the refused operation must then change nothing.
        if want && res == Err(FsError::NoSpace) { m = before; compare(&mut fs, &m, seed, step); full += 1; continue; }
        let ok = res.is_ok();
        assert_eq!(ok, want, "seed {} step {}: {} succeeded on AuraFS: {}, in the model: {}", seed, step, what, ok, want);
        if step % 16 == 15 { compare(&mut fs, &m, seed, step); }
        if step % 64 == 63 {
            fs.sync().unwrap();
            let dev = fs.into_device();
            fs = AuraFs::mount(dev, 2 + step as u64).unwrap_or_else(|e| panic!("seed {} step {}: remount: {:?}", seed, step, e));
            fs.unlock(C.uid, KEY);
            let r = fs.check().unwrap();
            assert!(r.errors.is_empty(), "seed {} step {}: check after remount: {:?}", seed, step, r.errors);
            compare(&mut fs, &m, seed, step);
        }
    }
    compare(&mut fs, &m, seed, steps);
    full
}

#[test]
fn random_operations_match_the_model() {
    let cases: u64 = std::env::var("AURAFS_MODEL_CASES").ok().and_then(|v| v.parse().ok()).unwrap_or(64);
    for seed in 1..=cases { for s in [Sphere::Public, Sphere::Private] { run(seed, 400, 4096, s); } }
}

/// The same on a disk small enough to fill (96 blocks of 4 KiB): writes refused for lack of space must leave
/// the tree as it was, and the volume must still check clean and remount.
#[test]
fn a_full_disk_refuses_cleanly() {
    let cases: u64 = std::env::var("AURAFS_MODEL_CASES").ok().and_then(|v| v.parse().ok()).unwrap_or(64);
    let refused: usize = (1..=cases).map(|seed| run(seed, 400, 96, Sphere::Public) + run(seed, 400, 96, Sphere::Private)).sum();
    assert!(refused > 0, "the small disk never filled; the test does not reach the full-disk path");
}

// ---------------------------------------------------------------- crashes inside an operation

#[derive(Clone)]
enum Ev { Write(u64, Vec<u8>), Discard(u64, u64) }

/// A drive with a volatile cache: what was flushed is safe (`stable`), the rest is `pending` and may reach the medium
/// or not, in any order. It also keeps every write and flush of the operation under way.
struct Drive { now: RamDisk, stable: Vec<u8>, pending: Vec<Ev>, log: Vec<Option<Ev>> }
impl Drive {
    fn new(data: Vec<u8>) -> Self { Drive { now: RamDisk::from_bytes(data.clone()), stable: data, pending: Vec::new(), log: Vec::new() } }
    /// Starts watching the next operation: returns what is safe and what is pending now.
    fn watch(&mut self) -> (Vec<u8>, Vec<Ev>) { self.log.clear(); (self.stable.clone(), self.pending.clone()) }
}
/// Puts an event on the medium, a write only up to `sectors` of its 512-byte sectors. A discarded block reads back as
/// anything: here as garbage.
fn land(data: &mut [u8], e: &Ev, sectors: usize) {
    match e {
        Ev::Write(n, d) => { let at = *n as usize * BLOCK; data[at..at + sectors * 512].copy_from_slice(&d[..sectors * 512]); }
        Ev::Discard(n, c) => for (i, b) in data[*n as usize * BLOCK..(n + c) as usize * BLOCK].iter_mut().enumerate() { *b = (i * 31) as u8 ^ 0xA5; },
    }
}
impl BlockDevice for Drive {
    fn block_count(&self) -> u64 { self.now.block_count() }
    fn read_block(&mut self, n: u64, b: &mut [u8]) -> aurafs::Result<()> { self.now.read_block(n, b) }
    fn write_block(&mut self, n: u64, b: &[u8]) -> aurafs::Result<()> {
        let e = Ev::Write(n, b.to_vec());
        self.pending.push(e.clone()); self.log.push(Some(e));
        self.now.write_block(n, b)
    }
    fn flush(&mut self) -> aurafs::Result<()> {
        for e in self.pending.drain(..) { land(&mut self.stable, &e, 8); }
        self.log.push(None);
        Ok(())
    }
    fn discard(&mut self, n: u64, count: u64) -> aurafs::Result<()> {
        let e = Ev::Discard(n, count);
        land(&mut self.now.data, &e, 8);
        self.pending.push(e.clone()); self.log.push(Some(e));
        Ok(())
    }
}

/// The medium after a power cut `cut` events into a log that began with `stable` safe and `pending` not: everything up
/// to the last flush, then some of the rest in some order, the last of it perhaps torn.
fn crash(stable: &[u8], pending: &[Ev], log: &[Option<Ev>], cut: usize, rng: &mut Rng) -> Vec<u8> {
    let mut data = stable.to_vec();
    let mut open: Vec<&Ev> = pending.iter().collect();
    for e in &log[..cut] {
        match e { Some(e) => open.push(e), None => for e in open.drain(..) { land(&mut data, e, 8); } }
    }
    // One in four crashes loses nothing that was sent, the case a drive without a cache gives.
    if rng.below(4) != 0 {
        for i in (1..open.len()).rev() { let j = rng.below(i as u64 + 1) as usize; open.swap(i, j); }
        open.retain(|_| rng.below(3) != 0);
    }
    let last = open.len().wrapping_sub(1);
    for (i, e) in open.into_iter().enumerate() { land(&mut data, e, if i == last && rng.below(3) == 0 { 1 + rng.below(7) as usize } else { 8 }); }
    data
}

/// Random operations, each cut short at random places: the volume must mount, check clean and hold the tree exactly as
/// it was before the operation or as it is after it. A quarter of the recoveries are cut short too.
fn crashes(seed: u64, steps: usize, blocks: usize, sphere: Sphere) -> (usize, usize, usize) {
    let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1, blocks < 256);
    let mut fs = AuraFs::format(RamDisk::new(blocks), "model", 1, seed).unwrap();
    fs.unlock(C.uid, KEY);
    fs.provision_dir(ROOT, C.uid, sphere).unwrap();
    fs.sync().unwrap();
    let mut fs = AuraFs::mount(Drive::new(fs.into_device().data), 2).unwrap();
    fs.unlock(C.uid, KEY);
    fs.sync().unwrap();
    let mut m = Model::default();
    let (mut old, mut new, mut twice) = (0, 0, 0);
    for step in 0..steps {
        let before = m.clone();
        let (stable, pending) = fs.device().watch();
        let (what, res, want) = match rng.below(16) {
            // Discarding and wiping free blocks change nothing, and must not reach blocks a later operation takes.
            0 | 1 => ("trim".to_string(), fs.trim_free(&Cred::KERNEL).map(|_| ()), true),
            2 => ("wipe".to_string(), fs.scrub_free(&Cred::KERNEL).map(|_| ()), true),
            _ => one(&mut rng, &mut fs, &mut m),
        };
        if want && res == Err(FsError::NoSpace) { m = before.clone(); } else { assert_eq!(res.is_ok(), want, "seed {} step {}: {}: {:?}", seed, step, what, res); }
        let log = fs.device().log.clone();
        if log.is_empty() { continue; }
        for _ in 0..3 {
            let cut = rng.below(log.len() as u64 + 1) as usize;
            let mut data = crash(&stable, &pending, &log, cut, &mut rng);
            let at = || format!("seed {} step {}: {}, cut after {} of {} writes and flushes", seed, step, what, cut, log.len());
            if rng.below(4) == 0 {
                // The power goes again while the volume recovers.
                let mut d = Drive::new(data);
                let (stable, pending) = d.watch();
                let mut again = AuraFs::mount(d, 3).unwrap_or_else(|e| panic!("{}: first mount: {:?}", at(), e));
                again.unlock(C.uid, KEY);
                let log = again.device().log.clone();
                if !log.is_empty() { twice += 1; }
                let cut = rng.below(log.len() as u64 + 1) as usize;
                data = crash(&stable, &pending, &log, cut, &mut rng);
            }
            let mut back = AuraFs::mount(RamDisk::from_bytes(data), 4).unwrap_or_else(|e| panic!("{}: mount: {:?}", at(), e));
            back.unlock(C.uid, KEY);
            let r = back.check().unwrap();
            assert!(r.errors.is_empty(), "{}: check: {:?}", at(), r.errors);
            match (same(&mut back, &before), same(&mut back, &m)) {
                (_, Ok(())) => new += 1,
                (Ok(()), _) => { assert!(cut < log.len(), "{}: finished, and lost", at()); old += 1; }
                (Err(a), Err(b)) => panic!("{}: neither before ({}) nor after ({})", at(), a, b),
            }
            // It also goes on working.
            if step % 8 == 0 {
                back.write_file(&C, "/t/later", b"later", false).or_else(|e| if e == FsError::NoSpace { Ok(()) } else { Err(e) }).unwrap_or_else(|e| panic!("{}: a later write: {:?}", at(), e));
                assert!(back.check().unwrap().errors.is_empty(), "{}: check after a later write", at());
            }
        }
    }
    (old, new, twice)
}

#[test]
fn a_power_cut_inside_any_operation_leaves_before_or_after() {
    let cases: u64 = std::env::var("AURAFS_MODEL_CASES").ok().and_then(|v| v.parse().ok()).unwrap_or(64);
    let mut sum = (0, 0, 0);
    for seed in 1..=cases.div_ceil(4) {
        for (blocks, s) in [(512, Sphere::Public), (512, Sphere::Private), (96, Sphere::Public), (96, Sphere::Private)] {
            let r = crashes(seed, 60, blocks, s);
            sum = (sum.0 + r.0, sum.1 + r.1, sum.2 + r.2);
        }
    }
    println!("{} crashes left the state before, {} the state after, {} recoveries were cut short", sum.0, sum.1, sum.2);
    assert!(sum.0 > 0 && sum.1 > 0 && sum.2 > 0, "the crashes do not reach every case: {:?}", sum);
}
