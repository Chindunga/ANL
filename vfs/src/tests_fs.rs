//! Host tests for ext2/3/4, exFAT, NTFS, ISO 9660 and APFS. Images are made
//! by the reference tools (e2fsprogs, exfatprogs, ntfs-3g, xorriso) or come
//! from dfVFS (made by macOS, Windows and Linux); results are judged by
//! independent readers (e2fsck, debugfs, fsck.exfat, dump.exfat, ntfscat,
//! 7-Zip). Each test is skipped when its tools are missing.
use super::*;
extern crate std;
use std::process::Command;
use std::string::String;
use std::vec::Vec;

fn tool(name: &str) -> bool { Command::new("sh").arg("-c").arg(format!("command -v {} >/dev/null", name)).status().map(|s| s.success()).unwrap_or(false) }
pub(crate) fn tools(t: &[&str]) -> bool { t.iter().all(|t| tool(t)) }
/// A place for a file of this run. All are in one folder; what earlier runs left there goes at the first call.
pub(crate) fn tmp(name: &str) -> String {
    static MINE: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    let mine = MINE.get_or_init(|| {
        let all = std::env::temp_dir().join("aurora-vfs-tests");
        for d in std::fs::read_dir(&all).into_iter().flatten().flatten() {
            let ended = d.file_name().to_str().and_then(|n| n.parse::<u32>().ok()).is_some_and(|pid| std::path::Path::new("/proc/self").exists() && !std::path::Path::new(&format!("/proc/{pid}")).exists());
            if ended { let _ = std::fs::remove_dir_all(d.path()); }
        }
        let mine = all.join(format!("{}", std::process::id()));
        std::fs::create_dir_all(&mine).unwrap();
        String::from(mine.to_str().unwrap())
    });
    format!("{mine}/{name}")
}
pub(crate) fn run(cmd: &str) -> (bool, String) {
    let o = Command::new("sh").arg("-c").arg(cmd).output().unwrap();
    (o.status.success(), format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr)))
}
pub(crate) fn sh(cmd: &str) -> String { let (ok, out) = run(cmd); assert!(ok, "{} failed: {}", cmd, out); out }
fn names(v: &mut dyn Volume, p: &str) -> Vec<String> { let mut n: Vec<String> = v.list(p).unwrap().into_iter().map(|e| e.name).collect(); n.sort(); n }
pub(crate) fn disk(path: &str) -> Shared<MemDisk> { Shared::new(MemDisk(std::fs::read(path).unwrap())) }
pub(crate) fn save(d: &Shared<MemDisk>, path: &str) { std::fs::write(path, &d.0.borrow().0).unwrap(); }
pub(crate) fn pattern(n: usize, k: u32) -> Vec<u8> { (0..n as u32).map(|i| (i.wrapping_mul(k) % 251) as u8).collect() }
pub(crate) fn testdata(name: &str) -> String {
    // Tests run in parallel and several use the same image: give each call its own file,
    // or one test can read another's half-written copy.
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let out = tmp(&format!("{}-{}", name, NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
    sh(&format!("gunzip -c {}/testdata/{}.raw.gz > {}", env!("CARGO_MANIFEST_DIR"), name, out));
    out
}
const PASSWORDS: &[u8] = b"place,user,password\nbank,joesmith,superrich\nalarm system,-,1234\ntreasure chest,-,1111\nuber secret laire,admin,admin\n";
const A_FILE: &[u8] = b"This is a text file.\n\nWe should be able to parse it.\n";

/// The dfVFS images all hold the same files; check them through `kind`.
fn dfvfs(name: &str, kind: &str) -> Vec<Box<dyn Volume>> {
    let p = testdata(name);
    let d = disk(&p);
    let parts = part::scan(&mut d.clone());
    let (start, count) = parts.first().map(|p| (p.start, p.count)).unwrap_or((0, d.sector_count()));
    let mut dev = Partition { disk: d.clone(), start, count };
    assert_eq!(part::identify(&mut dev, 0), kind);
    let mut notes = Vec::new();
    let vols = open_volumes(dev, kind, true, &mut notes).unwrap();
    assert!(!vols.is_empty(), "{:?}", notes);
    vols
}
fn check_dfvfs(v: &mut dyn Volume, upper: bool) {
    let (pw, dir, af, other) = if upper { ("/PASSWORDS.TXT", "/A_DIRECTORY", "/A_DIRECTORY/A_FILE", "/A_DIRECTORY/ANOTHER_FILE") }
        else { ("/passwords.txt", "/a_directory", "/a_directory/a_file", "/a_directory/another_file") };
    assert_eq!(v.read(pw).unwrap(), PASSWORDS);
    assert_eq!(v.read(af).unwrap(), A_FILE);
    assert_eq!(v.read(other).unwrap(), b"This is another file.\n");
    assert_eq!(v.stat(pw).unwrap().size, 116);
    assert!(v.stat(dir).unwrap().dir);
    assert!(v.write("/x", b"x", false).is_err() || !v.read_only());
}

// ---------------------------------------------------------------- ISO 9660

#[test]
fn iso9660_from_dfvfs() {
    if !tools(&["gunzip"]) { return; }
    let mut v = dfvfs("iso9660", "ISO 9660");
    let n = names(&mut *v[0], "/");
    assert!(n.contains(&"PASSWORDS.TXT".into()) || n.contains(&"passwords.txt".into()), "{:?}", n);
    let upper = n.contains(&"PASSWORDS.TXT".into());
    check_dfvfs(&mut *v[0], upper);
    assert!(v[0].read_only());
}

#[test]
fn iso9660_rock_ridge_and_joliet_from_xorriso() {
    if !tools(&["xorriso"]) { return; }
    let src = tmp("isosrc");
    let _ = std::fs::remove_dir_all(&src);
    std::fs::create_dir_all(format!("{}/Deep/Folder Two", src)).unwrap();
    std::fs::write(format!("{}/A rather long name, with Unicode Zürich.txt", src), "hello iso\n").unwrap();
    let big = pattern(300_000, 13);
    std::fs::write(format!("{}/Deep/Folder Two/big.bin", src), &big).unwrap();
    for (flags, name) in [("-J -R", "rr"), ("-J", "joliet"), ("", "plain")] {
        let img = tmp(&format!("{}.iso", name));
        sh(&format!("xorriso -as mkisofs {} -V AURORA_CD -o {} {} 2>/dev/null", flags, img, src));
        let mut dev = MemDisk(std::fs::read(&img).unwrap());
        assert_eq!(part::identify(&mut dev, 0), "ISO 9660");
        let mut v = iso::Iso::mount(dev).unwrap();
        assert_eq!(v.label(), "AURORA_CD");
        if name == "plain" {
            // 8.3 names only: still readable.
            let n = names(&mut v, "/DEEP");
            assert_eq!(n.len(), 1, "{:?}", n);
            let inner = format!("/DEEP/{}", n[0]);
            let f = names(&mut v, &inner);
            assert_eq!(v.read(&format!("{}/{}", inner, f[0])).unwrap(), big);
        } else {
            assert!(names(&mut v, "/").contains(&"A rather long name, with Unicode Zürich.txt".into()), "{}: {:?}", name, names(&mut v, "/"));
            assert_eq!(v.read("/A rather long name, with Unicode Zürich.txt").unwrap(), b"hello iso\n");
            assert_eq!(v.read("/deep/folder two/BIG.bin").unwrap(), big);
            assert_eq!(v.stat("/Deep/Folder Two/big.bin").unwrap().size, big.len() as u64);
        }
        assert_eq!(v.write("/new", b"x", false), Err(FsError::ReadOnly));
        let _ = std::fs::remove_file(&img);
    }
}

// ---------------------------------------------------------------- ext2/3/4

/// Judges an ext volume, whatever this machine's clock is.
pub(crate) const E2FSCK: &str = "printf '[options]\nbroken_system_clock=1\n' > /tmp/aurora-e2fsck.conf; E2FSCK_CONFIG=/tmp/aurora-e2fsck.conf e2fsck -fn";
pub(crate) fn ext_seed(tag: &str) -> String {
    let src = tmp(&format!("extsrc-{}", tag));
    let _ = std::fs::remove_dir_all(&src);
    std::fs::create_dir_all(format!("{}/Photos/2026", src)).unwrap();
    std::fs::create_dir_all(format!("{}/many", src)).unwrap();
    std::fs::write(format!("{}/hello.txt", src), "hello from mkfs\n").unwrap();
    std::fs::write(format!("{}/tiny", src), "ab").unwrap();
    std::fs::write(format!("{}/Photos/2026/big.bin", src), pattern(200_000, 7)).unwrap();
    // Enough names to make mkfs build an indexed (htree) folder.
    for i in 0..400 { std::fs::write(format!("{}/many/file with a long name number {:04}.txt", src, i), format!("{}\n", i)).unwrap(); }
    std::os::unix::fs::symlink("hello.txt", format!("{}/link", src)).unwrap();
    src
}

fn ext_exercise(kind: &str, opts: &str) {
    let src = ext_seed(&format!("{}{}", kind, opts.len()));
    let img = tmp(&format!("{}-{}.img", kind, opts.len()));
    let _ = std::fs::remove_file(&img);
    sh(&format!("truncate -s 64M {i} && mkfs.{k} -q -F {o} -L AuroraExt -d {s} {i}", i = img, k = kind, o = opts, s = src));
    let d = disk(&img);
    let mut dev = d.clone();
    assert_eq!(part::identify(&mut dev, 0), kind);
    let mut v = ext::Ext::mount(d.clone(), false).unwrap();
    assert_eq!(v.label(), "AuroraExt");
    assert_eq!(v.read("/hello.txt").unwrap(), b"hello from mkfs\n");
    assert_eq!(v.read("/tiny").unwrap(), b"ab");
    assert_eq!(v.read("/link").unwrap(), b"hello from mkfs\n");
    assert_eq!(v.read("/Photos/2026/big.bin").unwrap(), pattern(200_000, 7));
    assert_eq!(names(&mut v, "/many").len(), 400);
    assert_eq!(v.read("/many/file with a long name number 0399.txt").unwrap(), b"399\n");
    if kind != "ext4" {
        // ext2/ext3 (block maps) are read-only.
        assert!(v.read_only(), "{}", kind);
        assert!(!v.read_only_reason().is_empty());
        return;
    }
    assert!(!v.read_only(), "{}", v.read_only_reason());
    v.set_clock(1_795_000_000, 0);
    // Writes: new files, append, folders, a name in the indexed folder,
    // rename across folders, a folder move, delete, and a fragmented file
    // that needs more than four extents.
    v.write("/notes.md", b"# Notes\n", false).unwrap();
    v.write("/notes.md", b"more\n", true).unwrap();
    v.make_dir("/Aurora Projects").unwrap();
    v.write("/Aurora Projects/unicode Zürich 東京.txt", "ok\n".as_bytes(), false).unwrap();
    v.write("/many/added by aurora.txt", b"added\n", false).unwrap();
    v.rename("/notes.md", "/Aurora Projects/Notes.md").unwrap();
    v.rename("/Photos/2026", "/Aurora Projects/2026").unwrap();
    assert_eq!(v.rename("/Aurora Projects", "/Aurora Projects/2026/x"), Err(FsError::Busy));
    for i in 0..60 { v.write(&format!("/Aurora Projects/frag{:02}", i), &pattern(9000, i + 1), false).unwrap(); }
    for i in (0..60).step_by(2) { v.remove(&format!("/Aurora Projects/frag{:02}", i)).unwrap(); }
    let big = pattern(400_000, 31);
    v.write("/Aurora Projects/fragmented.bin", &big, false).unwrap();
    v.write("/replace.txt", &pattern(50_000, 3), false).unwrap();
    v.write("/replace.txt", b"short now\n", false).unwrap();
    v.remove("/tiny").unwrap();
    assert_eq!(v.remove("/Aurora Projects"), Err(FsError::NotEmpty));
    assert_eq!(v.read("/Aurora Projects/fragmented.bin").unwrap(), big);
    assert!(v.verify().unwrap().is_empty(), "{:?}", v.verify().unwrap());
    v.sync().unwrap();
    save(&d, &img);

    // Independent checks: e2fsck finds nothing, debugfs reads our files.
    let (ok, out) = run(&format!("e2fsck -fn {}", img));
    assert!(ok, "e2fsck: {}", out);
    let cat = |p: &str| sh(&format!("debugfs -R 'cat \"{}\"' {} 2>/dev/null", p, img));
    assert_eq!(cat("/Aurora Projects/Notes.md"), "# Notes\nmore\n");
    assert_eq!(cat("/Aurora Projects/unicode Zürich 東京.txt"), "ok\n");
    assert_eq!(cat("/many/added by aurora.txt"), "added\n");
    assert_eq!(cat("/replace.txt"), "short now\n");
    let out = format!("{}.out", img);
    sh(&format!("debugfs -R 'dump \"/Aurora Projects/fragmented.bin\" {}' {} 2>/dev/null", out, img));
    assert_eq!(std::fs::read(&out).unwrap(), big);
    sh(&format!("debugfs -R 'dump \"/Aurora Projects/2026/big.bin\" {}' {} 2>/dev/null", out, img));
    assert_eq!(std::fs::read(&out).unwrap(), pattern(200_000, 7));
    assert!(!sh(&format!("debugfs -R 'ls -l /' {} 2>/dev/null", img)).contains("tiny"));
    // And Aurora reads its own result again from scratch.
    let mut v = ext::Ext::mount(disk(&img), true).unwrap();
    assert_eq!(names(&mut v, "/many").len(), 401);
    assert_eq!(v.read("/Aurora Projects/frag59").unwrap(), pattern(9000, 60));
    let _ = std::fs::remove_file(&img);
}

/// Linux keeps the counts of what is free in memory, so after a cut those on the disk are old. Aurora counts for itself.
#[test]
fn old_counts_on_an_ext4_volume_are_put_right() {
    if !tools(&["mkfs.ext4", "e2fsck", "debugfs"]) { return; }
    // Newer versions of mkfs keep a file for orphans and the checksum's start in the superblock: as they are now, and before.
    for (features, files) in [("^orphan_file,^metadata_csum_seed", 31), ("orphan_file,metadata_csum_seed", 32)] { old_counts(features, files); }
}
fn old_counts(features: &str, files: u32) {
    let img = tmp(&format!("counts{files}.img"));
    sh(&format!("rm -f {img}; truncate -s 32M {img} && mkfs.ext4 -q -F -O {features} {img}"));
    let right = ext::Ext::mount(disk(&img), true).unwrap().capacity();
    sh(&format!("printf 'ssv free_blocks_count 5\nssv free_inodes_count 3\n' | debugfs -w {img} 2>/dev/null"));
    for ro in [true, false] {
        let d = disk(&img);
        let mut v = ext::Ext::mount(d.clone(), ro).unwrap();
        assert_eq!((v.capacity(), v.verify().unwrap()), (right, Vec::new()), "read-only {ro}");
        if ro { continue; }
        for i in 0..20 { v.write(&format!("/{i}"), &pattern(30_000, i), false).unwrap(); }
        assert!(v.verify().unwrap().is_empty());
        v.sync().unwrap();
        save(&d, &img);
    }
    let (ok, out) = run(&format!("e2fsck -fn {img}"));
    assert!(ok && out.contains(&format!(" {files}/")), "e2fsck: {out}");
    let _ = std::fs::remove_file(&img);
}

/// A volume fresh from `mkfs`: most groups have no bitmaps yet, only a mark that says so. All of it can be filled, with
/// more files than the first group has room for.
#[test]
fn a_fresh_ext4_volume_can_be_filled() {
    if !tools(&["mkfs.ext4", "e2fsck", "dumpe2fs"]) { return; }
    let img = tmp("fresh.img");
    sh(&format!("rm -f {img}; truncate -s 96M {img} && mkfs.ext4 -q -F -b 1024 -N 24000 {img}"));
    let unset = |img: &str| sh(&format!("dumpe2fs {img} 2>/dev/null | grep -c BLOCK_UNINIT")).trim().parse::<u32>().unwrap();
    assert!(unset(&img) > 2, "{} groups without bitmaps", unset(&img));
    let d = disk(&img);
    let mut v = ext::Ext::mount(d.clone(), false).unwrap();
    let (_, free) = v.capacity();
    for i in 0..2500 { if i % 500 == 0 { v.make_dir(&format!("/d{}", i / 500)).unwrap(); } v.write(&format!("/d{}/{i}", i / 500), &[i as u8; 10], false).unwrap(); }
    let part = pattern(4_000_000, 9);
    let mut n = 0;
    while v.write(&format!("/big{n}"), &part, false).is_ok() { n += 1; }
    assert!(n as u64 * part.len() as u64 > free / 10 * 8, "{n} files of 4 MB in {free} bytes");
    assert!(v.verify().unwrap().is_empty(), "{:?}", v.verify().unwrap());
    for i in 0..n { assert!(v.read(&format!("/big{i}")).unwrap() == part); }
    v.sync().unwrap();
    save(&d, &img);
    let (ok, out) = run(&format!("e2fsck -fn {img}"));
    assert!(ok, "e2fsck: {out}");
    let _ = std::fs::remove_file(&img);
}

#[test]
fn ext4_written_by_aurora_passes_e2fsck() { if !tools(&["mkfs.ext4", "e2fsck", "debugfs"]) { return; } ext_exercise("ext4", ""); }
#[test]
fn ext4_small_blocks_no_csum_passes_e2fsck() { if !tools(&["mkfs.ext4", "e2fsck", "debugfs"]) { return; } ext_exercise("ext4", "-b 1024 -O ^metadata_csum,^orphan_file"); }
#[test]
fn ext2_and_ext3_are_read() { if !tools(&["mkfs.ext2", "mkfs.ext3"]) { return; } ext_exercise("ext2", ""); ext_exercise("ext3", ""); }
#[test]
fn ext4_from_dfvfs() { if !tools(&["gunzip"]) { return; } let mut v = dfvfs("ext4", "ext4"); check_dfvfs(&mut *v[0], false); assert_eq!(v[0].read("/a_link").unwrap(), b"This is another file.\n"); }

// ------------------------------------------------------------------- exFAT

#[test]
fn exfat_written_by_aurora_passes_fsck() {
    if !tools(&["mkfs.exfat", "fsck.exfat"]) { return; }
    let img = tmp("exfat.img");
    let _ = std::fs::remove_file(&img);
    sh(&format!("truncate -s 48M {i} && mkfs.exfat -L AuroraX {i} >/dev/null", i = img));
    let d = disk(&img);
    assert_eq!(part::identify(&mut d.clone(), 0), "exFAT");
    let mut v = exfat::ExFat::mount(d.clone(), false).unwrap();
    assert_eq!(v.label(), "AuroraX");
    v.set_clock(1_795_000_000, 0);
    v.write("/notes.md", b"# Notes\n", false).unwrap();
    v.write("/notes.md", b"more\n", true).unwrap();
    v.make_dir("/Aurora Projects").unwrap();
    v.make_dir("/Aurora Projects/Deep").unwrap();
    v.write("/Aurora Projects/A rather long name, Zürich 東京.txt", "unicode ok\n".as_bytes(), false).unwrap();
    let big = pattern(1_000_000, 17);
    v.write("/Aurora Projects/Deep/big.bin", &big, false).unwrap();
    for i in 0..300 { v.write(&format!("/Aurora Projects/many files with long names {:03}.txt", i), format!("{}\n", i).as_bytes(), false).unwrap(); }
    // Fragment free space, then grow a file into it (becomes a FAT chain).
    for i in 0..20 { v.write(&format!("/f{:02}", i), &pattern(40_000, i + 2), false).unwrap(); }
    for i in (0..20).step_by(2) { v.remove(&format!("/f{:02}", i)).unwrap(); }
    v.write("/f01", &pattern(300_000, 5), true).unwrap();
    v.rename("/notes.md", "/Aurora Projects/Notes.md").unwrap();
    v.rename("/Aurora Projects/Deep", "/Deep moved").unwrap();
    assert_eq!(v.rename("/Deep moved", "/Deep moved/x"), Err(FsError::Busy));
    assert_eq!(v.write("/bad:name", b"", false), Err(FsError::InvalidName));
    assert_eq!(v.read("/aurora projects/notes.MD").unwrap(), b"# Notes\nmore\n");
    // An entry says whose clock its time is by, so it stays the same moment elsewhere.
    for (i, zone) in [330, -210, 765, 840, -720, 7].into_iter().enumerate() {
        v.set_clock(1_795_000_000, zone);
        v.write("/zone.txt", b"x", false).unwrap();
        let at = v.stat("/zone.txt").unwrap().mtime;
        v.set_clock(1_795_100_000, -60 * i as i32);
        assert_eq!((at, v.stat("/zone.txt").unwrap().mtime), (1_795_000_000, 1_795_000_000), "{zone}");
    }
    assert!(v.verify().unwrap().is_empty(), "{:?}", v.verify().unwrap());
    v.sync().unwrap();
    save(&d, &img);
    let (ok, out) = run(&format!("fsck.exfat -n {}", img));
    assert!(ok, "fsck.exfat: {}", out);
    // exfatprogs before 1.2.3 has a dump.exfat that only shows the boot sector; fsck above still checks the tree.
    if run("dump.exfat --help 2>&1").1.contains("-s") {
        let dump = sh(&format!("dump.exfat -r -s / {} 2>&1", img));
        assert!(dump.contains("Notes.md") && dump.contains("big.bin") && dump.contains("many files with long names 299.txt"), "{}", &dump[..dump.len().min(3000)]);
    }
    let mut v = exfat::ExFat::mount(disk(&img), true).unwrap();
    assert_eq!(v.read("/Deep moved/big.bin").unwrap(), big);
    let mut f01 = pattern(40_000, 3); f01.extend(pattern(300_000, 5));
    assert_eq!(v.read("/f01").unwrap(), f01);
    assert_eq!(names(&mut v, "/Aurora Projects").len(), 302);
    assert_eq!(v.read("/Aurora Projects/A rather long name, Zürich 東京.txt").unwrap(), "unicode ok\n".as_bytes());
    let _ = std::fs::remove_file(&img);
}

// -------------------------------------------------------------------- NTFS

#[test]
fn ntfs_from_dfvfs() { if !tools(&["gunzip"]) { return; } let mut v = dfvfs("ntfs", "NTFS"); check_dfvfs(&mut *v[0], false); assert!(v[0].read_only()); }

#[test]
fn ntfs_made_by_ntfs3g_is_read() {
    if !tools(&["mkntfs", "ntfscp", "ntfscat", "gunzip"]) { return; }
    // Start from the dfVFS image (it has a folder) and let ntfs-3g add many
    // files, so the folder index spills into $INDEX_ALLOCATION, plus a large
    // non-resident file.
    let img = testdata("ntfs");
    let src = tmp("ntfssrc");
    std::fs::write(&src, b"small\n").unwrap();
    let big = pattern(600_000, 11);
    std::fs::write(tmp("ntfsbig"), &big).unwrap();
    sh(&format!("ntfscp -q {} {} /a_directory/big.bin", img, tmp("ntfsbig")));
    for i in 0..80 { sh(&format!("ntfscp -q {} {} '/a_directory/long file name number {:03}.txt'", img, src, i)); }
    let mut v = ntfs::Ntfs::mount(disk(&img)).unwrap();
    let n = names(&mut v, "/a_directory");
    assert_eq!(n.len(), 83, "{:?}", n);
    assert_eq!(v.read("/a_directory/big.bin").unwrap(), big);
    assert_eq!(v.read("/A_DIRECTORY/long file name number 079.txt").unwrap(), b"small\n");
    assert_eq!(sh(&format!("ntfscat {} /a_directory/a_file", img)).as_bytes(), v.read("/a_directory/a_file").unwrap());
    assert!(!names(&mut v, "/").iter().any(|n| n.starts_with('$')));
    let (total, free) = v.capacity();
    assert!(total > 0 && free > 0 && free < total);
}

// -------------------------------------------------------------------- APFS

#[test]
fn apfs_from_dfvfs() {
    if !tools(&["gunzip"]) { return; }
    let mut v = dfvfs("apfs", "APFS");
    check_dfvfs(&mut *v[0], false);
    assert_eq!(v[0].read("/a_link").unwrap(), b"This is another file.\n");
    let n = names(&mut *v[0], "/a_directory");
    assert!(n.contains(&"a_file".into()) && n.contains(&"another_file".into()), "{:?}", n);
    assert!(v[0].read_only());
    // 7-Zip, an independent reader, agrees.
    if tool("7z") {
        let p = testdata("apfs");
        let out = tmp("apfs7z");
        sh(&format!("7z x -y -o{} {} >/dev/null", out, p));
        assert_eq!(std::fs::read(format!("{}/passwords.txt", out)).unwrap(), v[0].read("/passwords.txt").unwrap());
    }
}

#[test]
fn apfs_empty_container_from_mkapfs() {
    if !tools(&["mkapfs"]) { return; }
    let img = tmp("apfs.img");
    let _ = std::fs::remove_file(&img);
    sh(&format!("truncate -s 64M {i} && mkapfs -L AuroraMac {i} >/dev/null 2>&1", i = img));
    let mut dev = MemDisk(std::fs::read(&img).unwrap());
    assert_eq!(part::identify(&mut dev, 0), "APFS");
    let (mut vols, skipped) = apfs::open(Shared::new(dev)).unwrap();
    assert!(skipped.is_empty());
    assert_eq!(vols.len(), 1);
    assert_eq!(vols[0].label(), "AuroraMac");
    assert!(vols[0].list("/").unwrap().is_empty());
}

// --------------------------------------------------------- the layer, again

#[test]
fn folders_move_between_volumes() {
    let mut root = AuraFs::format(aurafs::RamDisk::new(4096), "Aurora Disk", 1, 1).unwrap();
    root.provision_dir("/etc", ADMIN_UID, Sphere::System).unwrap();
    root.provision_dir("/etc/aura", ADMIN_UID, Sphere::System).unwrap();
    root.provision_dir("/home", ADMIN_UID, Sphere::System).unwrap();
    root.provision_dir("/home/alice", 1000, Sphere::Private).unwrap();
    let alice = Cred { uid: 1000, admin: false };
    let admin = Cred { uid: 0, admin: true };
    let mut v = Vfs::new(root);
    let name = v.mount(Box::new(fat::Fat::mount(MemDisk(fat::floppy_image("STICK", 7)), false).unwrap()), "usb0", false, Access::Admin);
    v.set_access(&admin, &name, Access::User(1000)).unwrap();
    v.make_dir(&alice, "/home/alice/Trip").unwrap();
    v.make_dir(&alice, "/home/alice/Trip/Day 1").unwrap();
    v.write_file(&alice, "/home/alice/Trip/notes.txt", b"notes", false).unwrap();
    v.write_file(&alice, "/home/alice/Trip/Day 1/photo.raw", &pattern(20_000, 9), false).unwrap();
    let m = format!("/media/{}", name);
    v.rename(&alice, "/home/alice/Trip", &format!("{}/Trip", m)).unwrap();
    assert!(!v.exists(&alice, "/home/alice/Trip"));
    assert_eq!(v.read_file(&alice, &format!("{}/Trip/Day 1/photo.raw", m)).unwrap(), pattern(20_000, 9));
    // And back again.
    v.rename(&alice, &format!("{}/Trip", m), "/home/alice/Trip back").unwrap();
    assert_eq!(v.read_file(&alice, "/home/alice/Trip back/notes.txt").unwrap(), b"notes");
    assert_eq!(v.stat(&alice, "/home/alice/Trip back/Day 1").unwrap().owner, 1000);
    assert!(v.list(&alice, &m).unwrap().is_empty());
}

// ------------------------------------------------------ checks of read-only formats

/// Opens `img` as `kind` from memory (whole disk or first partition).
fn open_mem(bytes: Vec<u8>, kind: &str) -> Vec<Box<dyn Volume>> {
    let d = Shared::new(MemDisk(bytes));
    let parts = part::scan(&mut d.clone());
    let (start, count) = parts.first().map(|p| (p.start, p.count)).unwrap_or((0, d.sector_count()));
    let mut notes = Vec::new();
    open_volumes(Partition { disk: d, start, count }, kind, true, &mut notes).unwrap()
}
/// The first offset of `needle` inside a `unit`-aligned block that starts with `magic` at `at`.
fn find_in(img: &[u8], needle: &[u8], unit: usize, at: usize, magic: &[u8]) -> Option<usize> {
    let mut from = 0;
    while let Some(i) = img[from..].windows(needle.len()).position(|w| w == needle).map(|i| i + from) {
        let b = i / unit * unit;
        if &img[b + at..b + at + magic.len()] == magic { return Some(i); }
        from = i + 1;
    }
    None
}
fn utf16(s: &str) -> Vec<u8> { s.encode_utf16().flat_map(|c| c.to_le_bytes()).collect() }

/// Who asks for a file asks how long it is first, and is told how long the link to it is.
#[test]
fn a_link_to_a_file_that_is_too_long_is_refused() {
    if !tools(&["mkfs.ext4"]) { return; }
    let (src, img) = (tmp("longsrc"), tmp("long.img"));
    sh(&format!("rm -rf {src} {img}; mkdir {src}; echo hello > {src}/short; truncate -s 3G {src}/long; ln -s long {src}/to-long; ln -s short {src}/to-short; truncate -s 16M {img}; mkfs.ext4 -q -F -d {src} {img}"));
    let mut v = ext::Ext::mount(disk(&img), true).unwrap();
    assert!(v.stat("/to-long").unwrap().size < 10);
    assert_eq!((v.read("/to-long"), v.read("/to-short")), (Err(FsError::TooLarge), Ok(b"hello\n".to_vec())));
    sh(&format!("rm -rf {src} {img}"));
}

#[test]
fn ntfs_check_finds_a_damaged_record() {
    if !tools(&["gunzip"]) { return; }
    let img = std::fs::read(testdata("ntfs")).unwrap();
    assert_eq!(open_mem(img.clone(), "NTFS")[0].check().unwrap(), Vec::<String>::new(), "the original is clean");
    let mut bad = img.clone();
    let i = find_in(&bad, &utf16("another_file"), 1024, 0, b"FILE").expect("record of another_file");
    let rec = i / 1024 * 1024;
    bad[rec + 510] ^= 0xFF; // the update sequence check of its first sector
    let p = open_mem(bad, "NTFS")[0].check().unwrap();
    assert!(p.iter().any(|l| l.contains("another_file") && l.contains("unreadable")), "{:?}", p);
}

#[test]
fn apfs_corruption_is_rejected_or_reported() {
    if !tools(&["gunzip"]) { return; }
    let img = std::fs::read(testdata("apfs")).unwrap();
    assert_eq!(open_mem(img.clone(), "APFS")[0].check().unwrap(), Vec::<String>::new(), "the original is clean");
    let mut bad = img;
    let i = bad.windows(12).position(|w| w == b"another_file").expect("folder entry");
    bad[i] = b'A';

    // If the damaged record is on the object-map path, APFS can reject the container
    // during mount. If mount succeeds, the read-only checker must report the bad node.
    let d = Shared::new(MemDisk(bad));
    let parts = part::scan(&mut d.clone());
    let (start, count) = parts.first().map(|p| (p.start, p.count)).unwrap_or((0, d.sector_count()));
    let mut notes = Vec::new();
    match open_volumes(Partition { disk: d, start, count }, "APFS", true, &mut notes) {
        Ok(mut volumes) => {
            let p = volumes[0].check().unwrap();
            assert!(p.iter().any(|l| l.contains("bad checksum")), "{:?}", p);
        }
        Err(FsError::Io | FsError::Corrupt) => {},
        Err(e) => panic!("unexpected APFS mount error for corrupted metadata: {:?}", e),
    }
}

#[test]
fn iso9660_check_finds_a_cut_off_image() {
    if !tools(&["gunzip"]) { return; }
    let img = std::fs::read(testdata("iso9660")).unwrap();
    assert_eq!(open_mem(img.clone(), "ISO 9660")[0].check().unwrap(), Vec::<String>::new(), "the original is clean");
    let cut = img[..img.len() - 8 * 2048].to_vec();
    let p = open_mem(cut, "ISO 9660")[0].check().unwrap();
    assert!(p.iter().any(|l| l.contains("cut-off")), "{:?}", p);
}

/// Sizes on a disk are the disk's word. Memory is not reserved for more than the disk can hold: `MemDisk` would
/// refuse the read as well, but only after the buffer for it was made (a 48 KiB image asked for 3.5 GB).
#[test]
fn a_size_from_the_disk_is_checked_before_memory_is_reserved() {
    let mut d = MemDisk(vec![0; 4096]);
    assert_eq!(crate::util::read_at(&mut d, 0, 4096).unwrap().len(), 4096);
    assert_eq!(crate::util::read_at(&mut d, 4095, 1).unwrap().len(), 1);
    // usize::MAX would end the test in the allocator, not with an error.
    for (off, len) in [(0, 4097), (4096, 1), (1, usize::MAX), (0, usize::MAX), (u64::MAX, 1), (u64::MAX - 5, 1 << 40)] {
        assert!(matches!(crate::util::read_at(&mut d, off, len), Err(FsError::Io)), "{} {}", off, len);
    }
    assert_eq!(crate::util::held(&d, 4096).unwrap(), 4096);
    assert!(crate::util::held(&d, 4097).is_err() && crate::util::held(&d, u64::MAX).is_err());
}

/// The root folder of an ISO 9660 image says it is almost 4 GiB long.
#[test]
fn iso9660_refuses_a_folder_larger_than_the_disk() {
    if !tools(&["gunzip"]) { return; }
    let mut img = std::fs::read(testdata("iso9660")).unwrap();
    // Primary (16) and any Joliet descriptor: the root record is at 156 and its length at 10 in it.
    for b in 16..20 {
        let at = b * 2048;
        if &img[at + 1..at + 6] == b"CD001" && matches!(img[at], 1 | 2) { img[at + 166..at + 170].copy_from_slice(&0xFFFF_F000u32.to_le_bytes()); }
    }
    assert!(open_mem(img, "ISO 9660")[0].list("/").is_err());
}
