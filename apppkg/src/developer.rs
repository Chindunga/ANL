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
//! expires 2027-12-31            optional: after this day no new install or update is accepted
//! ```
//!
//! Lifecycle: a certificate is issued by `aurora-dev certify`, may carry an end date, and ends early only
//! through the revocation list, either for the developer id (`developer <id>`: every key) or for one key
//! (`developer-key <hex>`: a lost or replaced key; the developer gets a new certificate for a new key and keeps
//! their id). An expired certificate stops new installs and updates; installed apps keep running, so an
//! expiry never breaks a working machine. Revocation stops both.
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
pub struct Cert { pub id: String, pub name: String, pub key: [u8; 32], pub perms: Perms, pub expires: Option<Date> }

/// A calendar day, (year, month, day); ordered as dates are.
pub type Date = (u16, u8, u8);

/// Parses `YYYY-MM-DD` (the start of an ISO 8601 time is accepted too).
pub fn parse_date(s: &str) -> Option<Date> {
    let b = s.as_bytes();
    if b.len() < 10 || b[4] != b'-' || b[7] != b'-' { return None; }
    let (y, m, d) = (s.get(0..4)?.parse::<u16>().ok()?, s.get(5..7)?.parse::<u8>().ok()?, s.get(8..10)?.parse::<u8>().ok()?);
    if !(2000..=9999).contains(&y) || !(1..=12).contains(&m) || !(1..=31).contains(&d) { return None; }
    if b.len() > 10 && !matches!(b[10], b'T' | b' ') { return None; }
    Some((y, m, d))
}

pub fn date_text(d: Date) -> String { alloc::format!("{:04}-{:02}-{:02}", d.0, d.1, d.2) }

pub fn valid_id(id: &str) -> bool { (2..=8).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()) }

/// Ids no developer may hold: their package names would pass for the system's own (`aurora-...`, `system-...`).
pub const RESERVED_IDS: &[&str] = &["aurora", "auroraos", "system", "sys", "kernel", "root", "admin", "builtin", "core", "initd"];

pub fn reserved_id(id: &str) -> bool { RESERVED_IDS.contains(&id) }

impl Cert {
    pub fn text(&self) -> String {
        let mut t = alloc::format!("aurora-developer 1\nid {}\n", self.id);
        if !self.name.is_empty() { t.push_str(&alloc::format!("name {}\n", self.name)); }
        t.push_str(&alloc::format!("key {}\npermissions {}\n", aurora_crypto::hex(&self.key), if self.perms == Perms::NONE { String::from("none") } else { self.perms.list() }));
        if let Some(d) = self.expires { t.push_str(&alloc::format!("expires {}\n", date_text(d))); }
        t
    }

    pub fn parse(body: &[u8]) -> Result<Cert, &'static str> {
        let text = core::str::from_utf8(body).map_err(|_| "certificate is not UTF-8")?;
        let mut lines = text.lines();
        if lines.next() != Some("aurora-developer 1") { return Err("not an AuroraOS developer certificate"); }
        let (mut id, mut name, mut key, mut perms, mut expires) = (None, None, None, None, None);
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
                "expires" => { if v.len() != 10 { return Err("expiry must be YYYY-MM-DD"); } expires.replace(parse_date(v).ok_or("expiry must be YYYY-MM-DD")?).is_some() }
                _ => return Err("unknown certificate entry"),
            };
            if dup { return Err("duplicate certificate entry"); }
        }
        Ok(Cert { id: id.ok_or("certificate has no id")?, name: name.unwrap_or_default(), key: key.ok_or("certificate has no key")?, perms: perms.ok_or("certificate has no permissions")?, expires })
    }

    /// Whether the certificate has ended by `today` (the expiry day itself still counts).
    pub fn expired(&self, today: Date) -> bool { self.expires.is_some_and(|e| today > e) }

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
        let c = Cert { id: "acme".into(), name: "Acme Software".into(), key: sign::public_of(&DEV), perms: Perms::parse_list(perms).unwrap(), expires: None };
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
        let c = Cert { id: "zz9".into(), name: String::new(), key: [1; 32], perms: Perms::NONE, expires: Some((2027, 12, 31)) };
        assert_eq!(Cert::parse(c.text().as_bytes()).unwrap(), c);
        assert!(Cert::parse(b"aurora-developer 1\nid x\nkey 00\n").is_err());
        let sys = Cert { id: "aurora".into(), ..c };
        assert!(Cert::parse(sys.text().as_bytes()).unwrap_err().contains("reserved"));
    }

    #[test]
    fn certificates_expire_but_only_after_their_last_day() {
        let c = Cert { id: "acme".into(), name: String::new(), key: [1; 32], perms: Perms::NONE, expires: Some((2027, 6, 30)) };
        assert!(!c.expired((2027, 6, 30)));
        assert!(c.expired((2027, 7, 1)));
        assert!(!Cert { expires: None, ..c.clone() }.expired((9999, 12, 31)));
        for bad in ["2027-13-01", "27-06-30", "2027-06-30T", "2027/06/30", "2027-06-3x"] {
            let t = c.text().replace("expires 2027-06-30", &alloc::format!("expires {}", bad));
            assert!(Cert::parse(t.as_bytes()).is_err(), "{}", bad);
        }
        assert_eq!(parse_date("2026-12-22T05:30:00 (UTC+2)"), Some((2026, 12, 22)));
        let twice = c.text() + "expires 2028-01-01\n";
        assert!(Cert::parse(twice.as_bytes()).unwrap_err().contains("duplicate"));
    }

    #[test]
    fn one_key_can_be_revoked_and_the_developer_moves_to_a_new_one() {
        let root = sign::public_of(&ROOT);
        let old = pkg(M, &cert("files.read"));
        let r = Revocation::parse(alloc::format!("aurora-revocation 1\ngeneration 3\ndeveloper-key {}\n", aurora_crypto::hex(&sign::public_of(&DEV))).as_bytes()).unwrap();
        assert!(r.refuses(&open(&root, &old).unwrap()).unwrap().contains("key of developer acme is revoked"));
        // A new key, newly certified under the same id, is not touched.
        const NEW: [u8; 32] = [11; 32];
        let c = certify(&ROOT, &Cert { id: "acme".into(), name: "Acme Software".into(), key: sign::public_of(&NEW), perms: Perms::parse_list("files.read").unwrap(), expires: None });
        let fresh = sign_package(&NEW, &c, "acme-notes", &build(M, b"\x7fELF-body").unwrap());
        assert_eq!(r.refuses(&open(&root, &fresh).unwrap()), None);
        assert!(Revocation::parse(b"aurora-revocation 1\ngeneration 3\ndeveloper-key 12\n").is_err());
    }

    #[test]
    fn malformed_conflicting_and_hostile_packages_are_refused() {
        let root = sign::public_of(&ROOT);
        let good = pkg(M, &cert("files.read"));
        // Every truncation fails cleanly (no panic), and none opens.
        for n in 0..good.len() { assert!(open(&root, &good[..n]).is_err(), "truncated to {}", n); }
        // Bytes flipped anywhere: never opens as a different package.
        for i in (0..good.len()).step_by(7) {
            let mut f = good.clone();
            f[i] ^= 0x41;
            if let Ok(p) = open(&root, &f) { assert_eq!(p.manifest.name, "acme-notes"); assert_eq!(p.elf, b"\x7fELF-body"); }
        }
        // A certificate that claims to be larger than allowed, or longer than the file.
        let mut big = good.clone();
        let n = big.len();
        big[n - 12..n - 8].copy_from_slice(&((CERT_MAX + 1) as u32).to_le_bytes());
        assert!(open(&root, &big).is_err());
        // A developer package that takes a system package's name, another developer's, or a reserved one.
        for name in ["notes", "aurora-notes", "other-notes", "acme"] {
            let m = M.replace("acme-notes", name);
            assert!(open(&root, &pkg(&m, &cert("files.read"))).is_err(), "{}", name);
        }
        // Two certificates appended: the outer one is what counts, and the inner bytes break the signature.
        let mut twice = good.clone();
        let c = cert("files.read");
        twice.extend_from_slice(&c);
        twice.extend_from_slice(&(c.len() as u32).to_le_bytes());
        twice.extend_from_slice(TRAILER);
        assert!(open(&root, &twice).is_err());
    }
}
