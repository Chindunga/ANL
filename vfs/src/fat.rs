//! FAT12, FAT16 and FAT32 with long file names (VFAT): read, write, create,
//! rename and delete. Written from the published Microsoft FAT specification
//! ("FAT: General Overview of On-Disk Format", 2000) for AuroraOS.
//!
//! * The FAT is cached sector by sector; dirty sectors are written to every
//!   FAT copy on [`Volume::sync`], together with the FAT32 FSInfo counters.
//! * Rewriting a file allocates the new clusters first, writes the data and
//!   the FAT, then the directory entry, and only then frees the old chain, with
//!   a flush between these, so a power cut leaves the old contents or the new
//!   ones (plus at worst some lost clusters). What is added to a file goes behind
//!   it. A renamed file has its new entry before it loses the old one.
//!   `tests_cut.rs` cuts every one of these writes.
//! * A file that comes in parts (`parts.rs`) goes to free clusters, which are a
//!   chain only when all of it is there. Clusters of files held open are not
//!   used again until those are released.
//! * Names are matched case-insensitively, as on every FAT implementation.
//!   New names that fit 8.3 get a short entry only (with the NT lower-case
//!   flags); everything else gets long-name entries plus a `BASIS~N` alias.
use crate::{Entry, FsError, Result, Sectors, Volume, PIECE, SECTOR};
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FatKind { Fat12, Fat16, Fat32 }

impl FatKind {
    pub fn name(&self) -> &'static str { match self { FatKind::Fat12 => "FAT12", FatKind::Fat16 => "FAT16", FatKind::Fat32 => "FAT32" } }
}

use crate::parts::{Body, Parts, Units};
use crate::util::{FILE_MAX, held, le16, le32, read_at, write_at};

struct Bpb { bps: u32, spc: u32, reserved: u32, nfats: u32, root_entries: u32, total: u32, fat_sz: u32 }

fn bpb(s: &[u8]) -> Option<Bpb> {
    let bps = le16(s, 11) as u32;
    let spc = s[13] as u32;
    let reserved = le16(s, 14) as u32;
    let nfats = s[16] as u32;
    let root_entries = le16(s, 17) as u32;
    let total = if le16(s, 19) != 0 { le16(s, 19) as u32 } else { le32(s, 32) };
    let fat_sz = if le16(s, 22) != 0 { le16(s, 22) as u32 } else { le32(s, 36) };
    if !matches!(bps, 512 | 1024 | 2048 | 4096) || spc == 0 || !spc.is_power_of_two() || reserved == 0 || nfats == 0 || fat_sz == 0 { return None; }
    // The tables come before the files: then every sum of these is below the volume's size.
    if reserved as u64 + nfats as u64 * fat_sz as u64 + (root_entries as u64 * 32).div_ceil(bps as u64) >= total as u64 { return None; }
    Some(Bpb { bps, spc, reserved, nfats, root_entries, total, fat_sz })
}

/// FAT type by cluster count, as the specification defines it, except that
/// a volume with no 16-bit FAT size and no fixed root directory is FAT32
/// whatever its size (mkfs.fat -F 32 makes small ones; Linux reads them so).
pub fn kind_of(s0: &[u8]) -> Option<FatKind> {
    let b = bpb(s0)?;
    if le16(s0, 22) == 0 && b.root_entries == 0 { return Some(FatKind::Fat32); }
    let root_secs = (b.root_entries * 32 + b.bps - 1) / b.bps;
    let clusters = (b.total - (b.reserved + b.nfats * b.fat_sz + root_secs)) / b.spc;
    Some(if clusters < 4085 { FatKind::Fat12 } else if clusters < 65525 { FatKind::Fat16 } else { FatKind::Fat32 })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Dir { Fixed, Chain(u32) }

struct RawDir { data: Vec<u8>, secs: Vec<u64> }

#[derive(Clone, Debug)]
struct Ent { name: String, short: [u8; 11], attr: u8, clus: u32, size: u32, first: usize, slot: usize, wtime: u16, wdate: u16 }

impl Ent { fn dir(&self) -> bool { self.attr & 0x10 != 0 } fn dot(&self) -> bool { self.short[0] == b'.' } }

const ATTR_DIR: u8 = 0x10;
const ATTR_ARCHIVE: u8 = 0x20;
const ATTR_LFN: u8 = 0x0F;
const ATTR_LABEL: u8 = 0x08;

pub struct Fat<S: Sectors> {
    dev: S,
    pub kind: FatKind,
    bps: usize,
    spc: u32,
    reserved: u64,
    nfats: u32,
    fat_sz: u64,
    root_start: u64,
    root_secs: u64,
    data_start: u64,
    clusters: u32,
    root_clus: u32,
    fsinfo: u64,
    label: String,
    serial: u32,
    fat: BTreeMap<u64, Vec<u8>>,
    dirty: BTreeSet<u64>,
    free: u32,
    hint: u32,
    clock: u64,
    /// Minutes the clocks on the wall are ahead of UTC.
    zone: i32,
    ro: bool,
    /// The root folder of a FAT32 volume broke off: this one is only read until `repair` has written what was put right.
    hurt: bool,
    parts: Parts,
}

/// FAT long-name checksum of an 11-byte short name.
pub fn checksum(short: &[u8; 11]) -> u8 {
    short.iter().fold(0u8, |s, &c| ((s & 1) << 7).wrapping_add(s >> 1).wrapping_add(c))
}

// ---- dates (FAT stores the time on the clocks on the wall, and not whose)

/// Seconds since 1970 as clocks `zone` minutes ahead of UTC show them, and back. 0 is no time.
pub fn to_wall(epoch: u64, zone: i32) -> u64 { if epoch == 0 { 0 } else { epoch.saturating_add_signed(i64::from(zone) * 60) } }
pub fn from_wall(time: u64, zone: i32) -> u64 { to_wall(time, -zone) }

pub fn civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + (m <= 2) as i64, m, d)
}

pub fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = if m > 2 { m - 3 } else { m + 9 } as i64;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// (time, date) in FAT encoding.
pub fn fat_time(epoch: u64) -> (u16, u16) {
    let e = epoch.max(315_532_800); // 1980-01-01
    let (y, m, d) = civil((e / 86_400) as i64);
    let s = e % 86_400;
    let y = (y - 1980).clamp(0, 127) as u16;
    (((s / 3600) as u16) << 11 | (((s / 60) % 60) as u16) << 5 | ((s % 60) / 2) as u16, y << 9 | (m as u16) << 5 | d as u16)
}

pub fn epoch_of(time: u16, date: u16) -> u64 {
    if date == 0 { return 0; }
    let (y, m, d) = (1980 + (date >> 9) as i64, ((date >> 5) & 15).max(1) as u32, (date & 31).max(1) as u32);
    let days = days_from_civil(y, m, d);
    (days * 86_400) as u64 + (time >> 11) as u64 * 3600 + ((time >> 5) & 63) as u64 * 60 + (time & 31) as u64 * 2
}

// ---- names

const SPECIAL: &[u8] = b"!#$%&'()-@^_`{}~";
fn short_ok(c: u8) -> bool { c.is_ascii_alphanumeric() || SPECIAL.contains(&c) }

fn valid_name(n: &str) -> Result<()> {
    if n.is_empty() || n == "." || n == ".." || n.encode_utf16().count() > 255 || n.ends_with('.') || n.ends_with(' ') { return Err(FsError::InvalidName); }
    if n.chars().any(|c| (c as u32) < 0x20 || "\"*/:<>?\\|".contains(c)) { return Err(FsError::InvalidName); }
    Ok(())
}

/// The name as an exact 8.3 entry (with NT case flags), if it is one.
fn exact_83(n: &str) -> Option<([u8; 11], u8)> {
    if n.starts_with('.') || !n.is_ascii() { return None; }
    let (base, ext) = match n.rsplit_once('.') { Some((b, e)) => (b, e), None => (n, "") };
    if base.is_empty() || base.len() > 8 || ext.len() > 3 || base.contains('.') { return None; }
    if !base.bytes().chain(ext.bytes()).all(short_ok) { return None; }
    let case = |s: &str| -> Option<bool> {
        let lo = s.bytes().any(|c| c.is_ascii_lowercase());
        let up = s.bytes().any(|c| c.is_ascii_uppercase());
        if lo && up { None } else { Some(lo) }
    };
    let (bl, el) = (case(base)?, case(ext)?);
    let mut sn = [b' '; 11];
    for (i, c) in base.bytes().enumerate() { sn[i] = c.to_ascii_uppercase(); }
    for (i, c) in ext.bytes().enumerate() { sn[8 + i] = c.to_ascii_uppercase(); }
    if sn[0] == 0xE5 { sn[0] = 0x05; }
    Some((sn, if bl { 0x08 } else { 0 } | if el { 0x10 } else { 0 }))
}

/// A `BASIS~N` short alias that no entry in the folder uses yet.
fn alias(n: &str, taken: &[[u8; 11]]) -> Result<[u8; 11]> {
    let (base, ext) = match n.rsplit_once('.') { Some((b, e)) if !b.is_empty() => (b, e), _ => (n, "") };
    let conv = |s: &str, max: usize| -> Vec<u8> {
        s.chars().filter(|&c| c != ' ' && c != '.').map(|c| if c.is_ascii() && short_ok(c as u8) { (c as u8).to_ascii_uppercase() } else { b'_' }).take(max).collect()
    };
    let (b, e) = (conv(base, 8), conv(ext, 3));
    for k in 1..1_000_000u32 {
        let tail = format!("~{}", k);
        let keep = (8 - tail.len()).min(b.len()).max(if b.is_empty() { 0 } else { 1 });
        let mut sn = [b' '; 11];
        let mut i = 0;
        for &c in b.iter().take(keep) { sn[i] = c; i += 1; }
        if keep == 0 { sn[0] = b'_'; i = 1; }
        for c in tail.bytes() { if i < 8 { sn[i] = c; i += 1; } }
        for (j, &c) in e.iter().enumerate() { sn[8 + j] = c; }
        if !taken.contains(&sn) { return Ok(sn); }
    }
    Err(FsError::Exists)
}

fn short_display(sn: &[u8; 11], case: u8) -> String {
    let conv = |b: &[u8], lower: bool| -> String {
        let t: Vec<u8> = b.iter().copied().collect();
        let end = t.iter().rposition(|&c| c != b' ').map(|p| p + 1).unwrap_or(0);
        t[..end].iter().map(|&c| { let ch = c as char; if lower { ch.to_ascii_lowercase() } else { ch } }).collect()
    };
    let mut first = *sn;
    if first[0] == 0x05 { first[0] = 0xE5; }
    let base = conv(&first[0..8], case & 0x08 != 0);
    let ext = conv(&first[8..11], case & 0x10 != 0);
    if ext.is_empty() { base } else { format!("{}.{}", base, ext) }
}

fn lfn_slots(name: &str, csum: u8) -> Vec<[u8; 32]> {
    let mut u: Vec<u16> = name.encode_utf16().collect();
    let n = (u.len() + 12) / 13;
    if u.len() % 13 != 0 { u.push(0); }
    while u.len() < n * 13 { u.push(0xFFFF); }
    let pos = [1usize, 3, 5, 7, 9, 14, 16, 18, 20, 22, 24, 28, 30];
    (1..=n).rev().map(|seq| {
        let mut e = [0u8; 32];
        e[0] = seq as u8 | if seq == n { 0x40 } else { 0 };
        e[11] = ATTR_LFN;
        e[13] = csum;
        for (k, &p) in pos.iter().enumerate() { let c = u[(seq - 1) * 13 + k]; e[p] = c as u8; e[p + 1] = (c >> 8) as u8; }
        e
    }).collect()
}

fn parse(data: &[u8]) -> (Vec<Ent>, Option<String>) {
    let mut out = Vec::new();
    let mut label = None;
    // (checksum, count, parts, first slot)
    let mut pend: Option<(u8, usize, Vec<Option<[u16; 13]>>, usize)> = None;
    let pos = [1usize, 3, 5, 7, 9, 14, 16, 18, 20, 22, 24, 28, 30];
    for i in 0..data.len() / 32 {
        let e = &data[i * 32..i * 32 + 32];
        if e[0] == 0 { break; }
        if e[0] == 0xE5 { pend = None; continue; }
        if e[11] & 0x3F == ATTR_LFN {
            let seq = (e[0] & 0x1F) as usize;
            if e[0] & 0x40 != 0 && seq > 0 { pend = Some((e[13], seq, vec![None; seq], i)); }
            match &mut pend {
                Some((cs, cnt, parts, _)) if *cs == e[13] && seq >= 1 && seq <= *cnt => {
                    let mut ch = [0u16; 13];
                    for (k, &p) in pos.iter().enumerate() { ch[k] = le16(e, p); }
                    parts[seq - 1] = Some(ch);
                }
                _ => pend = None,
            }
            continue;
        }
        let short: [u8; 11] = e[0..11].try_into().unwrap();
        if e[11] & ATTR_LABEL != 0 && e[11] & ATTR_DIR == 0 {
            label = Some(String::from_utf8_lossy(&short).trim_end().to_string());
            pend = None;
            continue;
        }
        let (mut name, mut first) = (short_display(&short, e[12]), i);
        if let Some((cs, _, parts, f)) = pend.take() {
            if cs == checksum(&short) && parts.iter().all(|p| p.is_some()) {
                let units: Vec<u16> = parts.iter().flat_map(|p| p.unwrap()).take_while(|&c| c != 0 && c != 0xFFFF).collect();
                name = char::decode_utf16(units).map(|r| r.unwrap_or('\u{FFFD}')).collect();
                first = f;
            }
        }
        let clus = (le16(e, 20) as u32) << 16 | le16(e, 26) as u32;
        out.push(Ent { name, short, attr: e[11], clus, size: le32(e, 28), first, slot: i, wtime: le16(e, 22), wdate: le16(e, 24) });
    }
    (out, label)
}

fn split(path: &str) -> (String, String) {
    let p = path.trim_end_matches('/');
    match p.rsplit_once('/') { Some((a, b)) => (if a.is_empty() { String::from("/") } else { a.to_string() }, b.to_string()), None => (String::from("/"), p.to_string()) }
}

impl<S: Sectors> Fat<S> {
    /// Mounts a FAT volume found at sector 0 of `dev`.
    pub fn mount(mut dev: S, ro: bool) -> Result<Self> {
        let mut s0 = vec![0u8; SECTOR];
        dev.read_sectors(0, &mut s0)?;
        if s0[510] != 0x55 || s0[511] != 0xAA { return Err(FsError::BadMagic); }
        let kind = kind_of(&s0).ok_or(FsError::BadMagic)?;
        let b = bpb(&s0).ok_or(FsError::BadMagic)?;
        if (b.total as u64) * (b.bps as u64 / SECTOR as u64) > dev.sector_count() { return Err(FsError::Corrupt); }
        let root_secs = ((b.root_entries * 32 + b.bps - 1) / b.bps) as u64;
        let root_start = b.reserved as u64 + b.nfats as u64 * b.fat_sz as u64;
        let data_start = root_start + root_secs;
        // As many as the table has entries for.
        let entries = b.fat_sz as u64 * b.bps as u64 * 8 / match kind { FatKind::Fat12 => 12, FatKind::Fat16 => 16, FatKind::Fat32 => 32 };
        let clusters = ((b.total - data_start as u32) / b.spc).min(entries.saturating_sub(2) as u32);
        let (serial, blabel, root_clus, fsinfo) = if kind == FatKind::Fat32 {
            (le32(&s0, 67), String::from_utf8_lossy(&s0[71..82]).trim_end().to_string(), le32(&s0, 44), le16(&s0, 48) as u64)
        } else {
            (le32(&s0, 39), String::from_utf8_lossy(&s0[43..54]).trim_end().to_string(), 0, 0)
        };
        let mut fs = Fat {
            dev, kind, bps: b.bps as usize, spc: b.spc, reserved: b.reserved as u64, nfats: b.nfats, fat_sz: b.fat_sz as u64,
            root_start, root_secs, data_start, clusters, root_clus, fsinfo, label: String::new(), serial,
            fat: BTreeMap::new(), dirty: BTreeSet::new(), free: 0, hint: 2, clock: 0, zone: 0, ro,
            hurt: false, parts: Parts::default(),
        };
        if kind == FatKind::Fat32 {
            if root_clus < 2 || root_clus >= clusters + 2 { return Err(FsError::Corrupt); }
            if fs.chain(root_clus).is_err() { fs.join_root()?; }
        }
        let rd = fs.load_dir(fs.root())?;
        let (_, l) = parse(&rd.data);
        fs.label = match l { Some(l) if !l.is_empty() => l, _ if blabel != "NO NAME" => blabel, _ => String::new() };
        // Free clusters: trust FSInfo on very large volumes, count otherwise.
        let mut counted = false;
        if fs.clusters > 1 << 20 && fsinfo != 0 {
            let mut fi = vec![0u8; fs.bps];
            if fs.rd(fsinfo, &mut fi).is_ok() && le32(&fi, 0) == 0x4161_5252 && le32(&fi, 484) == 0x6141_7272 {
                let (f, n) = (le32(&fi, 488), le32(&fi, 492));
                if f <= clusters { fs.free = f; counted = true; }
                if n >= 2 && n < clusters + 2 { fs.hint = n; }
            }
        }
        if !counted {
            let mut free = 0;
            for c in 2..clusters + 2 { if fs.get(c)? == 0 { free += 1; } }
            fs.free = free;
        }
        Ok(fs)
    }

    pub fn into_device(self) -> S { self.dev }
    pub fn cluster_bytes(&self) -> usize { self.bps * self.spc as usize }
    pub fn free_clusters(&self) -> u32 { self.free }

    fn m(&self) -> u64 { (self.bps / SECTOR) as u64 }
    fn rd(&mut self, sec: u64, buf: &mut [u8]) -> Result<()> { let m = self.m(); self.dev.read_sectors(sec * m, buf) }
    fn wr(&mut self, sec: u64, buf: &[u8]) -> Result<()> { if self.ro { return Err(FsError::ReadOnly); } let m = self.m(); self.dev.write_sectors(sec * m, buf) }

    // ---- the table

    fn fat_byte(&mut self, off: u64) -> Result<u8> {
        let (s, o) = (off / self.bps as u64, (off % self.bps as u64) as usize);
        if !self.fat.contains_key(&s) {
            let mut b = vec![0u8; self.bps];
            self.rd(self.reserved + s, &mut b)?;
            self.fat.insert(s, b);
        }
        Ok(self.fat[&s][o])
    }
    fn set_fat_byte(&mut self, off: u64, v: u8) -> Result<()> {
        self.fat_byte(off)?;
        let (s, o) = (off / self.bps as u64, (off % self.bps as u64) as usize);
        self.fat.get_mut(&s).unwrap()[o] = v;
        self.dirty.insert(s);
        Ok(())
    }
    fn get(&mut self, n: u32) -> Result<u32> {
        let n64 = n as u64;
        Ok(match self.kind {
            FatKind::Fat12 => {
                let off = n64 + n64 / 2;
                let v = self.fat_byte(off)? as u32 | (self.fat_byte(off + 1)? as u32) << 8;
                if n & 1 == 1 { v >> 4 } else { v & 0xFFF }
            }
            FatKind::Fat16 => self.fat_byte(n64 * 2)? as u32 | (self.fat_byte(n64 * 2 + 1)? as u32) << 8,
            FatKind::Fat32 => {
                let o = n64 * 4;
                (self.fat_byte(o)? as u32 | (self.fat_byte(o + 1)? as u32) << 8 | (self.fat_byte(o + 2)? as u32) << 16 | (self.fat_byte(o + 3)? as u32) << 24) & 0x0FFF_FFFF
            }
        })
    }
    fn set(&mut self, n: u32, v: u32) -> Result<()> {
        let n64 = n as u64;
        match self.kind {
            FatKind::Fat12 => {
                let off = n64 + n64 / 2;
                let (b0, b1) = (self.fat_byte(off)?, self.fat_byte(off + 1)?);
                let (n0, n1) = if n & 1 == 1 { ((b0 & 0x0F) | ((v << 4) as u8 & 0xF0), (v >> 4) as u8) } else { (v as u8, (b1 & 0xF0) | ((v >> 8) as u8 & 0x0F)) };
                self.set_fat_byte(off, n0)?; self.set_fat_byte(off + 1, n1)
            }
            FatKind::Fat16 => { self.set_fat_byte(n64 * 2, v as u8)?; self.set_fat_byte(n64 * 2 + 1, (v >> 8) as u8) }
            FatKind::Fat32 => {
                let o = n64 * 4;
                let top = self.fat_byte(o + 3)? & 0xF0;
                self.set_fat_byte(o, v as u8)?; self.set_fat_byte(o + 1, (v >> 8) as u8)?;
                self.set_fat_byte(o + 2, (v >> 16) as u8)?; self.set_fat_byte(o + 3, top | ((v >> 24) as u8 & 0x0F))
            }
        }
    }
    fn eoc(&self) -> u32 { match self.kind { FatKind::Fat12 => 0xFFF, FatKind::Fat16 => 0xFFFF, FatKind::Fat32 => 0x0FFF_FFFF } }
    fn is_end(&self, v: u32) -> bool { v >= match self.kind { FatKind::Fat12 => 0xFF8, FatKind::Fat16 => 0xFFF8, FatKind::Fat32 => 0x0FFF_FFF8 } }
    fn valid(&self, c: u32) -> bool { c >= 2 && c < self.clusters + 2 }

    fn chain(&mut self, first: u32) -> Result<Vec<u32>> {
        let mut v = Vec::new();
        if first == 0 { return Ok(v); }
        let mut c = first;
        loop {
            if !self.valid(c) || v.len() > self.clusters as usize { return Err(FsError::Corrupt); }
            v.push(c);
            let n = self.get(c)?;
            if self.is_end(n) { return Ok(v); }
            c = n;
        }
    }

    /// Puts the chain of the root right in memory: where it breaks off it goes on as the second table says, or ends.
    fn join_root(&mut self) -> Result<()> {
        self.hurt = !self.ro;
        self.ro = true;
        let (mut c, mut had) = (self.root_clus, BTreeSet::new());
        loop {
            had.insert(c);
            let good = |fs: &Self, n: u32| fs.is_end(n) || fs.valid(n) && !had.contains(&n);
            let mut n = self.get(c)?;
            if !good(self, n) {
                let (at, mut b) = (u64::from(c) * 4, vec![0u8; self.bps]);
                n = if self.nfats > 1 && self.rd(self.reserved + self.fat_sz + at / self.bps as u64, &mut b).is_ok() { le32(&b, (at % self.bps as u64) as usize) & 0x0FFF_FFFF } else { 0 };
                if !good(self, n) { n = self.eoc(); }
                self.set(c, n)?;
            }
            if self.is_end(n) { return Ok(()); }
            c = n;
        }
    }
    /// Why it is only read although it could be written, or nothing.
    pub fn read_only_reason(&self) -> &'static str { if self.hurt { crate::DAMAGED } else { "" } }

    fn alloc(&mut self, n: usize) -> Result<Vec<u32>> {
        if n == 0 { return Ok(Vec::new()); }
        if self.ro { return Err(FsError::ReadOnly); }
        if n > self.free as usize { return Err(FsError::NoSpace); }
        let runs = self.find(n as u64, self.hint.into())?;
        self.link(&runs)?;
        Ok(runs.iter().flat_map(|&(first, count)| first as u32..(first + count) as u32).collect())
    }

    /// Makes free clusters one chain.
    fn link(&mut self, runs: &[(u64, u64)]) -> Result<()> {
        for (i, &(first, count)) in runs.iter().enumerate() {
            let (first, end) = (first as u32, (first + count) as u32);
            for c in first..end { let next = if c + 1 < end { c + 1 } else { runs.get(i + 1).map_or(self.eoc(), |r| r.0 as u32) }; self.set(c, next)?; }
            self.free = self.free.saturating_sub(count as u32);
            self.hint = end;
        }
        Ok(())
    }

    fn free_chain(&mut self, first: u32) -> Result<()> {
        for c in self.chain(first)? { self.set(c, 0)?; self.free += 1; }
        Ok(())
    }

    fn clus_sec(&self, c: u32) -> u64 { self.data_start + (c as u64 - 2) * self.spc as u64 }

    // ---- folders

    fn root(&self) -> Dir { if self.kind == FatKind::Fat32 { Dir::Chain(self.root_clus) } else { Dir::Fixed } }
    fn dir_of(&self, clus: u32) -> Dir { if clus == 0 { self.root() } else { Dir::Chain(clus) } }
    /// Cluster number to store in a ".." entry pointing at `d`.
    fn dotdot(&self, d: Dir) -> u32 { match d { Dir::Fixed => 0, Dir::Chain(c) if c == self.root_clus && self.kind == FatKind::Fat32 => 0, Dir::Chain(c) => c } }

    fn load_dir(&mut self, d: Dir) -> Result<RawDir> {
        let secs: Vec<u64> = match d {
            Dir::Fixed => (self.root_start..self.root_start + self.root_secs).collect(),
            Dir::Chain(c) => {
                let spc = self.spc as u64;
                self.chain(c)?.iter().flat_map(|&k| { let s = self.clus_sec(k); (s..s + spc).collect::<Vec<u64>>() }).collect()
            }
        };
        let mut data = vec![0u8; secs.len() * self.bps];
        // Read runs of consecutive sectors in one request.
        let mut i = 0;
        while i < secs.len() {
            let mut j = i + 1;
            while j < secs.len() && secs[j] == secs[j - 1] + 1 && j - i < 64 { j += 1; }
            let (a, b) = (i * self.bps, j * self.bps);
            self.rd(secs[i], &mut data[a..b])?;
            i = j;
        }
        Ok(RawDir { data, secs })
    }

    fn store(&mut self, rd: &RawDir, from_slot: usize, to_slot: usize) -> Result<()> {
        let per = self.bps / 32;
        for k in from_slot / per..=to_slot / per {
            let b = rd.data[k * self.bps..(k + 1) * self.bps].to_vec();
            self.wr(rd.secs[k], &b)?;
        }
        Ok(())
    }

    fn entries(&mut self, d: Dir) -> Result<Vec<Ent>> { let rd = self.load_dir(d)?; Ok(parse(&rd.data).0) }

    fn lookup(&mut self, d: Dir, name: &str) -> Result<Option<Ent>> {
        let want = name.to_lowercase();
        Ok(self.entries(d)?.into_iter().find(|e| !e.dot() && (e.name.to_lowercase() == want || short_display(&e.short, 0).to_lowercase() == want)))
    }

    fn walk_dir(&mut self, path: &str) -> Result<Dir> {
        let mut d = self.root();
        for part in path.split('/').filter(|s| !s.is_empty()) {
            let e = self.lookup(d, part)?.ok_or(FsError::NotFound)?;
            if !e.dir() { return Err(FsError::NotDir); }
            d = self.dir_of(e.clus);
        }
        Ok(d)
    }

    fn locate(&mut self, path: &str) -> Result<(Dir, Ent)> {
        let (parent, leaf) = split(path);
        if leaf.is_empty() { return Err(FsError::InvalidName); }
        let d = self.walk_dir(&parent)?;
        let e = self.lookup(d, &leaf)?.ok_or(FsError::NotFound)?;
        Ok((d, e))
    }

    /// Writes `slots` into the first free run of `d`, growing it if needed.
    fn insert(&mut self, d: Dir, slots: &[[u8; 32]]) -> Result<usize> {
        loop {
            let mut rd = self.load_dir(d)?;
            let n = rd.data.len() / 32;
            let (mut run, mut start, mut ended) = (0, 0, false);
            let mut found = None;
            for i in 0..n {
                let b = rd.data[i * 32];
                if b == 0 { ended = true; }
                if ended || b == 0xE5 { if run == 0 { start = i; } run += 1; if run == slots.len() { found = Some(start); break; } } else { run = 0; }
            }
            if let Some(s) = found {
                for (k, e) in slots.iter().enumerate() { rd.data[(s + k) * 32..(s + k + 1) * 32].copy_from_slice(e); }
                self.store(&rd, s, s + slots.len() - 1)?;
                return Ok(s + slots.len() - 1);
            }
            match d {
                Dir::Fixed => return Err(FsError::NoSpace),
                Dir::Chain(first) => {
                    let last = *self.chain(first)?.last().unwrap();
                    let c = self.alloc(1)?[0];
                    let zero = vec![0u8; self.cluster_bytes()];
                    let s = self.clus_sec(c);
                    self.wr(s, &zero)?;
                    self.settle()?;
                    self.set(last, c)?;
                }
            }
        }
    }

    fn now(&self) -> (u16, u16) { fat_time(to_wall(self.clock, self.zone)) }

    fn sfn(&self, short: [u8; 11], case: u8, attr: u8, clus: u32, size: u32) -> [u8; 32] {
        let mut e = [0u8; 32];
        e[0..11].copy_from_slice(&short);
        e[11] = attr;
        e[12] = case;
        let (t, d) = self.now();
        for o in [14usize, 22] { e[o..o + 2].copy_from_slice(&t.to_le_bytes()); }
        for o in [16usize, 18, 24] { e[o..o + 2].copy_from_slice(&d.to_le_bytes()); }
        e[20..22].copy_from_slice(&((clus >> 16) as u16).to_le_bytes());
        e[26..28].copy_from_slice(&(clus as u16).to_le_bytes());
        e[28..32].copy_from_slice(&size.to_le_bytes());
        e
    }

    /// Adds `name` to `d`, using `tmpl` for everything except the name.
    fn create(&mut self, d: Dir, name: &str, tmpl: [u8; 32]) -> Result<()> {
        valid_name(name)?;
        let ents = self.entries(d)?;
        let low = name.to_lowercase();
        if ents.iter().any(|e| !e.dot() && (e.name.to_lowercase() == low || short_display(&e.short, 0).to_lowercase() == low)) { return Err(FsError::Exists); }
        let taken: Vec<[u8; 11]> = ents.iter().map(|e| e.short).collect();
        let mut e = tmpl;
        let mut slots = Vec::new();
        match exact_83(name).filter(|(sn, _)| !taken.contains(sn)) {
            Some((sn, case)) => { e[0..11].copy_from_slice(&sn); e[12] = case; }
            None => {
                let sn = alias(name, &taken)?;
                e[0..11].copy_from_slice(&sn); e[12] = 0;
                slots = lfn_slots(name, checksum(&sn));
            }
        }
        slots.push(e);
        self.insert(d, &slots).map(|_| ())
    }

    fn write_chain(&mut self, data: &[u8]) -> Result<u32> {
        let cb = self.cluster_bytes();
        let n = (data.len() + cb - 1) / cb;
        let chain = self.alloc(n)?;
        let mut i = 0;
        while i < chain.len() {
            // Write runs of consecutive clusters in one request, up to where a block of the disk ends: the next begins with
            // a whole one then.
            let mut j = i + 1;
            let most = PIECE - (self.clus_sec(chain[i]) * self.bps as u64 % aurafs::BLOCK as u64) as usize;
            while j < chain.len() && chain[j] == chain[j - 1] + 1 && (j - i + 1) * cb <= most { j += 1; }
            let (a, b) = (i * cb, (j * cb).min(data.len()));
            let mut buf = data[a..b].to_vec();
            buf.resize((j - i) * cb, 0);
            let s = self.clus_sec(chain[i]);
            if let Err(e) = self.wr(s, &buf) { let _ = self.free_chain(chain[0]); return Err(e); }
            i = j;
        }
        Ok(chain.first().copied().unwrap_or(0))
    }

    /// Everything written so far is on the disk once this returns, and the FAT as it is now. An entry that points to new
    /// clusters is written after this, and clusters that an entry gave up are free only after that.
    fn settle(&mut self) -> Result<()> { self.put_fat()?; self.dev.flush() }

    fn put_fat(&mut self) -> Result<()> {
        let mut dirty = core::mem::take(&mut self.dirty);
        while let Some(s) = dirty.pop_first() {
            // Sectors beside each other go in one request.
            let mut b = self.fat[&s].clone();
            let mut n = 1;
            while b.len() < PIECE && dirty.remove(&(s + n)) { b.extend_from_slice(&self.fat[&(s + n)]); n += 1; }
            for k in 0..self.nfats as u64 {
                let sec = self.reserved + k * self.fat_sz + s;
                // (They are to be written yet, and those that were not come to.)
                if let Err(e) = self.wr(sec, &b) { self.dirty = dirty; self.dirty.extend(s..s + n); return Err(e); }
            }
        }
        Ok(())
    }

    /// Adds `data` behind the file of entry `e`: fills its last cluster up and hangs new ones on, and then changes its
    /// size. What it has is not touched.
    fn add(&mut self, d: Dir, e: &Ent, data: &[u8]) -> Result<()> {
        let (size, cb) = (e.size as usize, self.cluster_bytes());
        let all = size.checked_add(data.len()).and_then(|n| u32::try_from(n).ok()).ok_or(FsError::TooLarge)?;
        let chain = self.chain(e.clus)?;
        let last = *chain.get((size - 1) / cb).ok_or(FsError::Corrupt)?;
        let (fits, more) = data.split_at((size.next_multiple_of(cb) - size).min(data.len()));
        let new = self.write_chain(more)?;
        if !fits.is_empty() {
            // Whole sectors: the first of them has the end of the file in it.
            let (from, at) = (size % cb / self.bps, size % cb % self.bps);
            let mut b = vec![0u8; (at + fits.len()).next_multiple_of(self.bps)];
            let sec = self.clus_sec(last) + from as u64;
            self.rd(sec, &mut b)?;
            b[at..at + fits.len()].copy_from_slice(fits);
            self.wr(sec, &b)?;
        }
        self.settle()?;
        if let Some(extra) = chain.get((size - 1) / cb + 1) { self.free_chain(*extra)?; }
        if new >= 2 { self.set(last, new)?; self.settle()?; }
        self.set_entry(d, e.slot, e.clus, all)
    }

    fn set_entry(&mut self, d: Dir, slot: usize, clus: u32, size: u32) -> Result<()> {
        let mut rd = self.load_dir(d)?;
        let (t, dt) = self.now();
        let e = &mut rd.data[slot * 32..slot * 32 + 32];
        e[20..22].copy_from_slice(&((clus >> 16) as u16).to_le_bytes());
        e[26..28].copy_from_slice(&(clus as u16).to_le_bytes());
        e[28..32].copy_from_slice(&size.to_le_bytes());
        e[22..24].copy_from_slice(&t.to_le_bytes());
        e[24..26].copy_from_slice(&dt.to_le_bytes());
        e[18..20].copy_from_slice(&dt.to_le_bytes());
        e[11] |= ATTR_ARCHIVE;
        self.store(&rd, slot, slot)
    }

    /// Where a file that is written goes: its folder, its name there, and the file that has it now.
    fn place_for(&mut self, path: &str) -> Result<(Dir, String, Option<Ent>)> {
        if self.ro { return Err(FsError::ReadOnly); }
        let (parent, leaf) = split(path);
        let d = self.walk_dir(&parent)?;
        let old = self.lookup(d, &leaf)?;
        match &old { Some(e) if e.dir() => return Err(FsError::IsDir), Some(_) => {} None => valid_name(&leaf)? }
        Ok((d, leaf, old))
    }

    /// The chain at `first`, which is new, becomes the contents of the file `leaf` in `d`, and what `old` had is free.
    fn point(&mut self, d: Dir, leaf: &str, old: Option<Ent>, first: u32, size: u32) -> Result<()> {
        if first >= 2 { self.settle()?; }
        match old {
            Some(e) => {
                self.set_entry(d, e.slot, first, size)?;
                if e.clus >= 2 { self.free_chain(e.clus)?; }
            }
            None => {
                let t = self.sfn([b' '; 11], 0, ATTR_ARCHIVE, first, size);
                if let Err(e) = self.create(d, leaf, t) { if first >= 2 { let _ = self.free_chain(first); } return Err(e); }
            }
        }
        Ok(())
    }

    fn read_ent(&mut self, e: &Ent) -> Result<Vec<u8>> {
        let size = e.size as usize;
        if size == 0 { return Ok(Vec::new()); }
        let chain = self.chain(e.clus)?;
        let cb = self.cluster_bytes();
        if chain.len() * cb < size { return Err(FsError::Corrupt); }
        let mut out = Vec::with_capacity(held(&self.dev, size as u64)?);
        let mut i = 0;
        while i < chain.len() && out.len() < size {
            let mut j = i + 1;
            while j < chain.len() && chain[j] == chain[j - 1] + 1 && (j - i) * cb < PIECE.min(size - out.len()) { j += 1; }
            let mut buf = vec![0u8; (j - i) * cb];
            let s = self.clus_sec(chain[i]);
            self.rd(s, &mut buf)?;
            let take = buf.len().min(size - out.len());
            out.extend_from_slice(&buf[..take]);
            i = j;
        }
        Ok(out)
    }

    fn mark_deleted(&mut self, d: Dir, e: &Ent) -> Result<Vec<u8>> {
        let mut rd = self.load_dir(d)?;
        let saved = rd.data[e.first * 32..(e.slot + 1) * 32].to_vec();
        for s in e.first..=e.slot { rd.data[s * 32] = 0xE5; }
        self.store(&rd, e.first, e.slot)?;
        Ok(saved)
    }

    /// Walks every file and folder and reports cross-linked, lost or
    /// mis-sized chains and a wrong free count.
    pub fn verify(&mut self) -> Result<Vec<String>> {
        let mut problems = Vec::new();
        if self.hurt { problems.push(String::from("/: broken cluster chain")); }
        let mut owner: BTreeMap<u32, String> = BTreeMap::new();
        if self.kind == FatKind::Fat32 { for c in self.chain(self.root_clus)? { owner.insert(c, String::from("/")); } }
        let mut stack = vec![(self.root(), String::new())];
        while let Some((d, base)) = stack.pop() {
            for e in self.entries(d)? {
                if e.dot() { continue; }
                let path = format!("{}/{}", base, e.name);
                let chain = match self.chain(e.clus) { Ok(c) => c, Err(_) => { problems.push(format!("{}: broken cluster chain", path)); continue; } };
                let mut own = true;
                for &c in &chain {
                    if let Some(o) = owner.get(&c) { if own { problems.push(format!("{}: cluster {} also used by {}", path, c, o)); } own = false; } else { owner.insert(c, path.clone()); }
                }
                // A folder that is its own or another's again would never end.
                if e.dir() { if e.clus >= 2 && own { stack.push((Dir::Chain(e.clus), path)); } }
                else {
                    let need = (e.size as usize + self.cluster_bytes() - 1) / self.cluster_bytes();
                    if chain.len() != need { problems.push(format!("{}: {} clusters for {} bytes", path, chain.len(), e.size)); }
                }
            }
        }
        let mut used = 0u32;
        for c in 2..self.clusters + 2 {
            if self.get(c)? != 0 { used += 1; if !owner.contains_key(&c) { problems.push(format!("cluster {} is allocated but belongs to no file", c)); if problems.len() > 50 { break; } } }
        }
        if self.clusters - used != self.free { problems.push(format!("free count {} but {} clusters are free", self.free, self.clusters - used)); }
        Ok(problems)
    }
}

impl<S: Sectors> Fat<S> {
    /// Repairs what [`Fat::verify`] finds, as `fsck.fat -a` would: a chain that breaks off, loops or runs into
    /// another file's clusters is cut there; a file whose chain is longer than its size gives the rest back, one
    /// whose chain is shorter is shortened to what it has; clusters no file owns are freed; the free count is
    /// recounted. Returns what was changed (empty: nothing needed fixing).
    pub fn repair(&mut self) -> Result<Vec<String>> {
        if self.parts.busy() { return Err(FsError::Busy); }
        if self.ro && !self.hurt { return Err(FsError::ReadOnly); }
        let mut fixed = Vec::new();
        // The mount put it right (`join_root`), and it is written with the rest.
        if self.hurt { fixed.push(String::from("/: the chain of the root folder joined again, or ended where it broke")); }
        (self.ro, self.hurt) = (self.ro && !self.hurt, false);
        let mut owner: BTreeSet<u32> = BTreeSet::new();
        let cb = self.cluster_bytes();
        if self.kind == FatKind::Fat32 { owner.extend(self.chain(self.root_clus)?); }
        // Where each file starts, and its size: a second entry with both the same is the other name of a file whose
        // renaming was cut off.
        let mut starts: BTreeMap<u32, (u32, String)> = BTreeMap::new();
        let mut stack = vec![(self.root(), String::new())];
        while let Some((d, base)) = stack.pop() {
            for e in self.entries(d)? {
                if e.dot() { continue; }
                let path = format!("{}/{}", base, e.name);
                if let Some((_, first)) = starts.get(&e.clus).filter(|(size, _)| *size == e.size) {
                    fixed.push(format!("{}: a second name of {}; removed", path, first));
                    self.mark_deleted(d, &e)?;
                    continue;
                }
                if e.clus != 0 { starts.insert(e.clus, (e.size, path.clone())); }
                let (mut chain, cut) = self.sound_chain(e.clus, &owner)?;
                if e.clus != 0 && chain.is_empty() {
                    if e.dir() { self.mark_deleted(d, &e)?; fixed.push(format!("{}: folder pointed at an unusable cluster; removed", path)); continue; }
                    self.patch_entry(d, e.slot, 0, 0)?;
                    fixed.push(format!("{}: pointed at an unusable cluster; now empty", path));
                    continue;
                }
                if cut {
                    let (last, end) = (*chain.last().unwrap(), self.eoc());
                    self.set(last, end)?;
                    fixed.push(format!("{}: cluster chain broken or shared with another file; cut after {} cluster(s)", path, chain.len()));
                }
                if !e.dir() {
                    let need = (e.size as usize).div_ceil(cb);
                    if chain.len() > need {
                        let extra = chain.split_off(need);
                        if need == 0 { self.patch_entry(d, e.slot, 0, 0)?; } else { let (last, end) = (chain[need - 1], self.eoc()); self.set(last, end)?; }
                        for c in &extra { self.set(*c, 0)?; }
                        fixed.push(format!("{}: {} cluster(s) past the end of the file freed", path, extra.len()));
                    } else if chain.len() < need {
                        let size = (chain.len() * cb) as u32;
                        self.patch_entry(d, e.slot, chain.first().copied().unwrap_or(0), size)?;
                        fixed.push(format!("{}: shortened from {} to {} bytes to match its clusters", path, e.size, size));
                    }
                }
                owner.extend(chain.iter().copied());
                if e.dir() && !chain.is_empty() { stack.push((Dir::Chain(chain[0]), path)); }
            }
        }
        let mut lost = 0u32;
        for c in 2..self.clusters + 2 {
            if self.get(c)? != 0 && !owner.contains(&c) { self.set(c, 0)?; lost += 1; }
        }
        if lost > 0 { fixed.push(format!("{} lost cluster(s) that belonged to no file freed", lost)); }
        let mut free = 0;
        for c in 2..self.clusters + 2 { if self.get(c)? == 0 { free += 1; } }
        if free != self.free { fixed.push(format!("free count corrected from {} to {}", self.free, free)); self.free = free; }
        Volume::sync(self)?;
        Ok(fixed)
    }

    /// The usable start of the chain at `first`: it ends at an end mark, or is cut (flag set) before an invalid
    /// or free link, a loop, or a cluster `taken` already holds.
    fn sound_chain(&mut self, first: u32, taken: &BTreeSet<u32>) -> Result<(Vec<u32>, bool)> {
        let mut v = Vec::new();
        if first == 0 { return Ok((v, false)); }
        let mut mine = BTreeSet::new();
        let mut c = first;
        loop {
            if !self.valid(c) || taken.contains(&c) || !mine.insert(c) { return Ok((v, true)); }
            let n = self.get(c)?;
            if n == 0 { return Ok((v, true)); }
            v.push(c);
            if self.is_end(n) { return Ok((v, false)); }
            c = n;
        }
    }

    /// Sets the first cluster and size of the entry in `slot`, leaving its times alone.
    fn patch_entry(&mut self, d: Dir, slot: usize, clus: u32, size: u32) -> Result<()> {
        let mut rd = self.load_dir(d)?;
        let e = &mut rd.data[slot * 32..slot * 32 + 32];
        e[20..22].copy_from_slice(&((clus >> 16) as u16).to_le_bytes());
        e[26..28].copy_from_slice(&(clus as u16).to_le_bytes());
        e[28..32].copy_from_slice(&size.to_le_bytes());
        self.store(&rd, slot, slot)
    }
}

impl<S: Sectors> Units for Fat<S> {
    fn parts(&mut self) -> &mut Parts { &mut self.parts }
    fn unit(&self) -> u64 { self.cluster_bytes() as u64 }
    fn fetch(&mut self, first: u64, n: u64) -> Result<Vec<u8>> {
        let (at, len) = (self.clus_sec(first as u32) * self.bps as u64, held(&self.dev, n * self.unit())?);
        read_at(&mut self.dev, at, len)
    }
    fn longest(&self) -> u64 { u32::MAX.into() }
    fn find(&mut self, n: u64, goal: u64) -> Result<Vec<(u64, u64)>> {
        let end = self.clusters + 2;
        if n > self.free.into() { return Err(FsError::NoSpace); }
        let (mut runs, mut need): (Vec<(u64, u64)>, _) = (Vec::new(), n);
        let mut c = u32::try_from(goal).ok().filter(|c| self.valid(*c)).unwrap_or(2);
        // Once round, from there.
        let mut left = self.clusters;
        while need > 0 && left > 0 {
            let past = self.parts.past(c.into()).map_or(c, |p| p.min(end.into()) as u32);
            if past == c {
                if self.get(c)? == 0 {
                    match runs.last_mut() { Some(r) if r.0 + r.1 == u64::from(c) => r.1 += 1, _ => runs.push((c.into(), 1)) }
                    need -= 1;
                }
                c += 1;
                left -= 1;
            } else {
                left = left.saturating_sub(past - c);
                c = past;
            }
            if c >= end { c = 2; }
        }
        if need > 0 { Err(FsError::NoSpace) } else { Ok(runs) }
    }
    fn store(&mut self, first: u64, skip: u64, data: &[u8]) -> Result<()> {
        if self.ro { return Err(FsError::ReadOnly); }
        let at = self.clus_sec(first as u32) * self.bps as u64 + skip;
        write_at(&mut self.dev, at, data)
    }
}

impl<S: Sectors> Volume for Fat<S> {
    fn fs_name(&self) -> &'static str { self.kind.name() }
    fn label(&self) -> String { self.label.clone() }
    fn serial(&self) -> u32 { self.serial }
    fn capacity(&self) -> (u64, u64) { let cb = self.cluster_bytes() as u64; (self.clusters as u64 * cb, (self.free as u64).saturating_sub(self.parts.coming()) * cb) }
    fn read_only(&self) -> bool { self.ro }
    fn set_clock(&mut self, epoch: u64, zone: i32) { (self.clock, self.zone) = (epoch, zone); }

    fn list(&mut self, path: &str) -> Result<Vec<Entry>> {
        let d = self.walk_dir(path)?;
        let zone = self.zone;
        Ok(self.entries(d)?.into_iter().filter(|e| !e.dot()).map(|e| Entry { dir: e.dir(), size: if e.dir() { 0 } else { e.size as u64 }, mtime: from_wall(epoch_of(e.wtime, e.wdate), zone), name: e.name }).collect())
    }

    fn stat(&mut self, path: &str) -> Result<Entry> {
        if path.trim_matches('/').is_empty() { return Ok(Entry { name: String::new(), dir: true, size: 0, mtime: 0 }); }
        let (_, e) = self.locate(path)?;
        Ok(Entry { dir: e.dir(), size: if e.dir() { 0 } else { e.size as u64 }, mtime: from_wall(epoch_of(e.wtime, e.wdate), self.zone), name: e.name })
    }

    fn read(&mut self, path: &str) -> Result<Vec<u8>> {
        let (_, e) = self.locate(path)?;
        if e.dir() { return Err(FsError::IsDir); }
        if u64::from(e.size) > FILE_MAX { return Err(FsError::TooLarge); }
        self.read_ent(&e)
    }

    fn hold(&mut self, path: &str) -> Result<(u32, u64)> {
        let (_, e) = self.locate(path)?;
        if e.dir() { return Err(FsError::IsDir); }
        let mut b = Body::new(e.size.into(), e.size.into());
        let (mut c, need) = (e.clus, u64::from(e.size).div_ceil(self.unit()));
        while b.units() < need {
            if !self.valid(c) { return Err(FsError::Corrupt); }
            b.push(Some(c.into()), 1)?;
            c = self.get(c)?;
        }
        Ok(self.parts.hold(b))
    }
    fn held_read(&mut self, id: u32, off: u64, len: usize) -> Result<Vec<u8>> { self.held_part(id, off, len) }
    fn release(&mut self, id: u32) { self.parts.release(id); }

    fn begin(&mut self, path: &str, size: u64) -> Result<u32> {
        self.place_for(path)?;
        if size > self.longest() { return Err(FsError::TooLarge); }
        if size.div_ceil(self.unit()) > u64::from(self.free).saturating_sub(self.parts.coming()) { return Err(FsError::NoSpace); }
        Ok(self.parts.begin(self.hint.into()))
    }
    fn put(&mut self, id: u32, data: &[u8]) -> Result<()> { self.come(id, data) }
    fn finish(&mut self, id: u32, path: &str) -> Result<()> {
        let f = self.all_come(id)?;
        let r = self.place_for(path).and_then(|(d, leaf, old)| {
            self.link(&f.runs)?;
            self.point(d, &leaf, old, f.runs.first().map_or(0, |r| r.0 as u32), f.size as u32)
        });
        self.parts.keep_again();
        r
    }
    fn abandon(&mut self, id: u32) { self.parts.abandon(id); }

    fn write(&mut self, path: &str, data: &[u8], append: bool) -> Result<()> {
        let (d, leaf, old) = self.place_for(path)?;
        // A FAT12 entry may lie across two sectors, and half of a changed one would be a wrong link.
        if let (Some(e), true) = (&old, append && self.kind != FatKind::Fat12) {
            if data.is_empty() { return Ok(()); }
            if e.size > 0 { return self.add(d, e, data); }
        }
        let body: Vec<u8> = match (&old, append) {
            (Some(e), true) => { let mut v = self.read_ent(e)?; v.extend_from_slice(data); v }
            _ => data.to_vec(),
        };
        if body.len() > u32::MAX as usize { return Err(FsError::TooLarge); }
        let (first, old) = match (self.write_chain(&body), old) {
            (Ok(c), old) => (c, old),
            (Err(FsError::NoSpace), Some(e)) if e.clus >= 2 => {
                // Not enough room for both copies: give up the old one first, if the new one fits then.
                let own = self.chain(e.clus)?.into_iter().filter(|c| !self.parts.keeps((*c).into())).count() as u64;
                if self.capacity().1 / self.unit() + own < (body.len() as u64).div_ceil(self.unit()) { return Err(FsError::NoSpace); }
                self.set_entry(d, e.slot, 0, 0)?;
                self.dev.flush()?;
                self.free_chain(e.clus)?;
                (self.write_chain(&body)?, Some(Ent { clus: 0, ..e }))
            }
            (Err(e), _) => return Err(e),
        };
        self.point(d, &leaf, old, first, body.len() as u32)
    }

    fn make_dir(&mut self, path: &str) -> Result<()> {
        if self.ro { return Err(FsError::ReadOnly); }
        let (parent, leaf) = split(path);
        valid_name(&leaf)?;
        let d = self.walk_dir(&parent)?;
        if self.lookup(d, &leaf)?.is_some() { return Err(FsError::Exists); }
        let c = self.alloc(1)?[0];
        let mut buf = vec![0u8; self.cluster_bytes()];
        let mut dot = [b' '; 11]; dot[0] = b'.';
        let mut dd = [b' '; 11]; dd[0] = b'.'; dd[1] = b'.';
        let e1 = self.sfn(dot, 0, ATTR_DIR, c, 0);
        let e2 = self.sfn(dd, 0, ATTR_DIR, self.dotdot(d), 0);
        buf[0..32].copy_from_slice(&e1);
        buf[32..64].copy_from_slice(&e2);
        let s = self.clus_sec(c);
        if let Err(e) = self.wr(s, &buf).and_then(|_| self.settle()) { let _ = self.free_chain(c); return Err(e); }
        let t = self.sfn([b' '; 11], 0, ATTR_DIR, c, 0);
        if let Err(e) = self.create(d, &leaf, t) { let _ = self.free_chain(c); return Err(e); }
        Ok(())
    }

    fn remove(&mut self, path: &str) -> Result<()> {
        if self.ro { return Err(FsError::ReadOnly); }
        let (d, e) = self.locate(path)?;
        if e.dir() && e.clus >= 2 && self.entries(Dir::Chain(e.clus))?.iter().any(|x| !x.dot()) { return Err(FsError::NotEmpty); }
        self.mark_deleted(d, &e)?;
        if e.clus >= 2 { self.free_chain(e.clus)?; }
        Ok(())
    }

    fn rename(&mut self, from: &str, to: &str) -> Result<()> {
        if self.ro { return Err(FsError::ReadOnly); }
        let (fd, e) = self.locate(from)?;
        let (tp, leaf) = split(to);
        valid_name(&leaf)?;
        if e.dir() && to.to_lowercase().starts_with(&format!("{}/", from.trim_end_matches('/').to_lowercase())) { return Err(FsError::Busy); }
        let td = self.walk_dir(&tp)?;
        if let Some(x) = self.lookup(td, &leaf)? {
            // Only a change of case of the same entry is allowed.
            if !(td == fd && x.slot == e.slot) { return Err(FsError::Exists); }
        }
        let tmpl: [u8; 32] = self.load_dir(fd)?.data[e.slot * 32..(e.slot + 1) * 32].try_into().unwrap();
        match self.create(td, &leaf, tmpl) {
            // It has both names for a moment, so that a power cut leaves it at least one.
            Ok(()) => { self.settle()?; self.mark_deleted(fd, &e)?; }
            // The old name is in the way, being the same in other letters, or the short form of the new one; or there is
            // no room for both.
            Err(FsError::Exists | FsError::NoSpace) => {
                let saved = self.mark_deleted(fd, &e)?;
                if let Err(err) = self.create(td, &leaf, tmpl) {
                    let mut rd = self.load_dir(fd)?;
                    rd.data[e.first * 32..(e.slot + 1) * 32].copy_from_slice(&saved);
                    self.store(&rd, e.first, e.slot)?;
                    return Err(err);
                }
            }
            Err(err) => return Err(err),
        }
        if e.dir() && td != fd && e.clus >= 2 {
            let dd = self.dotdot(td);
            let mut rd = self.load_dir(Dir::Chain(e.clus))?;
            if rd.data.len() >= 64 && rd.data[32] == b'.' && rd.data[33] == b'.' {
                rd.data[32 + 20..32 + 22].copy_from_slice(&((dd >> 16) as u16).to_le_bytes());
                rd.data[32 + 26..32 + 28].copy_from_slice(&(dd as u16).to_le_bytes());
                self.store(&rd, 1, 1)?;
            }
        }
        Ok(())
    }

    fn sync(&mut self) -> Result<()> {
        if self.ro { return Ok(()); }
        // Clusters are free only once the entry that had them is changed.
        if !self.dirty.is_empty() { self.dev.flush()?; self.put_fat()?; }
        if self.kind == FatKind::Fat32 && self.fsinfo != 0 {
            let mut fi = vec![0u8; self.bps];
            self.rd(self.fsinfo, &mut fi)?;
            if le32(&fi, 0) == 0x4161_5252 && le32(&fi, 484) == 0x6141_7272 {
                fi[488..492].copy_from_slice(&self.free.to_le_bytes());
                let hint = if self.valid(self.hint) { self.hint } else { 2 };
                fi[492..496].copy_from_slice(&hint.to_le_bytes());
                let s = self.fsinfo;
                self.wr(s, &fi)?;
            }
        }
        self.dev.flush()
    }

    fn restart(&mut self) -> bool { self.dev.restart() }
    fn check(&mut self) -> Result<Vec<String>> { self.verify() }
    fn repair(&mut self) -> Result<Vec<String>> { Fat::repair(self) }
}

/// A blank 1.44 MB FAT12 image (no external tools needed; used by tests and
/// the host preview).
pub fn floppy_image(label: &str, serial: u32) -> Vec<u8> {
    let secs = 2880u32;
    let mut img = alloc::vec![0u8; secs as usize * 512];
    let b = &mut img[0..512];
    b[0] = 0xEB; b[1] = 0x3C; b[2] = 0x90;
    b[3..11].copy_from_slice(b"AURORA  ");
    b[11..13].copy_from_slice(&512u16.to_le_bytes());
    b[13] = 1; b[14] = 1; b[16] = 2;
    b[17..19].copy_from_slice(&224u16.to_le_bytes());
    b[19..21].copy_from_slice(&(secs as u16).to_le_bytes());
    b[21] = 0xF0;
    b[22..24].copy_from_slice(&9u16.to_le_bytes());
    b[38] = 0x29;
    b[39..43].copy_from_slice(&serial.to_le_bytes());
    let mut l = [b' '; 11];
    for (d, s) in l.iter_mut().zip(label.bytes()) { *d = s.to_ascii_uppercase(); }
    b[43..54].copy_from_slice(&l);
    b[54..62].copy_from_slice(b"FAT12   ");
    b[510] = 0x55; b[511] = 0xAA;
    for f in 0..2 { let o = (1 + f * 9) * 512; img[o] = 0xF0; img[o + 1] = 0xFF; img[o + 2] = 0xFF; }
    img
}
