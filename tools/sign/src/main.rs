//! aurora-sign: signs user programs with the AuroraOS build key.
//!
//!   aurora-sign <key-dir> <out-dir> <program>...
//!
//! The 32-byte Ed25519 seed lives in `<key-dir>/signing.key` (created from
//! /dev/urandom the first time, mode 0600); the public key is written to
//! `<key-dir>/signing.pub` for the kernel to embed. Each program is written
//! to `<out-dir>/<name>` with the `AURASIG1` trailer appended, and packed (`apppkg::packed`) to `<name>.z`, which is
//! what the kernel's image has.
use aurora_crypto::sign;
mod starts;
use std::{fs, io::{self, Read, Write}, path::Path, process::exit};

fn load_or_create_key(path: &Path) -> io::Result<[u8; 32]> {
    let mut seed = [0u8; 32];
    match fs::File::open(path) {
        Ok(mut key) => {
            let meta = key.metadata()?;
            if !meta.is_file() || meta.len() != 32 {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "expected a 32-byte regular signing key"));
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if meta.permissions().mode() & 0o077 != 0 {
                    return Err(io::Error::new(io::ErrorKind::PermissionDenied, "signing key is accessible to group or others"));
                }
            }
            key.read_exact(&mut seed)?;
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            fs::File::open("/dev/urandom")?.read_exact(&mut seed)?;
            let mut options = fs::OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let mut key = options.open(path)?;
            key.write_all(&seed)?;
            key.sync_all()?;
            eprintln!("aurora-sign: created a new build key {}", path.display());
        }
        Err(e) => return Err(e),
    }
    Ok(seed)
}

/// Writes a signed program, and the packed one.
fn put(to: &Path, name: &str, signed: &[u8]) {
    let packed = apppkg::packed::pack(signed);
    assert!(apppkg::packed::unpack(&packed).is_some_and(|b| b == signed));
    for (name, body) in [(name.to_string(), signed), (format!("{name}.z"), &packed[..])] {
        fs::write(to.join(&name), body).unwrap_or_else(|e| { eprintln!("aurora-sign: {name}: {e}"); exit(1) });
    }
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    if a.len() < 4 { eprintln!("usage: aurora-sign <key-dir> <out-dir> <program>..."); exit(2); }
    let (kd, od) = (Path::new(&a[1]), Path::new(&a[2]));
    fs::create_dir_all(kd).and_then(|_| fs::create_dir_all(od)).unwrap_or_else(|e| { eprintln!("aurora-sign: {}", e); exit(1) });
    let kp = kd.join("signing.key");
    let seed = load_or_create_key(&kp).unwrap_or_else(|err| {
        eprintln!("aurora-sign: {}: {err}", kp.display());
        exit(1)
    });
    let pk = sign::public_of(&seed);
    fs::write(kd.join("signing.pub"), pk).expect("write public key");
    for p in &a[3..] {
        // `app:<manifest>:<elf>[:<file>]` builds and signs an app package, written as `<file>.aap` (by default
        // the manifest's name; another file name keeps a second version of the same app beside the first).
        if let Some(spec) = p.strip_prefix("app:") {
            let (m, rest) = spec.split_once(':').unwrap_or_else(|| { eprintln!("aurora-sign: app:<manifest>:<elf>[:<file>]"); exit(2) });
            let (e, file) = match rest.split_once(':') { Some((e, f)) => (e, Some(f)), None => (rest, None) };
            let manifest = fs::read_to_string(m).unwrap_or_else(|e| { eprintln!("aurora-sign: {}: {}", m, e); exit(1) });
            let elf = fs::read(e).unwrap_or_else(|x| { eprintln!("aurora-sign: {}: {}", e, x); exit(1) });
            let parsed = apppkg::parse_manifest(manifest.as_bytes()).unwrap_or_else(|e| { eprintln!("aurora-sign: {}: {}", m, e); exit(1) });
            if let Err(why) = starts::check(&elf, apppkg::size::PAGES) { eprintln!("aurora-sign: {}: the kernel would not start it: {}", e, why); exit(1) }
            let body = apppkg::build(&manifest, &elf).unwrap_or_else(|e| { eprintln!("aurora-sign: {}", e); exit(1) });
            let signed = sign::sign_program(&seed, &parsed.name, &body);
            assert!(apppkg::open(&pk, &signed).is_ok());
            put(od, &format!("{}.aap", file.unwrap_or(&parsed.name)), &signed);
            continue;
        }
        let path = Path::new(p);
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let body = fs::read(path).unwrap_or_else(|e| { eprintln!("aurora-sign: {}: {}", p, e); exit(1) });
        // The kernel starts no program that takes more. (`apppkg::build` looks after the apps.)
        let most = apppkg::size::SYSTEM_PAGES;
        if let Some(n) = apppkg::size::pages(&body).filter(|n| *n > most) { eprintln!("aurora-sign: {}: too large: it takes {} pages of memory to start, and may take {}", p, n, most); exit(1) }
        // (A driver's package has a few lines before the program.)
        let start = body.windows(5).position(|w| w == b"\x7fELF\x02").unwrap_or(body.len());
        if start < body.len() { if let Err(why) = starts::check(&body[start..], most) { eprintln!("aurora-sign: {}: the kernel would not start it: {}", p, why); exit(1) } }
        let body = [&body[..start], &apppkg::size::trimmed(&body[start..])[..]].concat();
        let signed = sign::sign_program(&seed, &name, &body);
        assert!(matches!(sign::verify_program(&pk, &name, &signed).0, sign::Check::Valid));
        put(od, &name, &signed);
    }
    println!("aurora-sign: signed {} program(s) with key {}", a.len() - 3, sign::fingerprint(&pk));
}
