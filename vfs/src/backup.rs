//! Time Machine style backups of the system volume onto another disk.
//!
//! A backup store is a folder `/Aurora Backups/<name>` on any writable volume (FAT, exFAT, ext, AuraFS):
//!
//! * `key`: the store's master key, wrapped under a passphrase (Argon2id), so the store can be opened on
//!   another machine after this one is lost.
//! * `objects/xx/<id>`: file contents, one object per distinct content. The id is a keyed SHA-256 of the
//!   contents, so equal files are stored once and an id says nothing about the contents without the key.
//!   Each object is sealed with XChaCha20-Poly1305 under a key derived from the master key, with its id as
//!   associated data.
//! * `snapshots/<time>.snap`: one sealed manifest per backup: every folder and file (path, owner, sphere,
//!   size, modification time, object id).
//!
//! A backup is incremental: a file whose size, time and owner match the previous snapshot keeps its object
//! without being read again; a new object is written only for contents the store does not hold. That needs times
//! that move: until 2026-12-25 the system volume dated every file with the start of the machine, so a file changed
//! without changing its size could be taken for the same one. Snapshots say since then that their times can be
//! trusted; after one that does not say so everything is read again. Thinning
//! keeps every snapshot of the last day, the newest of each day for a month and of each week after that,
//! then deletes the objects no snapshot names any more.
use crate::{Result, Volume};
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use aurafs::{AuraFs, BlockDevice, Cred, FsError, NodeKind, Sphere};
use aurora_crypto::{aead, hex, kdf, rng, sha256, unhex_n};

pub const ROOT: &str = "/Aurora Backups";
/// Files whose time lies within this many seconds of the last snapshot are read again.
const SETTLE: u64 = 120;
const DAY: u64 = 86_400;
/// What a folder's line has in the place of an object id (`-` before the times could be trusted).
const DATED: &str = "+";

/// One folder or file in a snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub path: String,
    pub dir: bool,
    pub owner: u32,
    pub sphere: Sphere,
    pub size: u64,
    pub mtime: u64,
    pub id: [u8; 32],
}

/// What one backup did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub time: u64,
    pub folders: u32,
    pub files: u32,
    /// Files whose contents were already in the store (unchanged, or a copy of another file).
    pub reused: u32,
    pub new_objects: u32,
    pub new_bytes: u64,
    /// Encrypted files whose owner's key was not available: the previous version was kept.
    pub locked_kept: u32,
    /// The same, with no previous version: not in this snapshot.
    pub locked_missing: u32,
    pub unreadable: u32,
}

/// An open store: where it lives and its keys (zeroed when dropped).
pub struct Store {
    pub folder: String,
    enc: [u8; 32],
    ids: [u8; 32],
}

impl Drop for Store {
    fn drop(&mut self) {
        for b in self.enc.iter_mut().chain(self.ids.iter_mut()) { unsafe { core::ptr::write_volatile(b, 0) }; }
    }
}

fn sphere_of(v: u8) -> Sphere { match v { 1 => Sphere::Public, 2 => Sphere::System, _ => Sphere::Private } }

fn ensure_dir(vol: &mut dyn Volume, path: &str) -> Result<()> {
    match vol.make_dir(path) { Ok(()) | Err(FsError::Exists) => Ok(()), Err(e) => Err(e) }
}

/// Folders under [`ROOT`] that hold a store.
pub fn stores(vol: &mut dyn Volume) -> Vec<String> {
    let Ok(list) = vol.list(ROOT) else { return Vec::new() };
    let mut v: Vec<String> = list.into_iter().filter(|e| e.dir).map(|e| e.name)
        .filter(|n| vol.stat(&format!("{}/{}/key", ROOT, n)).is_ok()).collect();
    v.sort();
    v
}

/// Makes a new store `name` on `vol`, its master key wrapped under `pass`. Returns it and the master key.
pub fn create(vol: &mut dyn Volume, name: &str, pass: &[u8], cost: kdf::Cost) -> Result<(Store, [u8; 32])> {
    if name.is_empty() || name.contains('/') { return Err(FsError::InvalidName); }
    let folder = format!("{}/{}", ROOT, name);
    if vol.stat(&format!("{}/key", folder)).is_ok() { return Err(FsError::Exists); }
    ensure_dir(vol, ROOT)?;
    ensure_dir(vol, &folder)?;
    ensure_dir(vol, &format!("{}/objects", folder))?;
    ensure_dir(vol, &format!("{}/snapshots", folder))?;
    let master = rng::bytes::<32>();
    let salt = rng::bytes::<16>();
    let kek = kdf::argon2id(pass, &salt, cost).ok_or(FsError::InvalidName)?;
    let wrapped = aead::seal(&kek, b"aurora backup key", &master);
    let text = format!("aurora-backup 1\nsalt {}\ncost {} {}\nkey {}\n", hex(&salt), cost.m_kib, cost.t, hex(&wrapped));
    vol.write(&format!("{}/key", folder), text.as_bytes(), false)?;
    vol.sync()?;
    Ok((with_key(&folder, &master), master))
}

/// Opens store `name` with its passphrase. `Denied` for a wrong one.
pub fn open(vol: &mut dyn Volume, name: &str, pass: &[u8]) -> Result<(Store, [u8; 32])> {
    let folder = format!("{}/{}", ROOT, name);
    let raw = vol.read(&format!("{}/key", folder))?;
    let text = String::from_utf8_lossy(&raw).into_owned();
    let field = |k: &str| text.lines().find_map(|l| l.strip_prefix(k).map(str::trim).map(String::from));
    if !text.starts_with("aurora-backup 1") { return Err(FsError::Unsupported); }
    let salt: [u8; 16] = field("salt ").and_then(|s| unhex_n(&s)).ok_or(FsError::Corrupt)?;
    let cost = field("cost ").and_then(|c| {
        let mut it = c.split_whitespace().map(|x| x.parse::<u32>().ok());
        Some(kdf::Cost { m_kib: it.next()??, t: it.next()??, p: 1 })
    }).filter(|c| kdf::sane(*c)).ok_or(FsError::Corrupt)?;
    let wrapped = field("key ").and_then(|k| aurora_crypto::unhex(&k)).ok_or(FsError::Corrupt)?;
    let kek = kdf::argon2id(pass, &salt, cost).ok_or(FsError::Corrupt)?;
    let master: [u8; 32] = aead::open(&kek, b"aurora backup key", &wrapped).ok_or(FsError::Denied)?.try_into().map_err(|_| FsError::Corrupt)?;
    Ok((with_key(&folder, &master), master))
}

/// A store whose master key is already known (kept by the system between backups).
pub fn with_key(folder: &str, master: &[u8; 32]) -> Store {
    Store {
        folder: folder.to_string(),
        enc: kdf::derive(master, b"aurora backup", b"objects and snapshots"),
        ids: kdf::derive(master, b"aurora backup", b"content ids"),
    }
}

impl Store {
    fn id_of(&self, data: &[u8]) -> [u8; 32] { sha256(&[&self.ids, &(data.len() as u64).to_le_bytes(), data]) }
    fn object_path(&self, id: &[u8; 32]) -> String { let h = hex(id); format!("{}/objects/{}/{}", self.folder, &h[..2], h) }
    fn snap_path(&self, t: u64) -> String { format!("{}/snapshots/{}.snap", self.folder, t) }

    /// Times of every snapshot, oldest first.
    pub fn snapshots(&self, vol: &mut dyn Volume) -> Result<Vec<u64>> {
        let mut v: Vec<u64> = vol.list(&format!("{}/snapshots", self.folder))?.into_iter()
            .filter_map(|e| e.name.strip_suffix(".snap").and_then(|t| t.parse().ok())).collect();
        v.sort_unstable();
        Ok(v)
    }

    /// The contents of snapshot `t`.
    pub fn load(&self, vol: &mut dyn Volume, t: u64) -> Result<Vec<Item>> { self.load_all(vol, t).map(|(items, _)| items) }

    /// The same, and whether its times can be trusted: its folders have `+` where files have their object.
    fn load_all(&self, vol: &mut dyn Volume, t: u64) -> Result<(Vec<Item>, bool)> {
        let blob = vol.read(&self.snap_path(t))?;
        let raw = aead::open(&self.enc, format!("snapshot {}", t).as_bytes(), &blob).ok_or(FsError::Corrupt)?;
        let text = String::from_utf8(raw).map_err(|_| FsError::Corrupt)?;
        let mut out = Vec::new();
        let mut dated = false;
        for l in text.lines() {
            let f: Vec<&str> = l.splitn(7, '\t').collect();
            if f.len() != 7 { return Err(FsError::Corrupt); }
            dated |= f[0] == "D" && f[5] == "+";
            let num = |s: &str| s.parse::<u64>().map_err(|_| FsError::Corrupt);
            out.push(Item {
                dir: f[0] == "D", owner: num(f[1])? as u32, sphere: sphere_of(num(f[2])? as u8), size: num(f[3])?, mtime: num(f[4])?,
                id: if f[0] == "D" { [0; 32] } else { unhex_n(f[5]).ok_or(FsError::Corrupt)? }, path: f[6].to_string(),
            });
        }
        Ok((out, dated))
    }

    pub(crate) fn save(&self, vol: &mut dyn Volume, t: u64, items: &[Item], folder: &str) -> Result<()> {
        let mut text = String::new();
        for i in items {
            text.push_str(&format!("{}\t{}\t{}\t{}\t{}\t{}\t{}\n", if i.dir { "D" } else { "F" }, i.owner, i.sphere as u8, i.size, i.mtime,
                if i.dir { String::from(folder) } else { hex(&i.id) }, i.path));
        }
        vol.write(&self.snap_path(t), &aead::seal(&self.enc, format!("snapshot {}", t).as_bytes(), text.as_bytes()), false)
    }

    /// Backs up everything on `src` except paths under `skip`, as snapshot `now` (or the next free second).
    pub fn backup<D: BlockDevice>(&self, src: &mut AuraFs<D>, vol: &mut dyn Volume, now: u64, skip: &[&str]) -> Result<Report> {
        let times = self.snapshots(vol)?;
        // File times move in steps, so a file changed soon after the last snapshot can keep its size and time: those
        // are read again rather than trusted.
        let (prev, dated) = match times.last() { Some(&t) => self.load_all(vol, t)?, None => (Vec::new(), true) };
        let prev: BTreeMap<String, Item> = prev.into_iter().map(|i| (i.path.clone(), i)).collect();
        let settled = times.last().filter(|_| dated).map_or(0, |&t| t.saturating_sub(SETTLE));
        let mut found: Vec<(String, aurafs::Listing)> = Vec::new();
        let skipped = |p: &str| skip.iter().any(|s| p == *s || p.strip_prefix(s).is_some_and(|r| r.starts_with('/')));
        src.walk(&Cred::KERNEL, "/", &mut |p, l| if !skipped(p) { found.push((p.to_string(), l.clone())); })?;
        let mut r = Report { time: times.last().map_or(now, |&l| now.max(l + 1)), ..Report::default() };
        let mut items = Vec::with_capacity(found.len());
        let mut written: BTreeSet<[u8; 32]> = BTreeSet::new();
        for (path, l) in found {
            if l.kind == NodeKind::Dir {
                r.folders += 1;
                items.push(Item { path, dir: true, owner: l.owner, sphere: l.sphere, size: 0, mtime: l.mtime, id: [0; 32] });
                continue;
            }
            let old = prev.get(&path).filter(|o| !o.dir);
            if let Some(o) = old.filter(|o| o.size == l.size && o.mtime == l.mtime && l.mtime < settled && o.owner == l.owner && o.sphere == l.sphere) {
                r.files += 1;
                r.reused += 1;
                items.push(o.clone());
                continue;
            }
            let data = match src.read_file(&Cred::KERNEL, &path) {
                Ok(d) => d,
                Err(FsError::Locked) => {
                    match old { Some(o) => { r.locked_kept += 1; r.files += 1; items.push(o.clone()); } None => r.locked_missing += 1 }
                    continue;
                }
                Err(_) => {
                    r.unreadable += 1;
                    if let Some(o) = old { r.files += 1; items.push(o.clone()); }
                    continue;
                }
            };
            let id = self.id_of(&data);
            let at = self.object_path(&id);
            if written.contains(&id) || vol.stat(&at).is_ok() {
                r.reused += 1;
            } else {
                ensure_dir(vol, &at[..at.rfind('/').unwrap()])?;
                vol.write(&at, &aead::seal(&self.enc, &id, &data), false)?;
                written.insert(id);
                r.new_objects += 1;
                r.new_bytes += data.len() as u64;
            }
            r.files += 1;
            items.push(Item { path, dir: false, owner: l.owner, sphere: l.sphere, size: l.size, mtime: l.mtime, id });
        }
        // Objects first, then the snapshot that names them: a backup cut short leaves no snapshot behind.
        vol.sync()?;
        self.save(vol, r.time, &items, DATED)?;
        vol.sync()?;
        Ok(r)
    }

    /// The contents of a file in a snapshot, checked against its id.
    pub fn read(&self, vol: &mut dyn Volume, item: &Item) -> Result<Vec<u8>> {
        if item.dir { return Err(FsError::IsDir); }
        let blob = vol.read(&self.object_path(&item.id))?;
        let data = aead::open(&self.enc, &item.id, &blob).ok_or(FsError::Corrupt)?;
        if self.id_of(&data) != item.id { return Err(FsError::Corrupt); }
        Ok(data)
    }

    /// Puts `path` (a file, or a folder and everything under it) from `snap` back onto `dst` at `to`, with the
    /// owners and spheres it had. Only what `c` owns, unless `c` is the admin. Nothing is overwritten: an
    /// existing target is an error. Returns the files restored.
    pub fn restore<D: BlockDevice>(&self, vol: &mut dyn Volume, snap: &[Item], path: &str, dst: &mut AuraFs<D>, to: &str, c: &Cred) -> Result<u32> {
        let path = aurafs::normalize("/", path);
        let under = |p: &str| p == path || path == "/" || p.strip_prefix(path.as_str()).is_some_and(|r| r.starts_with('/'));
        let picked: Vec<&Item> = snap.iter().filter(|i| under(&i.path)).collect();
        if picked.is_empty() { return Err(FsError::NotFound); }
        if !c.admin && picked.iter().any(|i| i.owner != c.uid) { return Err(FsError::Denied); }
        if dst.stat(&Cred::KERNEL, to).is_ok() { return Err(FsError::Exists); }
        let mut n = 0;
        for i in picked {
            let target = format!("{}{}", to, &i.path[path.len()..]);
            if i.dir {
                match dst.provision_dir(&target, i.owner, i.sphere) { Ok(()) | Err(FsError::Exists) => {} Err(e) => return Err(e) }
            } else {
                let data = self.read(vol, i)?;
                dst.provision_file(&target, i.owner, i.sphere, NodeKind::File, &data)?;
                n += 1;
            }
        }
        Ok(n)
    }

    /// Snapshot times thinning keeps at `now`: all of the last day, the newest of each day for 30 days, the
    /// newest of each week before that.
    pub fn keep(times: &[u64], now: u64) -> BTreeSet<u64> {
        let mut keep = BTreeSet::new();
        let mut seen: BTreeMap<(u8, u64), u64> = BTreeMap::new();
        for &t in times {
            let age = now.saturating_sub(t);
            if age < DAY { keep.insert(t); continue; }
            let bucket = if age < 30 * DAY { (0, t / DAY) } else { (1, t / (7 * DAY)) };
            let e = seen.entry(bucket).or_insert(t);
            if t > *e { *e = t; }
        }
        keep.extend(seen.into_values());
        if let Some(&last) = times.last() { keep.insert(last); }
        keep
    }

    /// Deletes the snapshots [`Store::keep`] drops, then every object no remaining snapshot names.
    /// Returns (snapshots removed, objects removed).
    pub fn thin(&self, vol: &mut dyn Volume, now: u64) -> Result<(u32, u32)> {
        let times = self.snapshots(vol)?;
        let keep = Self::keep(&times, now);
        let mut gone = 0;
        for t in times.iter().filter(|t| !keep.contains(t)) { vol.remove(&self.snap_path(*t))?; gone += 1; }
        let mut live = BTreeSet::new();
        for &t in &keep { for i in self.load(vol, t)? { if !i.dir { live.insert(hex(&i.id)); } } }
        let mut dropped = 0;
        let objects = format!("{}/objects", self.folder);
        for d in vol.list(&objects)?.into_iter().filter(|d| d.dir) {
            let dir = format!("{}/{}", objects, d.name);
            for f in vol.list(&dir)? {
                if !live.contains(&f.name) { vol.remove(&format!("{}/{}", dir, f.name))?; dropped += 1; }
            }
        }
        vol.sync()?;
        Ok((gone, dropped))
    }

    /// Checks that every snapshot opens and every object it names is present, opens and matches its id.
    pub fn verify(&self, vol: &mut dyn Volume) -> Result<Vec<String>> {
        let mut p = Vec::new();
        let mut checked = BTreeSet::new();
        for t in self.snapshots(vol)? {
            let items = match self.load(vol, t) { Ok(i) => i, Err(_) => { p.push(format!("snapshot {} does not open", t)); continue; } };
            for i in items.iter().filter(|i| !i.dir) {
                if !checked.insert(i.id) { continue; }
                match self.read(vol, i) {
                    Ok(_) => {}
                    Err(FsError::NotFound) => p.push(format!("{} (snapshot {}): its contents are missing from the store", i.path, t)),
                    Err(FsError::Corrupt) => p.push(format!("{} (snapshot {}): its contents are damaged (they do not authenticate)", i.path, t)),
                    Err(e) => p.push(format!("{} (snapshot {}): {}", i.path, t, e.as_str())),
                }
                if p.len() >= 50 { return Ok(p); }
            }
        }
        Ok(p)
    }
}
