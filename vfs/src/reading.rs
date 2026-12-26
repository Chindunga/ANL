//! Reading every file in a folder, a part at a time, to see that what is in them can still be read. On AuraFS volumes
//! with sums that says of every block whether it is what was written; elsewhere it finds what the disk cannot give.
use super::*;

/// All the files below a folder (or one file) being read, on the volume that is on.
pub struct Reading {
    c: Cred,
    left: Vec<String>,
    long: Option<(Held, u64)>,
    from: String,
    /// The file it is at.
    pub at: String,
    pub files: usize,
    pub bytes: u64,
    /// Encrypted, and the key is not here: their owner is not signed in.
    pub locked: usize,
    /// What could not be read, and why.
    pub bad: Vec<(String, FsError)>,
}

impl Reading {
    pub fn below<D: BlockDevice>(fs: &mut Vfs<D>, c: &Cred, path: &str) -> Result<Reading> {
        let from = normalize("/", path);
        fs.stat(c, &from)?;
        Ok(Reading { c: *c, left: vec![from.clone()], long: None, at: from.clone(), from, files: 0, bytes: 0, locked: 0, bad: Vec::new() })
    }
    /// What the next step begins with.
    pub fn next(&self) -> Option<&str> { if self.long.is_none() { self.left.last().map(String::as_str) } else { None } }
    /// Leaves that out.
    pub fn skip(&mut self) { if self.long.is_none() { self.left.pop(); } }

    /// Reads on; true when there is nothing left.
    pub fn step<D: BlockDevice>(&mut self, fs: &mut Vfs<D>) -> bool {
        let r = if let Some((h, at)) = &mut self.long {
            match fs.held_read(h, *at, PART) {
                Ok(b) if !b.is_empty() => {
                    *at += b.len() as u64;
                    self.bytes += b.len() as u64;
                    if *at < h.size { return false; }
                    Ok(())
                }
                // Shorter than its record says.
                Ok(_) => Err(FsError::Corrupt),
                Err(e) => Err(e),
            }
        } else {
            let Some(p) = self.left.pop() else { return true };
            self.at = p;
            match self.one(fs) { Ok(true) => Ok(()), Ok(false) => return false, Err(e) => Err(e) }
        };
        self.stop(fs);
        match r {
            Ok(()) => self.files += 1,
            Err(FsError::Locked) => self.locked += 1,
            // Gone meanwhile, or somebody else's.
            Err(FsError::NotFound | FsError::Denied) if self.at != self.from => {}
            Err(e) => self.bad.push((self.at.clone(), e)),
        }
        false
    }
    /// Lets go of the file it is at.
    pub fn stop<D: BlockDevice>(&mut self, fs: &mut Vfs<D>) { if let Some((h, _)) = self.long.take() { fs.release(h); } }

    /// True: a file, and all of it was read.
    fn one<D: BlockDevice>(&mut self, fs: &mut Vfs<D>) -> Result<bool> {
        let st = fs.stat(&self.c, &self.at)?;
        if st.kind == NodeKind::Dir {
            let on = fs.mount_of(&self.at).map(|m| m.nr);
            let below: Vec<String> = fs.list(&self.c, &self.at)?.iter().rev().map(|it| normalize(&self.at, &it.name)).collect();
            self.left.extend(below.into_iter().filter(|p| fs.mount_of(p).map(|m| m.nr) == on));
            return Ok(false);
        }
        if st.size > PART as u64 {
            match fs.hold(&self.c, &self.at) {
                Ok(h) => { self.long = Some((h, 0)); return Ok(false); }
                Err(FsError::Unsupported) => {}
                Err(e) => return Err(e),
            }
        }
        self.bytes += fs.read_file(&self.c, &self.at)?.len() as u64;
        Ok(true)
    }
}
