//! `aurafs` - host tool for AuraFS disk images.
//!   aurafs mkfs <img> [MiB] [none|lz4|zstd] [v3|v4]  format + seed the standard tree
//!   aurafs ls   <img> [path]
//!   aurafs cat  <img> <path>
//!   aurafs tree <img> [path]
//!   aurafs df   <img>
//!   aurafs check <img>           check after replaying only in memory
//!   aurafs recover <img> <new>   write a checked copy, never replace a file
//!   aurafs snapshot-create|snapshot-delete|snapshot-gc <img> <new> [id|budget]
//!   aurafs snapshot-restore <img> <new> <id> --include-historical-accounts
//!   aurafs snapshots <img>
//!   aurafs snapshot-ls|snapshot-get <img> <id> <path> [output]
//!   aurafs reflink <img> <new> <source-path> <destination-path>
//!   aurafs backup-keygen <new-key>
//!   aurafs backup-seal|backup-open <source> <new-output> <key-file>
//!   aurafs tm-stores <disk>                                   Time Machine stores on a backup disk image
//!   aurafs tm-list|tm-verify <disk> <store>                   its snapshots; check every snapshot and object
//!   aurafs tm-restore <disk> <store> <n|latest> <path> <new-dir>   copy files out of snapshot n
//! The tm- commands recover the encrypted backups AuroraOS writes to another disk (FAT, exFAT, ext or AuraFS,
//! with or without a partition table) without AuroraOS. They read the store's passphrase from the
//! AURAFS_BACKUP_PASSPHRASE environment variable, or else from the first line of standard input; they never
//! write the disk image.
//! Read commands never write the image back (mount count stays unchanged).
use aurafs::{AuraFs, Compression, Cred, NodeKind, RamDisk, Sphere, BLOCK};
use std::{fs::{File, OpenOptions}, io::{Read, Write}, process::exit};

const BACKUP_MAGIC: &[u8] = b"Aurora AuraFS backup v1\0";
const MAX_BACKUP_IMAGE: usize = 256 * 1024 * 1024;

fn die(m: impl std::fmt::Display) -> ! { eprintln!("aurafs: {m}"); exit(1) }

/// Every volume on a disk image, read-only: each partition, or the whole disk when it has no table.
fn volumes(img: &str) -> Vec<Box<dyn vfs::Volume>> {
    use vfs::{part, MemDisk, Partition, Shared};
    let d = Shared::new(MemDisk(std::fs::read(img).unwrap_or_else(|e| die(format!("{img}: {e}")))));
    let parts = part::scan_checked(&mut d.clone()).unwrap_or_else(|e| die(format!("{img}: unusable partition table: {}", e.as_str())));
    let mut out = Vec::new();
    for p in parts {
        let mut dev = Partition { disk: d.clone(), start: p.start, count: p.count };
        let kind = part::identify(&mut dev, 0);
        let mut notes = Vec::new();
        if let Ok(v) = vfs::open_volumes(dev, kind, true, &mut notes) { out.extend(v); }
    }
    out
}

fn passphrase() -> Vec<u8> {
    if let Ok(p) = std::env::var("AURAFS_BACKUP_PASSPHRASE") { return p.into_bytes(); }
    let mut line = String::new();
    std::io::stdin().read_line(&mut line).unwrap_or_else(|e| die(format!("passphrase: {e}")));
    line.trim_end_matches(['\r', '\n']).as_bytes().to_vec()
}

/// The volume holding backup store `name`, and the store opened with the passphrase.
fn store(img: &str, name: &str) -> (Box<dyn vfs::Volume>, vfs::backup::Store) {
    let mut vols = volumes(img);
    let i = vols.iter_mut().position(|v| vfs::backup::stores(&mut **v).iter().any(|s| s == name))
        .unwrap_or_else(|| die(format!("{img}: no backup store called {name:?} (see tm-stores)")));
    let mut v = vols.swap_remove(i);
    let (s, _) = vfs::backup::open(&mut *v, name, &passphrase()).unwrap_or_else(|e| die(format!("store {name:?}: {} (wrong passphrase?)", e.as_str())));
    (v, s)
}

fn time(t: u64) -> String {
    let (d, s) = (t / 86_400, t % 86_400);
    // Civil date from days since 1970 (Howard Hinnant's algorithm).
    let z = d as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let (day, month) = (doy - (153 * mp + 2) / 5 + 1, if mp < 10 { mp + 3 } else { mp - 9 });
    let year = yoe + era * 400 + if month <= 2 { 1 } else { 0 };
    format!("{year:04}-{month:02}-{day:02} {:02}:{:02} UTC", s / 3600, s % 3600 / 60)
}

fn open(img: &str) -> AuraFs<RamDisk> {
    let data = std::fs::read(img).unwrap_or_else(|e| die(format!("{img}: {e}")));
    open_bytes(data, img)
}

fn open_bytes(data: Vec<u8>, img: &str) -> AuraFs<RamDisk> {
    if data.len() % BLOCK != 0 { die(format!("{img}: incomplete block at end of image")); }
    if data.len() < BLOCK { die(format!("{img}: not an AuraFS volume")); }
    AuraFs::mount(RamDisk::from_bytes(data), 0).unwrap_or_else(|e| die(format!("mount: {e:?}")))
}

fn sphere(s: Sphere) -> &'static str { match s { Sphere::Private => "private", Sphere::Public => "public", Sphere::System => "system" } }

fn save_new(out: &str, bytes: &[u8]) {
    use std::os::unix::fs::OpenOptionsExt;
    let mut file = OpenOptions::new().write(true).create_new(true).mode(0o600)
        .open(out).unwrap_or_else(|e| die(format!("{out}: {e}")));
    file.write_all(bytes).and_then(|_| file.sync_all())
        .unwrap_or_else(|e| die(format!("{out}: incomplete output, discard it: {e}")));
}

fn read_regular(path: &str, max: usize) -> Vec<u8> {
    let file = File::open(path).unwrap_or_else(|e| die(format!("{path}: {e}")));
    let meta = file.metadata().unwrap_or_else(|e| die(format!("{path}: {e}")));
    if !meta.is_file() || meta.len() > max as u64 { die(format!("{path}: not a regular file within the size limit")); }
    let mut bytes = Vec::new();
    file.take(max as u64 + 1).read_to_end(&mut bytes).unwrap_or_else(|e| die(format!("{path}: {e}")));
    if bytes.len() as u64 != meta.len() || bytes.len() > max { die(format!("{path}: input length changed")); }
    bytes
}

fn seal_backup(key: &[u8; 32], volume: &[u8]) -> Vec<u8> {
    let mut out = BACKUP_MAGIC.to_vec();
    out.extend(aurora_crypto::aead::seal(key, BACKUP_MAGIC, volume));
    out
}

fn open_backup(key: &[u8; 32], backup: &[u8]) -> Option<Vec<u8>> {
    let body = backup.strip_prefix(BACKUP_MAGIC)?;
    if body.len() > MAX_BACKUP_IMAGE + aurora_crypto::aead::OVERHEAD { return None; }
    aurora_crypto::aead::open(key, BACKUP_MAGIC, body)
}

fn need(a: &[String], i: usize, label: &str) -> String {
    a.get(i).cloned().unwrap_or_else(|| die(format!("{label} required")))
}

fn number<T: std::str::FromStr>(a: &[String], i: usize, label: &str) -> T {
    need(a, i, label).parse().unwrap_or_else(|_| die(format!("invalid {label}")))
}

fn show_listing(entries: Vec<aurafs::Listing>) {
    for l in entries {
        let d = if l.kind == NodeKind::Dir { "/" } else { "" };
        println!("{:<8} {:>5} {:>9}  {}{}", sphere(l.sphere), l.owner, l.size, l.name, d);
    }
}

fn checked(img: &str) -> AuraFs<RamDisk> {
    let mut fs = open(img);
    check(&mut fs, img);
    fs
}

fn check(fs: &mut AuraFs<RamDisk>, img: &str) {
    let r = fs.check().unwrap_or_else(|e| die(format!("check: {e:?}")));
    for err in &r.errors { eprintln!("aurafs: {err}"); }
    if !r.errors.is_empty() { die("consistency check failed"); }
    println!("{img}: clean after in-memory replay ({} replayed, {} directories, {} files, {} blocks used)",
             fs.journal_stats().replayed, r.dirs, r.files, r.blocks_used);
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let k = &Cred::KERNEL;
    match (a.get(1).map(|s| s.as_str()), a.get(2)) {
        (Some("mkfs"), Some(img)) => {
            let mib: usize = a.get(3).and_then(|s| s.parse().ok()).unwrap_or(32);
            let compression = match a.get(4).map(String::as_str).unwrap_or("none") {
                "none" => Compression::None,
                "lz4" => Compression::Lz4,
                "zstd" => Compression::Zstd,
                _ => die("compression must be none, lz4, or zstd"),
            };
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
            let disk = RamDisk::new(mib.checked_mul(1024 * 1024 / BLOCK).unwrap_or_else(|| die("image too large")));
            let format = match a.get(5).map(String::as_str) {
                None | Some("v5") => AuraFs::format_with_compression,
                Some("v3") => AuraFs::format_plain,
                Some("v4") => AuraFs::format_shared,
                _ => die("format must be v3, v4 or v5"),
            };
            let mut fs = format(disk, "Aurora Disk", now, now ^ 0xA0A0_5EED, compression)
                .unwrap_or_else(|e| die(format!("format: {e:?}")));
            let seeded = match a.get(6).map(String::as_str) {
                None => aush::seed::populate(&mut fs, None),
                #[cfg(feature = "test-accounts")]
                Some("accounts") => aush::seed::populate_fixture(&mut fs),
                _ => die("test accounts need a tool built with --features test-accounts"),
            };
            seeded.unwrap_or_else(|e| die(format!("seed: {e:?}")));
            fs.sync().unwrap();
            let u = fs.usage();
            std::fs::write(img, fs.into_device().into_bytes()).unwrap_or_else(|e| die(e));
            println!("{img}: AuraFS {mib} MiB, {} of {} blocks free", u.free_blocks, u.blocks);
        }
        (Some("ls"), Some(img)) => {
            let mut fs = open(img);
            let p = a.get(3).map(|s| s.as_str()).unwrap_or("/");
            show_listing(fs.list(k, p).unwrap_or_else(|e| die(format!("{p}: {e:?}"))));
        }
        (Some("cat"), Some(img)) => {
            let mut fs = open(img);
            let p = a.get(3).unwrap_or_else(|| die("cat: path required"));
            let b = fs.read_file(k, p).unwrap_or_else(|e| die(format!("{p}: {e:?}")));
            print!("{}", String::from_utf8_lossy(&b));
        }
        (Some("get"), Some(img)) => {
            let mut fs = open(img);
            let (p, o) = (a.get(3).unwrap_or_else(|| die("get: path required")), a.get(4).unwrap_or_else(|| die("get: output file required")));
            let b = fs.read_file(k, p).unwrap_or_else(|e| die(format!("{p}: {e:?}")));
            std::fs::write(o, &b).unwrap_or_else(|e| die(format!("{o}: {e}")));
        }
        (Some("raw"), Some(img)) => {
            // The bytes exactly as stored: ciphertext for encrypted files.
            let mut fs = open(img);
            let p = a.get(3).unwrap_or_else(|| die("raw: path required"));
            let (enc, b) = fs.read_raw(k, p).unwrap_or_else(|e| die(format!("{p}: {e:?}")));
            println!("encrypted {}  stored {} bytes", if enc { "yes (XChaCha20-Poly1305)" } else { "no" }, b.len());
            println!("{}", aurora_crypto::hex(&b[..b.len().min(64)]));
        }
        (Some("tree"), Some(img)) => {
            let mut fs = open(img);
            let p = a.get(3).map(|s| s.as_str()).unwrap_or("/");
            fs.walk(k, p, &mut |path, l| println!("{:<8} {}{}", sphere(l.sphere), path, if l.kind == NodeKind::Dir { "/" } else { "" }))
                .unwrap_or_else(|e| die(format!("{e:?}")));
        }
        (Some("df"), Some(img)) => {
            let fs = open(img);
            let u = fs.usage();
            println!("label   {}\nserial  {:016x}\nmounts  {}", fs.label(), fs.serial(), fs.mounts());
            println!("blocks  {} total, {} free ({} KiB free)", u.blocks, u.free_blocks, u.free_blocks * 4);
            println!("inodes  {} total, {} free", u.inodes, u.free_inodes);
        }
        (Some("check"), Some(img)) => { checked(img); }
        (Some("repair"), Some(img)) if a.len() == 4 => {
            let mut fs = open(img);
            let done = fs.repair(&Cred::KERNEL).unwrap_or_else(|e| die(format!("repair: {}", e.as_str())));
            for l in &done { println!("{l}"); }
            fs.sync().unwrap_or_else(|e| die(e.as_str()));
            save_new(&a[3], &fs.into_device().into_bytes());
            println!("{img}: {} repair(s), written to {}", done.len(), a[3]);
        }
        // Where the record of a file or folder is, for tests that damage it.
        (Some("record"), Some(img)) => {
            let path = need(&a, 3, "path");
            let mut fs = open(img);
            let ino = fs.stat(&Cred::KERNEL, &path).unwrap_or_else(|e| die(format!("{path}: {}", e.as_str()))).ino;
            println!("{}", fs.record_at(ino).unwrap_or_else(|| die("a shared volume keeps no table")));
        }
        (Some("snapshots"), Some(img)) => {
            let fs = open(img);
            for id in fs.snapshots(k).unwrap_or_else(|e| die(e.as_str())) { println!("{id}"); }
        }
        (Some("snapshot-ls"), Some(img)) => {
            let mut fs = open(img);
            let id = number(&a, 3, "snapshot ID");
            let path = a.get(4).map(String::as_str).unwrap_or("/");
            show_listing(fs.snapshot_list(k, id, path).unwrap_or_else(|e| die(e.as_str())));
        }
        (Some("snapshot-get"), Some(img)) => {
            let mut fs = open(img);
            let id = number(&a, 3, "snapshot ID");
            let path = need(&a, 4, "snapshot path");
            let out = need(&a, 5, "new output file");
            save_new(&out, &fs.snapshot_read_file(k, id, &path).unwrap_or_else(|e| die(e.as_str())));
        }
        (Some("snapshot-restore"), Some(img)) => {
            if a.len() != 6 || a[5] != "--include-historical-accounts" {
                die("restores the entire volume, including historical accounts and key wrappers; specify --include-historical-accounts to proceed");
            }
            let out = need(&a, 3, "new image path");
            let id = number(&a, 4, "snapshot ID");
            let mut fs = checked(img);
            let preserved = fs.snapshot_restore_offline(k, id).unwrap_or_else(|e| die(e.as_str()));
            let mut remounted = open_bytes(fs.into_device().into_bytes(), "restore candidate");
            check(&mut remounted, "restore candidate");
            save_new(&out, &remounted.into_device().into_bytes());
            println!("restored snapshot {id} to {out}; pre-restore state is snapshot {preserved}");
        }
        (Some(cmd @ ("snapshot-create" | "snapshot-delete" | "snapshot-gc" | "reflink")), Some(img)) => {
            let out = need(&a, 3, "new image path");
            let mut fs = open(img);
            let msg = match cmd {
                "snapshot-create" => format!("snapshot {}", fs.snapshot_create(k).unwrap_or_else(|e| die(e.as_str()))),
                "snapshot-delete" => {
                    fs.snapshot_delete(k, number(&a, 4, "snapshot ID")).unwrap_or_else(|e| die(e.as_str()));
                    "snapshot deleted; run snapshot-gc to reclaim retired blocks".into()
                }
                "snapshot-gc" => format!("{} reclamation steps",
                    fs.snapshot_collect(k, number(&a, 4, "transaction budget")).unwrap_or_else(|e| die(e.as_str()))),
                _ => {
                    fs.reflink(k, &need(&a, 4, "source path"), &need(&a, 5, "destination path"))
                        .unwrap_or_else(|e| die(e.as_str()));
                    "reflink created".into()
                }
            };
            save_new(&out, &fs.into_device().into_bytes());
            println!("{msg}: {out}");
        }
        (Some("recover"), Some(img)) => {
            let out = a.get(3).unwrap_or_else(|| die("recover: new image path required"));
            let fs = checked(img);
            save_new(out, &fs.into_device().into_bytes());
            println!("recovered copy: {out}");
        }
        (Some("backup-keygen"), Some(out)) if a.len() == 3 => {
            save_new(out, &aurora_crypto::rng::bytes::<32>());
        }
        (Some(cmd @ ("backup-seal" | "backup-open")), Some(source)) if a.len() == 5 => {
            let out = &a[3];
            let key: [u8; 32] = read_regular(&a[4], 32).try_into()
                .unwrap_or_else(|_| die("backup key must contain exactly 32 bytes; use backup-keygen"));
            if cmd == "backup-seal" {
                let mut fs = open_bytes(read_regular(source, MAX_BACKUP_IMAGE), source);
                check(&mut fs, source);
                save_new(out, &seal_backup(&key, &fs.into_device().into_bytes()));
            } else {
                let bytes = read_regular(source, MAX_BACKUP_IMAGE + BACKUP_MAGIC.len() + aurora_crypto::aead::OVERHEAD);
                let image = open_backup(&key, &bytes).unwrap_or_else(|| die("backup authentication failed"));
                let mut restored = open_bytes(image, "backup restore candidate");
                check(&mut restored, "backup restore candidate");
                save_new(out, &restored.into_device().into_bytes());
            }
        }
        (Some("tm-stores"), Some(img)) => {
            for mut v in volumes(img) {
                for name in vfs::backup::stores(&mut *v) { println!("{}  {} \"{}\"", name, v.fs_name(), v.label()); }
            }
        }
        (Some(cmd @ ("tm-list" | "tm-verify")), Some(img)) if a.len() == 4 => {
            let (mut v, s) = store(img, &a[3]);
            if cmd == "tm-list" {
                let times = s.snapshots(&mut *v).unwrap_or_else(|e| die(e.as_str()));
                for (i, t) in times.iter().enumerate() {
                    let items = s.load(&mut *v, *t).unwrap_or_default();
                    let files = items.iter().filter(|i| !i.dir).count();
                    let bytes: u64 = items.iter().filter(|i| !i.dir).map(|i| i.size).sum();
                    println!("{:>3}  {}  {} files, {} bytes", i + 1, time(*t), files, bytes);
                }
            } else {
                let problems = s.verify(&mut *v).unwrap_or_else(|e| die(e.as_str()));
                if problems.is_empty() { println!("every snapshot and object opens and matches"); }
                else { for p in &problems { println!("{p}"); } exit(1); }
            }
        }
        (Some("tm-restore"), Some(img)) if a.len() == 7 => {
            let (mut v, s) = store(img, &a[3]);
            let times = s.snapshots(&mut *v).unwrap_or_else(|e| die(e.as_str()));
            let t = match a[4].as_str() {
                "latest" => *times.last().unwrap_or_else(|| die("the store holds no snapshots")),
                n => *n.parse::<usize>().ok().and_then(|n| n.checked_sub(1)).and_then(|i| times.get(i)).unwrap_or_else(|| die(format!("no snapshot {n} (see tm-list)"))),
            };
            let items = s.load(&mut *v, t).unwrap_or_else(|e| die(e.as_str()));
            let want = a[5].trim_end_matches('/');
            let dest = std::path::Path::new(&a[6]);
            if dest.exists() { die(format!("{}: already exists; give a new folder", a[6])); }
            let mut n = 0;
            // (The main folder has an entry only for what it has of its own, such as quotas.)
            for item in items.iter().filter(|i| i.path != "/" && (i.path == want || i.path.starts_with(&format!("{want}/")) || want.is_empty())) {
                // Paths come from the store: refuse any that could climb out of the destination.
                let rel = item.path.trim_start_matches('/');
                if rel.split('/').any(|c| c.is_empty() || c == "." || c == "..") { die(format!("refusing unsafe path {:?} in the snapshot", item.path)); }
                let out = dest.join(rel);
                if item.dir { std::fs::create_dir_all(&out).unwrap_or_else(|e| die(format!("{}: {e}", out.display()))); continue; }
                if let Some(p) = out.parent() { std::fs::create_dir_all(p).unwrap_or_else(|e| die(format!("{}: {e}", p.display()))); }
                let mut to = File::create(&out).unwrap_or_else(|e| die(format!("{}: {e}", out.display())));
                s.each_piece(&mut *v, item, &mut |p| { to.write_all(p).unwrap_or_else(|e| die(format!("{}: {e}", out.display()))); Ok(()) })
                    .unwrap_or_else(|e| { let _ = std::fs::remove_file(&out); die(format!("{}: {}", item.path, e.as_str())) });
                n += 1;
            }
            if n == 0 && !items.iter().any(|i| i.path == want) { die(format!("{want}: not in snapshot {}", a[4])); }
            println!("restored {n} file(s) from the snapshot of {} to {}", time(t), dest.display());
        }
        (Some("tm-rebuild"), Some(img)) if a.len() == 6 || a.len() == 7 => {
            // Full-system recovery onto replacement storage: a new AuraFS volume with the system files of this
            // build, then everything the snapshot holds (accounts and their key vaults, settings, every
            // user's files), with the owners, spheres, labels, tags and access lists it had.
            let (mut v, s) = store(img, &a[3]);
            let times = s.snapshots(&mut *v).unwrap_or_else(|e| die(e.as_str()));
            let t = match a[4].as_str() {
                "latest" => *times.last().unwrap_or_else(|| die("the store holds no snapshots")),
                n => *n.parse::<usize>().ok().and_then(|n| n.checked_sub(1)).and_then(|i| times.get(i)).unwrap_or_else(|| die(format!("no snapshot {n} (see tm-list)"))),
            };
            let items = s.load(&mut *v, t).unwrap_or_else(|e| die(e.as_str()));
            let need: u64 = items.iter().filter(|i| !i.dir).map(|i| i.size).sum();
            let mib: usize = a.get(6).map(|m| m.parse().unwrap_or_else(|_| die("size must be a number of MiB"))).unwrap_or(64);
            if (need as usize) > mib * 1024 * 1024 / 2 { die(format!("{mib} MiB is too small for {need} bytes of files; give a larger size")); }
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
            let disk = RamDisk::new(mib.checked_mul(1024 * 1024 / BLOCK).unwrap_or_else(|| die("image too large")));
            let mut fs = AuraFs::format_with_compression(disk, "Aurora Disk", now, aurora_crypto::rng::u64(), Compression::None)
                .unwrap_or_else(|e| die(format!("format: {e:?}")));
            aush::seed::populate(&mut fs, None).unwrap_or_else(|e| die(format!("seed: {e:?}")));
            let (files, dirs, private) = rebuild(&s, &mut *v, items, &mut fs).unwrap_or_else(|e| die(e));
            fs.sync().unwrap_or_else(|e| die(format!("sync: {e:?}")));
            check(&mut fs, "rebuilt volume");
            save_new(&a[5], &fs.into_device().into_bytes());
            println!("rebuilt {} from the snapshot of {}: {files} file(s), {dirs} folder(s)", a[5], time(t));
            if private > 0 {
                println!("note: {private} private file(s) are stored unencrypted until their owner signs in (the admin's sign-in seals every escrowed account); keep the image private until then");
            }
        }
        _ => {
            eprintln!("usage: aurafs <command> <img> [arguments]\n  mkfs|ls|cat|get|raw|tree|df|check|recover\n  repair <img> <new-image>; record <img> <path>\n  snapshots|snapshot-create|snapshot-delete|snapshot-ls|snapshot-get|snapshot-gc|snapshot-restore|reflink\n  backup-keygen <new-key>\n  backup-seal|backup-open <source> <new-output> <key-file>\n  tm-stores <disk>; tm-list|tm-verify <disk> <store>; tm-restore <disk> <store> <n|latest> <path> <new-dir>\n  tm-rebuild <disk> <store> <n|latest> <new-image> [MiB]");
            exit(2)
        }
    }
}

/// Everything a snapshot holds, onto a system that was just set up. Answers how many files, new folders and private files.
fn rebuild(s: &vfs::backup::Store, v: &mut dyn vfs::Volume, mut items: Vec<vfs::backup::Item>, fs: &mut AuraFs<RamDisk>) -> Result<(u32, u32, u32), String> {
    let k = &Cred::KERNEL;
    items.sort_by(|x, y| x.path.cmp(&y.path));
    let (mut files, mut dirs, mut private) = (0u32, 0u32, 0u32);
    for item in &items {
        let rel = item.path.trim_start_matches('/');
        if item.path != "/" && rel.split('/').any(|c| c.is_empty() || c == "." || c == "..") { return Err(format!("refusing unsafe path {:?} in the snapshot", item.path)); }
        let new = fs.stat(k, &item.path).is_err();
        // A file the system seeded (a default setting) gives way to the one in the backup.
        if !item.dir && !new { fs.remove(k, &item.path).map_err(|e| format!("{}: {}", item.path, e.as_str()))?; }
        s.put_back(v, item, fs, &item.path).map_err(|e| format!("{}: {}", item.path, e.as_str()))?;
        if item.dir { dirs += new as u32; continue; }
        files += 1;
        if item.sphere == aurafs::Sphere::Private { private += 1; }
    }
    Ok((files, dirs, private))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A system with somebody's files is backed up and comes back on a new disk, on which the system's own folders are already.
    #[test]
    fn a_system_is_rebuilt_from_its_backup() {
        let k = &Cred::KERNEL;
        let fresh = |serial| { let mut fs = AuraFs::format_with_compression(RamDisk::new(8192), "Aurora Disk", 1_000, serial, Compression::None).unwrap(); aush::seed::populate(&mut fs, None).unwrap(); fs };
        let mut old = fresh(1);
        old.provision_dir("/home", 0, Sphere::System).or_else(|e| if e == aurafs::FsError::Exists { Ok(()) } else { Err(e) }).unwrap();
        old.provision_dir("/home/kim", 1007, Sphere::Private).unwrap();
        old.provision_file("/home/kim/letter.txt", 1007, Sphere::Private, NodeKind::File, b"dear reader").unwrap();
        old.write_file(k, "/Applications/note.txt", b"for everyone", false).unwrap();
        old.xattr_set(k, "/Applications", "user.color", Some(b"green")).unwrap();
        old.chown(k, "/tmp", 1007).unwrap();
        let mut disk = vfs::fat::Fat::mount(vfs::MemDisk(vfs::fat::floppy_image("BACKUP", 1)), false).unwrap();
        let (store, _) = vfs::backup::create(&mut disk, "testbox", b"correct horse", aurora_crypto::kdf::Cost { m_kib: 8, t: 1, p: 1 }).unwrap();
        store.backup(&mut old, &mut disk, 2_000, &[]).unwrap();
        let items = store.load(&mut disk, 2_000).unwrap();
        let mut new = fresh(3);
        let (files, _, private) = rebuild(&store, &mut disk, items, &mut new).unwrap();
        assert!(files >= 2 && private >= 1, "{files} {private}");
        assert_eq!(new.read_file(k, "/home/kim/letter.txt").unwrap(), b"dear reader");
        assert_eq!(new.read_file(k, "/Applications/note.txt").unwrap(), b"for everyone");
        assert_eq!(new.xattr_get(k, "/Applications", "user.color").unwrap(), b"green");
        for p in ["/home/kim", "/home/kim/letter.txt", "/tmp", "/Applications"] {
            let (a, b) = (old.stat(k, p).unwrap(), new.stat(k, p).unwrap());
            assert_eq!((a.owner, a.sphere), (b.owner, b.sphere), "{p}");
        }
    }

    #[test]
    fn backup_rejects_tampering_truncation_trailing_data_and_wrong_key() {
        let key = [7; 32];
        let plaintext = [1; 4096];
        let mut backup = seal_backup(&key, &plaintext);
        assert_eq!(open_backup(&key, &backup).as_deref(), Some(plaintext.as_slice()));
        assert_ne!(backup, seal_backup(&key, &plaintext));
        assert!(open_backup(&[8; 32], &backup).is_none());
        assert!(open_backup(&key, &backup[..backup.len() - 1]).is_none());
        backup.push(0);
        assert!(open_backup(&key, &backup).is_none());
        backup.pop();
        for i in [0, BACKUP_MAGIC.len(), BACKUP_MAGIC.len() + aurora_crypto::aead::NONCE, backup.len() - 1] {
            backup[i] ^= 1;
            assert!(open_backup(&key, &backup).is_none());
            backup[i] ^= 1;
        }
    }
}
