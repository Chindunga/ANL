//! `aurafs` - host tool for AuraFS disk images.
//!   aurafs mkfs <img> [MiB] [none|lz4|zstd] [v4]  format + seed the standard tree
//!   aurafs ls   <img> [path]
//!   aurafs cat  <img> <path>
//!   aurafs tree <img> [path]
//!   aurafs df   <img>
//!   aurafs check <img>           check after replaying only in memory
//!   aurafs recover <img> <new>   write a checked copy, never replace a file
//!   aurafs snapshot-create|snapshot-delete|snapshot-gc <img> <new> [id|budget]
//!   aurafs snapshots <img>
//!   aurafs snapshot-ls|snapshot-get <img> <id> <path> [output]
//!   aurafs reflink <img> <new> <source-path> <destination-path>
//! Read commands never write the image back (mount count stays unchanged).
use aurafs::{AuraFs, Compression, Cred, NodeKind, RamDisk, Sphere, BLOCK};
use std::{fs::OpenOptions, io::Write, process::exit};

fn die(m: impl std::fmt::Display) -> ! { eprintln!("aurafs: {m}"); exit(1) }

fn open(img: &str) -> AuraFs<RamDisk> {
    let data = std::fs::read(img).unwrap_or_else(|e| die(format!("{img}: {e}")));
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
    let r = fs.check().unwrap_or_else(|e| die(format!("check: {e:?}")));
    for err in &r.errors { eprintln!("aurafs: {err}"); }
    if !r.errors.is_empty() { die("consistency check failed"); }
    println!("{img}: clean after in-memory replay ({} replayed, {} directories, {} files, {} blocks used)",
             fs.journal_stats().replayed, r.dirs, r.files, r.blocks_used);
    fs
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
                None | Some("v3") => AuraFs::format_with_compression,
                Some("v4") => AuraFs::format_shared,
                _ => die("format must be v3 or v4"),
            };
            let mut fs = format(disk, "Aurora Disk", now, now ^ 0xA0A0_5EED, compression)
                .unwrap_or_else(|e| die(format!("format: {e:?}")));
            aush::seed::populate(&mut fs, None).unwrap_or_else(|e| die(format!("seed: {e:?}")));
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
        _ => {
            eprintln!("usage: aurafs <command> <img> [arguments]\n  mkfs|ls|cat|get|raw|tree|df|check|recover\n  snapshots|snapshot-create|snapshot-delete|snapshot-ls|snapshot-get|snapshot-gc|reflink");
            exit(2)
        }
    }
}
