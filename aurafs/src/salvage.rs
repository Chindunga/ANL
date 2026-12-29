//! A damaged file gets a version that can be read: what is left of it, and filler in the places of the blocks that are lost.
use crate::fresh::PART;
use crate::*;

/// A file that is being salvaged, a part at a time.
pub struct Salvage {
    from: u32,
    to: u32,
    at: u64,
    fill: u8,
    /// The least that can be told apart: what one block holds.
    unit: u64,
    // Inode number and timestamps are not unique across unlink/reuse or
    // same-second changes. Only this mounted volume revision proves continuity.
    revision: (u64, u64),
    active: bool,
    pub size: u64,
    /// How many bytes were lost, so far.
    pub lost: u64,
}

impl Salvage {
    /// Whether the mounted volume has not changed since the preceding slice.
    pub fn revision_matches<D: BlockDevice>(&self, fs: &AuraFs<D>) -> bool {
        self.active && fs.move_revision() == Some(self.revision)
    }
}

impl<D: BlockDevice> AuraFs<D> {
    /// Begins with the file at `path`: whoever may write to it. Its date stays, as nobody changed it. `Unsupported`: a
    /// file sealed as one, which is lost as one.
    pub fn salvage(&mut self, c: &Cred, path: &str, fill: u8) -> Result<Salvage> {
        if self.move_revision().is_none() { return Err(FsError::Busy); }
        let ino = self.resolve(c, path)?;
        let n = self.inode(ino)?;
        if n.kind == NodeKind::Dir { return Err(FsError::IsDir); }
        if !Self::can_write(c, &n) { return Err(FsError::Denied); }
        if self.sharing.is_some() { return Err(FsError::Unsupported); }
        let (from, size) = self.hold(c, path)?;
        match self.again(ino, &n) {
            Ok(f) => {
                let to = self.next_id();
                self.fresh.insert(to, f);
                let Some(revision) = self.move_revision() else {
                    self.release(from);
                    self.abandon(to);
                    return Err(FsError::Busy);
                };
                let unit = if n.flags & F_COMPRESSED != 0 { BLOCK } else if n.flags & F_ENCRYPTED != 0 { sealed::BODY } else if n.flags & F_CHECKED != 0 { checked::BODY } else { BLOCK };
                Ok(Salvage { from, to, at: 0, fill, unit: unit as u64, revision, active: true, size, lost: 0 })
            }
            Err(e) => { self.release(from); Err(e) }
        }
    }
    /// Goes on with it; true when it is done. A file that is not damaged stays as it is.
    pub fn salvage_step(&mut self, s: &mut Salvage) -> Result<bool> {
        if !s.revision_matches(self) {
            self.salvage_stop(s);
            return Err(FsError::Busy);
        }
        let mut r = self.salvage_part(s);
        // The staged blocks written by this own slice advance the revision.
        // Never accept a missing or wrapped/unavailable revision as a proof.
        if r == Ok(false) {
            match self.move_revision() {
                Some(revision) => s.revision = revision,
                None => r = Err(FsError::Busy),
            }
        }
        if !matches!(r, Ok(false)) { self.salvage_stop(s); }
        r
    }
    pub fn salvage_stop(&mut self, s: &mut Salvage) {
        // A numeric handle is local to its mount. Neither a rejected step
        // on another volume nor a repeated stop may free a different job.
        if !s.active || self.move_incarnation() != Some(s.revision.0) { return; }
        s.active = false;
        self.release(s.from);
        self.abandon(s.to);
    }

    fn salvage_part(&mut self, s: &mut Salvage) -> Result<bool> {
        if s.at >= s.size {
            if s.lost == 0 { return Ok(true); }
            let old = self.holds.get(&s.from).ok_or(FsError::NotFound)?.node().clone();
            let f = self.fresh.remove(&s.to).ok_or(FsError::NotFound)?;
            let r = self.take_over(f, &old);
            self.keep_again();
            return r.map(|()| true);
        }
        let lost = |fs: &Self, e: FsError| if e == FsError::Corrupt || e == FsError::Io && !fs.io_failed { Ok(()) } else { Err(e) };
        let end = (s.at + PART as u64).min(s.size);
        match self.held_read(s.from, s.at, (end - s.at) as usize) {
            Ok(b) if b.len() as u64 == end - s.at => { s.at = end; self.put(s.to, &b)?; return Ok(false); }
            Ok(_) => {}
            Err(e) => lost(self, e)?,
        }
        while s.at < end {
            let len = (s.unit - s.at % s.unit).min(end - s.at) as usize;
            let b = match self.held_read(s.from, s.at, len) {
                Ok(b) if b.len() == len => b,
                r => { if let Err(e) = r { lost(self, e)?; } s.lost += len as u64; vec![s.fill; len] }
            };
            self.put(s.to, &b)?;
            s.at += len as u64;
        }
        Ok(false)
    }

    /// Adds to a log of the system. Nothing can be added behind a damaged end: that is given up then, for a line of dots.
    pub fn log(&mut self, path: &str, text: &[u8]) -> Result<()> {
        let k = &Cred::KERNEL;
        let r = self.write_file(k, path, text, true);
        if r != Err(FsError::Corrupt) { return r; }
        let done = self.salvage(k, path, b'.').and_then(|mut s| { while !self.salvage_step(&mut s)? {} Ok(s.lost) });
        if !matches!(done, Ok(1..)) { return self.write_file(k, path, text, false); }
        self.write_file(k, path, &[b"\n", text].concat(), true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn salvage_handles_belong_to_the_mount_that_opened_them() {
        let k = &Cred::KERNEL;
        let mut a = AuraFs::format(RamDisk::new(256), "a", 1, 1).unwrap();
        let mut b = AuraFs::format(RamDisk::new(256), "b", 1, 2).unwrap();
        a.write_file(k, "/file", b"original a", false).unwrap();
        b.write_file(k, "/file", b"original b", false).unwrap();
        let mut sa = a.salvage(k, "/file", 0).unwrap();
        let mut sb = b.salvage(k, "/file", 0).unwrap();
        assert_eq!((sa.from, sa.to), (sb.from, sb.to));
        assert_eq!(b.salvage_step(&mut sa), Err(FsError::Busy));
        b.salvage_stop(&mut sa);
        assert_eq!((a.held().0, a.being_written(), b.held().0, b.being_written()), (1, 1, 1, 1));
        a.salvage_stop(&mut sa);
        assert_eq!((a.held().0, a.being_written(), b.held().0, b.being_written()), (0, 0, 1, 1));
        while !b.salvage_step(&mut sb).unwrap() {}
        assert_eq!((b.held().0, b.being_written()), (0, 0));
        b.salvage_stop(&mut sb);
        assert_eq!(b.read_file(k, "/file").unwrap(), b"original b");
    }
}
