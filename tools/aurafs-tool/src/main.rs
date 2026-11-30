//! `aurafs` - host tool for AuraFS disk images.
//!   aurafs mkfs <img> [MiB] [none|lz4|zstd]   format + seed the standard tree
//!   aurafs ls   <img> [path]
//!   aurafs cat  <img> <path>
//!   aurafs tree <img> [path]
//!   aurafs df   <img>
//!   aurafs check <img>           check after replaying only in memory
//!   aurafs recover <img> <new>   write a checked copy, never replace a file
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
            let mut fs = AuraFs::format_with_compression(RamDisk::new(mib * 1024 * 1024 / BLOCK),
                    "Aurora Disk", now, now ^ 0xA0A0_5EED, compression)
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
            for l in fs.list(k, p).unwrap_or_else(|e| die(format!("{p}: {e:?}"))) {
                let d = if l.kind == NodeKind::Dir { "/" } else { "" };
                println!("{:<8} {:>5} {:>9}  {}{}", sphere(l.sphere), l.owner, l.size, l.name, d);
            }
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
        (Some("recover"), Some(img)) => {
            let out = a.get(3).unwrap_or_else(|| die("recover: new image path required"));
            let fs = checked(img);
            use std::os::unix::fs::OpenOptionsExt;
            let mut options = OpenOptions::new();
            options.write(true).create_new(true).mode(0o600);
            let mut file = options.open(out).unwrap_or_else(|e| die(format!("{out}: {e}")));
            file.write_all(&fs.into_device().into_bytes()).and_then(|_| file.sync_all())
                .unwrap_or_else(|e| die(format!("{out}: incomplete output, discard it: {e}")));
            println!("recovered copy: {out}");
        }
        _ => { eprintln!("usage: aurafs mkfs|ls|cat|get|raw|tree|df|check|recover <img> [path|MiB|new-image]"); exit(2) }
    }
}
