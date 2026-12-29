//! The files that come with the system, written to its disk at the start. A record says which version of each is there and
//! what its entry on the disk was after it had been written, so a start writes only what is new, missing or changed.
use crate::seed;
use alloc::{collections::BTreeMap, format, string::String, vec::Vec};
use aurafs::{AuraFs, BlockDevice, Cred, NodeKind, Result, Sphere};

pub const RECORD: &str = "/System/Library/installed";
const HEAD: &str = "aurora-installed-v1\n";

pub struct Installed {
    /// Path, and what is known of it: the digest of what it was made from, and the state of its entry.
    was: BTreeMap<String, String>,
    now: BTreeMap<String, String>,
    pub wrote: usize,
}

impl Installed {
    pub fn read<D: BlockDevice>(fs: &mut AuraFs<D>) -> Installed {
        let k = Cred::KERNEL;
        let mut was = BTreeMap::new();
        // (Without checksums nobody would notice that a file was damaged since: there every start writes all of them.)
        if fs.sums_files() && fs.stat(&k, RECORD).is_ok_and(|n| n.kind == NodeKind::File && n.sphere == Sphere::System) {
            let text = fs.read_file(&k, RECORD).unwrap_or_default();
            for l in core::str::from_utf8(&text).ok().and_then(|t| t.strip_prefix(HEAD)).unwrap_or_default().lines() {
                if let Some((what, path)) = l.split_once(' ') { was.insert(String::from(path), String::from(what)); }
            }
        }
        Installed { was, now: BTreeMap::new(), wrote: 0 }
    }

    /// The file at `path` is what `contents` answers, which is only asked for if it has to be written. `of`: the digest of what
    /// that comes from. Answers whether it was written.
    pub fn put<D: BlockDevice>(&mut self, fs: &mut AuraFs<D>, path: &str, of: &[u8; 32], contents: impl FnOnce() -> Result<Vec<u8>>) -> Result<bool> {
        let k = Cred::KERNEL;
        let state = |fs: &mut AuraFs<D>| fs.entry_sum(&k, path).map(|e| format!("{}-{:08x}", aurora_crypto::hex(&of[..16]), e));
        if let Ok(s) = state(fs) {
            if self.was.get(path) == Some(&s) && fs.stat(&k, path).is_ok_and(|n| n.kind == NodeKind::File && n.sphere == Sphere::System) {
                self.now.insert(String::from(path), s);
                return Ok(false);
            }
        }
        seed::put_file(fs, path, &contents()?)?;
        self.wrote += 1;
        self.now.insert(String::from(path), state(fs)?);
        Ok(true)
    }

    /// A program that comes with the system, in its bundle, `/System/Applications/<title>.app` (`apps::SEALED`).
    pub fn seal_app<D: BlockDevice>(&mut self, fs: &mut AuraFs<D>, title: &str, of: &[u8; 32], package: impl Fn() -> Result<Vec<u8>>) -> Result<bool> {
        let dir = format!("/System/Applications/{title}.app");
        for d in [dir.clone(), format!("{dir}/Contents")] { if fs.stat(&Cred::KERNEL, &d).is_err() { fs.provision_dir(&d, 0, Sphere::System)?; } }
        let manifest = || {
            let p = package()?;
            let n = if p.len() > 6 { u16::from_le_bytes([p[4], p[5]]) as usize } else { 0 };
            Ok(p.get(6..6 + n).unwrap_or_default().to_vec())
        };
        Ok(self.put(fs, &format!("{dir}/Contents/package"), of, &package)? | self.put(fs, &format!("{dir}/Contents/manifest"), of, manifest)?)
    }

    /// Writes the record, if it says something else than before.
    pub fn finish<D: BlockDevice>(self, fs: &mut AuraFs<D>) -> Result<()> {
        if self.was == self.now || !fs.sums_files() { return Ok(()); }
        let mut text = String::from(HEAD);
        for (path, what) in &self.now { text.push_str(what); text.push(' '); text.push_str(path); text.push('\n'); }
        // What is recorded is on the disk.
        fs.sync()?;
        seed::put_file(fs, RECORD, text.as_bytes())
    }
}

/// Files are damaged, and some of the system's own may be among them: the next start writes those anew.
pub fn forget<D: BlockDevice>(fs: &mut AuraFs<D>) {
    if fs.exists(&Cred::KERNEL, RECORD) { let _ = fs.remove(&Cred::KERNEL, RECORD); }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    use aurafs::RamDisk;

    fn put(fs: &mut AuraFs<RamDisk>, files: &[(&str, &[u8])]) -> Vec<String> {
        let mut new = Vec::new();
        let mut i = Installed::read(fs);
        for (path, body) in files {
            let of = aurora_crypto::sha256(&[body]);
            if i.put(fs, path, &of, || Ok(body.to_vec())).unwrap() { new.push(String::from(*path)); }
        }
        i.finish(fs).unwrap();
        for (path, body) in files { assert_eq!(fs.read_file(&Cred { uid: 1000, admin: false }, path).unwrap(), *body, "{path}"); }
        new
    }

    #[test]
    fn a_start_writes_only_what_is_new_or_not_as_it_was() {
        let mut fs = AuraFs::format(RamDisk::new(4096), "Aurora Disk", 1, 1).unwrap();
        seed::populate(&mut fs, None).unwrap();
        let (long, other) = (vec![7; 30_000], vec![8; 30_000]);
        let all: [(&str, &[u8]); 3] = [("/bin/one", b"first"), ("/bin/two", &long), ("/System/Library/Packages/a b.aap", b"third")];
        assert_eq!(put(&mut fs, &all).len(), 3);
        // The next start, and one after the disk was away.
        assert!(put(&mut fs, &all).is_empty());
        let mut fs = AuraFs::mount(fs.into_device(), 9).unwrap();
        assert!(put(&mut fs, &all).is_empty());
        // A new version, one that is gone, one that somebody wrote over (as long as before, in the same second), and one that
        // is not everybody's any more.
        let new: [(&str, &[u8]); 3] = [all[0], ("/bin/two", &other), all[2]];
        assert_eq!(put(&mut fs, &new), ["/bin/two"]);
        fs.remove(&Cred::KERNEL, "/bin/one").unwrap();
        assert_eq!(put(&mut fs, &new), ["/bin/one"]);
        fs.write_file(&Cred::KERNEL, "/bin/two", &long, false).unwrap();
        assert_eq!(put(&mut fs, &new), ["/bin/two"]);
        fs.set_sphere(&Cred::KERNEL, "/bin/one", Sphere::Private).unwrap();
        assert_eq!(put(&mut fs, &new), ["/bin/one"]);
        assert!(put(&mut fs, &new).is_empty());
        // Damage was found: all of it is written anew.
        forget(&mut fs);
        assert_eq!(put(&mut fs, &new).len(), 3);
        // A record that says nothing, and a disk whose files have no checksums.
        fs.write_file(&Cred::KERNEL, RECORD, b"\xff what", false).unwrap();
        assert_eq!(put(&mut fs, &new).len(), 3);
        let mut fs = AuraFs::format_plain(RamDisk::new(4096), "Aurora Disk", 1, 1, aurafs::Compression::None).unwrap();
        seed::populate(&mut fs, None).unwrap();
        for _ in 0..2 { assert_eq!(put(&mut fs, &all).len(), 3); }
        assert!(!fs.exists(&Cred::KERNEL, RECORD));
    }
}
