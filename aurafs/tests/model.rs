//! Property-based model test (roadmap 8.1): random sequences of make-folder, write, append, truncate, remove
//! and rename run against AuraFS and against a plain in-memory tree. After every operation both must agree on
//! whether it succeeded; every few operations the whole tree (folder listings and file contents) is compared;
//! and the volume is regularly unmounted, remounted and checked (`check` must report no errors), so what was
//! committed is what comes back.
//!
//! Deterministic: each case is a seed, and a failure prints the seed and the operation that diverged.
//! `AURAFS_MODEL_CASES` sets the number of seeds (default 64).
use aurafs::{AuraFs, Cred, FsError, NodeKind, RamDisk, Sphere, BLOCK};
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

fn compare(fs: &mut AuraFs<RamDisk>, m: &Model, seed: u64, step: usize) {
    let mut dirs = vec![ROOT.to_string()];
    dirs.extend(m.nodes.iter().filter(|(_, v)| **v == Node::Dir).map(|(k, _)| k.clone()));
    for d in dirs {
        let mut got: Vec<(String, bool)> = fs.list(&C, &d).unwrap_or_else(|e| panic!("seed {} step {}: list {}: {:?}", seed, step, d, e))
            .into_iter().map(|l| (l.name, l.kind == NodeKind::Dir)).collect();
        got.sort();
        assert_eq!(got, m.children(&d), "seed {} step {}: listing of {}", seed, step, d);
    }
    for (k, v) in &m.nodes {
        if let Node::File(want) = v {
            let got = fs.read_file(&C, k).unwrap_or_else(|e| panic!("seed {} step {}: read {}: {:?}", seed, step, k, e));
            assert!(got == *want, "seed {} step {}: contents of {} ({} bytes, want {})", seed, step, k, got.len(), want.len());
        }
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
        let (what, res, want) = match rng.below(12) {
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
        };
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
