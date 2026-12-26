//! Property-based model test (roadmap 8.1) for the foreign formats AuroraOS writes: FAT32, exFAT and ext4.
//! Random make-folder, write, append, truncate, remove and rename operations run against the volume and an
//! in-memory tree. They must agree on what succeeded and on the whole tree, also after a remount. At the end
//! the image goes to the format's reference checker (fsck.fat, fsck.exfat, e2fsck). Meanwhile files are held open, which
//! must read as they were, and others come in parts, some of which are given up. Each test is skipped when
//! its tools are missing. `VFS_MODEL_CASES` sets the number of seeds (default 6).
use super::*;
extern crate std;
use std::collections::BTreeMap;
use std::process::Command;
use std::string::{String, ToString};
use std::vec::Vec;
use std::{format, vec};

const NAMES: [&str; 4] = ["a", "b", "c", "d"];

#[derive(Clone, Debug, PartialEq)]
enum Node { Dir, File(Vec<u8>) }

#[derive(Default, Clone)]
struct Model { nodes: BTreeMap<String, Node> }

fn parent(p: &str) -> &str { let i = p.rfind('/').unwrap(); if i == 0 { "/" } else { &p[..i] } }
fn name(p: &str) -> &str { &p[p.rfind('/').unwrap() + 1..] }

impl Model {
    fn is_dir(&self, p: &str) -> bool { p == "/" || self.nodes.get(p) == Some(&Node::Dir) }
    fn exists(&self, p: &str) -> bool { p == "/" || self.nodes.contains_key(p) }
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
        if !self.exists(p) || p == "/" || (self.is_dir(p) && !self.children(p).is_empty()) { return false; }
        self.nodes.remove(p); true
    }
    /// The [`Volume::rename`] contract: the target must not exist and must not be inside the source; a rename
    /// onto itself succeeds and changes nothing.
    fn rename(&mut self, from: &str, to: &str) -> bool {
        if from == to { return self.exists(from) && from != "/"; }
        if !self.exists(from) || from == "/" || self.exists(to) || to.starts_with(&format!("{}/", from)) || !self.is_dir(parent(to)) { return false; }
        let moved: Vec<(String, Node)> = self.nodes.iter().filter(|(k, _)| *k == from || k.starts_with(&format!("{}/", from)))
            .map(|(k, v)| (k.clone(), v.clone())).collect();
        for (k, _) in &moved { self.nodes.remove(k); }
        for (k, v) in moved { self.nodes.insert(format!("{}{}", to, &k[from.len()..]), v); }
        true
    }
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 { self.0 ^= self.0 << 13; self.0 ^= self.0 >> 7; self.0 ^= self.0 << 17; self.0 }
    fn below(&mut self, n: u64) -> u64 { self.next() % n }
    fn path(&mut self) -> String {
        let depth = 1 + self.below(3);
        let mut p = String::new();
        for _ in 0..depth { p.push('/'); p.push_str(NAMES[self.below(NAMES.len() as u64) as usize]); }
        p
    }
    fn data(&mut self) -> Vec<u8> {
        let n = match self.below(10) { 0 => 0, 1..=5 => self.below(300), 6..=8 => self.below(12_000), _ => self.below(70_000) } as usize;
        let s = self.next() as u8;
        (0..n).map(|i| s.wrapping_add((i * 13 + i / 509) as u8)).collect()
    }
}

fn compare(v: &mut dyn Volume, m: &Model, what: &str) {
    let mut dirs = vec![String::from("/")];
    dirs.extend(m.nodes.iter().filter(|(_, n)| **n == Node::Dir).map(|(k, _)| k.clone()));
    for d in dirs {
        let mut got: Vec<(String, bool)> = v.list(&d).unwrap_or_else(|e| panic!("{}: list {}: {:?}", what, d, e))
            .into_iter().filter(|e| e.name != "lost+found").map(|e| (e.name, e.dir)).collect();
        got.sort();
        assert_eq!(got, m.children(&d), "{}: listing of {}", what, d);
    }
    for (k, n) in &m.nodes {
        if let Node::File(want) = n {
            let got = v.read(k).unwrap_or_else(|e| panic!("{}: read {}: {:?}", what, k, e));
            assert!(got == *want, "{}: contents of {} ({} bytes, want {})", what, k, got.len(), want.len());
            let (id, size) = v.hold(k).unwrap_or_else(|e| panic!("{}: hold {}: {:?}", what, k, e));
            assert_eq!(size, want.len() as u64, "{}: size of {}", what, k);
            held(v, id, want, &format!("{}: {}", what, k));
            v.release(id);
        }
    }
}

/// A held file is `want`, in whatever parts it is read.
fn held(v: &mut dyn Volume, id: u32, want: &[u8], what: &str) {
    let n = want.len();
    for (off, len) in [(0, n + 9), (n / 3, n / 2), (n.saturating_sub(5), 600), (511, 514), (4095, 2), (n, 1), (n + 5000, 10)] {
        let got = v.held_read(id, off as u64, len).unwrap_or_else(|e| panic!("{}: held, {} from {}: {:?}", what, len, off, e));
        assert!(got == want[off.min(n)..(off + len).min(n)], "{}: held, {} bytes from {} of {}: {}", what, len, off, n, got.len());
    }
}

fn tool(name: &str) -> bool { Command::new("sh").arg("-c").arg(format!("command -v {} >/dev/null", name)).status().map(|s| s.success()).unwrap_or(false) }
fn sh(cmd: &str) -> (bool, String) {
    let o = Command::new("sh").arg("-c").arg(cmd).output().unwrap();
    (o.status.success(), format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr)))
}

/// Runs the model on images made by `mkfs` and checked by `fsck` (`{i}` is the image path).
fn model(kind: &str, mkfs: &str, fsck: &str, mount: &dyn Fn(Shared<MemDisk>) -> Box<dyn Volume>) {
    let cases: u64 = std::env::var("VFS_MODEL_CASES").ok().and_then(|v| v.parse().ok()).unwrap_or(6);
    for seed in 1..=cases {
        let img = format!("{}/aurora-model-{}-{}-{}.img", std::env::temp_dir().display(), std::process::id(), kind, seed);
        let (ok, out) = sh(&mkfs.replace("{i}", &img));
        assert!(ok, "{}: {}", mkfs, out);
        let d = Shared::new(MemDisk(std::fs::read(&img).unwrap()));
        let _ = std::fs::remove_file(&img);
        let mut v = mount(d.clone());
        let mut m = Model::default();
        let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        // Files that are held, as they were; and those that come.
        let mut open: Vec<(u32, Vec<u8>)> = Vec::new();
        let mut coming: Vec<(u32, String, Vec<u8>)> = Vec::new();
        for step in 0..400 {
            let (what, ok, want) = match rng.below(20) {
                12 => {
                    let files: Vec<&String> = m.nodes.iter().filter(|(_, n)| **n != Node::Dir).map(|(k, _)| k).collect();
                    if files.is_empty() { continue; }
                    let p = files[rng.below(files.len() as u64) as usize];
                    let Some(Node::File(is)) = m.nodes.get(p) else { unreachable!() };
                    let id = v.hold(p).unwrap();
                    assert_eq!(id.1, is.len() as u64);
                    open.push((id.0, is.clone()));
                    if open.len() > 5 { let id = open.remove(rng.below(5) as usize).0; v.release(id); assert_eq!(v.held_read(id, 0, 1), Err(FsError::NotFound)); }
                    continue;
                }
                13 | 14 => {
                    let p = rng.path();
                    let r = v.begin(&p, 0);
                    let may = m.is_dir(parent(&p)) && !m.is_dir(&p);
                    if let Ok(id) = r { coming.push((id, p.clone(), Vec::new())); }
                    if coming.len() > 4 { let id = coming.remove(rng.below(4) as usize).0; v.abandon(id); assert_eq!(v.put(id, b"x"), Err(FsError::NotFound)); }
                    (format!("begin {}", p), r.is_ok(), may)
                }
                15..=18 if !coming.is_empty() => {
                    let k = rng.below(coming.len() as u64) as usize;
                    for _ in 0..1 + rng.below(4) { let x = rng.data(); v.put(coming[k].0, &x).unwrap(); coming[k].2.extend(x); }
                    continue;
                }
                19 if !coming.is_empty() => {
                    let (id, p, x) = coming.remove(rng.below(coming.len() as u64) as usize);
                    (format!("finish {} ({} bytes)", p, x.len()), v.finish(id, &p).is_ok(), m.write(&p, &x, false))
                }
                0 | 1 => { let p = rng.path(); (format!("mkdir {}", p), v.make_dir(&p).is_ok(), m.mkdir(&p)) }
                2..=4 => { let p = rng.path(); let x = rng.data(); (format!("write {} ({} bytes)", p, x.len()), v.write(&p, &x, false).is_ok(), m.write(&p, &x, false)) }
                5 => { let p = rng.path(); let x = rng.data(); (format!("append {} ({} bytes)", p, x.len()), v.write(&p, &x, true).is_ok(), m.write(&p, &x, true)) }
                6 => {
                    let p = rng.path();
                    let cur = match m.nodes.get(&p) { Some(Node::File(x)) => x.clone(), _ => Vec::new() };
                    let keep = if cur.is_empty() { 0 } else { rng.below(cur.len() as u64) as usize };
                    (format!("truncate {} to {}", p, keep), v.write(&p, &cur[..keep], false).is_ok(), m.write(&p, &cur[..keep], false))
                }
                7 | 8 => { let p = rng.path(); (format!("remove {}", p), v.remove(&p).is_ok(), m.remove(&p)) }
                _ => { let (a, b) = (rng.path(), rng.path()); (format!("rename {} {}", a, b), v.rename(&a, &b).is_ok(), m.rename(&a, &b)) }
            };
            let at = format!("{} seed {} step {}", kind, seed, step);
            assert_eq!(ok, want, "{}: {} succeeded on the volume: {}, in the model: {}", at, what, ok, want);
            for (id, is) in &open { held(&mut *v, *id, is, &at); }
            if step % 20 == 19 { compare(&mut *v, &m, &at); }
            if step % 100 == 99 {
                v.sync().unwrap();
                // What was coming, and what was there only for those that held it, is free on the disk already.
                for c in coming.drain(..) { v.abandon(c.0); }
                let free = v.capacity().1;
                drop(v);
                open.clear();
                v = mount(d.clone());
                assert_eq!(v.capacity().1, free, "{}: free", at);
                compare(&mut *v, &m, &format!("{} after remount", at));
                let problems = v.check().unwrap();
                assert!(problems.is_empty(), "{}: check: {:?}", at, problems);
            }
        }
        v.sync().unwrap();
        drop(v);
        std::fs::write(&img, &d.0.borrow().0).unwrap();
        let (ok, out) = sh(&fsck.replace("{i}", &img));
        let _ = std::fs::remove_file(&img);
        assert!(ok, "{} seed {}: {}: {}", kind, seed, fsck, out);
    }
}

#[test]
fn fat32_matches_the_model() {
    if !(tool("mkfs.fat") && tool("fsck.fat")) { return; }
    model("fat32", "truncate -s 40M {i} && mkfs.fat -F 32 -n MODEL {i} >/dev/null", "fsck.fat -n {i}",
        &|d| Box::new(fat::Fat::mount(d, false).unwrap()));
}

#[test]
fn exfat_matches_the_model() {
    if !(tool("mkfs.exfat") && tool("fsck.exfat")) { return; }
    model("exfat", "truncate -s 32M {i} && mkfs.exfat -L MODEL {i} >/dev/null", "fsck.exfat -n {i}",
        &|d| Box::new(exfat::ExFat::mount(d, false).unwrap()));
}

#[test]
fn ext4_matches_the_model() {
    if !(tool("mkfs.ext4") && tool("e2fsck")) { return; }
    model("ext4", "truncate -s 32M {i} && mkfs.ext4 -q -F {i}", "e2fsck -fn {i}",
        &|d| Box::new(ext::Ext::mount(d, false).unwrap()));
}
