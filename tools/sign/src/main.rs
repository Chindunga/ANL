//! aurora-sign: signs user programs with the AuroraOS build key.
//!
//!   aurora-sign <key-dir> <out-dir> <program>...
//!
//! The 32-byte Ed25519 seed lives in `<key-dir>/signing.key` (created from
//! /dev/urandom the first time, mode 0600); the public key is written to
//! `<key-dir>/signing.pub` for the kernel to embed. Each program is written
//! to `<out-dir>/<name>` with the `AURASIG1` trailer appended.
use aurora_crypto::sign;
use std::{fs, io::Read, path::Path, process::exit};

fn main() {
    let a: Vec<String> = std::env::args().collect();
    if a.len() < 4 { eprintln!("usage: aurora-sign <key-dir> <out-dir> <program>..."); exit(2); }
    let (kd, od) = (Path::new(&a[1]), Path::new(&a[2]));
    fs::create_dir_all(kd).and_then(|_| fs::create_dir_all(od)).unwrap_or_else(|e| { eprintln!("aurora-sign: {}", e); exit(1) });
    let kp = kd.join("signing.key");
    let seed: [u8; 32] = match fs::read(&kp) {
        Ok(b) if b.len() == 32 => b.try_into().unwrap(),
        Ok(_) => { eprintln!("aurora-sign: {} is not a 32-byte key", kp.display()); exit(1) }
        Err(_) => {
            let mut s = [0u8; 32];
            fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut s)).expect("read /dev/urandom");
            fs::write(&kp, s).expect("write key");
            #[cfg(unix)] { use std::os::unix::fs::PermissionsExt; let _ = fs::set_permissions(&kp, fs::Permissions::from_mode(0o600)); }
            eprintln!("aurora-sign: created a new build key {}", kp.display());
            s
        }
    };
    let pk = sign::public_of(&seed);
    fs::write(kd.join("signing.pub"), pk).expect("write public key");
    for p in &a[3..] {
        let path = Path::new(p);
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let body = fs::read(path).unwrap_or_else(|e| { eprintln!("aurora-sign: {}: {}", p, e); exit(1) });
        let signed = sign::sign_program(&seed, &name, &body);
        assert!(matches!(sign::verify_program(&pk, &name, &signed).0, sign::Check::Valid));
        fs::write(od.join(&name), &signed).expect("write signed program");
    }
    println!("aurora-sign: signed {} program(s) with key {}", a.len() - 3, sign::fingerprint(&pk));
}
