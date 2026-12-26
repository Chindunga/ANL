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
//!   size, modification time, object id), and the access list and tags of those that have some.
//!
//! A file longer than [`PIECE`] is kept in pieces of that length, each an object; one more object names them in
//! order, and stands in the snapshot as `*<id>`. So no file has to fit into memory, and of a long file that changed
//! only the pieces that differ are written. A line `A` after an item has its access list and tags. Versions before
//! 2026-12-26 know neither and refuse such a snapshot as a whole, so they never take the pieces for unused objects.
//!
//! Making a backup, thinning, checking and putting back go in small steps (`steps`), between which others get their turn.
//!
//! A backup is incremental: a file whose size, time and owner match the previous snapshot keeps its object
//! without being read again; a new object is written only for contents the store does not hold. That needs times
//! that move: until 2026-12-25 the system volume dated every file with the start of the machine, so a file changed
//! without changing its size could be taken for the same one. Snapshots say since then that their times can be
//! trusted; after one that does not say so everything is read again. Thinning
//! keeps every snapshot of the last day, the newest of each day for a month and of each week after that,
//! then deletes the objects no snapshot names any more. When the disk is full the oldest snapshots go first.
pub mod steps;
#[cfg(test)]
mod tests;
use crate::{Result, Volume};
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use aurafs::{Attrs, AuraFs, BlockDevice, Cred, FsError, Sphere};
use aurora_crypto::{aead, hex, kdf, rng, sha256, unhex, unhex_n};

pub const ROOT: &str = "/Aurora Backups";
/// A longer file is kept in pieces of this length.
pub const PIECE: usize = 1 << 20;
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
    /// The object with its contents, or (`long`) with the ids of its pieces.
    pub id: [u8; 32],
    pub long: bool,
    pub attrs: Attrs,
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
    /// Snapshots thinned, the oldest ones that had to go because the disk was full, and objects dropped with them.
    pub thinned: u32,
    pub for_room: u32,
    pub dropped: u32,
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

/// The access list and tags as the line after their item has them, and back.
fn attrs_line(a: &Attrs) -> String {
    let acl: Vec<String> = a.acl.iter().map(|(u, r)| format!("{}:{}", u, r)).collect();
    let tags: Vec<String> = a.xattrs.iter().map(|(k, v)| format!("{}={}", hex(k.as_bytes()), hex(v))).collect();
    format!("A\t{}\t{}\n", acl.join(","), tags.join(","))
}
fn attrs_of(acl: &str, tags: &str) -> Option<Attrs> {
    let mut a = Attrs::default();
    for e in acl.split(',').filter(|e| !e.is_empty()) { let (u, r) = e.split_once(':')?; a.acl.push((u.parse().ok()?, r.parse().ok()?)); }
    for e in tags.split(',').filter(|e| !e.is_empty()) { let (k, v) = e.split_once('=')?; a.xattrs.push((String::from_utf8(unhex(k)?).ok()?, unhex(v)?)); }
    Some(a)
}

/// The items of `snap` at `path` and under it.
pub fn under<'a>(snap: &'a mut [Item], path: &str) -> impl Iterator<Item = &'a mut Item> {
    let (path, base) = (path.to_string(), path.trim_end_matches('/').to_string());
    snap.iter_mut().filter(move |i| i.path == path || i.path.strip_prefix(base.as_str()).is_some_and(|r| r.starts_with('/')))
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
        let mut out: Vec<Item> = Vec::new();
        let mut dated = false;
        for l in text.lines() {
            let f: Vec<&str> = l.splitn(7, '\t').collect();
            if let (["A", acl, tags], Some(i)) = (&f[..], out.last_mut()) { i.attrs = attrs_of(acl, tags).ok_or(FsError::Corrupt)?; continue; }
            if f.len() != 7 { return Err(FsError::Corrupt); }
            dated |= f[0] == "D" && f[5] == "+";
            let num = |s: &str| s.parse::<u64>().map_err(|_| FsError::Corrupt);
            let (long, id) = match f[5].strip_prefix('*') { Some(id) => (true, id), None => (false, f[5]) };
            out.push(Item {
                dir: f[0] == "D", owner: num(f[1])? as u32, sphere: sphere_of(num(f[2])? as u8), size: num(f[3])?, mtime: num(f[4])?,
                id: if f[0] == "D" { [0; 32] } else { unhex_n(id).ok_or(FsError::Corrupt)? }, long, path: f[6].to_string(), attrs: Attrs::default(),
            });
        }
        Ok((out, dated))
    }

    pub(crate) fn save(&self, vol: &mut dyn Volume, t: u64, items: &[Item], folder: &str) -> Result<()> {
        let mut text = String::new();
        for i in items {
            text.push_str(&format!("{}\t{}\t{}\t{}\t{}\t{}\t{}\n", if i.dir { "D" } else { "F" }, i.owner, i.sphere as u8, i.size, i.mtime,
                if i.dir { String::from(folder) } else if i.long { format!("*{}", hex(&i.id)) } else { hex(&i.id) }, i.path));
            if !i.attrs.is_empty() { text.push_str(&attrs_line(&i.attrs)); }
        }
        vol.write(&self.snap_path(t), &aead::seal(&self.enc, format!("snapshot {}", t).as_bytes(), text.as_bytes()), false)
    }

    /// An object, checked against its id.
    fn object(&self, vol: &mut dyn Volume, id: &[u8; 32]) -> Result<Vec<u8>> {
        let blob = vol.read(&self.object_path(id))?;
        let data = aead::open(&self.enc, id, &blob).ok_or(FsError::Corrupt)?;
        if self.id_of(&data) != *id { return Err(FsError::Corrupt); }
        Ok(data)
    }
    /// The ids of the pieces that object `id` names.
    fn pieces(&self, vol: &mut dyn Volume, id: &[u8; 32]) -> Result<Vec<[u8; 32]>> {
        let (ids, rest) = { let b = self.object(vol, id)?; (b.chunks_exact(32).map(|c| c.try_into().unwrap()).collect(), b.len() % 32) };
        if rest != 0 { return Err(FsError::Corrupt); }
        Ok(ids)
    }

    /// Backs up everything on `src` except paths under `skip`, as snapshot `now` (or the next free second), without thinning.
    pub fn backup<D: BlockDevice>(&self, src: &mut AuraFs<D>, vol: &mut dyn Volume, now: u64, skip: &[&str]) -> Result<Report> {
        let mut m = steps::Making::begin(self, src, vol, now, skip)?;
        while !m.saved() { if let Err(e) = m.step(self, src, vol) { m.stop(src); return Err(e); } }
        Ok(m.report)
    }

    /// The contents of a file in a snapshot, checked against their ids. Of a long file all of it, in memory.
    pub fn read(&self, vol: &mut dyn Volume, item: &Item) -> Result<Vec<u8>> {
        let mut all = Vec::new();
        self.each_piece(vol, item, &mut |p| { all.try_reserve(p.len()).map_err(|_| FsError::NoMemory)?; all.extend_from_slice(p); Ok(()) })?;
        Ok(all)
    }
    /// The same, piece by piece.
    pub fn each_piece(&self, vol: &mut dyn Volume, item: &Item, f: &mut dyn FnMut(&[u8]) -> Result<()>) -> Result<()> {
        if item.dir { return Err(FsError::IsDir); }
        if !item.long { return f(&self.object(vol, &item.id)?); }
        for id in self.pieces(vol, &item.id)? { f(&self.object(vol, &id)?)?; }
        Ok(())
    }

    /// Puts `path` (a file, or a folder and everything under it) from `snap` back onto `dst` at `to`, with the
    /// owners, spheres, access lists and tags it had. Only what `c` owns, unless `c` is the admin. Nothing is
    /// overwritten: an existing target is an error. Returns the files restored.
    pub fn restore<D: BlockDevice>(&self, vol: &mut dyn Volume, snap: &[Item], path: &str, dst: &mut AuraFs<D>, to: &str, c: &Cred) -> Result<u32> {
        let mut r = steps::Restoring::begin(snap, path, dst, to, c)?;
        loop { match r.step(self, vol, dst) { Ok(true) => return Ok(r.files), Ok(false) => {} Err(e) => { r.stop(dst); return Err(e); } } }
    }
    /// Puts one file or folder back at `to`, where nothing is.
    pub fn put_back<D: BlockDevice>(&self, vol: &mut dyn Volume, item: &Item, dst: &mut AuraFs<D>, to: &str) -> Result<()> {
        let mut r = steps::Restoring::one(item, to);
        loop { match r.step(self, vol, dst) { Ok(true) => return Ok(()), Ok(false) => {} Err(e) => { r.stop(dst); return Err(e); } } }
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
        let mut t = steps::Thinning::by_age(self.snapshots(vol)?, now);
        while !t.step(self, vol)? {}
        Ok((t.gone, t.dropped))
    }

    /// Checks that every snapshot opens and every object it names is present, opens and matches its id.
    pub fn verify(&self, vol: &mut dyn Volume) -> Result<Vec<String>> {
        let mut v = steps::Checking::begin(self, vol)?;
        while !v.step(self, vol) {}
        Ok(v.wrong)
    }
}
