//! Power cuts. Every sector a change writes is kept in order; then the disk is put together as a cut would leave it: after
//! each of the writes, and with a drive that had written only some of what came since the last flush. Each time the volume
//! has to open, and what was changed has to be as it was or as it should be.
use super::*;
extern crate std;
use std::process::Command;
use std::sync::{Arc, Mutex};

type Log = Arc<Mutex<Vec<Option<(usize, Vec<u8>)>>>>;
/// A disk that remembers what was written: a sector, or (None) a flush.
struct Tape { disk: MemDisk, log: Log }
impl Sectors for Tape {
    fn sector_count(&self) -> u64 { self.disk.sector_count() }
    fn read_sectors(&mut self, lba: u64, b: &mut [u8]) -> Result<()> { self.disk.read_sectors(lba, b) }
    fn write_sectors(&mut self, lba: u64, b: &[u8]) -> Result<()> {
        self.log.lock().unwrap().extend(b.chunks(SECTOR).enumerate().map(|(i, s)| Some(((lba as usize + i) * SECTOR, s.to_vec()))));
        self.disk.write_sectors(lba, b)
    }
    fn flush(&mut self) -> Result<()> { self.log.lock().unwrap().push(None); Ok(()) }
}

fn open(kind: &str, image: Vec<u8>, log: &Log) -> Result<Box<dyn Volume>> {
    let dev = Tape { disk: MemDisk(image), log: log.clone() };
    Ok(match kind { "exfat" => Box::new(exfat::ExFat::mount(dev, false)?), _ => Box::new(fat::Fat::mount(dev, false)?) })
}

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
    let mut look = |disk: Vec<u8>, when: std::string::String| {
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
            if mended { break; }
            v.repair().unwrap();
            let left = v.check().unwrap();
            if !left.is_empty() { return wrong.push(format!("{when}: mending left {left:?}")); }
        }
    };
    let mut seed = 0x9E37_79B9_7F4A_7C15u64;
    let (mut safe, mut since): (Vec<u8>, Vec<&(usize, Vec<u8>)>) = (image.to_vec(), Vec::new());
    let put = |d: &mut Vec<u8>, w: &(usize, Vec<u8>)| d[w.0..w.0 + w.1.len()].copy_from_slice(&w.1);
    let (mut now, mut n) = (safe.clone(), 0);
    look(now.clone(), "before all".into());
    for w in &log {
        let Some(w) = w else { safe.clone_from(&now); since.clear(); continue };
        put(&mut now, w);
        since.push(w);
        n += 1;
        look(now.clone(), format!("after write {n}, sector {}", w.0 / SECTOR));
        for _ in 0..3 {
            let mut some = safe.clone();
            for w in since.iter().filter(|_| random(&mut seed) & 1 == 0) { put(&mut some, w); }
            look(some, format!("some of the writes up to {n}"));
        }
    }
    (!wrong.is_empty()).then(|| format!("{kind} {name}: {} bad states with {n} writes: {:#?}", wrong.len(), &wrong[..wrong.len().min(4)]))
}

#[test]
fn a_power_cut_leaves_the_old_file_or_the_new_one() {
    let mut bad = Vec::new();
    for (kind, bits, size) in [("fat", "-F 12", "1M"), ("fat", "-F 16", "9M"), ("fat", "-F 32 -s 1", "2M"), ("exfat", "-c 512", "4M")] {
        let p = std::env::temp_dir().join(format!("aurora-cut-{}-{}", std::process::id(), size));
        let (f, mk) = (p.display(), if kind == "fat" { "mkfs.fat" } else { "mkfs.exfat" });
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
            let mut v: Box<dyn Volume> = if kind == "fat" { Box::new(fat::Fat::mount(Shared(shared.clone()), false).unwrap()) } else { Box::new(exfat::ExFat::mount(Shared(shared.clone()), false).unwrap()) };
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
        c("new", &["/d/new one", f], false, &|v| v.write("/d/new one", &text(6000, 4), false));
        c("folder", &["/d/folder", f], false, &|v| v.make_dir("/d/folder"));
        c("many, so that the folder grows", &["/other/0 is a file with a long name", "/other/7 is a file with a long name", f], false, &|v| (0..8).try_for_each(|i| v.write(&format!("/other/{i} is a file with a long name"), &text(700, i), false)));
        c("remove", &[f, "/gap0"], false, &|v| v.remove(f));
        c("rename", &[f, "/d/another name altogether"], true, &|v| v.rename(f, "/d/another name altogether"));
        c("move", &[f, "/other/x.txt"], true, &|v| v.rename(f, "/other/x.txt"));
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}
