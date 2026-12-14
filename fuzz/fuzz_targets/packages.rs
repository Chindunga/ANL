//! Text and signed formats read from files: app manifests and packages, revocation lists, driver package
//! manifests, service unit files, signed programs and sealed boxes.
#![no_main]
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let key = [7u8; 32];
    let _ = apppkg::parse_manifest(data);
    let _ = apppkg::open(&key, data);
    let _ = apppkg::Revocation::parse(data);
    let _ = apppkg::is_package(data);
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
