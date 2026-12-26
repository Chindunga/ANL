//! Reading what is in all files from the disk, a little at a time and whenever there is time, so that damage is found while
//! another copy may still exist. It goes by the numbers of the inodes and past every cache.
//!
//! What has sums or a seal that can be opened is held against that. Of the rest, such as files of people who are not signed
//! in, it is only seen that the disk gives it.
use crate::held::Held;
use crate::*;

/// How much one step reads.
const STEP: u64 = 64;
/// The most damaged files that are remembered one by one.
const NAMED: usize = 64;

/// One round over the volume. All but the file it is at can be kept ([`Round::text`]) and gone on with later.
#[derive(Default, Clone, PartialEq, Eq, Debug)]
pub struct Round {
    /// The inode that comes next.
    pub next: u32,
    now: Option<(u32, u64)>,
    pub files: u32,
    pub blocks: u64,
    /// The inodes of files that did not hold.
    pub bad: Vec<u32>,
    /// How many of them are not in `bad`, for there were too many.
    pub more: u32,
    /// Bits put right on the way.
    pub healed: u32,
}

/// A file that a round found damaged and that still is.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Bad { pub path: String, pub why: FsError }

impl Round {
    /// One line that says where it is. (The file it is at is begun anew.)
    pub fn text(&self) -> String {
        let mut s = format!("{} {} {} {} {}", self.next - self.now.is_some() as u32, self.files, self.blocks, self.more, self.healed);
        for b in &self.bad { s.push_str(&format!(" {b}")); }
        s
    }
    pub fn parse(s: &str) -> Option<Round> {
        let mut w = s.split(' ');
        let mut n = || w.next()?.parse::<u64>().ok();
        let mut r = Round { next: n()? as u32, files: n()? as u32, blocks: n()?, more: n()? as u32, healed: n()? as u32, ..Round::default() };
        for b in w { if r.bad.len() == NAMED { return None; } r.bad.push(b.parse().ok()?); }
        Some(r)
    }
    fn found(&mut self, ino: u32) { if self.bad.len() < NAMED { self.bad.push(ino); } else { self.more = self.more.saturating_add(1); } }
}

impl<D: BlockDevice> AuraFs<D> {
    /// Reads on; true when it has been everywhere. Not for volumes with snapshots.
    pub fn round_step(&mut self, r: &mut Round) -> Result<bool> {
        if self.sharing.is_some() { return Err(FsError::Unsupported); }
        if self.io_failed { return Err(FsError::Io); }
        let (id, at) = match r.now.take() {
            Some(x) => x,
            None => {
                let Some(ino) = (r.next.max(2)..self.sb.inode_count).find(|&i| self.itable[i as usize * INODE_SIZE] != 0) else { return Ok(true) };
                r.next = ino + 1;
                // (Damaged records and folders are found by the mount and by `check`.)
                let Ok(n) = self.inode(ino) else { return Ok(false) };
                if n.kind == NodeKind::Dir || n.size == 0 { return Ok(false); }
                (self.hold_for_round(ino, n), 0)
            }
        };
        // (A held file goes when its blocks are destroyed or its key does.)
        let Some(h) = self.holds.remove(&id) else { return Ok(false) };
        let (ino, had) = (h.ino(), self.healed);
        let end = h.node().size.div_ceil(BLOCK as u64);
        let ok = self.whole(&h, at, STEP.min(end - at));
        self.holds.insert(id, h);
        r.healed = r.healed.saturating_add(self.healed - had);
        r.blocks += STEP.min(end - at);
        if ok.is_ok() && at + STEP < end { r.now = Some((id, at + STEP)); return Ok(false); }
        self.release(id);
        r.files = r.files.saturating_add(1);
        if ok.is_err() { r.found(ino); }
        Ok(false)
    }
    /// Lets go of the file it is at; that one is begun anew.
    pub fn round_stop(&mut self, r: &mut Round) {
        if let Some((id, _)) = r.now.take() { self.release(id); r.next = r.next.saturating_sub(1); }
    }

    /// Which of the files it found damaged still are, by name.
    pub fn round_ends(&mut self, r: &mut Round) -> Result<Vec<Bad>> {
        self.round_stop(r);
        let mut still = BTreeMap::new();
        for ino in core::mem::take(&mut r.bad) {
            let Some(n) = self.inode(ino).ok().filter(|n| n.kind != NodeKind::Dir) else { continue };
            let end = n.size.div_ceil(BLOCK as u64);
            let id = self.hold_for_round(ino, n);
            let Some(h) = self.holds.remove(&id) else { continue };
            let mut why = None;
            let mut at = 0;
            while at < end && why.is_none() { why = self.whole(&h, at, STEP.min(end - at)).err(); at += STEP; }
            self.holds.insert(id, h);
            self.release(id);
            if let Some(why) = why { r.bad.push(ino); still.insert(ino, why); }
        }
        let mut out = Vec::new();
        if still.is_empty() { return Ok(out); }
        self.walk(&Cred::KERNEL, "/", &mut |p, l| if let Some(why) = still.remove(&l.ino) { out.push(Bad { path: String::from(p), why }); })?;
        Ok(out)
    }

    fn hold_for_round(&mut self, ino: u32, n: Inode) -> u32 {
        let id = self.next_id();
        self.keep(&n.extents);
        self.holds.insert(id, Held::of(ino, n, None));
        id
    }

    /// Whether blocks `at..at + count` of a held file are what was written there.
    fn whole(&mut self, h: &Held, at: u64, count: u64) -> Result<()> {
        let n = h.node();
        let mut raw = vec![0u8; count as usize * BLOCK];
        self.from_disk(n, at, &mut raw)?;
        raw.truncate((n.size - at * BLOCK as u64).min(raw.len() as u64) as usize);
        if n.flags & F_CHECKED != 0 {
            let of = checked::Of { ino: h.ino(), stamp: n.stamp };
            for (number, b) in (at..).zip(raw.chunks_mut(BLOCK)) {
                if checked::hold(of, u32::try_from(number).map_err(|_| FsError::Corrupt)?, b)? { self.heal(n, number, b); }
                if (number + 1) * BLOCK as u64 >= n.size && checked::sums_of(b)? != n.sums { return Err(FsError::Corrupt); }
            }
            return Ok(());
        }
        if n.flags & F_ENCRYPTED == 0 || n.flags & F_CHUNKED == 0 { return Ok(()); }
        // (While the key changes, a file may have either.)
        let Some(key) = self.keys.get(&n.owner).filter(|k| k.before.is_none()).map(|k| k.now) else { return Ok(()) };
        let before = if at == 0 { sealed::START } else {
            let mut b = vec![0u8; BLOCK];
            self.from_disk(n, at - 1, &mut b)?;
            sealed::tag_of(&b)?
        };
        let of = sealed::Of { ino: h.ino(), owner: n.owner };
        let ends = (at + count) * BLOCK as u64 >= n.size;
        let mut open = sealed::open_part(&key, of, u32::try_from(at).map_err(|_| FsError::Corrupt)?, before, &raw, ends)?;
        open.iter_mut().for_each(|b| *b = 0);
        core::hint::black_box(&open);
        Ok(())
    }

    /// Whole blocks of a file from its block `at` on, from the disk itself.
    fn from_disk(&mut self, n: &Inode, at: u64, out: &mut [u8]) -> Result<()> {
        let mut done = 0;
        while done < out.len() / BLOCK {
            let first = n.block_at(at + done as u64).ok_or(FsError::Corrupt)?;
            let mut run = 1;
            while done + run < out.len() / BLOCK && n.block_at(at + (done + run) as u64) == Some(first + run as u32) { run += 1; }
            self.dev.read_from_disk(u64::from(first), &mut out[done * BLOCK..(done + run) * BLOCK])?;
            done += run;
        }
        Ok(())
    }
}
