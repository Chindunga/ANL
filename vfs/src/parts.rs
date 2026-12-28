//! Files of other systems' disks held open, and new ones that come in parts, so that neither is ever whole in memory.
//!
//! These formats count a disk in units: clusters (FAT, exFAT, NTFS) or blocks (ext, APFS, ISO 9660).
//! * A held file is a list of where its bytes are ([`Body`]). While it is held its units are given to nothing else, so it
//!   reads the same after it was changed, replaced or removed. The disk knows nothing of that.
//! * A file that comes in parts ([`Fresh`]) goes to free units. Until it is finished the disk says that they are free and
//!   only memory knows better, so there is nothing to clean up when it is given up or the power goes.
//!
//! A format says how its units are found, read and written ([`Units`]); what makes a file of them is its own.
use crate::{FsError, Result};
use alloc::collections::BTreeMap;
use alloc::vec;
use alloc::vec::Vec;

/// Where the bytes of a file are.
#[derive(Clone)]
pub(crate) struct Body {
    pub size: u64,
    /// From here on it is zeros, whatever is on the disk.
    valid: u64,
    /// The first unit in the file, how many, and the first on the disk; None: zeros.
    runs: Vec<(u64, u64, Option<u64>)>,
}
impl Body {
    pub fn new(size: u64, valid: u64) -> Body { Body { size, valid: valid.min(size), runs: Vec::new() } }
    /// How many units it has so far.
    pub fn units(&self) -> u64 { self.runs.last().map_or(0, |r| r.0 + r.1) }
    /// The next `n` units.
    pub fn push(&mut self, at: Option<u64>, n: u64) -> Result<()> {
        let from = self.units();
        if n == 0 { return Ok(()); }
        if from.checked_add(n).is_none() || at.is_some_and(|a| a.checked_add(n).is_none()) { return Err(FsError::Corrupt); }
        if let Some(last) = self.runs.last_mut() {
            if last.2.map(|a| a + last.1) == at { last.1 += n; return Ok(()); }
        }
        self.runs.try_reserve(1).map_err(|_| FsError::NoMemory)?;
        self.runs.push((from, n, at));
        Ok(())
    }
    /// Zeros up to unit `to` of the file.
    pub fn gap(&mut self, to: u64) -> Result<()> { let n = to.checked_sub(self.units()).ok_or(FsError::Corrupt)?; self.push(None, n) }

    /// Up to `len` bytes from `off` on. `fetch` reads units of the disk.
    fn read(&self, unit: u64, off: u64, len: usize, fetch: &mut dyn FnMut(u64, u64) -> Result<Vec<u8>>) -> Result<Vec<u8>> {
        let end = off.saturating_add(len as u64).min(self.size);
        if off >= end { return Ok(Vec::new()); }
        let mut out = Vec::new();
        out.try_reserve_exact((end - off) as usize).map_err(|_| FsError::NoMemory)?;
        out.resize((end - off) as usize, 0);
        let have = end.min(self.valid);
        for &(from, n, at) in &self.runs[self.runs.partition_point(|r| r.0 + r.1 <= off / unit)..] {
            let (a, b) = (off.max(from.saturating_mul(unit)), have.min((from + n).saturating_mul(unit)));
            if a >= b { break; }
            let Some(at) = at else { continue };
            let (first, last) = (a / unit, b.div_ceil(unit));
            let raw = fetch(at + (first - from), last - first)?;
            let skip = (a - first * unit) as usize;
            out[(a - off) as usize..(b - off) as usize].copy_from_slice(raw.get(skip..skip + (b - a) as usize).ok_or(FsError::Corrupt)?);
        }
        Ok(out)
    }
}

/// A file that is not there yet.
#[derive(Clone)]
pub(crate) struct Fresh {
    /// Its units, in the order of the file: first and how many.
    pub runs: Vec<(u64, u64)>,
    pub size: u64,
    /// What has come and is not on the disk yet: less than [`GRAIN`].
    tail: Vec<u8>,
    /// The next unit is best taken from here on.
    goal: u64,
}
/// The disk is written in pieces of this size or a multiple, or of a unit if that is smaller.
const GRAIN: u64 = 4096;

/// The held and the coming files of a volume.
#[derive(Clone, Default)]
pub(crate) struct Parts {
    last: u32,
    held: BTreeMap<u32, Body>,
    fresh: BTreeMap<u32, Fresh>,
    /// The units of all of them, each range with its end: in order and apart.
    kept: Vec<(u64, u64)>,
    /// Those that the volume itself needs.
    own: Vec<(u64, u64)>,
}
impl Parts {
    /// Repairs must not reclaim units that are pinned only in memory.
    pub fn busy(&self) -> bool { !self.held.is_empty() || !self.fresh.is_empty() }
    fn next(&mut self) -> u32 {
        loop {
            self.last = self.last.wrapping_add(1).max(1);
            if !self.held.contains_key(&self.last) && !self.fresh.contains_key(&self.last) { return self.last; }
        }
    }
    pub fn hold(&mut self, b: Body) -> (u32, u64) {
        let (id, size) = (self.next(), b.size);
        self.keep(b.runs.iter().filter_map(|r| r.2.map(|at| (at, r.1))));
        self.held.insert(id, b);
        (id, size)
    }
    pub fn release(&mut self, id: u32) { if self.held.remove(&id).is_some() { self.keep_again(); } }
    pub fn begin(&mut self, goal: u64) -> u32 {
        let id = self.next();
        self.fresh.insert(id, Fresh { runs: Vec::new(), size: 0, tail: Vec::new(), goal });
        id
    }
    pub fn abandon(&mut self, id: u32) { if self.fresh.remove(&id).is_some() { self.keep_again(); } }

    /// If `unit` is not to be given to anything: the first after it that is not of the same range.
    pub fn past(&self, unit: u64) -> Option<u64> {
        if self.kept.is_empty() { return None; }
        self.kept[..self.kept.partition_point(|k| k.0 <= unit)].last().filter(|k| k.1 > unit).map(|k| k.1)
    }
    pub fn keeps(&self, unit: u64) -> bool { self.past(unit).is_some() }
    /// How many units the coming files have, which are free for the disk.
    pub fn coming(&self) -> u64 { self.fresh.values().flat_map(|f| &f.runs).map(|r| r.1).sum() }

    fn keep(&mut self, runs: impl Iterator<Item = (u64, u64)>) {
        self.kept.extend(runs.map(|(a, n)| (a, a.saturating_add(n))));
        self.kept.sort_unstable();
        let mut n = 0;
        for i in 0..self.kept.len() {
            let r = self.kept[i];
            if n > 0 && r.0 <= self.kept[n - 1].1 { self.kept[n - 1].1 = self.kept[n - 1].1.max(r.1); } else { self.kept[n] = r; n += 1; }
        }
        self.kept.truncate(n);
    }
    /// What the volume itself needs, as (first, how many). It is said to be in use, but where damage says otherwise a file
    /// must not be written over it.
    pub fn needed(&mut self, runs: impl Iterator<Item = (u64, u64)>) {
        self.kept = Vec::new();
        self.keep(runs);
        self.own = self.kept.clone();
        self.keep_again();
    }
    /// After one of them has gone.
    pub fn keep_again(&mut self) {
        self.kept = self.own.clone();
        let (held, fresh) = (core::mem::take(&mut self.held), core::mem::take(&mut self.fresh));
        let of_held = held.values().flat_map(|b| &b.runs).filter_map(|r| r.2.map(|at| (at, r.1)));
        self.keep(of_held.chain(fresh.values().flat_map(|f| f.runs.iter().copied())));
        (self.held, self.fresh) = (held, fresh);
    }
}

/// What a format says for its files to be held and to come in parts.
pub(crate) trait Units {
    fn parts(&mut self) -> &mut Parts;
    /// The size of a unit.
    fn unit(&self) -> u64;
    /// Reads `n` units from `first` on, which are a file's.
    fn fetch(&mut self, first: u64, n: u64) -> Result<Vec<u8>>;

    /// The longest file there can be.
    fn longest(&self) -> u64 { u64::MAX }
    /// `n` units that are free and not kept, from `goal` on if there are any, about to be written. Nothing on the disk or in
    /// what is known of it changes.
    fn find(&mut self, _n: u64, _goal: u64) -> Result<Vec<(u64, u64)>> { Err(FsError::ReadOnly) }
    /// Writes `data` into unit `first` from byte `skip` on, and the units behind it.
    fn store(&mut self, _first: u64, _skip: u64, _data: &[u8]) -> Result<()> { Err(FsError::ReadOnly) }

    fn held_part(&mut self, id: u32, off: u64, len: usize) -> Result<Vec<u8>> {
        let b = self.parts().held.remove(&id).ok_or(FsError::NotFound)?;
        let r = b.read(self.unit(), off, len, &mut |first, n| self.fetch(first, n));
        self.parts().held.insert(id, b);
        r
    }

    /// The next bytes of a coming file. After an error it is gone.
    fn come(&mut self, id: u32, data: &[u8]) -> Result<()> {
        let mut f = self.parts().fresh.remove(&id).ok_or(FsError::NotFound)?;
        let r = self.pour(&mut f, data, false);
        if r.is_ok() { self.parts().fresh.insert(id, f); } else { self.parts().keep_again(); }
        r
    }
    /// All of a coming file is on the disk, and it is one no more. Its units are kept until `Parts::keep_again`, which is
    /// for the caller, once they are a file's or free.
    fn all_come(&mut self, id: u32) -> Result<Fresh> {
        let mut f = self.parts().fresh.remove(&id).ok_or(FsError::NotFound)?;
        let r = self.pour(&mut f, &[], true);
        if let Err(e) = r { self.parts().keep_again(); return Err(e); }
        Ok(f)
    }

    /// Writes what has come of `f`; if it is the `end`, all of it, and zeros up to the end of the last unit.
    fn pour(&mut self, f: &mut Fresh, data: &[u8], end: bool) -> Result<()> {
        let unit = self.unit();
        let grain = unit.min(GRAIN);
        let size = f.size.checked_add(data.len() as u64).filter(|s| *s <= self.longest()).ok_or(FsError::TooLarge)?;
        // Where the first byte goes that is not on the disk.
        let mut at = f.size - f.tail.len() as u64;
        let mut joined = core::mem::take(&mut f.tail);
        f.size = size;
        let mut left = if joined.is_empty() { data } else { joined.extend_from_slice(data); &joined[..] };
        let whole = (left.len() as u64 / grain * grain) as usize;
        let rest = left[whole..].to_vec();
        left = &left[..whole];
        let mut last = vec![0u8; if end && !rest.is_empty() { grain as usize } else { 0 }];
        if end { last[..rest.len()].copy_from_slice(&rest); } else { f.tail = rest; }
        for mut piece in [left, &last[..]] {
            while !piece.is_empty() {
                let has: u64 = f.runs.iter().map(|r| r.1).sum::<u64>() * unit;
                let n;
                if at < has {
                    // The last unit has room.
                    n = (has - at).min(piece.len() as u64) as usize;
                    let r = f.runs.last().ok_or(FsError::Corrupt)?;
                    self.store(r.0 + r.1 - 1, unit - (has - at), &piece[..n])?;
                } else {
                    // Whole units, and one more if there is a rest for it.
                    let runs = self.find((piece.len() as u64).div_ceil(unit), f.goal)?;
                    self.parts().keep(runs.iter().copied());
                    let mut done = 0;
                    for (first, count) in runs {
                        let some = &piece[done..piece.len().min(done + (count * unit) as usize)];
                        self.store(first, 0, some)?;
                        done += some.len();
                        f.goal = first + count;
                        match f.runs.last_mut() { Some(r) if r.0 + r.1 == first => r.1 += count, _ => f.runs.push((first, count)) }
                    }
                    n = done;
                }
                at += n as u64;
                piece = &piece[n..];
            }
        }
        if end {
            let zeros = vec![0u8; (at.next_multiple_of(unit) - at).min(1 << 20) as usize];
            while at % unit != 0 {
                let (r, n) = (f.runs.last().ok_or(FsError::Corrupt)?, (unit - at % unit).min(zeros.len() as u64));
                self.store(r.0 + r.1 - 1, at % unit, &zeros[..n as usize])?;
                at += n;
            }
        }
        Ok(())
    }
}
