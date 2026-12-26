//! What an update server offers: one signed list, and the files it names.
//!
//! The list is text:
//!
//! ```text
//! aurora-updates 1
//! generation 42                                     counts up with every list
//! made 2026-12-25
//! until 2027-01-08                                  the last day it counts: a server cut off from its keeper, or one
//!                                                   that hides newer lists, is noticed
//! package 48213 <SHA-256, hex> viewer-1.2.0.aap     its size, its digest, where it is, seen from the list
//!  name=viewer                                      the package's manifest, each line after one space
//!  version=1.2.0
//! delta 220 <SHA-256, hex> viewer-1.1.0-1.2.0.aad viewer 1.1.0 1.2.0
//! revoked 180 <SHA-256, hex> revoked 7              the newest revocation list, and its generation
//! system 15204352 <SHA-256, hex> aurora-0.1.2.efi   a version of the system itself
//!  version=0.1.2
//!  manifest=<hex>                                   its signed manifest (`aurora_crypto::update`), which has its generation
//! ```
//!
//! A word a system does not know starts an entry it passes over. The list is signed (`aurora_crypto::sign`, under the
//! name [`LIST_NAME`]) with the build key, or with a key of its own that the build key vouches for until a day
//! ([`certify`]), so that the build key need not be where lists are made. Whoever holds that key can offer packages and
//! hide them, never make one: a package's own signature is checked as ever, and so is that of a system.
use crate::developer::{date_text, parse_date, Date};
use crate::{parse_manifest, parse_version, valid_name, Manifest};
use alloc::string::String;
use alloc::vec::Vec;
use aurora_crypto::sign::{self, Check};
use aurora_crypto::update;

pub const LIST_NAME: &str = "aurora-updates";
const KEY_NAME: &str = "aurora-update-key";
const TRAILER: &[u8; 8] = b"AURAUPD1";
/// The largest list, the most entries in one, and the largest file one may name.
pub const LIST_MAX: usize = 1 << 20;
pub const ITEMS_MAX: usize = 4096;
pub const FILE_MAX: u64 = 16 << 20;
/// The largest system: what the boot selector takes.
pub const SYSTEM_MAX: u64 = 32 << 20;
const PATH_MAX: usize = 128;
const CERT_MAX: usize = 512;

pub type Version = (u16, u16, u16);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum What { Package(Manifest), Delta { name: String, from: Version, to: Version }, Revoked(u64), System(System) }

/// A version of the system itself: `generation` is what counts, and `version` is for people.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct System { pub generation: u64, pub version: Version, pub manifest: Vec<u8> }

impl System {
    /// From its signed manifest, which has to be that of a file with this size and digest. Whose signature it is, is not
    /// looked at here.
    pub fn new(version: Version, manifest: &[u8], size: u64, sha256: &[u8; 32]) -> Option<System> {
        let h = update::read_header(manifest).ok().filter(|h| h.size == size && h.digest == *sha256)?;
        Some(System { generation: h.generation, version, manifest: manifest.to_vec() })
    }
}
/// What a system is called for people.
pub const SYSTEM_NAME: &str = "AuroraOS";

/// A file on the server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item { pub size: u64, pub sha256: [u8; 32], pub path: String, pub what: What }

impl Item {
    pub fn name(&self) -> &str { match &self.what { What::Package(m) => &m.name, What::Delta { name, .. } => name, What::Revoked(_) => "", What::System(_) => SYSTEM_NAME } }
    /// The version it leads to.
    pub fn version(&self) -> Version { match &self.what { What::Package(m) => m.version, What::Delta { to, .. } => *to, What::Revoked(_) => (0, 0, 0), What::System(s) => s.version } }
    /// What the file is called once it is here.
    pub fn file(&self) -> String { match &self.what { What::Package(m) => package_file(&m.name, m.version), What::Delta { name, from, to } => delta_file(name, *from, *to), What::Revoked(_) => String::from(REVOKED_FILE), What::System(s) => system_file(s.generation) } }
}

/// What the list itself and the revocation list are called when they are handed on.
pub const LIST_FILE: &str = "list";
pub const REVOKED_FILE: &str = "revoked";
pub fn package_file(name: &str, v: Version) -> String { alloc::format!("{}-{}.aap", name, version_text(v)) }
pub fn delta_file(name: &str, from: Version, to: Version) -> String { alloc::format!("{}-{}-{}.aad", name, version_text(from), version_text(to)) }
pub fn system_file(generation: u64) -> String { alloc::format!("{}{}", SYSTEM_FILE, generation) }
pub const SYSTEM_FILE: &str = "system-";
/// What is installed without anybody asking, once the server has brought it. An administrator chooses.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Auto {
    #[default]
    Off,
    /// Programs, while nobody uses them.
    Programs,
    /// The system too: it starts with the next restart, on trial.
    All,
}
impl Auto {
    pub const ALL: [Auto; 3] = [Auto::Off, Auto::Programs, Auto::All];
    /// As the setting has it.
    pub fn name(self) -> &'static str { match self { Auto::Off => "off", Auto::Programs => "programs", Auto::All => "all" } }
    pub fn of(name: &str) -> Option<Auto> { Auto::ALL.into_iter().find(|a| a.name() == name) }
}

pub fn version_text(v: Version) -> String { alloc::format!("{}.{}.{}", v.0, v.1, v.2) }

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct List { pub generation: u64, pub made: Date, pub until: Date, pub items: Vec<Item> }

/// The server in a web address, for people.
pub fn host(server: &str) -> String { String::from(server.split("://").last().unwrap_or("").split('/').next().unwrap_or("")) }

/// Where a file is, seen from the list: plain names, never up.
pub fn path_ok(p: &str) -> bool {
    !p.is_empty() && p.len() <= PATH_MAX && p.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b'/')) && p.split('/').all(|s| !s.is_empty() && !s.starts_with('.'))
}

impl List {
    pub fn text(&self, manifest: &dyn Fn(&Item) -> String) -> String {
        let mut t = alloc::format!("aurora-updates 1\ngeneration {}\nmade {}\nuntil {}\n", self.generation, date_text(self.made), date_text(self.until));
        for i in &self.items {
            let sum = aurora_crypto::hex(&i.sha256);
            match &i.what {
                What::Package(_) => {
                    t.push_str(&alloc::format!("package {} {} {}\n", i.size, sum, i.path));
                    for l in manifest(i).lines().filter(|l| !l.is_empty()) { t.push(' '); t.push_str(l); t.push('\n'); }
                }
                What::Delta { name, from, to } => t.push_str(&alloc::format!("delta {} {} {} {} {} {}\n", i.size, sum, i.path, name, version_text(*from), version_text(*to))),
                What::Revoked(g) => t.push_str(&alloc::format!("revoked {} {} {} {}\n", i.size, sum, i.path, g)),
                What::System(s) => t.push_str(&alloc::format!("system {} {} {}\n version={}\n manifest={}\n", i.size, sum, i.path, version_text(s.version), aurora_crypto::hex(&s.manifest))),
            }
        }
        t
    }

    pub fn parse(body: &[u8]) -> Result<List, &'static str> {
        if body.len() > LIST_MAX { return Err("the list is too long"); }
        let text = core::str::from_utf8(body).map_err(|_| "the list is not text")?;
        let mut lines = text.lines().peekable();
        if lines.next() != Some("aurora-updates 1") { return Err("not a list of updates this system reads"); }
        let mut head = |word: &str| -> Option<&str> { lines.next()?.strip_prefix(word)?.strip_prefix(' ') };
        let generation = head("generation").and_then(|v| v.parse().ok()).ok_or("the list has no generation")?;
        let made = head("made").filter(|v| v.len() == 10).and_then(parse_date).ok_or("the list has no date")?;
        let until = head("until").filter(|v| v.len() == 10).and_then(parse_date).ok_or("the list has no last day")?;
        let mut items: Vec<Item> = Vec::new();
        while let Some(l) = lines.next() {
            if l.starts_with(' ') { return Err("a line of no entry in the list"); }
            let mut manifest = String::new();
            while let Some(m) = lines.next_if(|l| l.starts_with(' ')) { manifest.push_str(&m[1..]); manifest.push('\n'); }
            let mut w = l.split(' ');
            let kind = w.next().unwrap_or("");
            if !matches!(kind, "package" | "delta" | "revoked" | "system") { continue; }
            if items.len() == ITEMS_MAX { return Err("the list has too many entries"); }
            let size = w.next().and_then(|v| v.parse::<u64>().ok()).filter(|n| (1..=if kind == "system" { SYSTEM_MAX } else { FILE_MAX }).contains(n)).ok_or("an entry of a wrong size in the list")?;
            let sha256 = w.next().and_then(crate::unhex32).ok_or("an entry without a digest in the list")?;
            let path = w.next().filter(|p| path_ok(p)).ok_or("an entry in the list without a place")?;
            let what = if kind == "package" {
                // One for a newer system, say: the others count all the same.
                let Ok(m) = parse_manifest(manifest.as_bytes()) else { continue };
                What::Package(m)
            } else if kind == "system" {
                let v = |k: &str| manifest.lines().find_map(|l| l.strip_prefix(k)?.strip_prefix('='));
                let version = v("version").and_then(parse_version).ok_or("a system without a version in the list")?;
                let m = v("manifest").and_then(unhex).ok_or("a system without a manifest in the list")?;
                // Its manifest may be of a kind that a later system reads.
                if update::read_header(&m) == Err(update::Error::Format) { continue; }
                What::System(System::new(version, &m, size, &sha256).ok_or("a system whose manifest is of another file in the list")?)
            } else if kind == "revoked" {
                What::Revoked(w.next().and_then(|g| g.parse().ok()).ok_or("a revocation list without a number in the list")?)
            } else {
                let name = w.next().filter(|n| valid_name(n)).ok_or("a delta without a name in the list")?;
                let (from, to) = (w.next().and_then(parse_version), w.next().and_then(parse_version));
                let (Some(from), Some(to)) = (from, to) else { return Err("a delta without versions in the list") };
                if to <= from { return Err("a delta to an older version in the list"); }
                What::Delta { name: String::from(name), from, to }
            };
            if w.next().is_some() { return Err("an entry with too much in the list"); }
            items.push(Item { size, sha256, path: String::from(path), what });
        }
        Ok(List { generation, made, until, items })
    }

    /// Whether the list may be used on `today` by a system that has seen generation `seen`.
    pub fn fresh(&self, today: Date, seen: u64) -> Result<(), String> {
        if self.generation < seen { return Err(alloc::format!("its list is number {}, and number {} was there before", self.generation, seen)); }
        // Time zones: a list may be made "tomorrow".
        if day(self.made) > day(today) + 1 { return Err(alloc::format!("its list is of {}: this computer's clock is behind", date_text(self.made))); }
        if today > self.until { return Err(alloc::format!("its list counted until {}; there may be updates that it does not name", date_text(self.until))); }
        Ok(())
    }

    /// The newest package by this name.
    pub fn newest(&self, name: &str) -> Option<&Item> { self.items.iter().filter(|i| i.name() == name && matches!(i.what, What::Package(_))).max_by_key(|i| i.version()) }

    /// The newest system of more than generation `have`, and `reach` at most.
    pub fn system(&self, (have, reach): (u64, u64)) -> Option<(&Item, &System)> {
        self.items.iter().filter_map(|i| if let What::System(s) = &i.what { Some((i, s)) } else { None }).filter(|(_, s)| s.generation > have && s.generation <= reach).max_by_key(|(_, s)| s.generation)
    }

    /// What to fetch: a newer revocation list; for each program that is here, the way to its newest version, and what
    /// that needs besides; the programs a person asked for; and last, being the largest, a newer system. A delta is taken if it leads there from the version that
    /// is here and is less than half as long.
    pub fn wanted(&self, f: &Facts) -> Vec<&Item> {
        let (have, kept) = (&f.have[..], &f.kept[..]);
        let mut out: Vec<&Item> = self.items.iter().filter(|i| matches!(i.what, What::Revoked(g) if g > f.revoked)).max_by_key(|i| if let What::Revoked(g) = i.what { g } else { 0 }).into_iter().collect();
        for name in f.asked.iter().filter(|a| !have.iter().any(|(n, _)| n == *a)) {
            let Some(i) = self.newest(name).filter(|i| !out.contains(i)) else { continue };
            out.push(i);
            self.needs(i, have, &mut out);
        }
        for (name, version) in have {
            let Some(full) = self.newest(name).filter(|i| i.version() > *version) else { continue };
            let small = self.items.iter().filter(|i| matches!(&i.what, What::Delta { name: n, from, to } if n == name && from == version && *to == full.version()) && i.size * 2 < full.size).min_by_key(|i| i.size);
            out.push(if kept.contains(&full.file()) { full } else { small.unwrap_or(full) });
            self.needs(full, have, &mut out);
        }
        out.extend(f.system.and_then(|s| self.system(s)).map(|(i, _)| i));
        let mut seen: Vec<String> = kept.to_vec();
        out.retain(|i| { let f = i.file(); let new = !seen.contains(&f); if new { seen.push(f); } new });
        out
    }

    /// The packages `of` requires, and what those require, that are not here.
    fn needs<'a>(&'a self, of: &'a Item, have: &[(String, Version)], out: &mut Vec<&'a Item>) {
        let (mut look, mut next) = (alloc::vec![of], 0);
        while let Some(i) = look.get(next) {
            next += 1;
            let What::Package(m) = &i.what else { continue };
            for r in &m.requires {
                if have.iter().any(|(n, _)| n == r) || out.iter().any(|i| i.name() == r) { continue; }
                if let Some(i) = self.newest(r) { out.push(i); look.push(i); }
            }
        }
    }
}

/// What the kernel tells the daemon that fetches updates.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Facts {
    /// Where the list is; empty: nobody is to be asked.
    pub server: String,
    /// The build key.
    pub key: [u8; 32],
    /// The generation of the last list from this server, and when it came (seconds since 1970; 0: never).
    pub seen: u64,
    pub checked: u64,
    /// The generation of the revocation list in force.
    pub revoked: u64,
    /// The programs that are here; the files that are here already ([`Item::file`]); and the programs a person asked for.
    pub have: Vec<(String, Version)>,
    pub kept: Vec<String>,
    pub asked: Vec<String>,
    /// The generation of the newest system that is here or was tried, and the last one that can follow it; `None` where
    /// the system cannot be renewed from here, or not now.
    pub system: Option<(u64, u64)>,
}

impl Facts {
    pub fn text(&self) -> String {
        let mut t = alloc::format!("server {}\nkey {}\nseen {}\nchecked {}\nrevoked {}\n", self.server, aurora_crypto::hex(&self.key), self.seen, self.checked, self.revoked);
        for (n, v) in &self.have { t.push_str(&alloc::format!("have {} {}\n", n, version_text(*v))); }
        for k in &self.kept { t.push_str(&alloc::format!("kept {}\n", k)); }
        for a in &self.asked { t.push_str(&alloc::format!("asked {}\n", a)); }
        if let Some((have, reach)) = self.system { t.push_str(&alloc::format!("system {} {}\n", have, reach)); }
        t
    }

    pub fn parse(t: &str) -> Option<Facts> {
        let mut f = Facts::default();
        if t.chars().any(|c| c.is_control() && c != '\n') { return None; }
        for l in t.lines() {
            let (k, v) = l.split_once(' ')?;
            match k {
                "server" => f.server = String::from(v),
                "key" => f.key = crate::unhex32(v)?,
                "seen" => f.seen = v.parse().ok()?,
                "checked" => f.checked = v.parse().ok()?,
                "revoked" => f.revoked = v.parse().ok()?,
                "have" => { let (n, v) = v.split_once(' ')?; f.have.push((String::from(n), parse_version(v)?)); }
                "kept" => f.kept.push(String::from(v)),
                "asked" => f.asked.push(String::from(v)),
                "system" => { let (have, reach) = v.split_once(' ')?; f.system = Some((have.parse().ok()?, reach.parse().ok()?)); }
                _ => return None,
            }
        }
        Some(f)
    }
}

/// The day (UTC) a time in seconds since 1970 falls on.
pub fn date(unix: u64) -> Date {
    // Civil date from days (Howard Hinnant's algorithm); years start in March.
    let z = (unix / 86_400).min(2_900_000) as u32 + 719_468;
    let (era, doe) = (z / 146_097, z % 146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    ((yoe + era * 400 + u32::from(m <= 2)) as u16, m as u8, (doy - (153 * mp + 2) / 5 + 1) as u8)
}

/// Days since a fixed one, near enough to compare two dates a day apart across the end of a month or year.
fn day(d: Date) -> u32 {
    let (y, m) = if d.1 > 2 { (u32::from(d.0), u32::from(d.1) - 3) } else { (u32::from(d.0) - 1, u32::from(d.1) + 9) };
    365 * y + y / 4 - y / 100 + y / 400 + (153 * m + 2) / 5 + u32::from(d.2)
}

fn unhex(t: &str) -> Option<Vec<u8>> {
    if t.len() % 2 != 0 || t.len() > 2 * update::MANIFEST_MAX { return None; }
    let d = |b: u8| match b { b'0'..=b'9' => Some(b - b'0'), b'a'..=b'f' => Some(b - b'a' + 10), _ => None };
    t.as_bytes().chunks(2).map(|c| Some(d(c[0])? << 4 | d(c[1])?)).collect()
}

/// Signs a list with the build key, or with a list key and the [`certify`] of it.
pub fn sign(seed: &[u8; 32], cert: Option<&[u8]>, text: &str) -> Vec<u8> {
    let mut out = sign::sign_program(seed, LIST_NAME, text.as_bytes());
    if let Some(c) = cert {
        out.extend_from_slice(c);
        out.extend_from_slice(&(c.len() as u32).to_le_bytes());
        out.extend_from_slice(TRAILER);
    }
    out
}

/// The build key's word for a key that signs lists, until `expires` (the day itself still counts).
pub fn certify(root_seed: &[u8; 32], key: &[u8; 32], expires: Date) -> Vec<u8> {
    sign::sign_program(root_seed, KEY_NAME, alloc::format!("aurora-update-key 1\nkey {}\nexpires {}\n", aurora_crypto::hex(key), date_text(expires)).as_bytes())
}

fn list_key(root: &[u8; 32], cert: &[u8], today: Date) -> Result<[u8; 32], &'static str> {
    let (Check::Valid, body) = sign::verify_program(root, KEY_NAME, cert) else { return Err("the list's key is not vouched for") };
    let mut l = core::str::from_utf8(body).map_err(|_| "the list's key is damaged")?.lines();
    if l.next() != Some("aurora-update-key 1") { return Err("the list's key is of a kind this system does not know"); }
    let key = l.next().and_then(|l| l.strip_prefix("key ")).and_then(crate::unhex32).ok_or("the list's key is damaged")?;
    let expires = l.next().and_then(|l| l.strip_prefix("expires ")).filter(|v| v.len() == 10).and_then(parse_date).ok_or("the list's key is damaged")?;
    if today > expires { return Err("the list's key has expired"); }
    Ok(key)
}

/// The list in a file from a server, if its signature is good.
pub fn open(root: &[u8; 32], file: &[u8], today: Date) -> Result<List, &'static str> {
    if file.len() > LIST_MAX { return Err("the list is too long"); }
    let (key, signed) = match file.strip_suffix(TRAILER) {
        None => (*root, file),
        Some(f) => {
            let (f, n) = f.split_last_chunk::<4>().ok_or("the list is damaged")?;
            let n = u32::from_le_bytes(*n) as usize;
            if n > CERT_MAX || n > f.len() { return Err("the list is damaged"); }
            let (f, cert) = f.split_at(f.len() - n);
            (list_key(root, cert, today)?, f)
        }
    };
    match sign::verify_program(&key, LIST_NAME, signed) {
        (Check::Valid, body) => List::parse(body),
        (Check::Invalid, _) => Err("the list's signature is wrong"),
        (Check::Unsigned, _) => Err("the list is not signed"),
    }
}

/// When a server is asked: once a day while it answers, and after a failure sooner, then less and less often.
pub struct Pace { failed: u32 }
pub const DAY_MS: u64 = 24 * 3_600_000;
const RETRY_MS: u64 = 5 * 60_000;
const RETRY_MOST_MS: u64 = 6 * 3_600_000;
impl Pace {
    pub const fn new() -> Pace { Pace { failed: 0 } }
    /// `any` is a random byte: machines switched on together do not ask together. Up to an eighth is added.
    pub fn next(&mut self, ok: bool, any: u8) -> u64 {
        let ms = if ok { self.failed = 0; DAY_MS } else { self.failed += 1; (RETRY_MS << (self.failed - 1).min(16)).min(RETRY_MOST_MS) };
        ms + ms / 8 * u64::from(any) / 255
    }
}
impl Default for Pace { fn default() -> Self { Pace::new() } }

#[cfg(test)]
mod tests;
