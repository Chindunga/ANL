//! Host tests. FAT images are made by dosfstools (`mkfs.fat`) and filled by
//! mtools, read and changed by Aurora's driver, then checked again by
//! `fsck.fat` and mtools, so the driver is judged by independent tools.
use super::*;
extern crate std;
use crate::fat::Fat;
use std::process::Command;
use std::string::String;
use std::vec::Vec;

fn tool(name: &str) -> bool { Command::new("sh").arg("-c").arg(format!("command -v {} >/dev/null", name)).status().map(|s| s.success()).unwrap_or(false) }
pub(crate) fn have_tools() -> bool { ["mkfs.fat", "mcopy", "mmd", "fsck.fat", "mtype", "sfdisk"].iter().all(|t| tool(t)) }

fn tmp(name: &str) -> String { format!("{}/aurora-vfs-{}-{}", std::env::temp_dir().display(), std::process::id(), name) }

fn sh(cmd: &str) -> String {
    let o = Command::new("sh").arg("-c").arg(cmd).env("MTOOLS_SKIP_CHECK", "1").output().unwrap();
    assert!(o.status.success(), "{} failed: {}{}", cmd, String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    String::from_utf8_lossy(&o.stdout).into_owned()
}

/// Makes a FAT image with mkfs.fat (`bits` = 12, 16 or 32) and seeds it.
pub(crate) fn image(name: &str, mib: u32, bits: u32) -> String {
    let p = tmp(name);
    let _ = std::fs::remove_file(&p);
    sh(&format!("truncate -s {}M {} && mkfs.fat -F {} -n TESTVOL {} >/dev/null", mib, p, bits, p));
    // Scratch files are named after the image: the tests run in parallel threads of one process, so a shared
    // name let one test rewrite another's seed while mtools was copying it.
    let seed = format!("{}.seed.txt", p);
    std::fs::write(&seed, b"hello from mtools\n").unwrap();
    sh(&format!("mmd -i {p} ::/Photos && mcopy -i {p} {s} ::/README.TXT && mcopy -i {p} {s} '::/Photos/Holiday in Harare 2026.txt'", p = p, s = seed));
    let _ = std::fs::remove_file(&seed);
    p
}

fn exercise(path: &str) {
    let bytes = std::fs::read(path).unwrap();
    let mut fs = Fat::mount(MemDisk(bytes), false).unwrap();
    assert_eq!(fs.label(), "TESTVOL");
    let root: Vec<String> = fs.list("/").unwrap().into_iter().map(|e| e.name).collect();
    assert!(root.contains(&"README.TXT".into()) && root.contains(&"Photos".into()), "{:?}", root);
    // Long names written by mtools are read back exactly; lookups ignore case.
    assert_eq!(fs.read("/photos/holiday in harare 2026.txt").unwrap(), b"hello from mtools\n");
    assert_eq!(fs.list("/Photos").unwrap()[0].name, "Holiday in Harare 2026.txt");
    // Write, append, a multi-cluster file, a folder, rename across folders, delete.
    fs.set_clock(1_795_000_000, 0);
    fs.write("/notes.md", b"# Notes\n", false).unwrap();
    fs.write("/notes.md", b"more\n", true).unwrap();
    assert_eq!(fs.read("/notes.md").unwrap(), b"# Notes\nmore\n");
    let big: Vec<u8> = (0..70_000u32).map(|i| (i * 7 % 251) as u8).collect();
    fs.write("/Photos/big.bin", &big, false).unwrap();
    assert_eq!(fs.read("/Photos/big.bin").unwrap(), big);
    fs.make_dir("/Aurora Projects").unwrap();
    fs.write("/Aurora Projects/a rather long file name.txt", "unicode ok: Zürich, 東京\n".as_bytes(), false).unwrap();
    fs.rename("/notes.md", "/Aurora Projects/Notes.md").unwrap();
    fs.make_dir("/Aurora Projects/Old").unwrap();
    fs.rename("/Aurora Projects/Old", "/Photos/Old").unwrap();
    assert_eq!(fs.rename("/Photos", "/Photos/Old/Inside"), Err(FsError::Busy));
    fs.write("/delete-me.txt", b"x", false).unwrap();
    fs.remove("/delete-me.txt").unwrap();
    assert_eq!(fs.remove("/Photos"), Err(FsError::NotEmpty));
    assert_eq!(fs.write("/bad:name", b"", false), Err(FsError::InvalidName));
    // Many entries force the folder to grow past one cluster.
    for i in 0..40 { fs.write(&format!("/Photos/Old/picture number {:02}.txt", i), b"p", false).unwrap(); }
    // Case-only rename of the same entry.
    fs.rename("/README.TXT", "/readme.txt").unwrap();
    assert!(fs.verify().unwrap().is_empty(), "{:?}", fs.verify().unwrap());
    fs.sync().unwrap();
    std::fs::write(path, fs.into_device().0).unwrap();

    // Independent checks.
    sh(&format!("fsck.fat -n {} >/dev/null", path));
    assert_eq!(sh(&format!("mtype -i {} '::/Aurora Projects/Notes.md'", path)), "# Notes\nmore\n");
    assert_eq!(sh(&format!("mtype -i {} '::/Aurora Projects/a rather long file name.txt'", path)), "unicode ok: Zürich, 東京\n");
    let dir = sh(&format!("mdir -i {} -b ::/Photos/Old", path));
    assert_eq!(dir.lines().count(), 40, "{}", dir);
    let out = format!("{}.big.out", path);
    sh(&format!("mcopy -n -i {} ::/Photos/big.bin {}", path, out));
    assert_eq!(std::fs::read(&out).unwrap(), big);
    let _ = std::fs::remove_file(&out);
    assert!(sh(&format!("mdir -i {} -b ::/", path)).contains("readme.txt"));
    let _ = std::fs::remove_file(path);
}

#[test]
fn fat12_with_mtools_and_fsck() { if !have_tools() { return; } exercise(&image("f12.img", 2, 12)); }
#[test]
fn fat16_with_mtools_and_fsck() { if !have_tools() { return; } exercise(&image("f16.img", 32, 16)); }
#[test]
fn fat32_with_mtools_and_fsck() { if !have_tools() { return; } exercise(&image("f32.img", 40, 32)); }

#[test]
fn partitions_mbr_and_gpt() {
    if !have_tools() { return; }
    for (label, table) in [("mbr", "dos"), ("gpt", "gpt")] {
        let p = tmp(&format!("{}.img", label));
        let _ = std::fs::remove_file(&p);
        let ty = if table == "gpt" { "EBD0A0A2-B9E5-4433-87C0-68B6B72699C7" } else { "c" };
        sh(&format!("truncate -s 48M {p} && printf 'label: {t}\\nstart=2048, size=40960, type={ty}\\nstart=43008, type={ty}\\n' | sfdisk -q {p}", p = p, t = table, ty = ty));
        let mut d = MemDisk(std::fs::read(&p).unwrap());
        let parts = part::scan(&mut d);
        assert_eq!(parts.len(), 2, "{:?}", parts);
        assert_eq!((parts[0].start, parts[0].count, parts[0].table), (2048, 40960, label));
        // Format the second partition as FAT16 inside the image and mount it.
        sh(&format!("mkfs.fat -F 16 -n SECOND --offset 43008 {} {} >/dev/null", p, parts[1].count / 2));
        let mut d = MemDisk(std::fs::read(&p).unwrap());
        assert_eq!(part::identify(&mut d, 43008), "FAT16");
        assert_eq!(part::identify(&mut d, 2048), "blank");
        let pp = Partition { disk: d, start: parts[1].start, count: parts[1].count };
        let fs = Fat::mount(pp, true).unwrap();
        assert_eq!(fs.label(), "SECOND");
        let _ = std::fs::remove_file(&p);
    }
}

#[test]
fn whole_disk_fat_and_other_file_systems_are_named() {
    if !have_tools() { return; }
    let p = image("whole.img", 4, 12);
    let mut d = MemDisk(std::fs::read(&p).unwrap());
    let parts = part::scan(&mut d);
    assert_eq!(parts.len(), 1);
    assert_eq!(parts[0].table, "whole disk");
    assert_eq!(part::identify(&mut d, 0), "FAT12");
    let _ = std::fs::remove_file(&p);
    // An ext4 superblock magic is recognised (not mounted).
    let mut b = std::vec![0u8; 1 << 20];
    b[1024 + 56] = 0x53; b[1024 + 57] = 0xEF; b[1024 + 96] = 0x40;
    assert_eq!(part::identify(&mut MemDisk(b), 0), "ext4");
}

// ---- the layer: one tree, isolation per mount

const ALICE: Cred = Cred { uid: 1000, admin: false };
const BOB: Cred = Cred { uid: 1001, admin: false };
const ADMIN: Cred = Cred { uid: 0, admin: true };

fn vfs_with_stick() -> Vfs<aurafs::RamDisk> {
    let mut root = AuraFs::format(aurafs::RamDisk::new(2048), "Aurora Disk", 1, 1).unwrap();
    root.provision_dir("/etc", ADMIN_UID, Sphere::System).unwrap();
    root.provision_dir("/etc/aura", ADMIN_UID, Sphere::System).unwrap();
    root.provision_dir("/home", ADMIN_UID, Sphere::System).unwrap();
    root.provision_dir("/home/alice", 1000, Sphere::Private).unwrap();
    root.provision_file("/home/alice/diary.txt", 1000, Sphere::Private, NodeKind::File, b"secret").unwrap();
    let mut v = Vfs::new(root);
    let img = fat_in_memory();
    let name = v.mount(Box::new(Fat::mount(MemDisk(img), false).unwrap()), "usb0", false, Access::Admin);
    assert_eq!(name, "stick");
    v
}

fn fat_in_memory() -> Vec<u8> { fat::floppy_image("STICK", 0x1234_5678) }

#[test]
fn media_follows_access_rules() {
    let mut v = vfs_with_stick();
    // New disks are admin-only: invisible to users, in listings and walks.
    assert!(v.list(&ALICE, "/media").unwrap().is_empty());
    assert_eq!(v.list(&ALICE, "/media/stick").err(), Some(FsError::NotFound));
    assert_eq!(v.write_file(&ALICE, "/media/stick/x.txt", b"x", false), Err(FsError::NotFound));
    v.write_file(&ADMIN, "/media/stick/plan.txt", b"admin plan", false).unwrap();
    assert_eq!(v.list(&ADMIN, "/media").unwrap()[0].name, "stick");
    // Users cannot change the rule.
    assert_eq!(v.set_access(&ALICE, "stick", Access::Everyone), Err(FsError::Denied));
    // Shared with alice only: alice reads and writes, bob still sees nothing.
    v.set_access(&ADMIN, "stick", Access::User(1000)).unwrap();
    assert_eq!(v.read_file(&ALICE, "/media/stick/plan.txt").unwrap(), b"admin plan");
    v.write_file(&ALICE, "/media/stick/alice.txt", b"mine", false).unwrap();
    assert_eq!(v.list(&BOB, "/media/stick").err(), Some(FsError::NotFound));
    let mut seen = Vec::new();
    v.walk(&BOB, "/", &mut |p, _| seen.push(String::from(p))).unwrap();
    assert!(!seen.iter().any(|p| p.starts_with("/media/stick")), "{:?}", seen);
    // Everyone: listed as Public, and the rule is remembered for this volume.
    v.set_access(&ADMIN, "stick", Access::Everyone).unwrap();
    let l = v.list(&BOB, "/media/stick").unwrap();
    assert!(l.iter().all(|e| e.sphere == Sphere::Public) && l.len() == 2);
    let saved = String::from_utf8(v.root.read_file(&Cred::KERNEL, VOLUMES_FILE).unwrap()).unwrap();
    assert_eq!(saved, "fat12-12345678 everyone\n");
    let m = v.eject(&ADMIN, "stick").unwrap();
    let name = v.mount(m.vol, "usb0", false, Access::Admin);
    assert_eq!(v.mounts[v.find_mount(&name).unwrap()].access, Access::Everyone);
}

#[test]
fn copy_and_move_across_volumes() {
    let mut v = vfs_with_stick();
    v.set_access(&ADMIN, "stick", Access::User(1000)).unwrap();
    // AuraFS -> FAT: the private file is decrypted by its owner and copied.
    v.copy(&ALICE, "/home/alice/diary.txt", "/media/stick/diary copy.txt").unwrap();
    assert_eq!(v.read_file(&ALICE, "/media/stick/diary copy.txt").unwrap(), b"secret");
    // FAT -> AuraFS move: lands in alice's home as hers.
    v.rename(&ALICE, "/media/stick/diary copy.txt", "/home/alice/back.txt").unwrap();
    assert!(!v.exists(&ALICE, "/media/stick/diary copy.txt"));
    assert_eq!(v.stat(&ALICE, "/home/alice/back.txt").unwrap().owner, 1000);
    assert_eq!(v.rename(&ALICE, "/media/stick", "/home/alice/stick"), Err(FsError::Busy));
    assert_eq!(v.set_sphere(&ALICE, "/media/stick/x", Sphere::Public), Err(FsError::Unsupported));
}

#[test]
fn read_only_mounts_refuse_changes() {
    let mut root = AuraFs::format(aurafs::RamDisk::new(1024), "Aurora Disk", 1, 1).unwrap();
    root.provision_dir("/etc", 0, Sphere::System).unwrap();
    let mut v = Vfs::new(root);
    let name = v.mount(Box::new(Fat::mount(MemDisk(fat_in_memory()), false).unwrap()), "sata0p1", true, Access::Everyone);
    assert_eq!(v.write_file(&ADMIN, &format!("/media/{}/a", name), b"x", false), Err(FsError::ReadOnly));
    assert!(v.list(&ALICE, &format!("/media/{}", name)).unwrap().is_empty());
}

#[test]
fn hand_made_fat12_round_trip() {
    let mut fs = Fat::mount(MemDisk(fat_in_memory()), false).unwrap();
    assert_eq!((fs.label().as_str(), fs.fs_name()), ("STICK", "FAT12"));
    for i in 0..300 { fs.write(&format!("/f{}.txt", i % 30), &std::vec![b'a'; i * 13], false).unwrap(); }
    assert!(fs.verify().unwrap().is_empty(), "{:?}", fs.verify().unwrap());
    assert_eq!(fs.read("/f29.txt").unwrap().len(), 299 * 13);
    // The fixed FAT12 root holds 224 entries; long names fill it sooner.
    let mut n = 0;
    loop { match fs.write(&format!("/a long file name number {}", n), b"", false) { Ok(()) => n += 1, Err(e) => { assert_eq!(e, FsError::NoSpace); break; } } }
    assert!(n > 40 && n < 224, "{}", n);
}

#[test]
fn file_times_are_utc_whatever_the_disk_says() {
    let t = 1_795_000_000u64;
    let d = MemDisk(fat::floppy_image("TIMES", 7));
    let mut fs = fat::Fat::mount(d, false).unwrap();
    // The clocks here are 5 hours behind UTC: that is what the disk says, and what is read back is the moment.
    fs.set_clock(t, -300);
    fs.write("/a.txt", b"a", false).unwrap();
    assert_eq!(fs.stat("/a.txt").unwrap().mtime, t);
    // Someone in UTC reads the time on the clock there.
    fs.set_clock(t, 0);
    assert_eq!(fs.stat("/a.txt").unwrap().mtime, t - 5 * 3600);
    assert_eq!((fat::to_wall(0, 60), fat::from_wall(0, 60), fat::from_wall(3000, 60)), (0, 0, 0));
}

#[test]
fn dates_round_trip() {
    let t = 1_795_000_000u64; // 2026-11-18
    let (tm, dt) = fat::fat_time(t);
    assert_eq!(fat::epoch_of(tm, dt), t - t % 2);
    assert_eq!(slug("AURORA-DATA", "fat32"), "aurora-data");
    assert_eq!(slug("  My Stick ", "fat"), "my-stick");
    assert_eq!(slug("", "FAT32"), "fat32");
}

// ---- the page cache hook and the write check

struct TestCache(std::sync::Mutex<std::collections::BTreeMap<String, Vec<u8>>>, std::sync::Mutex<Vec<String>>);
impl PageCache for TestCache {
    fn holds(&self, path: &str) -> bool { self.0.lock().unwrap().contains_key(path) }
    fn read(&self, path: &str) -> Option<Vec<u8>> { self.0.lock().unwrap().get(path).cloned() }
    fn wrote(&self, path: &str, data: &[u8], append: bool) {
        if let Some(v) = self.0.lock().unwrap().get_mut(path) { if append { v.extend_from_slice(data); } else { *v = data.to_vec(); } }
    }
    fn gone(&self, path: &str) { self.1.lock().unwrap().push(String::from(path)); self.0.lock().unwrap().retain(|k, _| k != path && !k.starts_with(&format!("{}/", path))); }
}

#[test]
fn page_cache_hook_sees_reads_and_writes() {
    let mut v = vfs_with_stick();
    let pc: &'static TestCache = Box::leak(Box::new(TestCache(Default::default(), Default::default())));
    v.cache = Some(pc);
    // Not cached: the volume answers.
    assert_eq!(v.read_file(&ALICE, "/home/alice/diary.txt").unwrap(), b"secret");
    // Cached (as if mapped and changed): reads return the cache, but only after the file system allowed them.
    pc.0.lock().unwrap().insert(String::from("/home/alice/diary.txt"), b"mapped".to_vec());
    assert_eq!(v.read_file(&ALICE, "//home/alice/./diary.txt").unwrap(), b"mapped");
    assert_eq!(v.read_file(&BOB, "/home/alice/diary.txt"), Err(FsError::Denied));
    // Writes reach the cache, replaced or appended.
    v.write_file(&ALICE, "/home/alice/diary.txt", b"new", false).unwrap();
    v.write_file(&ALICE, "/home/alice/diary.txt", b"+more", true).unwrap();
    assert_eq!(v.read_file(&ALICE, "/home/alice/diary.txt").unwrap(), b"new+more");
    // A refused write changes nothing.
    assert!(v.write_file(&BOB, "/home/alice/diary.txt", b"bob", false).is_err());
    assert_eq!(pc.read("/home/alice/diary.txt").unwrap(), b"new+more");
    // Rename and remove drop the names.
    v.rename(&ALICE, "/home/alice/diary.txt", "/home/alice/old.txt").unwrap();
    assert!(pc.read("/home/alice/diary.txt").is_none());
    v.remove(&ALICE, "/home/alice/old.txt").unwrap();
    assert_eq!(*pc.1.lock().unwrap(), ["/home/alice/diary.txt", "/home/alice/old.txt", "/home/alice/old.txt"]);
}

#[test]
fn check_write_matches_write_rules() {
    let mut v = vfs_with_stick();
    v.root.provision_file("/etc/aura/conf", ADMIN_UID, Sphere::System, NodeKind::File, b"x").unwrap();
    assert_eq!(v.check_write(&ALICE, "/home/alice/diary.txt"), Ok(()));
    assert_eq!(v.check_write(&ADMIN, "/home/alice/diary.txt"), Ok(()));
    assert!(v.check_write(&BOB, "/home/alice/diary.txt").is_err());
    assert_eq!(v.check_write(&ALICE, "/etc/aura/conf"), Err(FsError::Denied));
    assert_eq!(v.check_write(&ALICE, "/home/alice"), Err(FsError::IsDir));
    assert_eq!(v.check_write(&ALICE, "/home/alice/none"), Err(FsError::NotFound));
    // Mounts: the mount's own rule (admin-only stick, then read-only).
    v.write_file(&ADMIN, "/media/stick/a.txt", b"a", false).unwrap();
    assert_eq!(v.check_write(&ALICE, "/media/stick/a.txt"), Err(FsError::NotFound));
    assert_eq!(v.check_write(&ADMIN, "/media/stick/a.txt"), Ok(()));
}

#[test]
fn encrypted_volume_lifecycle() {
    use aurora_crypto::kdf::Cost;
    let cost = Cost { m_kib: 64, t: 1, p: 1 };
    let disk = Shared::new(MemDisk(std::vec![0u8; 4 << 20]));
    let mut v = Vfs::new(AuraFs::format(aurafs::RamDisk::new(512), "root", 1, 1).unwrap());
    let admin = Cred::KERNEL;
    let alice = Cred { uid: 1000, admin: false };
    let vol = aura::encrypt(disk.clone(), b"long passphrase", cost, "Vault Disk", 5).unwrap();
    assert_eq!(vol.fs_name(), "AuraFS encrypted");
    let name = v.mount(vol, "disk1", false, Access::Admin);
    v.write_file(&admin, &format!("/media/{}/secret.txt", name), b"top secret contents", false).unwrap();
    {
        let raw = disk.0.borrow().0.clone();
        assert!(!raw.windows(10).any(|w| w == b"top secret") && !raw.windows(9).any(|w| w == b"secret.tx"));
        let mut s = disk.clone();
        assert_eq!(part::identify(&mut s, 0), "AuraFS encrypted");
    }
    // Key management while mounted, then a rotation that runs in the background.
    let i = v.find_mount(&name).unwrap();
    let c = v.mounts[i].vol.crypto().unwrap();
    assert_eq!(c.add_passphrase(b"second passphrase", cost).unwrap(), 1);
    c.rekey().unwrap();
    assert!(c.info().rekey.is_some());
    v.write_file(&admin, &format!("/media/{}/during.txt", name), b"mid rotation", false).unwrap();
    let mut passes = 0;
    while v.maintain() { passes += 1; assert!(passes < 100); }
    assert!(passes >= 3, "the rotation took several passes: {}", passes);
    assert_eq!(v.lock_volume(&alice, &name), Err(FsError::Denied));
    assert_eq!(v.lock_volume(&admin, &name).unwrap(), "disk1");
    assert!(v.read_file(&admin, &format!("/media/{}/secret.txt", name)).is_err(), "gone while locked");
    assert_eq!(v.unlock_volume(&admin, "disk1", b"wrong", 6), Err(FsError::Denied));
    assert_eq!(v.unlock_volume(&alice, "disk1", b"second passphrase", 6), Err(FsError::Denied));
    let name = v.unlock_volume(&admin, "disk1", b"second passphrase", 6).unwrap();
    assert_eq!(v.read_file(&admin, &format!("/media/{}/secret.txt", name)).unwrap(), b"top secret contents");
    assert_eq!(v.read_file(&admin, &format!("/media/{}/during.txt", name)).unwrap(), b"mid rotation");
    // Crypto-erase: locked, then its keys destroyed.
    v.lock_volume(&admin, &name).unwrap();
    v.erase_volume(&admin, "disk1").unwrap();
    assert!(v.locked.is_empty());
    let mut s = disk.clone();
    assert_ne!(part::identify(&mut s, 0), "AuraFS encrypted");
    assert!(aura::lockbox(disk.clone()).unlock(b"second passphrase", 7).is_err());
}

/// Damages a FAT image the way crashes and bad tools do, then checks that `repair` leaves a volume that both
/// Aurora's check and `fsck.fat` call clean, with the undamaged files intact.
fn repair_case(bits: u32) {
    let p = image(&format!("repair{}.img", bits), if bits == 32 { 40 } else { 32 }, bits);
    let big: Vec<u8> = (0..70_000u32).map(|i| (i * 13 % 251) as u8).collect();
    std::fs::write(tmp("big.bin"), &big).unwrap();
    sh(&format!("mcopy -i {} {} ::/BIG.BIN", p, tmp("big.bin")));
    let mut img = std::fs::read(&p).unwrap();
    let (bps, reserved, nfats) = (u16::from_le_bytes([img[11], img[12]]) as usize, u16::from_le_bytes([img[14], img[15]]) as usize, img[16] as usize);
    let fatsz = if bits == 32 { u32::from_le_bytes(img[36..40].try_into().unwrap()) as usize } else { u16::from_le_bytes([img[22], img[23]]) as usize };
    let w = if bits == 32 { 4 } else { 2 };
    let get = |img: &[u8], c: usize| { let o = reserved * bps + c * w; if w == 4 { u32::from_le_bytes(img[o..o + 4].try_into().unwrap()) & 0x0FFF_FFFF } else { u16::from_le_bytes([img[o], img[o + 1]]) as u32 } };
    let set = |img: &mut Vec<u8>, c: usize, v: u32| for k in 0..nfats {
        let o = (reserved + k * fatsz) * bps + c * w;
        img[o..o + w].copy_from_slice(&v.to_le_bytes()[..w]);
    };
    let eoc = if w == 4 { 0x0FFF_FFFF } else { 0xFFFF };
    // A lost cluster: allocated, but no file owns it.
    set(&mut img, 3000, eoc);
    // A chain cut short: BIG.BIN keeps its size but loses its tail (which becomes lost too).
    let c = (3..2000).find(|&c| get(&img, c) == c as u32 + 1 && get(&img, c + 1) == c as u32 + 2).expect("a contiguous chain");
    set(&mut img, c, eoc);
    if bits == 32 {
        let fsinfo = u16::from_le_bytes([img[48], img[49]]) as usize * bps;
        img[fsinfo + 488..fsinfo + 492].copy_from_slice(&7u32.to_le_bytes());
    }
    let mut fs = Fat::mount(MemDisk(img), false).unwrap();
    let before = fs.verify().unwrap();
    assert!(before.iter().any(|l| l.contains("allocated but belongs to no file")), "{:?}", before);
    let fixed = fs.repair().unwrap();
    assert!(fixed.iter().any(|l| l.contains("lost cluster")), "{:?}", fixed);
    assert!(fixed.iter().any(|l| l.contains("BIG.BIN") && l.contains("shortened")), "{:?}", fixed);
    if bits == 32 { assert!(fixed.iter().any(|l| l.contains("free count")), "{:?}", fixed); }
    assert_eq!(fs.verify().unwrap(), Vec::<String>::new());
    assert_eq!(fs.repair().unwrap(), Vec::<String>::new(), "a second repair finds nothing");
    assert_eq!(fs.read("/README.TXT").unwrap(), b"hello from mtools\n");
    let short = fs.read("/BIG.BIN").unwrap();
    assert!(!short.is_empty() && short.len() < big.len() && big.starts_with(&short));
    std::fs::write(&p, fs.into_device().0).unwrap();
    sh(&format!("fsck.fat -n {} >/dev/null", p));
    let _ = std::fs::remove_file(&p);
}

/// A FAT32 volume whose root folder breaks off can be opened, and repaired: from the second table if that is whole.
#[test]
fn fat32_with_a_broken_root() {
    if !have_tools() { return; }
    let p = image("root32.img", 40, 32);
    let mut fs = Fat::mount(MemDisk(std::fs::read(&p).unwrap()), false).unwrap();
    // More than one cluster of names.
    for i in 0..40 { fs.write(&format!("/a rather long name for a file {i}.txt"), &[i as u8; 700], false).unwrap(); }
    fs.sync().unwrap();
    let good = fs.into_device().0;
    let word = |o: usize| u16::from_le_bytes([good[o], good[o + 1]]) as usize;
    let long = |o: usize| u32::from_le_bytes(good[o..o + 4].try_into().unwrap()) as usize;
    let (table, size, root) = (word(14) * word(11), long(36) * word(11), long(44));
    assert!(long(table + root * 4) & 0x0FFF_FFFF < 0x0FFF_FFF0, "the root has a second cluster");
    for (tables, all) in [(1, true), (2, false)] {
        for link in [0u32, 1, root as u32, 0x0FFF_FFF7] {
            let mut img = good.clone();
            for t in 0..tables { let o = table + t * size + root * 4; img[o..o + 4].copy_from_slice(&link.to_le_bytes()); }
            let mut notes = Vec::new();
            let mut v = crate::open_volumes(Shared::new(MemDisk(img.clone())), "FAT32", false, &mut notes).unwrap().remove(0);
            assert!(notes.iter().any(|n| n.contains("check repair")), "{notes:?}");
            let had = v.list("/").unwrap().len();
            assert!(v.read_only() && v.write("/x", b"x", false).is_err() && v.sync().is_ok());
            assert!(v.check().unwrap()[0].starts_with("/: "));
            let fixed = v.repair().unwrap();
            assert!(fixed[0].starts_with("/: "), "{fixed:?}");
            assert_eq!((v.check().unwrap(), v.repair().unwrap()), (Vec::new(), Vec::<String>::new()));
            assert!(if all { had == 40 + v.list("/").unwrap().iter().filter(|e| !e.name.starts_with("a rather")).count() } else { had < 40 && had > 4 }, "{had} names");
            v.write("/x", b"written again", false).unwrap();
            v.sync().unwrap();
            // Opened as read-only, it stays as it is.
            let mut v = Fat::mount(MemDisk(img.clone()), true).unwrap();
            assert_eq!((v.list("/").unwrap().len(), v.repair()), (had, Err(FsError::ReadOnly)));
            assert_eq!(v.into_device().0, img);
        }
    }
    // The first case once more, for a judge.
    let mut img = good.clone();
    img[table + root * 4..table + root * 4 + 4].fill(0);
    let mut v = Fat::mount(MemDisk(img), false).unwrap();
    v.repair().unwrap();
    std::fs::write(&p, v.into_device().0).unwrap();
    sh(&format!("fsck.fat -n {} >/dev/null", p));
    let _ = std::fs::remove_file(&p);
}

#[test]
fn fat16_repair_passes_fsck() { if !have_tools() { return; } repair_case(16); }
#[test]
fn fat32_repair_passes_fsck() { if !have_tools() { return; } repair_case(32); }

// ------------------------------------------------------------------ backups

fn backup_source() -> aurafs::AuraFs<aurafs::RamDisk> {
    use aurafs::{AuraFs, NodeKind, RamDisk, Sphere};
    let mut fs = AuraFs::format(RamDisk::new(4096), "src", 1, 9).unwrap();
    fs.provision_dir("/home", 0, Sphere::System).unwrap();
    fs.provision_dir("/home/alice", 1000, Sphere::Private).unwrap();
    fs.provision_dir("/public", 0, Sphere::Public).unwrap();
    fs.provision_dir("/tmp", 0, Sphere::Public).unwrap();
    fs.unlock(1000, [5; 32]);
    fs.encrypt_owned(1000).unwrap();
    let alice = aurafs::Cred { uid: 1000, admin: false };
    fs.write_file(&alice, "/home/alice/diary.txt", b"day one", false).unwrap();
    fs.write_file(&alice, "/home/alice/photo.raw", &vec![7u8; 9000], false).unwrap();
    fs.write_file(&aurafs::Cred::KERNEL, "/public/readme.txt", b"public notes", false).unwrap();
    fs.write_file(&aurafs::Cred::KERNEL, "/tmp/scratch", b"not backed up", false).unwrap();
    let _ = NodeKind::File;
    fs
}

#[test]
fn backups_are_incremental_encrypted_and_restorable() {
    use crate::backup::{self, Store};
    use aurafs::{Cred, NodeKind};
    let cost = aurora_crypto::kdf::Cost { m_kib: 8, t: 1, p: 1 };
    let alice = Cred { uid: 1000, admin: false };
    let mut src = backup_source();
    let mut dst = Fat::mount(MemDisk(crate::fat::floppy_image("BACKUP", 1)), false).unwrap();
    let (store, _) = backup::create(&mut dst, "aurora-test", b"correct horse", cost).unwrap();
    let skip = ["/tmp"];
    let r1 = store.backup(&mut src, &mut dst, 1_000_000, &skip).unwrap();
    assert_eq!((r1.files, r1.new_objects, r1.reused), (3, 3, 0), "{:?}", r1);
    // Nothing changed: nothing is read or written again.
    let r2 = store.backup(&mut src, &mut dst, 1_000_100, &skip).unwrap();
    assert_eq!((r2.files, r2.new_objects, r2.reused), (3, 0, 3), "{:?}", r2);
    // A change and a copy: one new object; the copy shares the photo's.
    src.set_clock(5);
    src.write_file(&alice, "/home/alice/diary.txt", b"day two", false).unwrap();
    src.write_file(&alice, "/home/alice/copy.raw", &vec![7u8; 9000], false).unwrap();
    let r3 = store.backup(&mut src, &mut dst, 1_000_200, &skip).unwrap();
    assert_eq!((r3.files, r3.new_objects), (4, 1), "{:?}", r3);
    // Alice signs out and changes nothing more: her files cannot be read, their last versions stay.
    src.set_clock(6);
    src.write_file(&alice, "/home/alice/diary.txt", b"day three", false).unwrap();
    src.lock(1000);
    let r4 = store.backup(&mut src, &mut dst, 1_000_300, &skip).unwrap();
    assert_eq!((r4.locked_kept, r4.files), (1, 4), "{:?}", r4);
    // Nothing in the store is readable without the key; /tmp was skipped.
    let raw = dst.into_device().0;
    for needle in [&b"day one"[..], b"day two", b"public notes", b"diary.txt", b"not backed up"] {
        assert!(!raw.windows(needle.len()).any(|w| w == needle), "{:?} in the clear", core::str::from_utf8(needle));
    }
    let mut dst = Fat::mount(MemDisk(raw), false).unwrap();
    // Another machine opens the store with the passphrase alone.
    assert!(matches!(backup::open(&mut dst, "aurora-test", b"wrong horse"), Err(FsError::Denied)));
    let (store, _) = backup::open(&mut dst, "aurora-test", b"correct horse").unwrap();
    assert_eq!(backup::stores(&mut dst), vec![String::from("aurora-test")]);
    let times = store.snapshots(&mut dst).unwrap();
    assert_eq!(times, vec![1_000_000, 1_000_100, 1_000_200, 1_000_300]);
    let first = store.load(&mut dst, times[0]).unwrap();
    let diary = first.iter().find(|i| i.path == "/home/alice/diary.txt").unwrap();
    assert_eq!(store.read(&mut dst, diary).unwrap(), b"day one");
    assert!(first.iter().all(|i| !i.path.starts_with("/tmp")));
    // Restore Alice's folder as it was in the first snapshot; Bob may not; nothing is overwritten.
    src.unlock(1000, [5; 32]);
    let bob = Cred { uid: 1001, admin: false };
    assert_eq!(store.restore(&mut dst, &first, "/home/alice", &mut src, "/home/alice/restored", &bob), Err(FsError::Denied));
    assert_eq!(store.restore(&mut dst, &first, "/home/alice", &mut src, "/home/alice", &alice), Err(FsError::Exists));
    assert_eq!(store.restore(&mut dst, &first, "/home/alice", &mut src, "/home/alice/restored", &alice).unwrap(), 2);
    assert_eq!(src.read_file(&alice, "/home/alice/restored/diary.txt").unwrap(), b"day one");
    let st = src.stat(&Cred::KERNEL, "/home/alice/restored/photo.raw").unwrap();
    assert_eq!((st.owner, st.kind), (1000, NodeKind::File), "restored as Alice's");
    assert!(!src.device().data.windows(4096).any(|w| w.iter().all(|&b| b == 7)), "restored encrypted, not in the clear");
    // Thinning a month later keeps one per day, and drops the objects only old snapshots named.
    let (gone, dropped) = store.thin(&mut dst, 1_000_300 + 40 * 86_400).unwrap();
    assert_eq!((gone, dropped), (3, 1), "the first diary version goes with the old snapshots");
    assert_eq!(store.snapshots(&mut dst).unwrap(), vec![1_000_300]);
    assert_eq!(store.verify(&mut dst).unwrap(), Vec::<String>::new());
    let keep = Store::keep(&[0, 10 * 86_400, 10 * 86_400 + 5, 50 * 86_400 - 10, 50 * 86_400 - 5], 50 * 86_400);
    assert_eq!(keep.into_iter().collect::<Vec<_>>(), vec![0, 10 * 86_400 + 5, 50 * 86_400 - 10, 50 * 86_400 - 5]);
    // A damaged object is found.
    let last = store.load(&mut dst, 1_000_300).unwrap();
    let photo = last.iter().find(|i| i.path == "/home/alice/photo.raw").unwrap().clone();
    let h = aurora_crypto::hex(&photo.id);
    let at = format!("{}/objects/{}/{}", store.folder, &h[..2], h);
    let mut blob = dst.read(&at).unwrap();
    blob[30] ^= 1;
    dst.write(&at, &blob, false).unwrap();
    let p = store.verify(&mut dst).unwrap();
    // The photo and its copy share the object: the first of them is named.
    assert!(p.iter().any(|l| (l.contains("photo.raw") || l.contains("copy.raw")) && l.contains("damaged")), "{:?}", p);
}

#[test]
fn backups_read_again_files_changed_within_the_clock_step() {
    use crate::backup;
    let cost = aurora_crypto::kdf::Cost { m_kib: 8, t: 1, p: 1 };
    let mut src = backup_source();
    let mut dst = Fat::mount(MemDisk(crate::fat::floppy_image("BACKUP", 2)), false).unwrap();
    let (store, _) = backup::create(&mut dst, "same-minute", b"correct horse", cost).unwrap();
    // The file system's clock moves once a minute: the rewrite keeps the size and the time.
    src.set_clock(2_000_000);
    src.write_file(&aurafs::Cred::KERNEL, "/public/readme.txt", b"version one", false).unwrap();
    store.backup(&mut src, &mut dst, 2_000_010, &[]).unwrap();
    src.write_file(&aurafs::Cred::KERNEL, "/public/readme.txt", b"version two", false).unwrap();
    let r = store.backup(&mut src, &mut dst, 2_000_040, &[]).unwrap();
    assert_eq!(r.new_objects, 1, "{:?}", r);
    let t = store.snapshots(&mut dst).unwrap();
    let items = store.load(&mut dst, t[1]).unwrap();
    let it = items.iter().find(|i| i.path == "/public/readme.txt").unwrap();
    assert_eq!(store.read(&mut dst, it).unwrap(), b"version two");
}

/// Until 2026-12-25 every file on the system volume had the time the machine was started at.
#[test]
fn backups_do_not_trust_the_times_of_old_snapshots() {
    use crate::backup;
    let cost = aurora_crypto::kdf::Cost { m_kib: 8, t: 1, p: 1 };
    let mut src = backup_source();
    let mut dst = Fat::mount(MemDisk(crate::fat::floppy_image("BACKUP", 3)), false).unwrap();
    let (store, _) = backup::create(&mut dst, "old-times", b"correct horse", cost).unwrap();
    let put = |src: &mut aurafs::AuraFs<aurafs::RamDisk>, text: &[u8]| src.write_file(&aurafs::Cred::KERNEL, "/public/readme.txt", text, false).unwrap();
    let kept = |dst: &mut Fat<MemDisk>, t: u64| {
        let items = store.load(dst, t).unwrap();
        store.read(dst, items.iter().find(|i| i.path == "/public/readme.txt").unwrap()).unwrap()
    };
    put(&mut src, b"version one");
    store.backup(&mut src, &mut dst, 3_000_000, &[]).unwrap();
    // As an older system left it: its folders say nothing about the times.
    let items = store.load(&mut dst, 3_000_000).unwrap();
    store.save(&mut dst, 3_000_000, &items, "-").unwrap();
    // Changed much later, with the clock standing still.
    put(&mut src, b"version two");
    store.backup(&mut src, &mut dst, 3_009_000, &[]).unwrap();
    assert_eq!(kept(&mut dst, 3_009_000), b"version two");
    // From there on what did not change is not read again.
    let r = store.backup(&mut src, &mut dst, 3_019_000, &[]).unwrap();
    assert_eq!((r.new_objects, r.reused), (0, r.files), "{r:?}");
    // The volumes' clocks go on, the system's too.
    let mut v = vfs_with_stick();
    v.set_clock_all(4_000_000, 0);
    v.root.write_file(&aurafs::Cred::KERNEL, "/now.txt", b"now", false).unwrap();
    assert_eq!(v.root.stat(&aurafs::Cred::KERNEL, "/now.txt").unwrap().mtime, 4_000_000);
}

#[test]
fn new_names_have_no_control_characters() {
    for bad in ["", ".", "..", "a/b", "a\0", "a\nb", "\u{1b}[2J", "a\u{9b}m"] { assert!(crate::util::valid_name(bad).is_err(), "{bad:?}"); }
    for good in ["a", "größe ש 漢.txt", "a b"] { assert!(crate::util::valid_name(good).is_ok()); }
}

/// Files held open go with their volume, and never with another one that comes to the same place.
#[test]
fn held_files_on_mounted_volumes() {
    let disk = Shared::new(MemDisk(std::vec![0u8; 8 << 20]));
    let cost = aurora_crypto::kdf::Cost { m_kib: 64, t: 1, p: 1 };
    let film: Vec<u8> = (0..700_000u32).map(|i| (i % 251) as u8).collect();
    let mut v = vfs_with_stick();
    let vol = aura::encrypt(disk.clone(), b"long passphrase", cost, "Vault Disk", 5).unwrap();
    assert_eq!(v.mount(vol, "usb1", false, Access::User(1000)), "vault-disk");
    v.write_file(&ALICE, "/media/vault-disk/film", &film, false).unwrap();
    let h = v.hold(&ALICE, "/media/vault-disk/film").unwrap();
    assert_eq!(h.size, film.len() as u64);
    v.remove(&ALICE, "/media/vault-disk/film").unwrap();
    assert!(v.held_read(&h, 600_000, 5000).unwrap() == film[600_000..605_000]);
    assert!(v.hold(&BOB, "/media/vault-disk/film").is_err());
    // Taken away, and put back: a new mount, which knows nothing of files opened before.
    v.write_file(&ALICE, "/media/vault-disk/film", b"another", false).unwrap();
    v.eject(&ALICE, "vault-disk").unwrap();
    assert_eq!(v.held_read(&h, 0, 1), Err(FsError::NotFound));
    let vol = aura::lockbox(disk.clone()).unlock(b"long passphrase", 7).unwrap();
    assert_eq!(v.mount(vol, "usb1", false, Access::User(1000)), "vault-disk");
    let other = v.hold(&ALICE, "/media/vault-disk/film").unwrap();
    assert_eq!(v.held_read(&h, 0, 1), Err(FsError::NotFound));
    v.release(h);
    assert_eq!(v.held_read(&other, 0, 100).unwrap(), b"another");
    // The root's, and what cannot be held: what is in the page cache.
    let h = v.hold(&ALICE, "/home/alice/diary.txt").unwrap();
    assert_eq!(v.held_read(&h, 1, 3).unwrap(), b"ecr");
    let pc: &'static TestCache = Box::leak(Box::new(TestCache(Default::default(), Default::default())));
    pc.0.lock().unwrap().insert(String::from("/home/alice/diary.txt"), b"mapped".to_vec());
    v.cache = Some(pc);
    assert!(matches!(v.hold(&ALICE, "/home/alice/diary.txt"), Err(FsError::Unsupported)));
    v.write_file(&Cred::KERNEL, "/media/stick/a.txt", b"fat", false).unwrap();
    let h = v.hold(&Cred::KERNEL, "/media/stick/a.txt").unwrap();
    v.write_file(&Cred::KERNEL, "/media/stick/a.txt", b"thin", false).unwrap();
    assert_eq!(v.held_read(&h, 1, 9).unwrap(), b"at");
}

/// Files longer than what is read as a whole go from volume to volume, and are changed at their beginning.
#[test]
fn long_files_go_across_volumes_in_parts() {
    let mut root = aurafs::AuraFs::format(aurafs::RamDisk::new(30_000), "root", 1, 1).unwrap();
    root.provision_dir("/home", 0, Sphere::System).unwrap();
    root.provision_dir("/home/alice", 1000, Sphere::Private).unwrap();
    root.unlock(1000, [7; 32]);
    let mut v = Vfs::new(root);
    let vol = aura::encrypt(Shared::new(MemDisk(std::vec![0u8; 100 << 20])), b"long passphrase", aurora_crypto::kdf::Cost { m_kib: 64, t: 1, p: 1 }, "Vault Disk", 5).unwrap();
    v.mount(vol, "usb1", false, Access::User(1000));
    v.mount(Box::new(Fat::mount(MemDisk(fat_in_memory()), false).unwrap()), "fd0", false, Access::Everyone);
    // 40 MiB; each part begins with its number.
    let part: Vec<u8> = (0..PART).map(|i| (i * 7 + i / 251) as u8).collect();
    let (here, there) = ("/home/alice/film", "/media/vault-disk/film");
    let w = v.begin(&ALICE, here, 40 << 20).unwrap();
    for i in 0..40u32 { v.put(&w, &i.to_le_bytes()).unwrap(); v.put(&w, &part[4..]).unwrap(); }
    assert!(!v.exists(&ALICE, here));
    v.finish(&ALICE, w).unwrap();
    assert_eq!(v.read_file(&ALICE, here), Err(FsError::TooLarge));
    let same = |v: &mut Vfs<aurafs::RamDisk>, p: &str, from: usize| {
        let h = v.hold(&ALICE, p).unwrap();
        assert_eq!(h.size, 40 << 20);
        for i in from..40 { let b = v.held_read(&h, (i * PART) as u64, PART).unwrap(); assert!(b[..4] == (i as u32).to_le_bytes() && b[4..] == part[4..], "{p}: {i}"); }
        v.release(h);
    };
    v.copy(&ALICE, here, there).unwrap();
    same(&mut v, there, 0);
    v.remove(&ALICE, here).unwrap();
    v.rename(&ALICE, there, here).unwrap();
    assert!(!v.exists(&ALICE, there));
    same(&mut v, here, 0);
    assert_eq!(v.read_first(&ALICE, here, 6).unwrap(), ([&0u32.to_le_bytes()[..], &part[4..6]].concat(), 40 << 20));
    assert_eq!(v.read_small(&ALICE, here, 6), Err(FsError::TooLarge));
    // Its beginning is written over, as by a program that has it mapped.
    v.write_start(&ALICE, here, &std::vec![9; PART]).unwrap();
    assert_eq!(v.read_first(&ALICE, here, 6).unwrap(), (std::vec![9; 6], 40 << 20));
    same(&mut v, here, 1);
    assert!(v.write_start(&BOB, here, b"x").is_err());
    v.write_file(&ALICE, "/home/alice/a", b"short", false).unwrap();
    v.write_start(&ALICE, "/home/alice/a", b"SH").unwrap();
    v.write_start(&ALICE, "/home/alice/b", b"new").unwrap();
    assert_eq!(v.read_file(&ALICE, "/home/alice/a").unwrap(), b"SHort");
    v.write_start(&ALICE, "/home/alice/a", b"longer").unwrap();
    assert_eq!((v.read_file(&ALICE, "/home/alice/a").unwrap(), v.read_file(&ALICE, "/home/alice/b").unwrap()), (b"longer".to_vec(), b"new".to_vec()));
    // To a volume that takes files only whole: as long as that goes. Nothing is left behind of what failed.
    v.copy(&ALICE, "/home/alice/a", "/media/stick/a").unwrap();
    assert!(v.copy(&ALICE, here, "/media/stick/film").is_err() && !v.exists(&ALICE, "/media/stick/film"));
    // No room there: the volume is as it was.
    let (full, free) = ("/media/vault-disk/again", |v: &Vfs<aurafs::RamDisk>| v.mounts[0].vol.capacity().1);
    v.copy(&ALICE, here, there).unwrap();
    v.copy(&ALICE, here, "/media/vault-disk/two").unwrap();
    let before = free(&v);
    assert_eq!(v.copy(&ALICE, here, full), Err(FsError::NoSpace));
    assert_eq!((v.exists(&ALICE, full), free(&v)), (false, before));
    // One on its way to a volume that is taken out ends with it, also if it is put back.
    let w = v.begin(&ALICE, "/media/vault-disk/late", 0).unwrap();
    v.put(&w, b"x").unwrap();
    assert!(v.begin(&BOB, "/media/vault-disk/late", 0).is_err());
    let m = v.eject(&ALICE, "vault-disk").unwrap();
    assert_eq!(v.put(&w, b"y"), Err(FsError::NotFound));
    v.mount(m.vol, "usb1", false, Access::User(1000));
    assert_eq!((v.finish(&ALICE, w), v.exists(&ALICE, "/media/vault-disk/late")), (Err(FsError::NotFound), false));
    // Mapped while it was written: the mapping shows the new one.
    let pc: &'static TestCache = Box::leak(Box::new(TestCache(Default::default(), Default::default())));
    v.cache = Some(pc);
    let w = v.begin(&ALICE, "/home/alice/a", 0).unwrap();
    v.put(&w, b"written in parts").unwrap();
    pc.0.lock().unwrap().insert(String::from("/home/alice/a"), b"longer".to_vec());
    v.finish(&ALICE, w).unwrap();
    assert_eq!((pc.read("/home/alice/a").unwrap(), v.begin(&ALICE, "/home/alice/a", 0).unwrap_err()), (b"written in parts".to_vec(), FsError::Unsupported));
}
