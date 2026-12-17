//! aurora-revoke: writes a revocation list signed with the AuroraOS build key.
//!
//!   aurora-revoke <key-dir> <out-file> <generation> <entry>...
//!
//! Entries: `image:<signed file>` (revokes that exact signed program, driver or package),
//! `sha256:<hex>` (the same, by digest), `package:<name>:<version>` (that app and every earlier version), `developer:<id>` (every package that
//! developer signed, and their certificate).
//! Each list replaces the one before it on a machine, so it must carry every entry still wanted, and its
//! generation must be higher. Install it with `trust revoke <file>` (admin).
use aurora_crypto::{hex, sha256, sign};
use std::{fs, io::Read, path::Path, process::exit};

fn die(m: impl std::fmt::Display) -> ! { eprintln!("aurora-revoke: {}", m); exit(1) }

fn main() {
    let a: Vec<String> = std::env::args().collect();
    if a.len() < 5 { eprintln!("usage: aurora-revoke <key-dir> <out-file> <generation> <image:FILE | sha256:HEX | package:NAME:VERSION | developer:ID>..."); exit(2); }
    let kp = Path::new(&a[1]).join("signing.key");
    let mut f = fs::File::open(&kp).unwrap_or_else(|e| die(format!("{}: {}", kp.display(), e)));
    let meta = f.metadata().unwrap_or_else(|e| die(e));
    #[cfg(unix)]
    { use std::os::unix::fs::PermissionsExt; if meta.permissions().mode() & 0o077 != 0 { die("signing key is accessible to group or others"); } }
    if meta.len() != 32 { die("expected a 32-byte signing key"); }
    let mut seed = [0u8; 32];
    f.read_exact(&mut seed).unwrap_or_else(|e| die(e));
    let generation: u64 = a[3].parse().ok().filter(|g| *g > 0).unwrap_or_else(|| die("the generation is a number from 1"));
    let mut body = format!("aurora-revocation 1\ngeneration {}\n", generation);
    for e in &a[4..] {
        if let Some(p) = e.strip_prefix("image:") {
            let bytes = fs::read(p).unwrap_or_else(|x| die(format!("{}: {}", p, x)));
            let name = Path::new(p).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            body.push_str(&format!("image {} {}\n", hex(&sha256(&[&bytes])), name));
        } else if let Some(h) = e.strip_prefix("sha256:") {
            body.push_str(&format!("image {}\n", h.to_lowercase()));
        } else if let Some(p) = e.strip_prefix("package:") {
            let (n, v) = p.split_once(':').unwrap_or_else(|| die("package:<name>:<version>"));
            body.push_str(&format!("package {} {}\n", n, v));
        } else if let Some(d) = e.strip_prefix("developer:") {
            body.push_str(&format!("developer {}\n", d));
        } else { die(format!("unknown entry {}", e)); }
    }
    apppkg::Revocation::parse(body.as_bytes()).unwrap_or_else(|e| die(e));
    let signed = sign::sign_program(&seed, apppkg::REVOCATION_NAME, body.as_bytes());
    fs::write(&a[2], &signed).unwrap_or_else(|e| die(e));
    println!("aurora-revoke: generation {} with {} entr{} written to {}", generation, a.len() - 4, if a.len() == 5 { "y" } else { "ies" }, a[2]);
}
