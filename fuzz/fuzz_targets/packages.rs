//! Text and signed formats read from files: app manifests and packages, revocation lists, driver package
//! manifests, service unit files, signed programs and sealed boxes, developer certificates and package deltas.
#![no_main]
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let key = [7u8; 32];
    let _ = apppkg::parse_manifest(data);
    let _ = apppkg::open(&key, data);
    let _ = apppkg::Revocation::parse(data);
    let _ = apppkg::is_package(data);
    let _ = apppkg::developer::Cert::parse(data);
    let _ = apppkg::developer::open_cert(&key, data);
    let _ = apppkg::developer::split(data);
    // A delta applied to a package: the first byte says where the old package ends.
    let _ = apppkg::delta::header(data);
    if let Some((&n, rest)) = data.split_first() {
        let (old, d) = rest.split_at((n as usize * 4).min(rest.len()));
        let _ = apppkg::delta::apply(old, d);
        // Again with the base hash set to the old package's, so the operations are reached.
        if d.len() > 5 {
            let at = 5 + d[4] as usize + 12;
            if d.len() >= at + 32 {
                let mut d = d.to_vec();
                d[at..at + 32].copy_from_slice(&aurora_crypto::sha256(&[old]));
                let _ = apppkg::delta::apply(old, &d);
            }
        }
    }
    if let Ok(text) = core::str::from_utf8(data) {
        let _ = apppkg::Perms::parse(text);
        let _ = initd::unit::parse(text);
    }
    // A driver package: its file name on the first line, then the body.
    let cut = data.iter().position(|&b| b == b'\n').unwrap_or(0);
    if let Ok(name) = core::str::from_utf8(&data[..cut]) {
        let _ = aurora_drvpack::package_name(name);
        let _ = aurora_drvpack::parse(name, &data[(cut + 1).min(data.len())..]);
    }
    let _ = aurora_crypto::sign::verify_program(&key, "fuzz", data);
    let _ = aurora_crypto::unhex(&String::from_utf8_lossy(data));
});
