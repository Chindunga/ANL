//! App packages and per-app permissions.
//!
//! A package is `"AAP1" || manifest_len (u16 LE) || manifest || ELF`, signed as
//! one program under the manifest's own name (`aurora_crypto::sign`). The
//! manifest is plain text, so the permissions an app asks for are visible
//! before it runs and are covered by the signature.
//!
//! An app's effective permissions are `declared ∩ granted`, where grants are
//! per user and live outside anything an app may write. Shell calls that no
//! app may ever make (accounts, power, volumes, installation) map to no
//! permission at all.
#![no_std]
extern crate alloc;

use alloc::string::{String, ToString};
use alloc::vec::Vec;

pub const MAGIC: &[u8; 4] = b"AAP1";
pub const MAX_MANIFEST: usize = 1024;
pub const MAX_NAME: usize = 15;
/// Every install is one self-contained bundle folder, `<name>.app`:
/// `Contents/manifest`, `Contents/package` (the signed package) and `Contents/receipt`.
pub const SYSTEM_APPS: &str = "/System/Applications";
pub const APPS: &str = "/Applications";
pub const TOOLS: &str = "/opt/aura";
/// Where the package manager looks for packages it can install.
pub const CATALOGS: [&str; 2] = ["/System/Library/Packages", "/Library/Packages"];
/// Per-user grants: `/etc/aura/grants/<uid>`, lines of `<app> <perm>,<perm>`.
pub const GRANTS_DIR: &str = "/etc/aura/grants";
/// System-wide policy for every user: lines of `<app> allow=<perms> deny=<perms>`.
pub const POLICY: &str = "/etc/aura/policy";

pub fn bundle_name(app: &str) -> String { alloc::format!("{}.app", app) }
/// The folders that may hold a bundle named `app`, most specific first.
pub fn bundle_dirs(home: &str, kind: Kind) -> Vec<String> {
    match kind { Kind::App => alloc::vec![alloc::format!("{}/Applications", home), String::from(APPS)], Kind::Tool => alloc::vec![String::from(TOOLS)] }
}
pub fn support_dir(home: &str, app: &str) -> String { alloc::format!("{}/Library/Application Support/{}", home, app) }
pub fn prefs_dir(home: &str, app: &str) -> String { alloc::format!("{}/Library/Preferences/{}", home, app) }

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Perms(pub u16);

impl Perms {
    pub const NONE: Perms = Perms(0);
    pub const FILES_READ: Perms = Perms(1);
    pub const FILES_WRITE: Perms = Perms(2);
    pub const FILES_SHARE: Perms = Perms(4);
    pub const SEARCH: Perms = Perms(8);
    pub const SYSTEM_INFO: Perms = Perms(16);
    pub const PROCESSES: Perms = Perms(32);
    pub const NETWORK: Perms = Perms(64);
    pub const DESKTOP: Perms = Perms(128);
    pub const ALL: Perms = Perms(255);
    pub const NAMES: [(&'static str, Perms); 8] = [
        ("files.read", Perms::FILES_READ), ("files.write", Perms::FILES_WRITE), ("files.share", Perms::FILES_SHARE),
        ("search", Perms::SEARCH), ("system.info", Perms::SYSTEM_INFO), ("processes", Perms::PROCESSES),
        ("network", Perms::NETWORK), ("desktop", Perms::DESKTOP),
    ];
    pub fn contains(self, o: Perms) -> bool { self.0 & o.0 == o.0 }
    pub fn and(self, o: Perms) -> Perms { Perms(self.0 & o.0) }
    pub fn or(self, o: Perms) -> Perms { Perms(self.0 | o.0) }
    pub fn without(self, o: Perms) -> Perms { Perms(self.0 & !o.0) }
    /// What the permission lets an app do, for prompts and Settings.
    pub fn describe(self) -> &'static str {
        match self {
            Perms::FILES_READ => "read your files", Perms::FILES_WRITE => "create and change your files",
            Perms::FILES_SHARE => "share files with other people", Perms::SEARCH => "search your files",
            Perms::SYSTEM_INFO => "see system and hardware details", Perms::PROCESSES => "start and stop programs",
            Perms::NETWORK => "use the network", Perms::DESKTOP => "open windows and change the appearance", _ => "do something else",
        }
    }
    pub fn title(self) -> &'static str {
        match self {
            Perms::FILES_READ => "Files: read", Perms::FILES_WRITE => "Files: write", Perms::FILES_SHARE => "Files: share",
            Perms::SEARCH => "Search", Perms::SYSTEM_INFO => "System information", Perms::PROCESSES => "Programs",
            Perms::NETWORK => "Network", Perms::DESKTOP => "Desktop", _ => "Other",
        }
    }
    pub fn name(self) -> &'static str { Self::NAMES.iter().find(|n| n.1 == self).map_or("?", |n| n.0) }
    pub fn parse(s: &str) -> Option<Perms> {
        if s == "all" { return Some(Perms::ALL); }
        Self::NAMES.iter().find(|n| n.0 == s).map(|n| n.1)
    }
    /// Comma-separated names; empty set is `none`.
    pub fn list(self) -> String {
        let v: Vec<&str> = Self::NAMES.iter().filter(|n| self.contains(n.1)).map(|n| n.0).collect();
        if v.is_empty() { String::from("none") } else { v.join(",") }
    }
    fn parse_list(s: &str) -> Option<Perms> {
        let mut p = Perms::NONE;
        for w in s.split(',').map(str::trim).filter(|w| !w.is_empty() && *w != "none") {
            p = p.or(Perms::NAMES.iter().find(|n| n.0 == w).map(|n| n.1)?);
        }
        Some(p)
    }
}

/// What a shell call needs from an app.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Need { Free, Perm(Perms), Never }

/// The permission an app needs to make shell call `id` (numbers: `aush::calls`).
pub fn need(id: u8) -> Need {
    use Need::*;
    match id {
        // calls, say, here, me, up, time, random, empty probe
        0x00 | 0x49 | 0x12 | 0x30 | 0x42 | 0x43 | 0x83 | 0xFF => Free,
        // look, go, read, info, tree, volumes, disk, sum
        0x10 | 0x11 | 0x13 | 0x1B | 0x1C | 0x1F | 0x44 | 0x82 => Perm(Perms::FILES_READ),
        // new, nest, put, add, drop, move, dup, sync, pack, unpack
        0x14 | 0x15 | 0x16 | 0x17 | 0x18 | 0x19 | 0x1A | 0x46 | 0x80 | 0x81 => Perm(Perms::FILES_WRITE),
        // share, seal
        0x1D | 0x1E => Perm(Perms::FILES_SHARE),
        // seek, index
        0x20 | 0x21 => Perm(Perms::SEARCH),
        // sys, mem, log, cpu, devices, drives, usb, drivers, trust, progs
        0x40 | 0x41 | 0x45 | 0x75 | 0x70 | 0x71 | 0x72 | 0x79 | 0x64 | 0x63 => Perm(Perms::SYSTEM_INFO),
        // run, tasks, end
        0x60 | 0x61 | 0x62 => Perm(Perms::PROCESSES),
        0x73 => Perm(Perms::NETWORK),
        // open, shut, wins, theme
        0x50 | 0x51 | 0x52 | 0x53 => Perm(Perms::DESKTOP),
        _ => Never,
    }
}

/// Folders only the system may change; apps may not write here whatever they hold.
pub fn protected(path: &str) -> bool {
    ["/bin", "/boot", "/dev", "/etc", "/usr", "/var", "/System", "/Applications", "/Library", "/opt"].iter().any(|p| path == *p || path.strip_prefix(p).is_some_and(|r| r.starts_with('/')))
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind { App, Tool }

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Manifest {
    pub name: String, pub version: (u16, u16, u16), pub abi: u8, pub perms: Perms,
    pub kind: Kind, pub title: String, pub summary: String, pub requires: Vec<String>,
}

impl Manifest {
    pub fn version_text(&self) -> String { alloc::format!("{}.{}.{}", self.version.0, self.version.1, self.version.2) }
}

fn valid_name(n: &str) -> bool {
    !n.is_empty() && n.len() <= MAX_NAME && n.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !n.starts_with('-')
}

fn parse_version(v: &str) -> Option<(u16, u16, u16)> {
    let mut it = v.split('.');
    let mut n = || -> Option<u16> { let s = it.next()?; if s.is_empty() || s.len() > 5 || !s.bytes().all(|b| b.is_ascii_digit()) { None } else { s.parse().ok() } };
    let r = (n()?, n()?, n()?);
    if it.next().is_some() { None } else { Some(r) }
}

pub fn parse_manifest(text: &[u8]) -> Result<Manifest, &'static str> {
    if text.len() > MAX_MANIFEST { return Err("manifest too large"); }
    let text = core::str::from_utf8(text).map_err(|_| "manifest is not UTF-8")?;
    let (mut name, mut version, mut abi, mut perms) = (None, None, None, None);
    let (mut kind, mut title, mut summary, mut requires) = (None, None, None, None);
    let plain = |v: &str, max: usize| !v.is_empty() && v.chars().count() <= max && !v.chars().any(|c| c.is_control());
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let (k, v) = line.split_once('=').ok_or("manifest line without '='")?;
        let (k, v) = (k.trim(), v.trim());
        let dup = match k {
            "name" => name.replace(v.to_string()).is_some(),
            "version" => version.replace(parse_version(v).ok_or("bad version, expected N.N.N")?).is_some(),
            "abi" => abi.replace(v.parse::<u8>().map_err(|_| "bad abi")?).is_some(),
            "permissions" => perms.replace(Perms::parse_list(v).ok_or("unknown permission")?).is_some(),
            "kind" => kind.replace(match v { "app" => Kind::App, "tool" => Kind::Tool, _ => return Err("kind must be app or tool") }).is_some(),
            "title" => { if !plain(v, 32) { return Err("bad title"); } title.replace(v.to_string()).is_some() }
            "summary" => { if !plain(v, 80) { return Err("bad summary"); } summary.replace(v.to_string()).is_some() }
            "requires" => {
                let list: Vec<String> = v.split(',').map(str::trim).filter(|w| !w.is_empty()).map(|w| w.to_string()).collect();
                if list.len() > 8 || list.iter().any(|w| !valid_name(w)) { return Err("bad requires list"); }
                requires.replace(list).is_some()
            }
            _ => return Err("unknown manifest key"),
        };
        if dup { return Err("duplicate manifest key"); }
    }
    let name = name.ok_or("manifest has no name")?;
    if !valid_name(&name) { return Err("name must be 1-15 of a-z, 0-9, '-'"); }
    let abi = abi.ok_or("manifest has no abi")?;
    if abi != 1 { return Err("unsupported app ABI"); }
    let requires: Vec<String> = requires.unwrap_or_default();
    if requires.contains(&name) { return Err("an app cannot require itself"); }
    Ok(Manifest { title: title.unwrap_or_else(|| name.clone()), name, version: version.ok_or("manifest has no version")?, abi, perms: perms.unwrap_or(Perms::NONE),
        kind: kind.unwrap_or(Kind::App), summary: summary.unwrap_or_default(), requires })
}

/// Builds the unsigned package body.
pub fn build(manifest: &str, elf: &[u8]) -> Result<Vec<u8>, &'static str> {
    parse_manifest(manifest.as_bytes())?;
    let mut v = Vec::with_capacity(6 + manifest.len() + elf.len());
    v.extend_from_slice(MAGIC);
    v.extend_from_slice(&(manifest.len() as u16).to_le_bytes());
    v.extend_from_slice(manifest.as_bytes());
    v.extend_from_slice(elf);
    Ok(v)
}

pub struct Package<'a> { pub manifest: Manifest, pub elf: &'a [u8] }

pub fn is_package(file: &[u8]) -> bool { file.starts_with(MAGIC) }

fn split(file: &[u8]) -> Result<(Manifest, usize), &'static str> {
    if !is_package(file) || file.len() < 6 { return Err("not an app package"); }
    let n = u16::from_le_bytes([file[4], file[5]]) as usize;
    let m = file.get(6..6 + n).ok_or("truncated manifest")?;
    Ok((parse_manifest(m)?, 6 + n))
}

/// Reads the manifest without checking the signature (for display only).
pub fn peek(file: &[u8]) -> Result<Manifest, &'static str> { split(file).map(|x| x.0) }

/// Verifies the signature under the manifest's name and returns the contents.
pub fn open<'a>(public: &[u8; 32], file: &'a [u8]) -> Result<Package<'a>, &'static str> {
    use aurora_crypto::sign::{verify_program, Check};
    let (manifest, at) = split(file)?;
    match verify_program(public, &manifest.name, file) {
        (Check::Valid, body) => Ok(Package { elf: body.get(at..).ok_or("truncated package")?, manifest }),
        (Check::Invalid, _) => Err("package signature invalid (altered or renamed)"),
        (Check::Unsigned, _) => Err("package is not signed by the AuroraOS build key"),
    }
}

/// An upgrade must be strictly newer; the same version may be reinstalled only when equal bytes are not required.
pub fn upgrade_ok(installed: Option<&Manifest>, new: &Manifest) -> Result<(), &'static str> {
    match installed { Some(old) if new.version < old.version => Err("refusing to install an older version"), _ => Ok(()) }
}

// ------------------------------------------------------------------ grants

pub fn grants_path(uid: u32) -> String { alloc::format!("{}/{}", GRANTS_DIR, uid) }

pub fn granted(text: &str, app: &str) -> Perms {
    let mut p = Perms::NONE;
    for l in text.lines() {
        if let Some((n, list)) = l.split_once(' ') { if n == app { p = p.or(Perms::parse_list(list).unwrap_or(Perms::NONE)); } }
    }
    p
}

/// Returns the grants text with `app` set to `perms` (no entry when empty).
pub fn set_granted(text: &str, app: &str, perms: Perms) -> String {
    let mut out = String::new();
    for l in text.lines().filter(|l| !l.is_empty() && l.split_once(' ').is_none_or(|(n, _)| n != app)) { out.push_str(l); out.push('\n'); }
    if perms != Perms::NONE { out.push_str(&alloc::format!("{} {}\n", app, perms.list())); }
    out
}

// ------------------------------------------------------------------ system policy

/// (allow, deny) set for `app` by the admin for every user.
pub fn policy_of(text: &str, app: &str) -> (Perms, Perms) {
    let (mut a, mut d) = (Perms::NONE, Perms::NONE);
    for l in text.lines() {
        let mut w = l.split(' ');
        if w.next() != Some(app) { continue; }
        for f in w {
            if let Some(v) = f.strip_prefix("allow=") { a = Perms::parse_list(v).unwrap_or(Perms::NONE); }
            if let Some(v) = f.strip_prefix("deny=") { d = Perms::parse_list(v).unwrap_or(Perms::NONE); }
        }
    }
    (a, d)
}

pub fn set_policy(text: &str, app: &str, allow: Perms, deny: Perms) -> String {
    let mut out = String::new();
    for l in text.lines().filter(|l| !l.is_empty() && l.split(' ').next() != Some(app)) { out.push_str(l); out.push('\n'); }
    // A permission cannot be both: blocking wins.
    let allow = allow.without(deny);
    if allow != Perms::NONE || deny != Perms::NONE { out.push_str(&alloc::format!("{} allow={} deny={}\n", app, allow.list(), deny.list())); }
    out
}

/// What an app may use: declared, and (allowed by this user or by the system) and not blocked by the system.
pub fn effective(declared: Perms, user: Perms, sys_allow: Perms, sys_deny: Perms) -> Perms {
    declared.and(user.or(sys_allow)).without(sys_deny)
}

// ------------------------------------------------------------------ call policy

/// The decision for one call made by an app.
#[derive(PartialEq, Eq, Debug)]
pub enum Verdict { Allow, NeedsPermission(Perms), Forbidden, ProtectedPath, Blocked(Perms) }

/// Who is calling, and what they may do.
pub struct Caller<'a> { pub app: &'a str, pub home: &'a str, pub declared: Perms, pub effective: Perms, pub blocked: Perms }

/// Number of leading arguments that are file paths.
fn file_args(id: u8) -> usize {
    match id { 0x10 | 0x11 | 0x13 | 0x1B | 0x1C | 0x82 | 0x14 | 0x15 | 0x16 | 0x17 | 0x18 | 0x1D | 0x1E | 0x80 => 1, 0x19 | 0x1A | 0x81 => 2, _ => 0 }
}

fn within(path: &str, dir: &str) -> bool { path == dir || path.strip_prefix(dir).is_some_and(|r| r.starts_with('/')) }

/// Leading path arguments of a call that changes files (0 for calls that only read).
pub fn mutated_paths(id: u8) -> usize {
    match need(id) { Need::Perm(p) if p == Perms::FILES_WRITE || p == Perms::FILES_SHARE => file_args(id), _ => 0 }
}

/// The built-in apps folder: nothing may change it, not even the admin (the shell refuses).
pub fn system_integrity(path: &str) -> bool { within(path, "/System") }

/// Applies the policy. `resolve` makes an argument absolute.
pub fn check(c: &Caller, id: u8, args: &[&str], resolve: &dyn Fn(&str) -> String) -> Verdict {
    let need = need(id);
    if need == Need::Never { return Verdict::Forbidden; }
    let n = file_args(id).min(args.len());
    let paths: Vec<String> = args.iter().take(n).map(|a| resolve(a)).collect();
    let (own_a, own_b) = (support_dir(c.home, c.app), prefs_dir(c.home, c.app));
    let in_container = |p: &String| within(p, &own_a) || within(p, &own_b);
    // An app's own data folders are always open to it, whatever it holds.
    if n > 0 && paths.iter().all(in_container) { return Verdict::Allow; }
    let (lib, apps) = (alloc::format!("{}/Library", c.home), alloc::format!("{}/Applications", c.home));
    if paths.iter().any(|p| !in_container(p) && (within(p, &lib) || within(p, &apps))) { return Verdict::ProtectedPath; }
    match need {
        Need::Free => Verdict::Allow,
        Need::Perm(p) => {
            if !c.declared.contains(p) { return Verdict::Forbidden; }
            if c.blocked.contains(p) { return Verdict::Blocked(p); }
            if !c.effective.contains(p) { return Verdict::NeedsPermission(p); }
            if p == Perms::FILES_WRITE || p == Perms::FILES_SHARE { if paths.iter().any(|p| protected(p)) { return Verdict::ProtectedPath; } }
            Verdict::Allow
        }
        Need::Never => Verdict::Forbidden,
    }
}

// ------------------------------------------------------------------ dependencies

pub struct Avail { pub name: String, pub version: (u16, u16, u16), pub requires: Vec<String> }

/// Packages to install, dependencies first, to get `want`. Already installed names are skipped.
pub fn install_order(want: &str, avail: &[Avail], installed: &[String]) -> Result<Vec<String>, String> {
    fn visit(n: &str, avail: &[Avail], have: &[String], stack: &mut Vec<String>, out: &mut Vec<String>) -> Result<(), String> {
        if have.iter().any(|h| h == n) || out.iter().any(|o| o == n) { return Ok(()); }
        if stack.iter().any(|s| s == n) { return Err(alloc::format!("dependency cycle through {}", n)); }
        let a = avail.iter().find(|a| a.name == n).ok_or_else(|| alloc::format!("{} is not available", n))?;
        stack.push(n.to_string());
        for r in &a.requires { visit(r, avail, have, stack, out)?; }
        stack.pop();
        out.push(n.to_string());
        Ok(())
    }
    let mut out = Vec::new();
    visit(want, avail, installed, &mut Vec::new(), &mut out)?;
    Ok(out)
}

/// Installed packages that need `name`.
pub fn dependents(name: &str, installed: &[(String, Vec<String>)]) -> Vec<String> {
    installed.iter().filter(|(n, r)| n != name && r.iter().any(|x| x == name)).map(|(n, _)| n.clone()).collect()
}

// ------------------------------------------------------------------ service restart policy

/// Restarts a supervised service at most `limit` times within `window_ms`.
pub struct Restarts { times: Vec<u64>, pub limit: usize, pub window_ms: u64, pub total: u32 }
impl Restarts {
    pub fn new(limit: usize, window_ms: u64) -> Self { Restarts { times: Vec::new(), limit, window_ms, total: 0 } }
    pub fn allow(&mut self, now_ms: u64) -> bool {
        self.times.retain(|t| now_ms.saturating_sub(*t) < self.window_ms);
        if self.times.len() >= self.limit { return false; }
        self.times.push(now_ms);
        self.total += 1;
        true
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    const M: &str = "name=notes-sync\nversion=1.2.0\nabi=1\npermissions=files.read,search\n";
    fn id(n: &str) -> String { n.to_string() }

    #[test]
    fn manifest_rules() {
        let m = parse_manifest(M.as_bytes()).unwrap();
        assert_eq!((m.name.as_str(), m.version, m.perms), ("notes-sync", (1, 2, 0), Perms(9)));
        for bad in ["name=A\nversion=1.0.0\nabi=1\n", "name=x\nversion=1.0\nabi=1\n", "name=x\nversion=1.0.0\nabi=2\n",
                    "name=x\nversion=1.0.0\nabi=1\npermissions=root\n", "name=x\nname=y\nversion=1.0.0\nabi=1\n", "name=x\nversion=1.0.0\nabi=1\nkind=daemon\n", "name=x\nversion=1.0.0\nabi=1\nrequires=x\n", "name=x\nversion=1.0.0\nabi=1\ntitle=a\x01b\n",
                    "name=x\nversion=1.0.0\nabi=1\nextra=1\n", "name=\nversion=1.0.0\nabi=1\n", "version=1.0.0\nabi=1\n",
                    "name=0123456789abcdef\nversion=1.0.0\nabi=1\n", "name=../x\nversion=1.0.0\nabi=1\n"] {
            assert!(parse_manifest(bad.as_bytes()).is_err(), "{bad:?}");
        }
        assert_eq!(parse_manifest(b"name=x\nversion=1.0.0\nabi=1\n").unwrap().perms, Perms::NONE);
        assert!(parse_manifest(&[b'a'; MAX_MANIFEST + 1]).is_err());
    }

    #[test]
    fn signed_package_roundtrip_and_tamper() {
        let seed = [7u8; 32];
        let public = aurora_crypto::sign::public_of(&seed);
        let body = build(M, b"\x7fELFpayload").unwrap();
        let signed = aurora_crypto::sign::sign_program(&seed, "notes-sync", &body);
        let p = open(&public, &signed).unwrap();
        assert_eq!((p.manifest.name.as_str(), p.elf), ("notes-sync", &b"\x7fELFpayload"[..]));
        // Raising the requested permissions after signing is refused.
        let mut forged = signed.clone();
        let at = forged.windows(12).position(|w| w == b"files.read,s").unwrap();
        forged[at..at + 5].copy_from_slice(b"files");
        forged[at + 5] = b'.';
        assert!(peek(&forged).is_ok());
        let mut changed = signed.clone();
        changed[at] ^= 1;
        assert!(open(&public, &changed).is_err());
        // Another key, truncation and a bare program are refused.
        assert!(open(&aurora_crypto::sign::public_of(&[8u8; 32]), &signed).is_err());
        assert!(open(&public, &signed[..signed.len() - 1]).is_err());
        assert!(open(&public, b"\x7fELF").is_err());
        // The signature is bound to the manifest name.
        let other = aurora_crypto::sign::sign_program(&seed, "other", &body);
        assert!(open(&public, &other).is_err());
    }

    #[test]
    fn version_rule() {
        let a = parse_manifest(M.as_bytes()).unwrap();
        let mut b = a.clone();
        b.version = (1, 10, 0);
        assert!(upgrade_ok(None, &a).is_ok() && upgrade_ok(Some(&a), &b).is_ok() && upgrade_ok(Some(&b), &a).is_err());
        assert!(upgrade_ok(Some(&a), &a).is_ok());
    }

    #[test]
    fn grants_text() {
        let t = set_granted("", "a", Perms(3));
        let t = set_granted(&t, "b", Perms::SEARCH);
        assert_eq!((granted(&t, "a"), granted(&t, "b"), granted(&t, "c")), (Perms(3), Perms::SEARCH, Perms::NONE));
        let t = set_granted(&t, "a", Perms::NONE);
        assert_eq!((granted(&t, "a"), granted(&t, "b")), (Perms::NONE, Perms::SEARCH));
        assert_eq!(granted("a files.read\njunk\na bogus", "a"), Perms::FILES_READ);
    }

    #[test]
    fn policy() {
        let abs = |a: &str| if a.starts_with('/') { id(a) } else { alloc::format!("/home/u/{a}") };
        let d = Perms::FILES_READ.or(Perms::FILES_WRITE);
        let mk = |declared: Perms, effective: Perms, blocked: Perms| Caller { app: "a", home: "/home/u", declared, effective, blocked };
        let (e, c) = (Perms::FILES_READ, mk(d, Perms::FILES_READ, Perms::NONE));
        assert_eq!(check(&mk(Perms::NONE, Perms::NONE, Perms::NONE), 0x49, &[], &abs), Verdict::Allow);
        assert_eq!(check(&c, 0x13, &["x"], &abs), Verdict::Allow);
        assert_eq!(check(&c, 0x16, &["x", "t"], &abs), Verdict::NeedsPermission(Perms::FILES_WRITE));
        assert_eq!(check(&mk(d, Perms::NONE, Perms::FILES_READ), 0x13, &["x"], &abs), Verdict::Blocked(Perms::FILES_READ));
        assert_eq!(check(&mk(d, Perms::ALL, Perms::NONE), 0x73, &[], &abs), Verdict::Forbidden, "undeclared");
        let all = mk(d, d, Perms::NONE);
        assert_eq!(check(&all, 0x16, &["/etc/aura/grants/1000", "t"], &abs), Verdict::ProtectedPath);
        assert_eq!(check(&all, 0x19, &["x", "/bin/aush"], &abs), Verdict::ProtectedPath);
        assert_eq!(check(&all, 0x16, &["/System/Applications/x", "t"], &abs), Verdict::ProtectedPath);
        assert_eq!(check(&all, 0x16, &["/etcetera", "t"], &abs), Verdict::Allow);
        assert_eq!(check(&all, 0x19, &["/etc", "x"], &abs), Verdict::ProtectedPath);
        // Own data folders need no permission; other apps' data and the app folder are off limits.
        let none = mk(Perms::NONE, Perms::NONE, Perms::NONE);
        assert_eq!(check(&none, 0x16, &["/home/u/Library/Application Support/a/state", "t"], &abs), Verdict::Allow);
        assert_eq!(check(&none, 0x13, &["/home/u/Library/Preferences/a/p"], &abs), Verdict::Allow);
        assert_eq!(check(&none, 0x19, &["/home/u/Library/Application Support/a/x", "/home/u/doc"], &abs), Verdict::Forbidden, "mixed paths need the permission");
        assert_eq!(check(&all, 0x13, &["/home/u/Library/Application Support/b/state"], &abs), Verdict::ProtectedPath);
        assert_eq!(check(&all, 0x13, &["/home/u/Library/Application Support/a/../b/state"], &|p| aurafs_like(p)), Verdict::ProtectedPath);
        assert_eq!(check(&all, 0x13, &["/home/u/Applications/other.app/Contents/package"], &abs), Verdict::ProtectedPath);
        assert_eq!(check(&all, 0x13, &["/home/u/Documents/x"], &abs), Verdict::Allow);
        let _ = e;
        for never in [0x32u8, 0x33, 0x34, 0x35, 0x36, 0x37, 0x38, 0x47, 0x74, 0x77, 0x78, 0x7a, 0x31, 0x48, 0x76, 0x90, 0x91, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97] {
            assert_eq!(check(&mk(Perms::ALL, Perms::ALL, Perms::NONE), never, &[], &abs), Verdict::Forbidden, "{never:#x}");
        }
        assert_eq!(Perms::parse("all"), Some(Perms::ALL));
        assert_eq!(Perms::parse("files.read").map(Perms::name), Some("files.read"));
    }

    fn aurafs_like(p: &str) -> String {
        let mut v: Vec<&str> = Vec::new();
        for c in p.split('/').filter(|c| !c.is_empty() && *c != ".") { if c == ".." { v.pop(); } else { v.push(c); } }
        alloc::format!("/{}", v.join("/"))
    }

    #[test]
    fn system_policy_overrides_user_choice() {
        let d = Perms::FILES_READ.or(Perms::NETWORK);
        assert_eq!(effective(d, Perms::FILES_READ, Perms::NONE, Perms::NONE), Perms::FILES_READ);
        assert_eq!(effective(d, Perms::NONE, Perms::NETWORK, Perms::NONE), Perms::NETWORK, "system allow reaches every user");
        assert_eq!(effective(d, Perms::ALL, Perms::NONE, Perms::NETWORK), Perms::FILES_READ, "system block beats the user");
        assert_eq!(effective(Perms::NONE, Perms::ALL, Perms::ALL, Perms::NONE), Perms::NONE, "never beyond the manifest");
        let t = set_policy("", "a", Perms::NETWORK, Perms::NONE);
        let t = set_policy(&t, "b", Perms::NONE, Perms::FILES_READ);
        assert_eq!((policy_of(&t, "a"), policy_of(&t, "b")), ((Perms::NETWORK, Perms::NONE), (Perms::NONE, Perms::FILES_READ)));
        let t = set_policy(&t, "a", Perms::NETWORK, Perms::NETWORK);
        assert_eq!(policy_of(&t, "a"), (Perms::NONE, Perms::NETWORK), "blocking wins");
        assert_eq!(policy_of(&set_policy(&t, "a", Perms::NONE, Perms::NONE), "a"), (Perms::NONE, Perms::NONE));
    }

    #[test]
    fn dependency_resolution() {
        let av = |n: &str, r: &[&str]| Avail { name: n.to_string(), version: (1, 0, 0), requires: r.iter().map(|x| x.to_string()).collect() };
        let cat = [av("app", &["lib-a", "lib-b"]), av("lib-a", &["lib-c"]), av("lib-b", &["lib-c"]), av("lib-c", &[]), av("loop-a", &["loop-b"]), av("loop-b", &["loop-a"]), av("broken", &["ghost"])];
        assert_eq!(install_order("app", &cat, &[]).unwrap(), ["lib-c", "lib-a", "lib-b", "app"]);
        assert_eq!(install_order("app", &cat, &["lib-c".to_string()]).unwrap(), ["lib-a", "lib-b", "app"]);
        assert!(install_order("loop-a", &cat, &[]).unwrap_err().contains("cycle"));
        assert!(install_order("broken", &cat, &[]).unwrap_err().contains("ghost"));
        assert!(install_order("nothing", &cat, &[]).is_err());
        let inst = [("app".to_string(), alloc::vec!["lib-a".to_string()]), ("lib-a".to_string(), alloc::vec![])];
        assert_eq!(dependents("lib-a", &inst), ["app"]);
        assert!(dependents("app", &inst).is_empty());
    }

    #[test]
    fn restart_window() {
        let mut r = Restarts::new(3, 60_000);
        assert!(r.allow(0) && r.allow(1_000) && r.allow(2_000));
        assert!(!r.allow(3_000));
        assert!(r.allow(61_000), "oldest restarts have aged out");
        assert_eq!(r.total, 4);
    }
}
