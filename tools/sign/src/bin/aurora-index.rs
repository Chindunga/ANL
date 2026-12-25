//! aurora-index: writes the signed list of updates a web server offers.
//!
//!   aurora-index <key-dir> <folder> [--days <n>] [--deltas] [--with <key-dir> <certificate>]
//!   aurora-index certify <key-dir> <public-key-file> <last-day> <out-file>
//!
//! The folder holds signed packages (`*.aap`), deltas (`*.aad`, made by `aurora-delta`) and perhaps a revocation list
//! (`revoked`, made by `aurora-revoke`), in subfolders if wanted. A version of the system itself is two files, the image
//! that the boot selector starts and its manifest (made by `aurora-update sign`): `<name>-<x.y.z>.efi` and
//! `<name>-<x.y.z>.man`. The list is written as `list` into the folder: put the
//! folder on any web server and set its address on a computer with `config set update-server https://…/list`.
//!
//! Every list has a number, one more than the list that is there. It counts for 14 days or as `--days` says, so it has to
//! be made anew before that, even if nothing changed: a computer that is shown an old list says so instead of believing
//! that there is nothing new. `--deltas` makes the missing deltas from every older version in the folder to the newest.
//!
//! The list is signed with the build key in <key-dir>, or, so that the build key need not be where lists are made, with
//! the key in the folder after `--with` and the certificate that `aurora-index certify` made for it with the build key.
//! Whoever holds that key can offer packages and hide them, never make one.
use apppkg::updates::{self, Item, List, What};
use apppkg::Revocation;
use aurora_crypto::{sha256, sign};
use std::path::{Path, PathBuf};
use std::{fs, process::exit};

fn die(m: impl std::fmt::Display) -> ! { eprintln!("aurora-index: {}", m); exit(1) }
fn usage() -> ! { eprintln!("usage: aurora-index <key-dir> <folder> [--days <n>] [--deltas] [--with <key-dir> <certificate>]\n       aurora-index certify <key-dir> <public-key-file> <last-day> <out-file>"); exit(2) }

fn seed(dir: &str) -> [u8; 32] {
    let p = Path::new(dir).join("signing.key");
    #[cfg(unix)]
    { use std::os::unix::fs::PermissionsExt; if fs::metadata(&p).is_ok_and(|m| m.permissions().mode() & 0o077 != 0) { die("signing key is accessible to group or others"); } }
    let k = fs::read(&p).unwrap_or_else(|e| die(format!("{}: {}", p.display(), e)));
    k.try_into().unwrap_or_else(|_| die("expected a 32-byte signing key"))
}

fn files(dir: &Path, out: &mut Vec<PathBuf>) {
    let mut v: Vec<PathBuf> = fs::read_dir(dir).unwrap_or_else(|e| die(format!("{}: {}", dir.display(), e))).filter_map(|e| Some(e.ok()?.path())).collect();
    v.sort();
    for p in v { if p.is_dir() { files(&p, out); } else { out.push(p); } }
}

/// The day `n` days from now.
fn day(n: u64) -> (u16, u8, u8) { updates::date(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs() + n * 86_400) }

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let a: Vec<&str> = a.iter().map(String::as_str).collect();
    if let ["certify", keys, public, until, out] = a[..] {
        let key: [u8; 32] = fs::read(public).unwrap_or_else(|e| die(format!("{}: {}", public, e))).try_into().unwrap_or_else(|_| die("expected a 32-byte public key"));
        let until = apppkg::developer::parse_date(until).unwrap_or_else(|| die("the last day is written 2027-12-31"));
        fs::write(out, updates::certify(&seed(keys), &key, until)).unwrap_or_else(|e| die(format!("{}: {}", out, e)));
        println!("aurora-index: {} may sign lists until {}", sign::fingerprint(&key), apppkg::developer::date_text(until));
        return;
    }
    let [keys, folder, ref more @ ..] = a[..] else { usage() };
    let (mut days, mut deltas, mut with) = (14, false, None);
    let mut more = more.iter().copied();
    while let Some(o) = more.next() {
        match o {
            "--days" => days = more.next().and_then(|n| n.parse().ok()).filter(|n| (0..=366).contains(n)).unwrap_or_else(|| die("--days takes a number up to 366")),
            "--deltas" => deltas = true,
            "--with" => with = Some((more.next().unwrap_or_else(|| usage()), more.next().unwrap_or_else(|| usage()))),
            _ => usage(),
        }
    }
    let (root, folder) = (seed(keys), Path::new(folder));
    let public = sign::public_of(&root);
    let list = folder.join(updates::LIST_FILE);
    // The number goes on from the list that is there, even if that one's own days or its key's are over.
    let last = fs::read(&list).ok().map(|f| updates::open(&public, &f, (0, 0, 0)).unwrap_or_else(|e| die(format!("{}: {}; take it away to begin at 1 again (computers that saw a higher number will not take that)", list.display(), e))).generation);
    let mut all = Vec::new();
    files(folder, &mut all);
    let mut packages: Vec<(apppkg::Manifest, Vec<u8>)> = Vec::new();
    let mut texts = std::collections::HashMap::new();
    let mut items: Vec<Item> = Vec::new();
    let mut add = |p: &Path, b: &[u8], what: What| {
        let path = p.strip_prefix(folder).ok().and_then(|p| p.to_str()).unwrap_or_else(|| die(format!("{}: not a usable name", p.display()))).replace('\\', "/");
        if !updates::path_ok(&path) { die(format!("{}: names on the server have letters, digits, dots, dashes and underscores only", p.display())); }
        items.push(Item { size: b.len() as u64, sha256: sha256(&[b]), path, what });
    };
    for p in &all {
        let b = fs::read(p).unwrap_or_else(|e| die(format!("{}: {}", p.display(), e)));
        let bad = |e: &str| -> ! { die(format!("{}: {}", p.display(), e)) };
        match p.extension().and_then(|e| e.to_str()) {
            Some("aap") => {
                let m = apppkg::open(&public, &b).unwrap_or_else(|e| bad(e)).manifest;
                if packages.iter().any(|(o, _)| o.name == m.name && o.version == m.version) { bad("this version is there twice"); }
                texts.insert((m.name.clone(), m.version), String::from_utf8_lossy(&b[6..6 + u16::from_le_bytes([b[4], b[5]]) as usize]).into_owned());
                add(p, &b, What::Package(m.clone()));
                packages.push((m, b));
            }
            Some("aad") => { let h = apppkg::delta::header(&b).unwrap_or_else(|e| bad(e)).0; add(p, &b, What::Delta { name: h.name, from: h.from, to: h.to }); }
            Some("efi") => {
                let version = p.file_stem().and_then(|s| s.to_str()).and_then(|s| s.rsplit_once('-')).and_then(|(_, v)| apppkg::parse_version(v)).unwrap_or_else(|| bad("a system is called <name>-<x.y.z>.efi"));
                let man = p.with_extension("man");
                let m = fs::read(&man).unwrap_or_else(|e| die(format!("{}: {}", man.display(), e)));
                if b.len() as u64 > updates::SYSTEM_MAX { bad("too large for the boot selector"); }
                let s = updates::System::new(version, &m, b.len() as u64, &sha256(&[&b])).unwrap_or_else(|| bad("the manifest beside it is not of this image"));
                add(p, &b, What::System(s));
            }
            _ if p.file_name().is_some_and(|n| n == updates::REVOKED_FILE) => {
                let (sign::Check::Valid, body) = sign::verify_program(&public, apppkg::REVOCATION_NAME, &b) else { bad("not signed by the build key") };
                add(p, &b, What::Revoked(Revocation::parse(body).unwrap_or_else(|e| bad(e)).generation));
            }
            _ => {}
        }
    }
    if deltas {
        for (new, to) in &packages {
            if packages.iter().any(|(o, _)| o.name == new.name && o.version > new.version) { continue; }
            for (old, from) in packages.iter().filter(|(o, _)| o.name == new.name && o.version < new.version) {
                let p = folder.join(updates::delta_file(&new.name, old.version, new.version));
                if p.exists() { continue; }
                let d = apppkg::delta::make(&new.name, old.version, new.version, from, to).unwrap_or_else(|e| die(e));
                if d.len() * 2 >= to.len() { continue; }
                fs::write(&p, &d).unwrap_or_else(|e| die(format!("{}: {}", p.display(), e)));
                add(&p, &d, What::Delta { name: new.name.clone(), from: old.version, to: new.version });
            }
        }
    }
    let l = List { generation: last.unwrap_or(0) + 1, made: day(0), until: day(days), items };
    let text = l.text(&|i| texts.get(&(i.name().to_string(), i.version())).cloned().unwrap_or_default());
    let signed = match with {
        None => updates::sign(&root, None, &text),
        Some((k, c)) => updates::sign(&seed(k), Some(&fs::read(c).unwrap_or_else(|e| die(format!("{}: {}", c, e)))), &text),
    };
    // What a computer would say to it.
    let back = updates::open(&public, &signed, day(0)).unwrap_or_else(|e| die(e));
    if back != l { die("the list does not read as it was written"); }
    // Never half a list, should somebody fetch it now.
    let new = folder.join(".list.new");
    fs::write(&new, &signed).and_then(|()| fs::rename(&new, &list)).unwrap_or_else(|e| die(format!("{}: {}", list.display(), e)));
    let n = |f: fn(&What) -> bool| l.items.iter().filter(|i| f(&i.what)).count();
    let systems = match n(|w| matches!(w, What::System(_))) { 0 => String::new(), k => format!(", {} system(s)", k) };
    println!("aurora-index: list {} with {} package(s), {} delta(s){}{} written to {}; it counts until {}", l.generation, n(|w| matches!(w, What::Package(_))), n(|w| matches!(w, What::Delta { .. })), systems,
        if n(|w| matches!(w, What::Revoked(_))) > 0 { ", a revocation list" } else { "" }, list.display(), apppkg::developer::date_text(l.until));
}
