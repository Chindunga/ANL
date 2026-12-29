//! Files held open, and read in parts.
//!
//! Every change goes to free space, so the blocks of a file stay as they were until something else is put in them.
//! While a file is held its blocks are not given out again: it reads the same after it was changed, replaced or
//! removed. The disk knows nothing of it. The blocks of a removed file are free there already, so there is nothing to
//! clean up after a power cut.
//!
//! What a part of an encrypted file proves: each block opens only in its place in this file, behind the block it was
//! written behind (`sealed.rs`). Reading all of a file therefore proves that no two versions of it were mixed.
//! Reading parts proves that for the blocks next to each other in each part, not between parts. In other files each block
//! has sums that say the same of faults of the disk (`checked.rs`).
use alloc::{vec, vec::Vec};
use crate::*;

pub(crate) struct Held {
    ino: u32,
    node: Inode,
    /// The key it is sealed with, once its owner has a new one.
    key: Option<[u8; 32]>,
    /// Of a compressed file: where its pieces begin among the stored bytes, as far as they were looked up.
    pieces: Vec<u64>,
}
impl Drop for Held {
    fn drop(&mut self) { if let Some(k) = &mut self.key { k.iter_mut().for_each(|b| *b = 0); core::hint::black_box(k); } }
}
/// Some blocks of a volume, 64 to a number. (A map of all blocks would be long on a large volume.)
#[derive(Default)]
pub(crate) struct Marks(BTreeMap<u32, u64>);
impl Marks {
    pub(crate) fn has(&self, b: u32) -> bool { !self.0.is_empty() && self.word(b / 64) & (1 << (b % 64)) != 0 }
    pub(crate) fn word(&self, i: u32) -> u64 { self.0.get(&i).copied().unwrap_or(0) }
    fn each(e: &Extent) -> impl Iterator<Item = (u32, u64)> {
        let (from, to) = (u64::from(e.start), u64::from(e.start) + u64::from(e.len));
        (from / 64..to.div_ceil(64)).map(move |i| {
            let (a, b) = (from.max(i * 64) - i * 64, to.min((i + 1) * 64) - i * 64);
            (i as u32, (u64::MAX >> (64 - (b - a))) << a)
        })
    }
    pub(crate) fn add(&mut self, e: &Extent) { if e.len > 0 { for (i, bits) in Self::each(e) { *self.0.entry(i).or_default() |= bits; } } }
    pub(crate) fn remove(&mut self, e: &Extent) {
        if e.len > 0 { for (i, bits) in Self::each(e) { if let Some(w) = self.0.get_mut(&i) { *w &= !bits; if *w == 0 { self.0.remove(&i); } } } }
    }
}
/// The same 64 blocks in a map of all.
pub(crate) fn word(map: &[u8], i: u32) -> u64 {
    let mut w = [0; 8];
    if let Some(b) = map.get(i as usize * 8..) { let n = b.len().min(8); w[..n].copy_from_slice(&b[..n]); }
    u64::from_le_bytes(w)
}

impl Held {
    fn blocks(&self) -> impl Iterator<Item = u32> + '_ { self.node.extents.iter().flat_map(|e| e.start..e.start + e.len) }
    /// Contents that are no file's, or are to be read with another key than their owner's.
    pub(crate) fn of(ino: u32, node: Inode, key: Option<[u8; 32]>) -> Held { Held { ino, node, key, pieces: vec![0] } }
    pub(crate) fn size(&self) -> u64 { plain_size(&self.node) }
    pub(crate) fn ino(&self) -> u32 { self.ino }
    pub(crate) fn node(&self) -> &Inode { &self.node }
    fn encrypted(&self) -> bool { self.node.flags & F_ENCRYPTED != 0 }
}

impl<D: BlockDevice> AuraFs<D> {
    /// Holds the file at `path` as it is now, for `held_read`; answers its number and its size. `Unsupported` when it
    /// is sealed as one (a form from before block by block): that must be read whole. `release` ends it.
    pub fn hold(&mut self, c: &Cred, path: &str) -> Result<(u32, u64)> {
        let ino = self.resolve(c, path)?;
        let node = self.inode(ino)?;
        if node.kind == NodeKind::Dir { return Err(FsError::IsDir); }
        if node.flags & F_ENCRYPTED != 0 {
            if node.flags & F_CHUNKED == 0 { return Err(FsError::Unsupported); }
            if !self.keys.contains_key(&node.owner) { return Err(FsError::Locked); }
        }
        if node.extents.iter().map(|e| u64::from(e.len)).sum::<u64>() < node.size.div_ceil(BLOCK as u64) { return Err(FsError::Corrupt); }
        let size = plain_size(&node);
        // (The one before is known only until its files have the new one.)
        let key = if node.flags & F_ENCRYPTED != 0 && self.keys.get(&node.owner).is_some_and(|k| k.before.is_some()) { Some(self.key_for(ino, &node)?) } else { None };
        let id = self.next_id();
        self.keep(&node.extents);
        self.holds.insert(id, Held::of(ino, node, key));
        Ok((id, size))
    }

    /// A number that no file held or being written has.
    pub(crate) fn next_id(&mut self) -> u32 {
        loop {
            self.last_hold = self.last_hold.wrapping_add(1).max(1);
            if !self.holds.contains_key(&self.last_hold) && !self.fresh.contains_key(&self.last_hold) { return self.last_hold; }
        }
    }

    /// Up to `len` bytes from `off` on, of a file as it was when it was held; fewer only at its end. `NotFound` when it is
    /// held no longer: released, shredded, or its owner's key is gone.
    pub fn held_read(&mut self, id: u32, off: u64, len: usize) -> Result<Vec<u8>> {
        let mut h = self.holds.remove(&id).ok_or(FsError::NotFound)?;
        let r = self.part(&mut h, off, len);
        self.holds.insert(id, h);
        r
    }

    /// Whether the file that `id` holds is still what it was then, in every part. (The blocks that are held are not given to
    /// anything else: other contents would have other blocks.)
    pub(crate) fn as_held(&mut self, id: u32) -> bool {
        let Some((ino, node)) = self.holds.get(&id).map(|h| (h.ino, h.node.clone())) else { return false };
        self.move_revision().is_some() && self.inode(ino).is_ok_and(|n| n == node)
    }

    pub fn release(&mut self, id: u32) { if self.holds.remove(&id).is_some() { self.keep_again(); } }
    /// How many files are held, and the blocks kept for them that are free otherwise.
    pub fn held(&self) -> (usize, u64) { (self.holds.len(), self.kept_free(|_| true)) }

    pub(crate) fn part(&mut self, h: &mut Held, off: u64, len: usize) -> Result<Vec<u8>> {
        if h.key.is_none() && h.encrypted() && self.keys.get(&h.node.owner).is_some_and(|k| k.before.is_some()) { h.key = Some(self.key_for(h.ino, &h.node)?); }
        let n = &h.node;
        let size = plain_size(n);
        let end = off.saturating_add(len as u64).min(size);
        if off >= end { return Ok(Vec::new()); }
        let take = (end - off) as usize;
        let mut out;
        let skip;
        if n.flags & F_COMPRESSED != 0 {
            let (first, last) = ((off / BLOCK as u64) as usize, ((end - 1) / BLOCK as u64) as usize);
            while h.pieces.len() <= last + 1 {
                let at = *h.pieces.last().ok_or(FsError::Corrupt)?;
                let head = self.contents(h.ino, n, at, compression::HEADER)?;
                h.pieces.push(at + compression::piece_len(&head)? as u64);
            }
            let raw = self.contents(h.ino, n, h.pieces[first], (h.pieces[last + 1] - h.pieces[first]) as usize)?;
            out = Vec::with_capacity((last + 1 - first) * BLOCK);
            for i in first..=last {
                let piece = (h.pieces[i] - h.pieces[first]) as usize..(h.pieces[i + 1] - h.pieces[first]) as usize;
                let from = out.len();
                out.resize(from + (size - (i * BLOCK) as u64).min(BLOCK as u64) as usize, 0);
                compression::unpack_piece(self.sb.compression, &raw[piece], &mut out[from..])?;
            }
            skip = (off - (first * BLOCK) as u64) as usize;
        } else if n.flags & F_ENCRYPTED != 0 {
            let body = sealed::BODY as u64;
            let (first, last) = (off / body, (end - 1) / body);
            // With the block before it, whose tag the first one names.
            let from = first.saturating_sub(1);
            let raw = self.stored(n, from * BLOCK as u64, ((last + 1 - from) * BLOCK as u64).min(n.size - from * BLOCK as u64) as usize)?;
            let (before, raw) = if first == 0 { (sealed::START, &raw[..]) } else { (sealed::tag_of(&raw[..BLOCK])?, &raw[BLOCK..]) };
            let key = &h.key.or_else(|| self.keys.get(&n.owner).map(|k| k.now)).ok_or(FsError::Locked)?;
            let ends = (last + 1) * BLOCK as u64 >= n.size;
            out = sealed::open_part(key, sealed::Of { ino: h.ino, owner: n.owner }, u32::try_from(first).map_err(|_| FsError::Corrupt)?, before, raw, ends)?;
            skip = (off - first * body) as usize;
        } else {
            return self.contents(h.ino, n, off, take);
        }
        if out.len() < skip + take { return Err(FsError::Corrupt); }
        out.truncate(skip + take);
        out.drain(..skip);
        Ok(out)
    }

    /// `len` bytes from `off` on, of a file as it is stored.
    pub(crate) fn stored(&mut self, n: &Inode, off: u64, len: usize) -> Result<Vec<u8>> {
        if off.checked_add(len as u64).is_none_or(|end| end > n.size) { return Err(FsError::Corrupt); }
        let mut out = Vec::with_capacity(len);
        let mut buf = vec![0u8; BLOCK];
        let mut at = 0u64; // the first byte of this extent
        for e in &n.extents {
            let ends = at + u64::from(e.len) * BLOCK as u64;
            let mut said = 0;
            while out.len() < len && off + (out.len() as u64) < ends {
                let pos = off + out.len() as u64 - at;
                if said == 0 {
                    let last = (off + len as u64).min(ends) - 1 - at;
                    said = self.dev.will_read(u64::from(e.start) + pos / BLOCK as u64, last / BLOCK as u64 - pos / BLOCK as u64 + 1);
                }
                said -= 1;
                self.fetch(u64::from(e.start) + pos / BLOCK as u64, &mut buf)?;
                let from = (pos % BLOCK as u64) as usize;
                out.extend_from_slice(&buf[from..(from + len - out.len()).min(BLOCK)]);
            }
            if out.len() == len { return Ok(out); }
            at = ends;
        }
        if out.len() == len { Ok(out) } else { Err(FsError::Corrupt) }
    }

    // ---- the blocks kept
    pub(crate) fn is_kept(&self, b: u32) -> bool { self.kept.has(b) }
    pub(crate) fn keep(&mut self, ex: &[Extent]) { for e in ex { self.kept.add(e); } }
    pub(crate) fn keep_again(&mut self) {
        self.kept = Marks::default();
        for h in core::mem::take(&mut self.holds) { self.keep(&h.1.node.extents); self.holds.insert(h.0, h.1); }
        for f in core::mem::take(&mut self.fresh) { for e in f.1.runs() { self.keep(core::slice::from_ref(e)); } self.fresh.insert(f.0, f.1); }
    }
    /// The blocks of files held or being written that are free but for that, of the owners `of` picks. Each counts once.
    fn kept_free(&self, of: impl Fn(u32) -> bool) -> u64 {
        if self.holds.is_empty() && self.fresh.is_empty() { return 0; }
        let mut all = Marks::default();
        for e in self.holds.values().filter(|h| of(h.node.owner)).flat_map(|h| &h.node.extents) { all.add(e); }
        for e in self.fresh.values().filter(|f| of(f.owner())).flat_map(fresh::Fresh::runs) { all.add(e); }
        all.0.iter().map(|(&i, &bits)| u64::from((bits & !word(&self.bitmap, i)).count_ones())).sum()
    }
    /// What `uid` keeps from being used although it is no file any more: it counts towards the quota until released.
    pub(crate) fn kept_by(&self, uid: u32) -> u64 { self.kept_free(|o| o == uid) }

    /// `blocks`, free ones, are about to be destroyed: files that have one of them are held no longer.
    pub(crate) fn unhold(&mut self, blocks: &[u32]) {
        if self.holds.is_empty() { return; }
        let mut gone = vec![0u8; self.bitmap.len()];
        for &b in blocks { gone[b as usize / 8] |= 1 << (b % 8); }
        let had = self.holds.len();
        self.holds.retain(|_, h| !h.blocks().any(|b| gone[b as usize / 8] & (1 << (b % 8)) != 0));
        if self.holds.len() != had { self.keep_again(); }
    }
    /// The key of `uid` goes: encrypted files of theirs are held no longer, and none is written on.
    pub(crate) fn unhold_sealed(&mut self, uid: u32) {
        let had = self.holds.len() + self.fresh.len();
        self.holds.retain(|_, h| h.node.owner != uid || !h.encrypted());
        self.fresh.retain(|_, f| f.owner() != uid || !f.is_sealed());
        if self.holds.len() + self.fresh.len() != had { self.keep_again(); }
    }
    /// `uid` gets another key: what is held is still under `old`.
    pub(crate) fn hold_key(&mut self, uid: u32, old: &[u8; 32]) {
        for h in self.holds.values_mut().filter(|h| h.node.owner == uid && h.encrypted() && h.key.is_none()) { h.key = Some(*old); }
    }
}
