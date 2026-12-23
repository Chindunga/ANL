//! Offline EFI update manifest signer/verifier. Does not touch boot slots.
use aurora_crypto::{sign, update};
use std::{fs::{File, OpenOptions}, io::{Read, Write}, process::exit};

/// The console ABI table this tool was built with (the image it signs is built from the same tree).
#[path = "../../../../abi/syscall.rs"]
#[allow(dead_code, unused_imports)]
mod sysabi;

/// What an image built from this tree is compatible with.
fn this_tree() -> update::Compat {
    update::Compat { abi_major: 1, abi_minor: sysabi::ABI_MINOR as u16, fs_min: aurafs::OLDEST_VERSION as u16, fs_max: aurafs::SHARED_VERSION as u16 }
}

fn die(error: impl std::fmt::Display) -> ! { eprintln!("aurora-update: {error}"); exit(1) }

fn read(path: &str, max: usize, private: bool) -> Vec<u8> {
    let file = File::open(path).unwrap_or_else(|e| die(format!("{path}: {e}")));
    let md = file.metadata().unwrap_or_else(|e| die(e));
    if !md.is_file() || md.len() > max as u64 { die(format!("{path}: not a regular file within the size limit")); }
    #[cfg(unix)]
    if private {
        use std::os::unix::fs::PermissionsExt;
        if md.permissions().mode() & 0o077 != 0 { die("signing seed is accessible to group or others"); }
    }
    let mut out = Vec::new();
    file.take(max as u64 + 1).read_to_end(&mut out).unwrap_or_else(|e| die(e));
    if out.len() > max { die(format!("{path}: size limit exceeded")); }
    out
}

fn key(path: &str, private: bool) -> [u8; 32] {
    read(path, 32, private).try_into().unwrap_or_else(|_| die("expected an exact 32-byte key"))
}

fn write_new(path: &str, data: &[u8]) {
    let mut f = OpenOptions::new().write(true).create_new(true).open(path)
        .unwrap_or_else(|e| die(format!("{path}: {e}")));
    f.write_all(data).and_then(|_| f.sync_all()).unwrap_or_else(|e| die(format!("{path}: incomplete output: {e}")));
}

fn main() {
    const MAX_IMAGE: usize = 64 * 1024 * 1024;
    let args: Vec<String> = std::env::args().collect();
    let args: Vec<&str> = args.iter().skip(1).map(String::as_str).collect();
    match args.as_slice() {
        ["pub", seed, out] => write_new(out, &sign::public_of(&key(seed, true))),
        ["sign", seed, generation, image, out] => {
            let generation = generation.parse().unwrap_or_else(|_| die("expected a positive integer generation"));
            let payload = read(image, MAX_IMAGE, false);
            let manifest = update::sign_manifest_v2(&key(seed, true), generation, &payload, this_tree())
                .unwrap_or_else(|e| die(format!("signing failed: {e:?}")));
            write_new(out, &manifest);
        }
        // For tests of the boot selector's check: a manifest with a chosen record, e.g. "1.24" "1-4".
        ["sign-as", seed, generation, image, out, abi, fs] => {
            let generation = generation.parse().unwrap_or_else(|_| die("expected a positive integer generation"));
            let n = |s: &str| s.parse::<u16>().unwrap_or_else(|_| die("expected ABI as MAJOR.MINOR and formats as MIN-MAX"));
            let (am, an) = abi.split_once('.').unwrap_or_else(|| die("expected ABI as MAJOR.MINOR"));
            let (f0, f1) = fs.split_once('-').unwrap_or_else(|| die("expected formats as MIN-MAX"));
            let c = update::Compat { abi_major: n(am), abi_minor: n(an), fs_min: n(f0), fs_max: n(f1) };
            let payload = read(image, MAX_IMAGE, false);
            let manifest = update::sign_manifest_v2(&key(seed, true), generation, &payload, c)
                .unwrap_or_else(|e| die(format!("signing failed: {e:?}")));
            write_new(out, &manifest);
        }
        ["verify", trusted_key, image, manifest] => {
            let manifest = read(manifest, update::MANIFEST_MAX, false);
            let payload = read(image, MAX_IMAGE, false);
            let verified = update::verify_manifest(&key(trusted_key, false), &manifest, &payload)
                .unwrap_or_else(|e| die(format!("verification failed: {e:?}")));
            println!("verified generation {} (SHA-256 {})", verified.generation(), aurora_crypto::hex(&verified.digest()));
            match verified.compat() {
                Some(c) => println!("compatible with ABI {}.{} and AuraFS formats {} to {}", c.abi_major, c.abi_minor, c.fs_min, c.fs_max),
                None => println!("no compatibility record (version 1 manifest)"),
            }
        }
        _ => die("usage: aurora-update pub <seed> <new-pub> | sign <seed> <generation> <efi> <new-manifest> | sign-as <seed> <generation> <efi> <new-manifest> <abi MAJOR.MINOR> <formats MIN-MAX> | verify <trusted-pub> <efi> <manifest>"),
    }
}
