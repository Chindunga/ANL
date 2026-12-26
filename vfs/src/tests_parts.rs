//! Files longer than what is read or written whole, on every format: held open, coming in parts, and judged by the
//! formats' own tools. Each test is skipped when its tools are missing.
use super::*;
use crate::tests_damage::most;
use crate::tests_fs::{E2FSCK, disk, pattern, run, save, sh, testdata, tmp, tools};
extern crate std;
use std::string::String;
use std::vec::Vec;

/// What is read or written at once here.
const STEP: usize = 1 << 20;
/// The bytes from `off` on of a long file, which are not the same twice.
fn text(off: u64, len: usize) -> Vec<u8> { (off..off + len as u64).map(|i| (i.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 56) as u8 ^ (i >> 20) as u8).collect() }

fn put_long(v: &mut dyn Volume, path: &str, size: u64) -> Result<()> {
    let id = v.begin(path, size)?;
    let mut off = 0;
    while off < size {
        // Never whole units.
        let n = (size - off).min(STEP as u64 - 77) as usize;
        v.put(id, &text(off, n))?;
        off += n as u64;
    }
    v.finish(id, path)
}
fn is_long(v: &mut dyn Volume, path: &str, size: u64) {
    let (id, n) = v.hold(path).unwrap();
    assert_eq!(n, size);
    let mut off = 0;
    while off < size {
        let got = v.held_read(id, off, STEP - 13).unwrap();
        assert!(!got.is_empty() && got == text(off, got.len()), "{path}: other bytes after {off}");
        off += got.len() as u64;
    }
    v.release(id);
}

/// `mk` makes the volume in file {f}, `judge` says whether it is as it should be, `other` writes /d/long to {f}.out.
fn long_files(name: &str, mib: u64, mk: &str, judge: &str, other: &str, open: &dyn Fn(Shared<MemDisk>) -> Box<dyn Volume>) {
    let f = tmp(&format!("long-{name}"));
    let to = |c: &str| c.replace("{f}", &f);
    sh(&format!("truncate -s {mib}M {f} && {} >/dev/null 2>&1", to(mk)));
    let d = disk(&f);
    let mut v = open(d.clone());
    v.make_dir("/d").unwrap();
    // One is there already, and another program reads it all along.
    v.write("/d/long", &text(0, 3_000_000), false).unwrap();
    let old = v.hold("/d/long").unwrap();
    let free = v.capacity().1;
    let size = (30 << 20) + 12_345;
    let ((), took) = most(|| put_long(&mut *v, "/d/long", size).unwrap());
    // The disk is in memory here, but no more of it than before.
    assert!(took < 8 << 20, "{name}: {took} bytes to write {size}");
    let ((), took) = most(|| is_long(&mut *v, "/d/long", size));
    assert!(took < 4 << 20, "{name}: {took} bytes to read {size}");
    assert!(v.held_read(old.0, 1 << 20, 2 << 20).unwrap() == text(1 << 20, 3_000_000 - (1 << 20)));
    v.release(old.0);
    assert_eq!(v.read("/d/long").unwrap_err(), FsError::TooLarge);
    // More at its end goes there, and no other place is needed for what it has.
    let before = v.capacity().1;
    let mut n = size;
    for more in [1, 511, 4096, 100_000, 700_001] { v.write("/d/long", &text(n, more), true).unwrap(); n += more as u64; }
    is_long(&mut *v, "/d/long", n);
    assert!(before - v.capacity().1 <= n - size + (128 << 10), "{name}: {} bytes for {}", before - v.capacity().1, n - size);
    // Given up, and one there is no room for: nothing is left of them.
    let now = v.capacity().1;
    let id = v.begin("/d/other", 0).unwrap();
    v.put(id, &text(0, 5 << 20)).unwrap();
    assert!(v.capacity().1 <= now - (5 << 20));
    v.abandon(id);
    assert_eq!(v.capacity().1, now);
    assert_eq!(v.begin("/d/other", now + 1).unwrap_err(), FsError::NoSpace);
    let id = v.begin("/d/other", 0).unwrap();
    let mut wrong = None;
    for _ in 0..mib { if let Err(e) = v.put(id, &text(0, STEP)) { wrong = Some(e); break; } }
    assert_eq!((wrong, v.put(id, b"x"), v.finish(id, "/d/other")), (Some(FsError::NoSpace), Err(FsError::NotFound), Err(FsError::NotFound)));
    assert_eq!((v.capacity().1, v.stat("/d/other").unwrap_err()), (now, FsError::NotFound));
    v.sync().unwrap();
    assert_eq!(v.check().unwrap(), Vec::<String>::new());
    save(&d, &f);
    let (ok, out) = run(&to(judge));
    assert!(ok, "{name}: {out}");
    if !other.is_empty() {
        sh(&to(other));
        assert!(std::fs::read(format!("{f}.out")).unwrap() == text(0, n as usize), "{name}: another program reads something else");
        let _ = std::fs::remove_file(format!("{f}.out"));
    }
    // It goes, and all of its room is there again.
    v.remove("/d/long").unwrap();
    assert!(v.capacity().1 >= free);
    let _ = std::fs::remove_file(&f);
}

#[test]
fn long_files_on_fat() {
    if !tools(&["mkfs.fat", "fsck.fat", "mcopy"]) { return; }
    let open = |d| Box::new(fat::Fat::mount(d, false).unwrap()) as Box<dyn Volume>;
    long_files("fat32", 64, "mkfs.fat -F 32 -s 1 {f}", "fsck.fat -n {f}", "mcopy -n -i {f} ::/d/long {f}.out", &open);
    long_files("fat16", 64, "mkfs.fat -F 16 {f}", "fsck.fat -n {f}", "mcopy -n -i {f} ::/d/long {f}.out", &open);
}
#[test]
fn long_files_on_exfat() {
    if !tools(&["mkfs.exfat", "fsck.exfat"]) { return; }
    let open = |d| Box::new(exfat::ExFat::mount(d, false).unwrap()) as Box<dyn Volume>;
    long_files("exfat", 64, "mkfs.exfat {f}", "fsck.exfat -n {f}", "", &open);
    long_files("exfat-small", 48, "mkfs.exfat -c 512 {f}", "fsck.exfat -n {f}", "", &open);
}
#[test]
fn long_files_on_ext4() {
    if !tools(&["mkfs.ext4", "e2fsck", "debugfs"]) { return; }
    let open = |d| Box::new(ext::Ext::mount(d, false).unwrap()) as Box<dyn Volume>;
    let judge = format!("{E2FSCK} {{f}}");
    long_files("ext4", 72, "mkfs.ext4 -q -F {f}", &judge, "debugfs -R 'dump /d/long {f}.out' {f}", &open);
    long_files("ext4-1k", 56, "mkfs.ext4 -q -F -b 1024 {f}", &judge, "debugfs -R 'dump /d/long {f}.out' {f}", &open);
    long_files("ext4-bare", 56, "mkfs.ext4 -q -F -b 1024 -O ^has_journal,^metadata_csum {f}", &judge, "debugfs -R 'dump /d/long {f}.out' {f}", &open);
}

/// Free space in single blocks: a file has as many extents as blocks, and what says where they are is several levels deep.
#[test]
fn an_ext4_file_in_thousands_of_pieces() {
    if !tools(&["mkfs.ext4", "e2fsck", "debugfs"]) { return; }
    let f = tmp("pieces");
    for opts in ["-O metadata_csum", "-O ^has_journal,^metadata_csum"] {
        sh(&format!("rm -f {f}; truncate -s 24M {f} && mkfs.ext4 -q -F -b 1024 -N 256 {opts} {f}"));
        let d = disk(&f);
        let mut v = ext::Ext::mount(d.clone(), false).unwrap();
        // Two files that come at once, a block of one and a block of the other.
        let (a, b) = (v.begin("/a", 0).unwrap(), v.begin("/b", 0).unwrap());
        let n = 9000;
        for i in 0..n { v.put(a, &text(i * 1024, 1024)).unwrap(); v.put(b, &pattern(1024, i as u32)).unwrap(); }
        v.finish(a, "/a").unwrap();
        v.finish(b, "/b").unwrap();
        v.remove("/b").unwrap();
        is_long(&mut v, "/a", n * 1024);
        // One that is laid into the gaps, whole; and more at the end of one in pieces.
        v.write("/c", &text(0, 7 << 20), false).unwrap();
        v.write("/a", &text(n * 1024, 5000), true).unwrap();
        is_long(&mut v, "/a", n * 1024 + 5000);
        assert!(v.read("/c").unwrap() == text(0, 7 << 20));
        v.sync().unwrap();
        assert_eq!(v.check().unwrap(), Vec::<String>::new());
        save(&d, &f);
        let (ok, out) = run(&format!("{E2FSCK} {f}"));
        assert!(ok, "{out}");
        sh(&format!("debugfs -R 'dump /a {f}.out' {f}"));
        assert!(std::fs::read(format!("{f}.out")).unwrap() == text(0, n as usize * 1024 + 5000));
        for p in ["/a", "/c"] { v.remove(p).unwrap(); }
        v.sync().unwrap();
        save(&d, &f);
        let (ok, out) = run(&format!("{E2FSCK} {f}"));
        assert!(ok, "{out}");
    }
    for p in [f.clone(), format!("{f}.out")] { let _ = std::fs::remove_file(p); }
}

/// A file of more than 2 GiB on ext4 (with holes, as Linux makes it), added to: the volume says that it has such files.
#[test]
fn an_ext4_file_beyond_2_gib() {
    if !tools(&["mkfs.ext4", "e2fsck", "debugfs"]) { return; }
    let (f, src) = (tmp("beyond"), tmp("beyond-src"));
    sh(&format!("rm -rf {f} {src}; mkdir {src} && truncate -s 2147483000 {src}/big && printf end | dd of={src}/big bs=1 seek=2147482997 conv=notrunc 2>/dev/null; truncate -s 16M {f} && mkfs.ext4 -q -F -d {src} {f}"));
    let d = disk(&f);
    let mut v = ext::Ext::mount(d.clone(), false).unwrap();
    let (id, size) = v.hold("/big").unwrap();
    assert_eq!((size, v.held_read(id, 0, 9).unwrap(), v.held_read(id, 1 << 30, 5).unwrap()), (2_147_483_000, vec![0; 9], vec![0; 5]));
    assert_eq!(v.held_read(id, size - 4, 100).unwrap(), b"\0end");
    v.write("/big", &pattern(20_000, 7), true).unwrap();
    assert_eq!(v.held_read(id, size - 4, 100).unwrap(), b"\0end");
    let (now, long) = v.hold("/big").unwrap();
    assert_eq!((long, v.held_read(now, size - 4, 20_004).unwrap()), (size + 20_000, [b"\0end".to_vec(), pattern(20_000, 7)].concat()));
    v.sync().unwrap();
    assert_eq!(v.check().unwrap(), Vec::<String>::new());
    save(&d, &f);
    let (ok, out) = run(&format!("{E2FSCK} {f}"));
    assert!(ok, "{out}");
    let _ = (std::fs::remove_file(&f), std::fs::remove_dir_all(&src));
}

/// Of a file that is written by nobody here: a long one, in the parts another system laid it out in.
#[test]
fn long_files_that_are_only_read() {
    let size = 27 << 20;
    if tools(&["mkntfs", "ntfscp"]) {
        let (f, src) = (tmp("long-ntfs"), tmp("long-ntfs-src"));
        std::fs::write(&src, text(0, size)).unwrap();
        sh(&format!("truncate -s 48M {f} && mkntfs -q -F {f} >/dev/null 2>&1 && ntfscp -q {f} {src} /long"));
        let mut v = ntfs::Ntfs::mount(disk(&f)).unwrap();
        let ((), took) = most(|| is_long(&mut v, "/long", size as u64));
        assert!(took < 4 << 20, "{took}");
        assert_eq!(v.read("/long").unwrap_err(), FsError::TooLarge);
        assert_eq!(v.begin("/x", 1).unwrap_err(), FsError::Unsupported);
        let _ = (std::fs::remove_file(&f), std::fs::remove_file(&src));
    }
    if tools(&["xorriso"]) {
        let (f, src) = (tmp("long.iso"), tmp("long-iso-src"));
        sh(&format!("rm -rf {src}; mkdir {src}"));
        std::fs::write(format!("{src}/long"), text(0, size)).unwrap();
        sh(&format!("xorriso -as mkisofs -R -o {f} {src} 2>/dev/null"));
        let mut v = iso::Iso::mount(disk(&f)).unwrap();
        let ((), took) = most(|| is_long(&mut v, "/long", size as u64));
        assert!(took < 4 << 20, "{took}");
        let _ = (std::fs::remove_file(&f), std::fs::remove_dir_all(&src));
    }
}

/// Held, each file of the pictures of other systems' disks is what it is when it is read whole.
#[test]
fn held_files_of_other_systems() {
    if !tools(&["gunzip"]) { return; }
    for (name, kind) in [("ntfs", "NTFS"), ("apfs", "APFS"), ("iso9660", "ISO 9660"), ("ext4", "ext4")] {
        let d = disk(&testdata(name));
        let (start, count) = part::scan(&mut d.clone()).first().map_or((0, d.sector_count()), |p| (p.start, p.count));
        let mut v = open_volumes(Partition { disk: d, start, count }, kind, true, &mut Vec::new()).unwrap().remove(0);
        let (mut todo, mut n) = (vec![String::from("/")], 0);
        while let Some(dir) = todo.pop() {
            for e in v.list(&dir).unwrap() {
                let p = format!("{}/{}", dir.trim_end_matches('/'), e.name);
                if e.dir { if e.name != "lost+found" { todo.push(p); } continue; }
                let is = match (v.read(&p), v.hold(&p)) {
                    (Ok(b), Ok((id, size))) => { assert_eq!((size, v.held_read(id, 0, 1 << 20).unwrap()), (b.len() as u64, b.clone()), "{kind} {p}"); v.release(id); true }
                    // In its record.
                    (Ok(b), Err(FsError::Unsupported)) => { assert!(kind == "NTFS" && b.len() < 1000, "{p}"); true }
                    (Err(_), Err(_)) => false,
                    (a, b) => panic!("{kind} {p}: read {:?}, held {b:?}", a.map(|b| b.len())),
                };
                n += is as u32;
            }
        }
        assert!(n > 2, "{kind}: {n} files");
    }
}

/// A floppy with no room for the old and the new of a file: the old one goes first, but only if the new one fits then.
#[test]
fn a_full_fat_disk_keeps_what_it_has() {
    let mut v = fat::Fat::mount(MemDisk(fat::floppy_image("SMALL", 1)), false).unwrap();
    v.write("/a", &text(0, 800_000), false).unwrap();
    assert_eq!(v.write("/a", &text(1, 1_500_000), false), Err(FsError::NoSpace));
    let (id, _) = v.hold("/a").unwrap();
    assert_eq!(v.write("/a", &text(1, 900_000), false), Err(FsError::NoSpace));
    assert!(v.read("/a").unwrap() == text(0, 800_000));
    v.release(id);
    v.write("/a", &text(1, 900_000), false).unwrap();
    assert!(v.read("/a").unwrap() == text(1, 900_000));
    assert_eq!(v.check().unwrap(), Vec::<String>::new());
}

/// Long files from one disk to another, also through a symbolic link, whose own size says nothing of the file's.
#[test]
fn long_files_go_from_disk_to_disk() {
    if !tools(&["mkfs.ext4", "mkfs.exfat"]) { return; }
    let (f, src) = (tmp("disks"), tmp("disks-src"));
    let size = 25 << 20;
    sh(&format!("rm -rf {f} {src}; mkdir {src} && ln -s long {src}/link"));
    std::fs::write(format!("{src}/long"), text(0, size)).unwrap();
    sh(&format!("truncate -s 48M {f} && mkfs.ext4 -q -F -d {src} {f} && truncate -s 64M {f}.x && mkfs.exfat {f}.x >/dev/null"));
    let mut v = Vfs::new(AuraFs::format(aurafs::RamDisk::new(1000), "root", 1, 1).unwrap());
    let from = v.mount(Box::new(ext::Ext::mount(disk(&f), true).unwrap()), "a", true, Access::Everyone);
    let to = v.mount(Box::new(exfat::ExFat::mount(disk(&format!("{f}.x")), false).unwrap()), "b", false, Access::Everyone);
    let k = &Cred::KERNEL;
    for name in ["link", "long"] {
        let ((), took) = most(|| v.copy(k, &format!("/media/{from}/{name}"), &format!("/media/{to}/copy")).unwrap());
        assert!(took < 8 << 20, "{took}");
        let h = v.hold(k, &format!("/media/{to}/copy")).unwrap();
        assert_eq!(h.size, size as u64);
        for off in [0, 11 << 20, size - 3000] { assert!(v.held_read(&h, off as u64, 3000).unwrap() == text(off as u64, 3000)); }
        v.release(h);
        assert_eq!(v.read_first(k, &format!("/media/{from}/{name}"), 1000).unwrap(), (text(0, 1000), size as u64));
        v.remove(k, &format!("/media/{to}/copy")).unwrap();
    }
    let _ = (std::fs::remove_file(&f), std::fs::remove_file(format!("{f}.x")), std::fs::remove_dir_all(&src));
}
