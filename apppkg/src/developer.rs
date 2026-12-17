//! Third-party developer signing.
//!
//! A developer holds their own Ed25519 key. The AuroraOS build key certifies it with a short signed
//! certificate, and the developer signs their packages themselves. A developer-signed package is
//!
//! ```text
//! package signed with the developer key || certificate || u32 LE certificate length || "AURADEV1"
//! ```
//!
//! The certificate is a text body signed by the build key under the name `aurora-developer`:
//!
//! ```text
//! aurora-developer 1
//! id acme                       2-8 of a-z and 0-9; the developer's packages are named acme-...
//! name Acme Software            shown to the user (optional, at most 40 characters)
//! key <64 hex digits>           the developer's public key
//! permissions files.read,...    the most a package of theirs may declare ("none" for none)
//! ```
//!
//! What a certificate gives: packages whose names start with `<id>-`, whose permissions stay within the
//! certificate, and which declare a sandbox. The build key stays the only root; a developer can be revoked
//! with a `developer <id>` line in the revocation list.
use crate::Perms;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use aurora_crypto::sign::{self, Check};

pub const TRAILER: &[u8; 8] = b"AURADEV1";
pub const CERT_NAME: &str = "aurora-developer";
pub const CERT_MAX: usize = 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cert { pub id: String, pub name: String, pub key: [u8; 32], pub perms: Perms }

pub fn valid_id(id: &str) -> bool { (2..=8).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()) }

/// Ids no developer may hold: their package names would pass for the system's own (`aurora-...`, `system-...`).
pub const RESERVED_IDS: &[&str] = &["aurora", "auroraos", "system", "sys", "kernel", "root", "admin", "builtin", "core", "initd"];

pub fn reserved_id(id: &str) -> bool { RESERVED_IDS.contains(&id) }

impl Cert {
    pub fn text(&self) -> String {
        let mut t = alloc::format!("aurora-developer 1\nid {}\n", self.id);
        if !self.name.is_empty() { t.push_str(&alloc::format!("name {}\n", self.name)); }
        t.push_str(&alloc::format!("key {}\npermissions {}\n", aurora_crypto::hex(&self.key), if self.perms == Perms::NONE { String::from("none") } else { self.perms.list() }));
        t
    }

    pub fn parse(body: &[u8]) -> Result<Cert, &'static str> {
        let text = core::str::from_utf8(body).map_err(|_| "certificate is not UTF-8")?;
        let mut lines = text.lines();
        if lines.next() != Some("aurora-developer 1") { return Err("not an AuroraOS developer certificate"); }
        let (mut id, mut name, mut key, mut perms) = (None, None, None, None);
        for l in lines.filter(|l| !l.is_empty()) {
            let (k, v) = l.split_once(' ').ok_or("certificate line without a value")?;
            let dup = match k {
                "id" => {
                    if !valid_id(v) { return Err("developer id must be 2-8 of a-z, 0-9"); }
                    if reserved_id(v) { return Err("developer id is reserved for the system"); }
                    id.replace(v.to_string()).is_some() }
                "name" => { if v.chars().count() > 40 || v.chars().any(|c| c.is_control()) { return Err("bad developer name"); } name.replace(v.to_string()).is_some() }
                "key" => key.replace(crate::unhex32(v).ok_or("key must be 64 hex digits")?).is_some(),
                "permissions" => perms.replace(if v == "none" { Perms::NONE } else { Perms::parse_list(v).ok_or("unknown permission")? }).is_some(),
                _ => return Err("unknown certificate entry"),
            };
            if dup { return Err("duplicate certificate entry"); }
        }
        Ok(Cert { id: id.ok_or("certificate has no id")?, name: name.unwrap_or_default(), key: key.ok_or("certificate has no key")?, perms: perms.ok_or("certificate has no permissions")? })
    }

    /// Who to show: the name, else the id.
    pub fn display(&self) -> &str { if self.name.is_empty() { &self.id } else { &self.name } }
}

/// Signs a certificate with the build key.
pub fn certify(root_seed: &[u8; 32], cert: &Cert) -> Vec<u8> { sign::sign_program(root_seed, CERT_NAME, cert.text().as_bytes()) }

/// Checks a signed certificate against the build key.
pub fn open_cert(root: &[u8; 32], signed: &[u8]) -> Result<Cert, &'static str> {
    if signed.len() > CERT_MAX { return Err("certificate too large"); }
    match sign::verify_program(root, CERT_NAME, signed) {
        (Check::Valid, body) => Cert::parse(body),
        (Check::Invalid, _) => Err("developer certificate signature invalid"),
        (Check::Unsigned, _) => Err("developer certificate is not signed"),
    }
}

/// Signs an unsigned package body (from `crate::build`) with a developer key and attaches the certificate.
pub fn sign_package(dev_seed: &[u8; 32], signed_cert: &[u8], name: &str, body: &[u8]) -> Vec<u8> {
    let mut out = sign::sign_program(dev_seed, name, body);
    out.extend_from_slice(signed_cert);
    out.extend_from_slice(&(signed_cert.len() as u32).to_le_bytes());
    out.extend_from_slice(TRAILER);
    out
}

/// Splits a developer-signed file into (inner signed package, signed certificate), if it is one.
pub fn split(file: &[u8]) -> Option<Result<(&[u8], &[u8]), &'static str>> {
    if file.len() < 12 || &file[file.len() - 8..] != TRAILER { return None; }
    let n = u32::from_le_bytes(file[file.len() - 12..file.len() - 8].try_into().ok()?) as usize;
    if n > CERT_MAX || n + 12 > file.len() { return Some(Err("damaged developer certificate")); }
    let at = file.len() - 12 - n;
    Some(Ok((&file[..at], &file[at..file.len() - 12])))
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use crate::{build, open, Revocation};
    const ROOT: [u8; 32] = [7; 32];
    const DEV: [u8; 32] = [9; 32];
    const M: &str = "name=acme-notes\nversion=1.0.0\nabi=1\npermissions=files.read\nsandbox=app\n";

    fn cert(perms: &str) -> Vec<u8> {
        let c = Cert { id: "acme".into(), name: "Acme Software".into(), key: sign::public_of(&DEV), perms: Perms::parse_list(perms).unwrap() };
        certify(&ROOT, &c)
    }
    fn pkg(manifest: &str, cert: &[u8]) -> Vec<u8> {
        let name = crate::parse_manifest(manifest.as_bytes()).unwrap().name;
        sign_package(&DEV, cert, &name, &build(manifest, b"\x7fELF-body").unwrap())
    }

    #[test]
    fn certified_developer_package_opens() {
        let f = pkg(M, &cert("files.read,network"));
        let p = open(&sign::public_of(&ROOT), &f).unwrap();
        assert_eq!(p.elf, b"\x7fELF-body");
        assert_eq!(p.developer.as_ref().unwrap().id, "acme");
        assert_eq!(p.signer(), "developer acme");
        assert_eq!(p.developer.as_ref().unwrap().display(), "Acme Software");
    }

    #[test]
    fn certificate_limits_hold() {
        let root = sign::public_of(&ROOT);
        let c = cert("files.read");
        let other = M.replace("acme-notes", "notes");
        assert!(open(&root, &pkg(&other, &c)).unwrap_err().contains("named after their id"));
        let prefix = M.replace("acme-notes", "acmenotes");
        assert!(open(&root, &pkg(&prefix, &c)).is_err(), "the id must be followed by a dash");
        let more = M.replace("files.read", "files.read,network");
        assert!(open(&root, &pkg(&more, &c)).unwrap_err().contains("permissions"));
        let bare = M.replace("sandbox=app\n", "");
        assert!(open(&root, &pkg(&bare, &c)).unwrap_err().contains("sandbox"));
    }

    #[test]
    fn forged_and_damaged_files_are_refused() {
        let root = sign::public_of(&ROOT);
        // A certificate signed by someone other than the build key.
        let selfmade = certify(&DEV, &Cert::parse(sign::verify_program(&root, CERT_NAME, &cert("files.read")).1).unwrap());
        assert!(open(&root, &pkg(M, &selfmade)).unwrap_err().contains("certificate signature"));
        // A package body changed after signing.
        let mut f = pkg(M, &cert("files.read"));
        f[30] ^= 1;
        assert!(open(&root, &f).is_err());
        // A certificate whose permissions were raised after signing.
        let good = cert("files.read");
        let raised = std::string::String::from_utf8_lossy(&good).replace("permissions files.read", "permissions files.rea,");
        assert!(open(&root, &pkg(M, raised.as_bytes())).is_err());
        // Lengths that point outside the file.
        let mut g = pkg(M, &good);
        let n = g.len();
        g[n - 12..n - 8].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(open(&root, &g).unwrap_err().contains("damaged"));
        assert!(open(&root, b"AURADEV1").is_err());
        // A package signed by the developer key but without a certificate is unsigned to the system.
        let plain = sign::sign_program(&DEV, "acme-notes", &build(M, b"x").unwrap());
        assert!(open(&root, &plain).is_err());
    }

    #[test]
    fn developers_can_be_revoked() {
        let r = Revocation::parse(b"aurora-revocation 1\ngeneration 2\ndeveloper acme\n").unwrap();
        let f = pkg(M, &cert("files.read"));
        let p = open(&sign::public_of(&ROOT), &f).unwrap();
        assert_eq!(r.refuses(&p).unwrap(), "developer acme is revoked");
        assert!(Revocation::parse(b"aurora-revocation 1\ngeneration 2\ndeveloper A!\n").is_err());
    }

    #[test]
    fn certificate_text_round_trips() {
        let c = Cert { id: "zz9".into(), name: String::new(), key: [1; 32], perms: Perms::NONE };
        assert_eq!(Cert::parse(c.text().as_bytes()).unwrap(), c);
        assert!(Cert::parse(b"aurora-developer 1\nid x\nkey 00\n").is_err());
        let sys = Cert { id: "aurora".into(), ..c };
        assert!(Cert::parse(sys.text().as_bytes()).unwrap_err().contains("reserved"));
    }
}
