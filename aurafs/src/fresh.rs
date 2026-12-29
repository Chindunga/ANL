//! Files written in parts.
//!
//! A new version of a file goes to free blocks as it comes, and none of it can be seen until `finish` puts it in the
//! place of the old one, in one transaction like any other change: a power cut leaves the old version or the new one.
//! Until then the volume does not say that its blocks are in use. They are only kept from being given out, as those of a
//! file held open are (`held.rs`), so a power cut leaves nothing behind either.
//!
//! What a file needs of memory while it is written, copied or encrypted again no longer depends on its length.
use alloc::{vec, vec::Vec};
use crate::held::Held;
use crate::*;

/// Contents longer than this are written and read in parts of this size.
pub(crate) const PART: usize = 1 << 20;
/// Blocks asked for ahead, at most: a long file then lies in few pieces although others are written meanwhile.
const AHEAD: u64 = 4096;

pub(crate) struct Fresh {
    /// Whose contents these are; a sealed block opens only there.
    ino: u32,
    owner: u32,
    /// There is no such file yet: `ino` is kept free for it.
    made: bool,
    key: Option<[u8; 32]>,
    /// The blocks written, and those that come next.
    extents: Vec<Extent>,
    next: Vec<Extent>,
    /// What does not fill a block yet, or fills the last one: which that is, is only known at the end.
    rest: Vec<u8>,
    /// Blocks ready to be written: those beside each other go in one request.
    ready: Vec<(u64, Vec<u8>)>,
    /// The tag of the block before.
    before: [u8; aurora_crypto::aead::TAG],
    /// If it gets sums: its stamp, and those of the last block written.
    stamp: Option<u32>,
    sums: u64,
    size: u64,
    /// Blocks that become free when this takes the place of the old version.
    old: u64,
    /// Blocks at the beginning that the file has already, and what else it has, when this only adds to it.
    has: u64,
    tail: Option<Extent>,
    /// Free blocks to leave alone.
    leaves: u64,
    /// Blocks that it will have in all, if that is known.
    expect: u64,
}
impl Drop for Fresh {
    fn drop(&mut self) {
        for b in self.key.iter_mut().flatten().chain(&mut self.rest) { *b = 0; }
        core::hint::black_box((&self.key, &self.rest));
    }
}
impl Fresh {
    fn unit(&self) -> usize { if self.key.is_some() { sealed::BODY } else if self.stamp.is_some() { checked::BODY } else { BLOCK } }
    fn written(&self) -> u64 { self.extents.iter().map(|e| u64::from(e.len)).sum() }
    pub(crate) fn runs(&self) -> impl Iterator<Item = &Extent> { self.extents.iter().chain(&self.next) }
    pub(crate) fn owner(&self) -> u32 { self.owner }
    /// Whether it is to be a new file with this number.
    pub(crate) fn wants(&self, ino: u32) -> bool { self.made && self.ino == ino }
    pub(crate) fn is_sealed(&self) -> bool { self.key.is_some() }
    /// How long it is as it is stored, when it is complete.
    fn stored(&self) -> u64 { self.size + self.written() * (BLOCK - self.unit()) as u64 }
    fn flags(&self) -> u16 { if self.key.is_some() { F_ENCRYPTED | F_CHUNKED } else if self.stamp.is_some() { F_CHECKED } else { 0 } }
    /// Says in `n` how its contents are stored.
    fn describe(&self, n: &mut Inode) {
        n.flags = n.flags & !F_FORM | self.flags();
        (n.logical_size, n.stamp, n.sums) = (0, self.stamp.unwrap_or(0), self.sums);
    }
}

/// What a file at some path is to be, or would be.
struct Plan { ino: Option<u32>, owner: u32, key: Option<[u8; 32]>, old: u64 }

fn blocks_of(n: &Inode) -> u64 { n.extents.iter().map(|e| u64::from(e.len)).sum::<u64>() + (n.overflow != 0) as u64 }

impl<D: BlockDevice> AuraFs<D> {
    /// Begins a new version of the file at `path`, which need not exist, and answers its number: for `put`, and then
    /// `finish` or `abandon`. `size`: how long it will be, or 0; if there is no room for that it is said now.
    /// `Unsupported` where only `write_file` can write: on volumes with snapshots, and what is
    /// encrypted on a volume that seals each file as one.
    pub fn begin(&mut self, c: &Cred, path: &str, size: u64) -> Result<u32> {
        // (Until it is complete nothing is at `path` that was not.)
        self.touching(&[], |fs| fs.begin_inner(c, path, size))
    }
    fn begin_inner(&mut self, c: &Cred, path: &str, size: u64) -> Result<u32> {
        if self.io_failed { return Err(FsError::Io); }
        if self.sharing.is_some() { return Err(FsError::Unsupported); }
        let p = self.plan(c, path)?;
        self.mark_move_mutation();
        let (ino, made) = match p.ino { Some(i) => (i, false), None => (self.alloc_inode()?, true) };
        let id = self.next_id();
        let mut f = self.blank(ino, made, &p);
        self.expect(&mut f, size)?;
        self.fresh.insert(id, f);
        Ok(id)
    }
    /// It will be this long, if that is known (else 0). Whether there is room.
    fn expect(&mut self, f: &mut Fresh, size: u64) -> Result<()> {
        f.leaves = APPEND_LEAVES;
        f.expect = size.div_ceil(f.unit() as u64);
        if f.expect == 0 { return Ok(()); }
        let need = f.expect.saturating_add(f.leaves);
        if need > self.count_available(need) { return Err(FsError::NoSpace); }
        self.charge(f.owner, f.old, f.expect)
    }

    /// The next bytes of it. After an error it is gone.
    pub fn put(&mut self, id: u32, data: &[u8]) -> Result<()> {
        let mut f = self.fresh.remove(&id).ok_or(FsError::NotFound)?;
        let r = self.touching(&[], |fs| { fs.mark_move_mutation(); fs.grow(&mut f, data) });
        if r.is_ok() { self.fresh.insert(id, f); } else { self.keep_again(); }
        self.move_io_result(r)
    }

    /// It is complete, and becomes the file at `path`. (If that is another file by now, or somebody else's, it is
    /// encrypted again for that one.)
    pub fn finish(&mut self, c: &Cred, id: u32, path: &str) -> Result<()> {
        let mut f = self.fresh.remove(&id).ok_or(FsError::NotFound)?;
        let r = self.touching(&[path], |fs| {
            fs.mark_move_mutation();
            fs.end(&mut f)?;
            loop {
                if fs.edit(|fs| fs.publish(c, &f, path))? { return Ok(()); }
                f = fs.for_another(c, &f, path)?;
            }
        });
        self.keep_again();
        self.move_io_result(r)
    }

    pub fn abandon(&mut self, id: u32) { if self.fresh.remove(&id).is_some() { self.touching(&[], Self::mark_move_mutation); self.keep_again(); } }

    /// Contents up to this length are better written as a whole: they may be packed, or it takes no longer.
    pub fn whole_up_to(&self) -> usize { if self.sb.compression == Compression::None { PART } else { compression::MAX_LOGICAL } }

    /// How many files are being written.
    pub fn being_written(&self) -> usize { self.fresh.len() }

    fn blank(&mut self, ino: u32, made: bool, p: &Plan) -> Fresh {
        let stamp = (p.key.is_none() && self.sums_files()).then(|| self.new_stamp());
        Fresh { stamp, sums: 0, ino, owner: p.owner, made, key: p.key, extents: Vec::new(), next: Vec::new(), rest: Vec::new(), ready: Vec::new(), before: sealed::START, size: 0, old: p.old, has: 0, tail: None, leaves: 0, expect: 0 }
    }

    fn plan(&mut self, c: &Cred, path: &str) -> Result<Plan> {
        let (ino, n) = match self.resolve(c, path) {
            Ok(i) => {
                let n = self.inode(i)?;
                if n.kind == NodeKind::Dir { return Err(FsError::IsDir); }
                if !Self::can_write(c, &n) { return Err(FsError::Denied); }
                (Some(i), n)
            }
            Err(FsError::NotFound) => {
                let (_, pino, sphere) = self.place_for(c, path, None)?;
                (None, Inode::blank(NodeKind::File, sphere, c.uid, pino, self.clock))
            }
            Err(e) => return Err(e),
        };
        Ok(Plan { ino, owner: n.owner, key: self.seal_for(&n)?, old: blocks_of(&n) })
    }

    /// The key that the contents of `n` are to be sealed with, if they are.
    fn seal_for(&self, n: &Inode) -> Result<Option<[u8; 32]>> {
        if !self.wants_encryption(n) { return Ok(None); }
        if !self.sb.chunked { return Err(FsError::Unsupported); }
        self.keys.get(&n.owner).map(|k| Some(k.now)).ok_or(FsError::Locked)
    }

    // ---- writing
    fn grow(&mut self, f: &mut Fresh, mut data: &[u8]) -> Result<()> {
        if self.io_failed { return Err(FsError::Io); }
        f.size = f.size.checked_add(data.len() as u64).ok_or(FsError::TooLarge)?;
        let unit = f.unit();
        loop {
            let (now, later) = data.split_at((unit - f.rest.len()).min(data.len()));
            f.rest.extend_from_slice(now);
            data = later;
            // A full one stays until more comes.
            if data.is_empty() { return self.send(f); }
            self.write_rest(f, data.len().div_ceil(unit) as u64 + 1, false)?;
        }
    }

    /// The last block. A sealed file that is empty has one, too.
    fn end(&mut self, f: &mut Fresh) -> Result<()> {
        if !f.rest.is_empty() || f.key.is_some() { self.write_rest(f, 1, true)?; }
        self.send(f)?;
        // Nothing else has a block that was kept for this.
        for e in core::mem::take(&mut f.next) { self.kept.remove(&e); }
        Ok(())
    }

    /// `coming`: how many blocks are known to follow, with this one.
    fn write_rest(&mut self, f: &mut Fresh, coming: u64, last: bool) -> Result<()> {
        if f.next.is_empty() { self.room(f, coming)?; }
        let e = f.next.first_mut().ok_or(FsError::NoSpace)?;
        let at = e.start;
        (e.start, e.len) = (e.start + 1, e.len - 1);
        if e.len == 0 { f.next.remove(0); }
        let number = u32::try_from(f.written()).map_err(|_| FsError::TooLarge)?;
        match f.extents.last_mut() { Some(l) if l.start + l.len == at => l.len += 1, _ => f.extents.push(Extent { start: at, len: 1 }) }
        let mut b = vec![0u8; BLOCK];
        let body = match &f.key {
            Some(key) => {
                let s = sealed::seal_part(key, sealed::Of { ino: f.ino, owner: f.owner }, number, f.before, &f.rest, last)?;
                f.before = sealed::tag_of(&s)?;
                s
            }
            None => {
                let mut b = f.rest.clone();
                if let Some(stamp) = f.stamp {
                    f.sums = checked::sums(checked::Of { ino: f.ino, stamp }, number, &b);
                    b.extend_from_slice(&f.sums.to_le_bytes());
                }
                b
            }
        };
        b[..body.len()].copy_from_slice(&body);
        f.rest.clear();
        f.ready.push((u64::from(at), b));
        if f.ready.len() >= RUN_MAX { self.send(f) } else { Ok(()) }
    }
    fn send(&mut self, f: &mut Fresh) -> Result<()> {
        write_all(&mut self.dev, f.ready.iter().map(|(at, b)| (*at, &b[..])))?;
        f.ready.clear();
        Ok(())
    }

    /// Finds room for `need` blocks or, where there is more in one piece, for as many as there are already.
    fn room(&mut self, f: &mut Fresh, need: u64) -> Result<()> {
        let have = f.written();
        let mut want = need.max((have - f.has).min(AHEAD)).max(f.expect.saturating_sub(have));
        if want > need && self.charge(f.owner, f.old, have + want + 1).is_err() { want = need; }
        if want == need { self.charge(f.owner, f.old, have + need)?; }
        let free = self.count_available(want + f.leaves).checked_sub(f.leaves).filter(|&n| n >= need).ok_or(FsError::NoSpace)?;
        let want = u32::try_from(want.min(free)).map_err(|_| FsError::TooLarge)?;
        // Right behind what there is, or behind its old last block that is copied; or else anywhere.
        let end = f.extents.last().map_or(0, |e| e.start + e.len);
        let run = |from: u32| if from < self.sb.data_start { 0 } else { (from..from.saturating_add(want).min(self.sb.total as u32)).take_while(|&b| self.available(b)).count() as u32 };
        let near = [end, end.saturating_add(1)].into_iter().map(|start| Extent { start, len: run(start) }).find(|e| u64::from(e.len) >= need);
        f.next = match near { Some(e) => vec![e], None => self.find_blocks(want)? };
        self.keep(&f.next);
        Ok(())
    }

    /// Free blocks that nothing keeps; it stops counting when there are `enough`.
    pub(crate) fn count_available(&self, enough: u64) -> u64 {
        let (first, end) = (self.sb.data_start, self.sb.total as u32);
        let mut n = 0;
        for i in first / 64..end.div_ceil(64) {
            let mut free = !(held::word(&self.bitmap, i) | held::word(&self.committed_bitmap, i) | self.kept.word(i));
            if i == first / 64 { free &= u64::MAX << (first % 64); }
            if i == end / 64 { free &= (1 << (end % 64)) - 1; }
            n += u64::from(free.count_ones());
            if n >= enough { break; }
        }
        n
    }

    // ---- into its place
    /// Ok(false), having changed nothing: this was written for something else than what is at `path` now.
    fn publish(&mut self, c: &Cred, f: &Fresh, path: &str) -> Result<bool> {
        let p = self.plan(c, path)?;
        let there = if f.made { p.ino.is_none() && self.itable[f.ino as usize * INODE_SIZE] == 0 } else { p.ino == Some(f.ino) };
        if !there || p.owner != f.owner || p.key != f.key { return Ok(false); }
        if f.made { self.create_as(c, path, NodeKind::File, c.uid, None, Some(f.ino))?; }
        let mut n = self.inode(f.ino)?;
        self.install(&mut n, f, p.old)?;
        if !f.made { self.note(ChangeKind::Modify, path, &n, 0); }
        Ok(true)
    }

    /// Makes what was written the contents of `n`, whose number it has. `old`: the blocks its owner has less for it.
    fn install(&mut self, n: &mut Inode, f: &Fresh, old: u64) -> Result<()> {
        self.charge(n.owner, old, f.written() + (f.extents.len() > DIRECT) as u64)?;
        // A volume without a journal does not wait for them by itself.
        if self.sb.journal_blocks < 2 { self.dev.flush()?; }
        for b in f.extents.iter().flat_map(|e| e.start..e.start + e.len).skip(f.has as usize) { self.set_bit(b, true); }
        let all = core::mem::take(&mut n.extents);
        let old = if f.has > 0 { Vec::from_iter(f.tail) } else { all };
        f.describe(n);
        self.place(f.ino, n, f.extents.clone(), &old, &[], &[], f.stored())
    }

    /// The same contents, written for what is at `path` now.
    fn for_another(&mut self, c: &Cred, f: &Fresh, path: &str) -> Result<Fresh> {
        let id = self.begin(c, path, f.size)?;
        let mut to = self.fresh.remove(&id).ok_or(FsError::NotFound)?;
        let mut node = Inode { size: f.stored(), extents: f.extents.clone(), ..Inode::blank(NodeKind::File, Sphere::Private, f.owner, 0, 0) };
        f.describe(&mut node);
        self.pour(&mut to, &mut Held::of(f.ino, node, f.key))?;
        self.end(&mut to)?;
        Ok(to)
    }

    /// Adds all of `from` to `to`.
    fn pour(&mut self, to: &mut Fresh, from: &mut Held) -> Result<()> {
        let (mut at, size) = (0, from.size());
        while at < size {
            let b = self.part(from, at, PART)?;
            if b.is_empty() { return Err(FsError::Corrupt); }
            self.grow(to, &b)?;
            at += b.len() as u64;
        }
        Ok(())
    }

    /// Writes the contents of the file `ino`, whose record is to be `n`, anew: those of `from` (its record as it is) and
    /// `more` after them. For an edit. `Unsupported`: that takes them as a whole.
    pub(crate) fn rewrite(&mut self, ino: u32, n: &mut Inode, from: Option<&Inode>, more: &[u8]) -> Result<()> {
        if self.sharing.is_some() || from.is_some_and(|o| o.flags & F_ENCRYPTED != 0 && o.flags & F_CHUNKED == 0) { return Err(FsError::Unsupported); }
        let key = self.seal_for(n)?;
        let mut f = self.blank(ino, false, &Plan { ino: Some(ino), owner: n.owner, key, old: if from.is_none_or(|o| o.owner == n.owner) { blocks_of(n) } else { 0 } });
        f.expect = (from.map_or(0, plain_size) + more.len() as u64).div_ceil(f.unit() as u64);
        let r = (|| {
            if let Some(old) = from { self.pour(&mut f, &mut Held::of(ino, old.clone(), None))?; }
            for part in more.chunks(PART) { self.grow(&mut f, part)?; }
            self.end(&mut f)?;
            self.install(n, &f, f.old)
        })();
        self.keep_again();
        r
    }

    /// Begins to write once more what the file `ino` holds.
    pub(crate) fn again(&mut self, ino: u32, n: &Inode) -> Result<Fresh> {
        let key = self.seal_for(n)?;
        let mut f = self.blank(ino, false, &Plan { ino: Some(ino), owner: n.owner, key, old: blocks_of(n) });
        self.expect(&mut f, plain_size(n))?;
        Ok(f)
    }
    /// It takes the place of the blocks that `old` has, if the file still has those: else somebody wrote it meanwhile. Its
    /// date stays.
    pub(crate) fn take_over(&mut self, mut f: Fresh, old: &Inode) -> Result<()> {
        self.end(&mut f)?;
        self.edit(|fs| {
            let mut n = match fs.inode(f.ino) { Err(FsError::NotFound) => return Ok(()), n => n? };
            if (&n.extents, n.size) != (&old.extents, old.size) { return Ok(()); }
            let when = n.mtime;
            fs.install(&mut n, &f, f.old)?;
            n.mtime = when;
            fs.put_inode(f.ino, &n)
        })
    }

    /// Adds `data` to a file whose blocks are full but for the last, which is copied to a new place.
    pub(crate) fn go_on(&mut self, ino: u32, n: &mut Inode, data: &[u8]) -> Result<()> {
        let key = self.seal_for(n)?;
        let mut f = self.blank(ino, false, &Plan { ino: Some(ino), owner: n.owner, key, old: blocks_of(n) });
        (f.extents, f.size) = (n.extents.clone(), plain_size(n));
        if n.flags & F_CHECKED != 0 { (f.stamp, f.sums) = (Some(n.stamp), n.sums); }
        // A sealed last block is opened even when full: it says that it is the last.
        let filled = (n.size % BLOCK as u64) as usize;
        if filled != 0 || f.key.is_some() {
            let last = f.extents.last_mut().ok_or(FsError::Corrupt)?;
            last.len -= 1;
            let at = last.start + last.len;
            if last.len == 0 { f.extents.pop(); }
            f.tail = Some(Extent { start: at, len: 1 });
            let mut b = vec![0u8; BLOCK];
            self.fetch(u64::from(at), &mut b)?;
            b.truncate(if filled == 0 { BLOCK } else { filled });
            f.rest = if let Some(key) = &f.key {
                if let Some(e) = f.extents.last() {
                    let mut p = vec![0u8; BLOCK];
                    self.fetch(u64::from(e.start + e.len - 1), &mut p)?;
                    f.before = sealed::tag_of(&p)?;
                }
                let number = u32::try_from(f.written()).map_err(|_| FsError::TooLarge)?;
                sealed::open(key, sealed::Of { ino, owner: n.owner }, number, f.before, &b)?
            } else if let Some(stamp) = f.stamp {
                checked::hold(checked::Of { ino, stamp }, u32::try_from(f.written()).map_err(|_| FsError::TooLarge)?, &mut b)?;
                if checked::sums_of(&b)? != n.sums { return Err(FsError::Corrupt); }
                b.truncate(b.len() - checked::SUMS);
                b
            } else { b };
        }
        f.has = f.written();
        // Removing a file needs free blocks too, for the new copy of its folder. A log that grows line by line must not
        // take the last ones, or nothing could be deleted to make room. One that fits its last block goes on.
        let coming = (f.rest.len() + data.len()).div_ceil(f.unit());
        if coming > f.tail.is_some() as usize { f.leaves = APPEND_LEAVES; }
        let r = (|| {
            self.grow(&mut f, data)?;
            self.end(&mut f)?;
            self.install(n, &f, f.old)
        })();
        self.keep_again();
        r
    }

    /// `copy` of a long file. `Unsupported`: it has to be read, or written, as a whole.
    pub(crate) fn copy_in_parts(&mut self, c: &Cred, from: &str, to: &str) -> Result<()> {
        let (id, size) = self.hold(c, from)?;
        let r = self.begin(c, to, size).and_then(|w| {
            let mut at = 0;
            while at < size {
                match self.held_read(id, at, PART).and_then(|b| self.put(w, &b).map(|_| b.len())) {
                    Ok(n) if n > 0 => at += n as u64,
                    r => { self.abandon(w); return Err(r.err().unwrap_or(FsError::Corrupt)); }
                }
            }
            self.finish(c, w, to)
        });
        self.release(id);
        r
    }
}
