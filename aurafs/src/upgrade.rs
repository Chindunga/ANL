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
    // Bind all progress and transient handle ownership to one mounted volume.
    volume: Option<u64>,
    // Non-reused native volume revision after our preceding staging step.
    revision: Option<(u64, u64)>,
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
        if s.volume.is_some() && s.volume != self.move_incarnation { return Err(FsError::Busy); }
        let Some(revision) = self.move_revision().filter(|_| self.sums_files()) else {
            self.sum_stop(s);
            return Err(if self.io_failed { FsError::Io } else if !self.sums_files() { FsError::Unsupported } else { FsError::Busy });
        };
        s.volume = Some(revision.0);
        if let Some((from, to, at)) = s.now.take() {
            // A stale snapshot is not authority to publish anything. Discard its
            // staging and re-examine the inode, never the old snapshot. If a
            // concurrent write has already given it sums, it needs no rewrite.
            if s.revision.take() != Some(revision) {
                self.release(from); self.abandon(to);
                let ino = s.next - 1;
                if let Ok(n) = self.inode(ino) {
                    if self.lacks_sums(&n) { s.next = ino; }
                    else if n.kind == NodeKind::File && (n.size == 0 || n.flags & (F_ENCRYPTED | F_CHECKED) != 0) { s.done += 1; }
                }
                return Ok(false);
            }
            match self.sum_part(from, to, at) {
                Ok(Some(at)) => {
                    s.now = Some((from, to, at));
                    s.revision = self.move_revision();
                    if s.revision.is_none() { self.sum_stop(s); return Err(FsError::Busy); }
                }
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
            match self.sum_begin(ino, n) {
                Ok(x) => {
                    s.now = Some(x);
                    s.revision = self.move_revision();
                    if s.revision.is_none() { self.sum_stop(s); return Err(FsError::Busy); }
                }
                Err(_) => s.left += 1,
            }
            return Ok(false);
        }
        Ok(true)
    }
    /// Lets go of the file it is at.
    pub fn sum_stop(&mut self, s: &mut Summing) {
        // Handle numbers are local to a mount. Never release another volume's
        // handles, and leave the original state available for its own cleanup.
        if s.volume.is_some() && s.volume != self.move_incarnation { return; }
        s.revision = None;
        if let Some((from, to, _)) = s.now.take() {
            self.release(from); self.abandon(to);
            s.next -= 1;
        }
    }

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checksum_upgrade_does_not_overwrite_intervening_changes() {
        let mut fs = AuraFs::format_plain(RamDisk::new(4096), "old", 1, 1, Compression::None).unwrap();
        fs.provision_file("/long", 0, Sphere::Public, NodeKind::File, &alloc::vec![7u8; PART * 4]).unwrap();
        fs.upgrade(&Cred::KERNEL).unwrap();
        let mut s = Summing::default();
        assert_eq!(fs.sum_step(&mut s), Ok(false));
        assert!(s.now.is_some());
        assert_eq!(fs.sum_step(&mut s), Ok(false));
        fs.write_file(&Cred::KERNEL, "/long", b"new contents", false).unwrap();
        assert_eq!(fs.sum_step(&mut s), Ok(false));
        assert_eq!(fs.sum_step(&mut s), Ok(true));
        assert_eq!((s.done, s.left, fs.without_sums()), (1, 0, 0));
        assert_eq!(fs.read_file(&Cred::KERNEL, "/long").unwrap(), b"new contents");
        assert_eq!(fs.held(), (0, 0));
        assert_eq!(fs.being_written(), 0);
    }

    #[test]
    fn checksum_upgrade_restarts_after_unrelated_edits() {
        let mut fs = AuraFs::format_plain(RamDisk::new(4096), "old", 1, 1, Compression::None).unwrap();
        let contents = alloc::vec![7u8; PART * 2];
        fs.provision_file("/long", 0, Sphere::Public, NodeKind::File, &contents).unwrap();
        fs.upgrade(&Cred::KERNEL).unwrap();
        let mut s = Summing::default();
        assert_eq!(fs.sum_step(&mut s), Ok(false));
        assert_eq!(fs.sum_step(&mut s), Ok(false));
        fs.write_file(&Cred::KERNEL, "/other", b"new file", false).unwrap();
        assert_eq!(fs.sum_step(&mut s), Ok(false));
        assert_eq!((fs.held(), fs.being_written()), ((0, 0), 0));
        let mut finished = false;
        for _ in 0..8 {
            if fs.sum_step(&mut s).unwrap() { finished = true; break; }
        }
        assert!(finished);
        assert_eq!((s.done, s.left, fs.without_sums()), (1, 0, 0));
        assert_eq!(fs.read_file(&Cred::KERNEL, "/long").unwrap(), contents);
        assert_eq!(fs.read_file(&Cred::KERNEL, "/other").unwrap(), b"new file");
        assert_eq!((fs.held(), fs.being_written()), ((0, 0), 0));
    }

    #[test]
    fn checksum_upgrade_handles_belong_to_the_original_mount() {
        let volume = || {
            let mut fs = AuraFs::format_plain(RamDisk::new(4096), "old", 1, 1, Compression::None).unwrap();
            fs.provision_file("/long", 0, Sphere::Public, NodeKind::File, &alloc::vec![7u8; PART * 2]).unwrap();
            fs.upgrade(&Cred::KERNEL).unwrap();
            fs
        };
        let (mut a, mut b) = (volume(), volume());
        let (mut sa, mut sb) = (Summing::default(), Summing::default());
        assert_eq!(a.sum_step(&mut sa), Ok(false));
        assert_eq!(b.sum_step(&mut sb), Ok(false));
        assert_eq!(sa.now, sb.now);
        assert_eq!(b.sum_step(&mut sa), Err(FsError::Busy));
        b.sum_stop(&mut sa);
        assert!(sa.now.is_some());
        assert_eq!((b.held().0, b.being_written()), (1, 1));
        a.sum_stop(&mut sa);
        assert_eq!((a.held(), a.being_written()), ((0, 0), 0));
        let mut finished = false;
        for _ in 0..8 {
            if b.sum_step(&mut sb).unwrap() { finished = true; break; }
        }
        assert!(finished);
        assert_eq!((sb.done, sb.left, b.without_sums()), (1, 0, 0));
        assert_eq!((b.held(), b.being_written()), ((0, 0), 0));
    }
}
