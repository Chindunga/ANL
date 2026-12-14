//! Makes a package delta: `aurora-delta <old.aap> <new.aap> [out.aad]`.
//!
//! The delta turns the signed package `old` into the signed package `new` of the same app (see
//! `apppkg::delta`). It is written as `<name>-<from>-<to>.aad` next to `new` unless an output is named. Put it
//! in a package catalog (`/System/Library/Packages`, `/Library/Packages` or `Packages` on a volume) and
//! `pkg update` uses it for installs of exactly `from`; the package it makes is checked against the build key.
use std::fs;
use std::path::Path;
use std::process::exit;

fn main() {
    let a: Vec<String> = std::env::args().collect();
    if a.len() < 3 || a.len() > 4 { eprintln!("usage: aurora-delta <old.aap> <new.aap> [out.aad]"); exit(2); }
    let read = |p: &str| fs::read(p).unwrap_or_else(|e| { eprintln!("aurora-delta: {}: {}", p, e); exit(1) });
    let (old, new) = (read(&a[1]), read(&a[2]));
    let peek = |b: &[u8], p: &str| apppkg::peek(b).unwrap_or_else(|e| { eprintln!("aurora-delta: {}: {}", p, e); exit(1) });
    let (mo, mn) = (peek(&old, &a[1]), peek(&new, &a[2]));
    if mo.name != mn.name { eprintln!("aurora-delta: the packages are different apps ({} and {})", mo.name, mn.name); exit(1); }
    if mn.version <= mo.version { eprintln!("aurora-delta: {} is not newer than {}", mn.version_text(), mo.version_text()); exit(1); }
    let d = apppkg::delta::make(&mn.name, mo.version, mn.version, &old, &new).unwrap_or_else(|e| { eprintln!("aurora-delta: {}", e); exit(1) });
    assert_eq!(apppkg::delta::apply(&old, &d).as_deref(), Ok(&new[..]));
    let out = a.get(3).cloned().unwrap_or_else(|| {
        let dir = Path::new(&a[2]).parent().unwrap_or(Path::new("."));
        dir.join(format!("{}-{}-{}.aad", mn.name, mo.version_text(), mn.version_text())).to_string_lossy().into_owned()
    });
    fs::write(&out, &d).unwrap_or_else(|e| { eprintln!("aurora-delta: {}: {}", out, e); exit(1) });
    println!("{}: {} {} -> {}, {} bytes (the new package is {} bytes)", out, mn.name, mo.version_text(), mn.version_text(), d.len(), new.len());
}
