//! The journal of an ext3 or ext4 volume, as Linux's jbd2 writes it ("Journal (jbd2)" in the kernel's
//! Documentation/filesystems/ext4). Reads what a volume was left with after a cut, by Linux or by Aurora, and makes the
//! records of Aurora's own changes. This module knows the format only; ext.rs does the reading, writing and flushing.
//!
//! A change is a record in the log: a list of the blocks it changes, the blocks, and a commit block. A record counts when
//! its commit block is there. After a cut every record that counts is copied to where its blocks belong, in order.
use crate::util::crc32c;
use crate::{FsError, Result};
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::vec;
use alloc::vec::Vec;

const MAGIC: u32 = 0xC03B_3998;
const DESCRIPTOR: u32 = 1;
const COMMIT: u32 = 2;
const SUPER_V1: u32 = 3;
const SUPER_V2: u32 = 4;
const REVOKE: u32 = 5;
// features that change what a reader must do
const REVOKES: u32 = 0x1;
const WIDE: u32 = 0x2;
const ASYNC: u32 = 0x4;
const SUMS_V2: u32 = 0x8;
const SUMS_V3: u32 = 0x10;
const FAST: u32 = 0x20;
// what a tag says of its block
const ESCAPED: u32 = 1;
const SAME_UUID: u32 = 2;
const LAST_TAG: u32 = 8;
/// Bytes of the journal's superblock.
pub const SUPER: usize = 1024;

fn be32(b: &[u8], o: usize) -> u32 { b.get(o..o + 4).map_or(0, |s| u32::from_be_bytes([s[0], s[1], s[2], s[3]])) }
fn set32(b: &mut [u8], o: usize, v: u32) { b[o..o + 4].copy_from_slice(&v.to_be_bytes()); }

/// Whether a block begins like a journal.
pub fn is_one(b: &[u8]) -> bool { be32(b, 0) == MAGIC && matches!(be32(b, 4), SUPER_V1 | SUPER_V2) }

pub struct Journal {
    sb: Vec<u8>,
    bs: usize,
    /// Where the journal's own blocks are: (first in the journal, on the volume, how many).
    runs: Vec<(u64, u64, u64)>,
    first: u32,
    end: u32,
    features: u32,
    seed: u32,
    /// The number and the place of the next record, and the blocks taken by those that may still be needed.
    seq: u32,
    head: u32,
    used: u32,
    /// The log is in use: the volume's superblock says that it has to be read after a cut.
    pub live: bool,
    /// Blocks of the volume that a record in the log would put back.
    pub held: BTreeSet<u64>,
}

/// What the log holds: for each block of the volume, where its newest contents are, and whether they were escaped. `bad`:
/// a record is damaged; it and what comes after it are left out.
pub struct Found { pub home: BTreeMap<u64, (u64, bool)>, next: u32, pub bad: bool }

pub const DAMAGED: &str = "its journal is damaged (check it on Linux)";

impl Journal {
    /// Its blocks on the volume: (first, how many).
    pub fn places(&self) -> impl Iterator<Item = (u64, u64)> + '_ { self.runs.iter().map(|r| (r.1, r.2)) }
    /// The journal whose superblock is `sb`; or why Aurora cannot use it.
    pub fn open(sb: Vec<u8>, bs: u64, runs: Vec<(u64, u64, u64)>) -> core::result::Result<Self, &'static str> {
        let kind = be32(&sb, 4);
        if sb.len() != SUPER || be32(&sb, 0) != MAGIC || !matches!(kind, SUPER_V1 | SUPER_V2) || be32(&sb, 12) as u64 != bs { return Err(DAMAGED); }
        // What only the second kind has: its features, and how many volumes use it.
        if if kind == SUPER_V1 { [0x24, 0x28, 0x2C, 0x40].iter().any(|&o| be32(&sb, o) != 0) } else { be32(&sb, 0x40) > 1 } { return Err(DAMAGED); }
        let (len, first, start) = (be32(&sb, 0x10), be32(&sb, 0x14), be32(&sb, 0x1C));
        let mut have = 0;
        for &(l, _, n) in &runs { if l != have { break; } have += n; }
        if first == 0 || first >= len || len as u64 > have || start != 0 && !(first..len).contains(&start) { return Err(DAMAGED); }
        let features = if kind == SUPER_V2 { be32(&sb, 0x28) } else { 0 };
        if features & !(REVOKES | WIDE | ASYNC | SUMS_V2 | SUMS_V3 | FAST) != 0 || kind == SUPER_V2 && be32(&sb, 0x2C) != 0 { return Err("its journal is of a kind Aurora does not know"); }
        let j = Journal { seed: crc32c(!0, &sb[0x30..0x40]), sb, bs: bs as usize, runs, first, end: len, features, seq: 0, head: first, used: 0, live: false, held: BTreeSet::new() };
        if j.sums() && (features & SUMS_V2 != 0 && features & SUMS_V3 != 0 || j.sb[0x50] != 4 || j.super_sum() != be32(&j.sb, 0xFC)) { return Err(DAMAGED); }
        // What fast commits hold came after the last record, in a form of its own. Leaving it out would lose files that
        // were stored. The same goes for commit blocks that may be there before what they commit, with nothing to tell.
        if start != 0 && (features & FAST != 0 || features & ASYNC != 0 && !j.sums()) { return Err("its journal needs recovery by Linux (mount it there once)"); }
        Ok(j)
    }

    /// An empty journal of `len` blocks for the volume `uuid`; the first record gets the number `next`.
    pub fn fresh(len: u32, bs: u64, uuid: &[u8], next: u32) -> Vec<u8> {
        let mut b = vec![0; SUPER];
        for (o, v) in [(0, MAGIC), (4, SUPER_V2), (12, bs as u32), (0x10, len), (0x14, 1), (0x18, next.max(1)), (0x40, 1)] { set32(&mut b, o, v); }
        b[0x30..0x40].copy_from_slice(uuid);
        b
    }
    /// Whether the volume was found to have errors when it was used last.
    pub fn errors(&self) -> bool { be32(&self.sb, 0x20) != 0 }
    pub fn forgive(&mut self) { set32(&mut self.sb, 0x20, 0); }

    fn sums(&self) -> bool { self.features & (SUMS_V2 | SUMS_V3) != 0 }
    fn super_sum(&self) -> u32 {
        let c = crc32c(!0, &self.sb[..0xFC]);
        crc32c(crc32c(c, &[0; 4]), &self.sb[0x100..])
    }
    fn after(&self, at: u32) -> u32 { if at + 1 >= self.end { self.first } else { at + 1 } }
    /// Where block `at` of the journal is on the volume.
    pub fn place(&self, at: u32) -> Result<u64> {
        let at = at as u64;
        self.runs.iter().find(|r| at >= r.0 && at < r.0 + r.2).map(|r| r.1 + (at - r.0)).ok_or(FsError::Corrupt)
    }
    fn tag_bytes(&self) -> usize { if self.features & SUMS_V3 != 0 { 16 } else { 8 + if self.features & SUMS_V2 != 0 { 2 } else { 0 } + if self.features & WIDE != 0 { 4 } else { 0 } } }
    /// Descriptor and revoke blocks end with a checksum of themselves.
    fn tail_sum(&self, b: &[u8]) -> u32 { crc32c(crc32c(self.seed, &b[..self.bs - 4]), &[0; 4]) }
    fn commit_sum(&self, b: &[u8]) -> u32 { crc32c(crc32c(crc32c(self.seed, &b[..16]), &[0; 4]), &b[20..]) }
    fn block_sum(&self, seq: u32, b: &[u8]) -> u32 { crc32c(crc32c(self.seed, &seq.to_be_bytes()), b) }

    /// Goes through the log from where it starts. `read` gives a block of the volume, which has `blocks` of them.
    pub fn scan(&self, blocks: u64, read: &mut dyn FnMut(u64) -> Result<Vec<u8>>) -> Result<Found> {
        let (start, mut seq) = (be32(&self.sb, 0x1C), be32(&self.sb, 0x18));
        let mut home = BTreeMap::new();
        if start == 0 { return Ok(Found { home, next: seq.wrapping_add(1), bad: false }); }
        let mut bad = false;
        // Each block is looked at once, whatever the log says.
        let (mut at, mut left) = (start, self.end - self.first);
        let (mut new, mut gone): (Vec<(u64, u64, bool, u32)>, BTreeSet<u64>) = (Vec::new(), BTreeSet::new());
        let stop = self.bs - if self.sums() { 4 } else { 0 };
        'log: while left > 0 {
            let b = read(self.place(at)?)?;
            if b.len() != self.bs || be32(&b, 0) != MAGIC || be32(&b, 8) != seq { break; }
            (at, left) = (self.after(at), left - 1);
            match be32(&b, 4) {
                DESCRIPTOR => {
                    if self.sums() && self.tail_sum(&b) != be32(&b, stop) { break; }
                    let (mut o, n) = (12, self.tag_bytes());
                    while o + n <= stop {
                        let (sum, flags) = if self.features & SUMS_V3 != 0 { (be32(&b, o + 12), be32(&b, o + 4)) } else { (be32(&b, o + 4) >> 16, be32(&b, o + 4) & 0xFFFF) };
                        let block = be32(&b, o) as u64 | if self.features & WIDE != 0 { (be32(&b, o + 8) as u64) << 32 } else { 0 };
                        if left == 0 { break 'log; }
                        if block >= blocks { bad = true; break 'log; }
                        new.push((block, self.place(at)?, flags & ESCAPED != 0, sum));
                        (at, left) = (self.after(at), left - 1);
                        o += n + if flags & SAME_UUID == 0 { 16 } else { 0 };
                        if flags & LAST_TAG != 0 { break; }
                    }
                }
                REVOKE => {
                    if self.sums() && self.tail_sum(&b) != be32(&b, stop) { break; }
                    let n = if self.features & WIDE != 0 { 8 } else { 4 };
                    for e in b[16..(be32(&b, 12) as usize).clamp(16, stop)].chunks_exact(n) { gone.insert(e.iter().fold(0, |v, x| v << 8 | *x as u64)); }
                }
                COMMIT => {
                    if self.sums() && self.commit_sum(&b) != be32(&b, 16) { break; }
                    for (_, p, _, sum) in new.iter().filter(|_| self.sums()) {
                        let is = self.block_sum(seq, &read(*p)?);
                        if if self.features & SUMS_V3 != 0 { is != *sum } else { is & 0xFFFF != *sum } {
                            // With asynchronous commits the last record may have come only in part.
                            if self.features & ASYNC != 0 { break 'log; }
                            bad = true;
                            break 'log;
                        }
                    }
                    // A block that this record gives up is not put back from it or from any before.
                    for g in &gone { home.remove(g); }
                    for (block, p, escaped, _) in new.drain(..) { if !gone.contains(&block) { home.insert(block, (p, escaped)); } }
                    gone.clear();
                    seq = seq.wrapping_add(1);
                }
                _ => break,
            }
        }
        // One number is left out, so that nothing of a record that was cut off can count as part of a later one.
        Ok(Found { home, next: seq.wrapping_add(1), bad })
    }

    /// Undoes the escape of a block that began like one of the journal's own.
    pub fn plain(mut b: Vec<u8>, escaped: bool) -> Vec<u8> { if escaped && b.len() >= 4 { set32(&mut b, 0, MAGIC); } b }

    /// The log was read to its end and is empty from here on. Returns the superblock that says so.
    pub fn emptied(&mut self, f: &Found) -> Vec<u8> { self.seq = f.next; self.close() }
    /// Whether the superblock on the disk says that the log has something in it.
    pub fn started(&self) -> bool { be32(&self.sb, 0x1C) != 0 }

    fn restamp(&mut self, start: u32) -> Vec<u8> {
        set32(&mut self.sb, 0x18, self.seq);
        set32(&mut self.sb, 0x1C, start);
        if self.sums() { let c = self.super_sum(); set32(&mut self.sb, 0xFC, c); }
        (self.used, self.live) = (0, start != 0);
        self.held.clear();
        self.sb.clone()
    }
    /// Everything in the log is where it belongs: it can be dropped, and the log is not in use. Returns the superblock to write.
    pub fn close(&mut self) -> Vec<u8> { self.restamp(0) }
    /// The same, and the log goes on being used, from here.
    pub fn renew(&mut self) -> Vec<u8> { self.restamp(self.head) }
    /// Begins to use the log. `wide` and `sums`: the volume's block numbers have 64 bits, its metadata has checksums.
    /// None: this journal cannot hold such a volume's changes.
    pub fn begin(&mut self, wide: bool, sums: bool) -> Option<Vec<u8>> {
        if be32(&self.sb, 4) == SUPER_V2 {
            self.features &= !(FAST | ASYNC);
            if wide { self.features |= WIDE; }
            if sums { self.features = self.features & !SUMS_V2 | SUMS_V3; }
            let (c, f) = (be32(&self.sb, 0x24) & !1, self.features);
            set32(&mut self.sb, 0x24, c);
            set32(&mut self.sb, 0x28, f);
            if self.sums() { self.sb[0x50] = 4; }
        } else if wide { return None; }
        Some(self.restamp(self.head))
    }

    fn per_list(&self) -> usize { (self.bs - 12 - 16 - if self.sums() { 4 } else { 0 }) / self.tag_bytes() }
    fn cost(&self, n: usize) -> usize { n.div_ceil(self.per_list()) + n + 1 }
    /// Whether a change of `n` blocks fits at all, and whether it fits beside what is in the log now.
    pub fn fits(&self, n: usize) -> (bool, bool) { let (c, all) = (self.cost(n), (self.end - self.first) as usize); (c < all, c + (self.used as usize) < all) }

    /// The record of a change: the blocks to write to the log, then, when they are on the disk, the commit block.
    pub fn record(&mut self, change: &BTreeMap<u64, Vec<u8>>, clock: u64) -> Result<(Vec<(u64, Vec<u8>)>, (u64, Vec<u8>))> {
        let mut out = Vec::new();
        let new = |seq, kind| { let mut b = vec![0u8; self.bs]; set32(&mut b, 0, MAGIC); set32(&mut b, 4, kind); set32(&mut b, 8, seq); b };
        let mut at = self.head;
        let mut take = || { let p = self.place(at); at = self.after(at); p };
        let all: Vec<_> = change.iter().collect();
        for part in all.chunks(self.per_list()) {
            let (mut list, mut o, place) = (new(self.seq, DESCRIPTOR), 12, take()?);
            let mut blocks = Vec::with_capacity(part.len());
            for (i, (&home, data)) in part.iter().enumerate() {
                let mut data = data.to_vec();
                let escape = be32(&data, 0) == MAGIC;
                if escape { set32(&mut data, 0, 0); }
                let flags = if escape { ESCAPED } else { 0 } | if i > 0 { SAME_UUID } else { 0 } | if i + 1 == part.len() { LAST_TAG } else { 0 };
                let sum = self.block_sum(self.seq, &data);
                set32(&mut list, o, home as u32);
                if self.features & SUMS_V3 != 0 { set32(&mut list, o + 4, flags); set32(&mut list, o + 12, sum); }
                else { set32(&mut list, o + 4, if self.features & SUMS_V2 != 0 { sum << 16 } else { 0 } | flags); }
                if self.features & WIDE != 0 { set32(&mut list, o + 8, (home >> 32) as u32); }
                o += self.tag_bytes() + if i == 0 { 16 } else { 0 };
                blocks.push((take()?, data));
            }
            if self.sums() { let (c, e) = (self.tail_sum(&list), self.bs - 4); set32(&mut list, e, c); }
            out.push((place, list));
            out.append(&mut blocks);
        }
        let (mut commit, place) = (new(self.seq, COMMIT), take()?);
        commit[48..56].copy_from_slice(&clock.to_be_bytes());
        if self.sums() { let c = self.commit_sum(&commit); set32(&mut commit, 16, c); }
        self.head = at;
        self.seq = self.seq.wrapping_add(1);
        self.used += self.cost(all.len()) as u32;
        self.held.extend(change.keys());
        Ok((out, (place, commit)))
    }
}
