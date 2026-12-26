//! Power cuts. Every sector a change writes is kept in order; then the disk is put together as a cut would leave it: after
//! each of the writes, and with a drive that had written only some of what came since the last flush. Each time the volume
//! has to open, and what was changed has to be as it was or as it should be.
use super::*;
extern crate std;
use std::process::Command;
use std::sync::{Arc, Mutex};

type Log = Arc<Mutex<Vec<Option<(usize, Vec<u8>, bool)>>>>;
/// A disk that remembers what was written: a sector, and whether it was the last of one transfer; or (None) a flush.
struct Tape { disk: MemDisk, log: Log }
impl Sectors for Tape {
    fn sector_count(&self) -> u64 { self.disk.sector_count() }
    fn read_sectors(&mut self, lba: u64, b: &mut [u8]) -> Result<()> { self.disk.read_sectors(lba, b) }
    fn write_sectors(&mut self, lba: u64, b: &[u8]) -> Result<()> {
        self.log.lock().unwrap().extend(b.chunks(SECTOR).enumerate().map(|(i, s)| Some(((lba as usize + i) * SECTOR, s.to_vec(), (i + 1) * SECTOR == b.len()))));
        self.disk.write_sectors(lba, b)
    }
    fn flush(&mut self) -> Result<()> { self.log.lock().unwrap().push(None); Ok(()) }
}

fn open(kind: &str, image: Vec<u8>, log: &Log) -> Result<Box<dyn Volume>> {
    let dev = Tape { disk: MemDisk(image), log: log.clone() };
    Ok(match kind { "ext" => Box::new(ext::Ext::mount(dev, false)?), "exfat" => Box::new(exfat::ExFat::mount(dev, false)?), _ => Box::new(fat::Fat::mount(dev, false)?) })
}

fn le32(b: &[u8], o: usize) -> u32 { u32::from_le_bytes(b[o..o + 4].try_into().unwrap()) }
fn random(seed: &mut u64) -> u64 { *seed ^= *seed << 13; *seed ^= *seed >> 7; *seed ^= *seed << 17; *seed }

/// What a path holds: nothing, or this text.
type Is = Option<Vec<u8>>;
fn at(v: &mut dyn Volume, p: &str) -> core::result::Result<Is, FsError> {
    match v.stat(p) { Err(FsError::NotFound) => return Ok(None), Err(e) => return Err(e), Ok(e) if e.dir => return v.list(p).map(|l| Some(vec![l.len() as u8])), Ok(_) => {} }
    v.read(p).map(Some)
}

/// Makes `change` on `image`, cut off at every place. `paths` are looked at; one whose content went elsewhere (`moved`)
/// must not be gone from both places.
fn cuts(kind: &str, name: &str, image: &[u8], paths: &[&str], moved: bool, change: &dyn Fn(&mut dyn Volume) -> Result<()>) -> Option<std::string::String> {
    let log = Log::default();
    let mut v = open(kind, image.to_vec(), &log).unwrap();
    let old: Vec<Is> = paths.iter().map(|p| at(&mut *v, p).unwrap()).collect();
    log.lock().unwrap().clear();
    change(&mut *v).unwrap_or_else(|e| panic!("{kind} {name}: {e:?}"));
    v.sync().unwrap();
    let new: Vec<Is> = paths.iter().map(|p| at(&mut *v, p).unwrap()).collect();
    assert_ne!(old, new, "{kind} {name} changed nothing");
    let log = log.lock().unwrap().clone();
    let mut wrong = Vec::new();
    let mut look = |disk: Vec<u8>, when: std::string::String, tools: bool| {
        // The volume's own tools take it from there too: once they have gone through the journal nothing is wrong.
        if tools && kind == "ext" {
            let p = std::path::PathBuf::from(crate::tests_fs::tmp("cut-e2"));
            std::fs::write(&p, &disk).unwrap();
            let o = Command::new("sh").arg("-c").arg(format!("e2fsck -E journal_only -fy {0}; e2fsck -fn {0}", p.display())).output().unwrap();
            let quiet = Log::default();
            let mut v = open(kind, std::fs::read(&p).unwrap(), &quiet).unwrap();
            let is: Vec<_> = paths.iter().map(|p| at(&mut *v, p).unwrap()).collect();
            let whole = is.iter().enumerate().all(|(k, i)| *i == old[k] || *i == new[k]);
            if !o.status.success() || !whole { return wrong.push(format!("{when}: after e2fsck: whole {whole}, {}", std::string::String::from_utf8_lossy(&o.stdout))); }
        }
        let quiet = Log::default();
        let mut v = match open(kind, disk, &quiet) { Ok(v) => v, Err(e) => return wrong.push(format!("{when}: does not open: {e:?}")) };
        for mended in [false, true] {
            let is: Vec<_> = paths.iter().map(|p| at(&mut *v, p)).collect();
            for (k, i) in is.iter().enumerate() {
                if !matches!(i, Ok(i) if *i == old[k] || *i == new[k]) { return wrong.push(format!("{when}{}: {} is {:?}", if mended { ", mended" } else { "" }, paths[k], i.as_ref().map(|i| i.as_ref().map(|b| b.len())))); }
            }
            if moved && is.iter().all(|i| matches!(i, Ok(None))) { return wrong.push(format!("{when}: gone from both places")); }
            if kind == "exfat" {
                // A file whose clusters count as free would lose them to the next one.
                let bad: Vec<_> = v.check().unwrap().into_iter().filter(|p| p.contains("says free")).collect();
                if !bad.is_empty() { wrong.push(format!("{when}: {bad:?}")); }
                break;
            }
            if mended || kind == "ext" { break; }
            v.repair().unwrap();
            let left = v.check().unwrap();
            if !left.is_empty() { return wrong.push(format!("{when}: mending left {left:?}")); }
        }
    };
    let mut seed = 0x9E37_79B9_7F4A_7C15u64;
    let (mut safe, mut since): (Vec<u8>, Vec<&(usize, Vec<u8>, bool)>) = (image.to_vec(), Vec::new());
    let put = |d: &mut Vec<u8>, w: &(usize, Vec<u8>, bool)| d[w.0..w.0 + w.1.len()].copy_from_slice(&w.1);
    let (mut now, mut n) = (safe.clone(), 0);
    // Without a journal some space may be lost, which the tools rightly say.
    let journal = le32(&image[1024..], 92) & 4 != 0;
    look(now.clone(), "before all".into(), false);
    for w in &log {
        let Some(w) = w else { safe.clone_from(&now); since.clear(); continue };
        put(&mut now, w);
        since.push(w);
        n += 1;
        look(now.clone(), format!("after write {n}, sector {}", w.0 / SECTOR), journal && w.2);
        for _ in 0..3 {
            let mut some = safe.clone();
            for w in since.iter().filter(|_| random(&mut seed) & 1 == 0) { put(&mut some, w); }
            look(some, format!("some of the writes up to {n}"), false);
        }
    }
    (!wrong.is_empty()).then(|| format!("{kind} {name}: {} bad states with {n} writes: {:#?}", wrong.len(), &wrong[..wrong.len().min(4)]))
}

#[test]
fn a_power_cut_leaves_the_old_file_or_the_new_one() {
    let mut bad = Vec::new();
    for (kind, bits, size) in [("ext", "-O ^has_journal", "4M"), ("ext", "", "8M"), ("fat", "-F 12", "1M"), ("fat", "-F 16", "9M"), ("fat", "-F 32 -s 1", "2M"), ("exfat", "-c 512", "4M")] {
        let p = std::path::PathBuf::from(crate::tests_fs::tmp(&format!("cut-{size}")));
        let (f, mk) = (p.display(), match kind { "fat" => "mkfs.fat", "ext" => "mkfs.ext4", _ => "mkfs.exfat" });
        if !Command::new("sh").arg("-c").arg(format!("truncate -s {size} {f} && {mk} {bits} {f} >/dev/null 2>&1")).status().unwrap().success() { std::eprintln!("no {mk} here"); continue; }
        let text = |n: usize, k: u8| (0..n).map(|i| (i % 251) as u8 ^ k).collect::<Vec<u8>>();
        let blank = std::fs::read(&p).unwrap();
        std::fs::remove_file(&p).unwrap();
        // The volume as it is before each change; the files lie between others, so new ones are in several pieces.
        let image = {
            let shared = Arc::new(Mutex::new(blank));
            #[derive(Clone)]
            struct Shared(Arc<Mutex<Vec<u8>>>);
            impl Sectors for Shared {
                fn sector_count(&self) -> u64 { (self.0.lock().unwrap().len() / SECTOR) as u64 }
                fn read_sectors(&mut self, lba: u64, b: &mut [u8]) -> Result<()> { let a = lba as usize * SECTOR; b.copy_from_slice(&self.0.lock().unwrap()[a..a + b.len()]); Ok(()) }
                fn write_sectors(&mut self, lba: u64, b: &[u8]) -> Result<()> { let a = lba as usize * SECTOR; self.0.lock().unwrap()[a..a + b.len()].copy_from_slice(b); Ok(()) }
            }
            let mut v: Box<dyn Volume> = if kind == "ext" { Box::new(ext::Ext::mount(Shared(shared.clone()), false).unwrap()) } else if kind == "fat" { Box::new(fat::Fat::mount(Shared(shared.clone()), false).unwrap()) } else { Box::new(exfat::ExFat::mount(Shared(shared.clone()), false).unwrap()) };
            v.make_dir("/d").unwrap();
            v.make_dir("/other").unwrap();
            for i in 0..6 { v.write(&format!("/gap{i}"), &text(5000, i), false).unwrap(); }
            v.write("/d/A long name for a file.txt", &text(9000, 1), false).unwrap();
            for i in [1, 3] { v.remove(&format!("/gap{i}")).unwrap(); }
            v.write("/d/empty", b"", false).unwrap();
            v.sync().unwrap();
            drop(v);
            let image = shared.lock().unwrap().clone();
            image
        };
        let f = "/d/A long name for a file.txt";
        let mut c = |name: &str, paths: &[&str], moved: bool, change: &dyn Fn(&mut dyn Volume) -> Result<()>| bad.extend(cuts(kind, &format!("{size} {name}"), &image, paths, moved, change));
        c("replace", &[f, "/gap0"], false, &|v| v.write(f, &text(20_000, 2), false));
        c("add", &[f, "/gap0"], false, &|v| v.write(f, &text(20_000, 3), true));
        c("add a little", &[f, "/gap0"], false, &|v| v.write(f, b"x", true));
        c("add to an empty one", &["/d/empty", f], false, &|v| v.write("/d/empty", &text(3000, 3), true));
        let parts = |v: &mut dyn Volume, p: &str, n: usize| { let id = v.begin(p, 0)?; text(n, 5).chunks(7777).try_for_each(|b| v.put(id, b))?; v.finish(id, p) };
        c("replace in parts", &[f, "/gap0"], false, &|v| parts(v, f, 20_000));
        c("new in parts", &["/d/new one", f], false, &|v| parts(v, "/d/new one", 9000));
        c("two in parts, one given up", &["/d/new one", f, "/gap0"], false, &|v| {
            let id = v.begin("/gap2", 0)?;
            v.put(id, &text(6000, 6))?;
            parts(v, "/d/new one", 9000)?;
            v.put(id, &text(6000, 6))?;
            v.abandon(id);
            parts(v, f, 12_000)
        });
        c("new", &["/d/new one", f], false, &|v| v.write("/d/new one", &text(6000, 4), false));
        c("folder", &["/d/folder", f], false, &|v| v.make_dir("/d/folder"));
        c("many, so that the folder grows", &["/other/0 is a file with a long name", "/other/7 is a file with a long name", f], false, &|v| (0..8).try_for_each(|i| v.write(&format!("/other/{i} is a file with a long name"), &text(700, i), false)));
        c("remove", &[f, "/gap0"], false, &|v| v.remove(f));
        c("rename", &[f, "/d/another name altogether"], true, &|v| v.rename(f, "/d/another name altogether"));
        c("move", &[f, "/other/x.txt"], true, &|v| v.rename(f, "/other/x.txt"));
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// Many changes, more than the journal holds at once, with no `sync` between them, and then a cut: what was changed last is
/// there, for Aurora and for the volume's own tools, also when blocks went from folders to files meanwhile.
#[test]
fn the_ext4_journal_goes_round() {
    let p = std::path::PathBuf::from(crate::tests_fs::tmp("round"));
    let f = p.display();
    if !Command::new("sh").arg("-c").arg(format!("truncate -s 12M {f} && mkfs.ext4 -q -F -b 1024 -J size=1 {f}")).status().unwrap().success() { std::eprintln!("no mkfs.ext4 here"); return; }
    let log = Log::default();
    let mut v = open("ext", std::fs::read(&p).unwrap(), &log).unwrap();
    let blank = std::fs::read(&p).unwrap();
    let mut want = Vec::new();
    for round in 0..12u8 {
        // A folder of several blocks, which files get when it is gone.
        v.make_dir("/many").unwrap();
        for i in 0..60 { v.write(&format!("/many/a rather long name, so that the folder needs many blocks {i}"), &[], false).unwrap(); }
        for i in 0..60 { v.remove(&format!("/many/a rather long name, so that the folder needs many blocks {i}")).unwrap(); }
        v.remove("/many").unwrap();
        let data = vec![round | 0x40; 30_000 + round as usize];
        v.write(&format!("/kept {round}"), &data, false).unwrap();
        want.push(data);
    }
    drop(v);
    let mut disk = blank;
    for w in log.lock().unwrap().iter().flatten() { disk[w.0..w.0 + w.1.len()].copy_from_slice(&w.1); }
    std::fs::write(&p, &disk).unwrap();
    let o = Command::new("sh").arg("-c").arg(format!("e2fsck -E journal_only -fy {f}; e2fsck -fn {f}")).output().unwrap();
    assert!(o.status.success(), "{}", std::string::String::from_utf8_lossy(&o.stdout));
    for image in [disk, std::fs::read(&p).unwrap()] {
        let mut v = open("ext", image, &log).unwrap();
        for (i, d) in want.iter().enumerate() { assert!(v.read(&format!("/kept {i}")).unwrap() == *d, "file {i}"); }
        assert_eq!(v.list("/").unwrap().iter().filter(|e| e.name != "lost+found").count(), want.len());
    }
    std::fs::remove_file(&p).unwrap();
}

/// A disk whose writes fail when they are told to.
#[derive(Clone)]
struct Faulty { disk: Arc<Mutex<Vec<u8>>>, left: Arc<Mutex<Option<u32>>> }
impl Sectors for Faulty {
    fn sector_count(&self) -> u64 { (self.disk.lock().unwrap().len() / SECTOR) as u64 }
    fn read_sectors(&mut self, lba: u64, b: &mut [u8]) -> Result<()> { let a = lba as usize * SECTOR; b.copy_from_slice(&self.disk.lock().unwrap()[a..a + b.len()]); Ok(()) }
    fn write_sectors(&mut self, lba: u64, b: &[u8]) -> Result<()> {
        match &mut *self.left.lock().unwrap() { Some(0) => return Err(FsError::Io), Some(n) => *n -= 1, None => {} }
        let a = lba as usize * SECTOR;
        self.disk.lock().unwrap()[a..a + b.len()].copy_from_slice(b);
        Ok(())
    }
}

/// A write that fails, at any place of a change, leaves the change whole or undone, and the volume in use.
#[test]
fn an_ext4_change_whose_write_fails_is_whole_or_undone() {
    let p = std::path::PathBuf::from(crate::tests_fs::tmp("fault"));
    let f = p.display();
    if !Command::new("sh").arg("-c").arg(format!("truncate -s 8M {f} && mkfs.ext4 -q -F {f}")).status().unwrap().success() { std::eprintln!("no mkfs.ext4 here"); return; }
    let d = Faulty { disk: Arc::new(Mutex::new(std::fs::read(&p).unwrap())), left: Arc::default() };
    let mut v = ext::Ext::mount(d.clone(), false).unwrap();
    v.write("/a", b"first", false).unwrap();
    v.sync().unwrap();
    for n in 0.. {
        let (old, new) = (v.read("/a").unwrap(), vec![n as u8; 3000 + n as usize]);
        *d.left.lock().unwrap() = Some(n);
        let r = v.write("/a", &new, false);
        let done = d.left.lock().unwrap().take() != Some(0);
        let is = v.read("/a").unwrap();
        assert!(is == new || r.is_err() && is == old, "write {n} failed: {r:?}, {} bytes", is.len());
        v.write("/b", &new, false).unwrap();
        if n % 2 == 0 { v.sync().unwrap(); }
        assert!(v.check().unwrap().is_empty());
        if r.is_ok() && done { break; }
        assert!(n < 100);
    }
    v.sync().unwrap();
    std::fs::write(&p, &*d.disk.lock().unwrap()).unwrap();
    let o = Command::new("sh").arg("-c").arg(format!("e2fsck -fn {f}")).output().unwrap();
    std::fs::remove_file(&p).unwrap();
    assert!(o.status.success(), "{}", std::string::String::from_utf8_lossy(&o.stdout));
}

/// The same on FAT and exFAT, where what a failed write leaves are clusters nothing uses at worst; and all that was not
/// written then is written by the next change.
#[test]
fn a_fat_change_whose_write_fails_is_whole_or_undone_and_made_up_for() {
    for (kind, mk) in [("fat", "mkfs.fat -F 16 -s 2"), ("fat", "mkfs.fat -F 32 -s 1"), ("exfat", "mkfs.exfat -c 512")] {
        let p = std::path::PathBuf::from(crate::tests_fs::tmp("fault-fat"));
        let f = p.display();
        if !Command::new("sh").arg("-c").arg(format!("rm -f {f}; truncate -s 36M {f} && {mk} {f} >/dev/null 2>&1")).status().unwrap().success() { std::eprintln!("{mk}: not here"); continue; }
        let d = Faulty { disk: Arc::new(Mutex::new(std::fs::read(&p).unwrap())), left: Arc::default() };
        let open = || -> Box<dyn Volume> { if kind == "exfat" { Box::new(exfat::ExFat::mount(d.clone(), false).unwrap()) } else { Box::new(fat::Fat::mount(d.clone(), false).unwrap()) } };
        let mut v = open();
        // The free room is in many places, so that the file's clusters are here and there in the table.
        for i in 0..70 { v.write(&format!("/k{i}"), &[7; 200_000], false).unwrap(); v.write(&format!("/g{i}"), &[8; 100_000], false).unwrap(); }
        for i in 0..70 { v.remove(&format!("/g{i}")).unwrap(); }
        v.write("/a", &[1; 1_200_000], false).unwrap();
        v.write("/b", b"other", false).unwrap();
        for n in 0.. {
            let (old, new) = (v.read("/a").unwrap(), vec![n as u8; 1_200_000 + n as usize]);
            *d.left.lock().unwrap() = Some(n);
            let r = v.write("/a", &new, false);
            let done = d.left.lock().unwrap().take() != Some(0);
            let is = v.read("/a").unwrap();
            assert!(is == new || r.is_err() && is == old, "{mk}: write {n} failed: {r:?}, {} bytes", is.len());
            v.write("/b", &new[..1000], false).unwrap();
            v.sync().unwrap();
            // As it is on the disk.
            let mut w = open();
            assert!(w.read("/a").unwrap() == is && w.read("/b").unwrap() == new[..1000], "{mk}: write {n} failed");
            // (An entry whose write failed may point to the new clusters or not: they are not given to anything else.)
            let wrong: Vec<String> = w.check().unwrap().into_iter().filter(|l| !["belongs to no file", "belong to no file", "free count", "belong to nothing"].iter().any(|k| l.contains(k))).collect();
            assert!(wrong.is_empty(), "{mk}: write {n} failed: {wrong:?}");
            assert!(w.check().unwrap() == v.check().unwrap(), "{mk}: write {n} failed: not all of the table was made up for");
            if r.is_ok() && done { break; }
            assert!(n < 400);
        }
        std::fs::remove_file(&p).unwrap();
    }
}
