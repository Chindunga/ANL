//! Version 3 becomes version 5: what is in files gets sums (`checked.rs`), and private files are sealed block by block.
//!
//! The volume says it first, and in both copies of its superblock. From then on a system from before does not open it: that
//! one would take the new files for damaged. Every file gets its sums when it is next written; `sum_step` does that for
//! those there are, a part at a time.
use crate::fresh::PART;
use crate::held::Held;
use crate::*;

/// Files from before that get their sums.
#[derive(Default)]
pub struct Summing {
    next: u32,
    pub(crate) now: Option<(u32, u32, u64)>,
    /// How many have them now, and how many could not: no room for a second version, or damaged.
    pub done: u32,
    pub left: u32,
}

impl<D: BlockDevice> AuraFs<D> {
    /// The volume is of version 5 from now on (admin; volumes of version 3). It is not done unasked, because the system in the
    /// other boot slot may be one that cannot read it.
    pub fn upgrade(&mut self, c: &Cred) -> Result<()> {
        if !c.admin { return Err(FsError::Denied); }
        if self.sums_files() { return Ok(()); }
        if self.sb.version != PLAIN_VERSION { return Err(FsError::Unsupported); }
        if self.io_failed { return Err(FsError::Io); }
        self.mark_move_mutation();
        let new = Super { version: VERSION, chunked: true, ..self.sb.clone() };
        // The second copy first: what it says is true of the volume as it is too, and with the first one gone it has to
        // know the new files.
        if self.dev.write_block(RECOVERY_BLOCK, &new.encode()).and_then(|()| self.dev.flush()).is_err() { self.io_failed = true; return Err(FsError::Io); }
        self.sb = new;
        self.commit()
    }

    fn lacks_sums(&self, n: &Inode) -> bool { n.kind == NodeKind::File && n.size > 0 && n.flags & (F_ENCRYPTED | F_CHECKED) == 0 && !self.wants_encryption(n) }
    /// How many files have no sums, being from before.
    pub fn without_sums(&self) -> u32 {
        if !self.sums_files() { return 0; }
        (2..self.sb.inode_count).filter(|&i| self.itable[i as usize * INODE_SIZE] != 0 && self.inode_header(i).is_ok_and(|n| self.lacks_sums(&n))).count() as u32
    }

    /// Gives files their sums, up to so much at a time; true when there are no more. What is in them now is taken for right.
    pub fn sum_step(&mut self, s: &mut Summing) -> Result<bool> {
        if !self.sums_files() || self.io_failed { return Err(if self.io_failed { FsError::Io } else { FsError::Unsupported }); }
        if let Some((from, to, at)) = s.now.take() {
            match self.sum_part(from, to, at) {
                Ok(Some(at)) => s.now = Some((from, to, at)),
                Ok(None) => { self.release(from); s.done += 1; }
                Err(e) => { self.release(from); self.abandon(to); if e == FsError::Io { return Err(e); } s.left += 1; }
            }
            return Ok(false);
        }
        while let Some(ino) = (s.next.max(2)..self.sb.inode_count).find(|&i| self.itable[i as usize * INODE_SIZE] != 0) {
            s.next = ino + 1;
            let Ok(n) = self.inode(ino) else { continue };
            if !self.lacks_sums(&n) { continue; }
            // What is or may be packed is written as one.
            if plain_size(&n) <= PART as u64 || n.flags & F_COMPRESSED != 0 || self.packs(&n, plain_size(&n)) {
                match self.edit(|fs| fs.rewrite_all(ino, &n, &mut n.clone())) { Ok(()) => s.done += 1, Err(FsError::Io) if self.io_failed => return Err(FsError::Io), Err(_) => s.left += 1 }
                return Ok(false);
            }
            match self.sum_begin(ino, n) { Ok(x) => s.now = Some(x), Err(_) => s.left += 1 }
            return Ok(false);
        }
        Ok(true)
    }
    /// Lets go of the file it is at.
    pub fn sum_stop(&mut self, s: &mut Summing) { if let Some((from, to, _)) = s.now.take() { self.release(from); self.abandon(to); } }

    fn sum_begin(&mut self, ino: u32, n: Inode) -> Result<(u32, u32, u64)> {
        let f = self.again(ino, &n)?;
        let (from, to) = (self.next_id(), self.next_id());
        self.keep(&n.extents);
        self.holds.insert(from, Held::of(ino, n, None));
        self.fresh.insert(to, f);
        Ok((from, to, 0))
    }
    fn sum_part(&mut self, from: u32, to: u32, at: u64) -> Result<Option<u64>> {
        let b = self.held_read(from, at, PART)?;
        if !b.is_empty() { self.put(to, &b)?; return Ok(Some(at + b.len() as u64)); }
        let old = self.holds.get(&from).ok_or(FsError::NotFound)?.node().clone();
        let f = self.fresh.remove(&to).ok_or(FsError::NotFound)?;
        let r = self.take_over(f, &old);
        self.keep_again();
        r.map(|()| None)
    }
}
