//! `aurafs` - host tool for AuraFS disk images.
//!   aurafs mkfs <img> [MiB] [none|lz4|zstd] [v4]  format + seed the standard tree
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
//! Read commands never write the image back (mount count stays unchanged).
use aurafs::{AuraFs, Compression, Cred, NodeKind, RamDisk, Sphere, BLOCK};
use std::{fs::{File, OpenOptions}, io::{Read, Write}, process::exit};

const BACKUP_MAGIC: &[u8] = b"Aurora AuraFS backup v1\0";
const MAX_BACKUP_IMAGE: usize = 256 * 1024 * 1024;

fn die(m: impl std::fmt::Display) -> ! { eprintln!("aurafs: {m}"); exit(1) }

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
        _ => {
            eprintln!("usage: aurafs <command> <img> [arguments]\n  mkfs|ls|cat|get|raw|tree|df|check|recover\n  snapshots|snapshot-create|snapshot-delete|snapshot-ls|snapshot-get|snapshot-gc|snapshot-restore|reflink\n  backup-keygen <new-key>\n  backup-seal|backup-open <source> <new-output> <key-file>");
            exit(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
