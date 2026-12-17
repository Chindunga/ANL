//! Revocation: a signed list (see `apppkg::Revocation`) of program images and app package versions that may
//! no longer be installed or run. The kernel enforces it at every start; the shell installs new lists and
//! refuses revoked packages at install.
use crate::*;
use aurora_crypto::sign::{verify_program, Check};

pub const FILE: &str = "/etc/aura/revocation";

impl<D: BlockDevice, H: Host> Session<D, H> {
    /// Opens a signed list: checks the build key's signature and parses it.
    pub fn open_revocation(&self, signed: &[u8]) -> Result<apppkg::Revocation, String> {
        let pk = self.host.signing_key().ok_or("no signing key on this host")?;
        match verify_program(&pk, apppkg::REVOCATION_NAME, signed) {
            (Check::Valid, body) => apppkg::Revocation::parse(body).map_err(String::from),
            (Check::Invalid, _) => Err(String::from("the list's signature does not match: altered, or not signed by the build key")),
            (Check::Unsigned, _) => Err(String::from("the list is not signed")),
        }
    }

    /// Reads the installed list at boot.
    pub fn revocation_load(&mut self) {
        self.revocation = self.fs.root.read_file(&Cred::KERNEL, FILE).ok().and_then(|b| self.open_revocation(&b).ok());
    }

    /// Why a package (its whole signed file) may not be installed, if it is revoked.
    pub fn package_revoked(&self, file: &[u8], pkg: &apppkg::Package) -> Option<String> {
        let r = self.revocation.as_ref()?;
        if let Some(note) = r.image(&aurora_crypto::sha256(&[file])) { return Some(format!("this package file is revoked ({})", if note.is_empty() { "no reason given" } else { note })); }
        r.refuses(pkg)
    }

    /// `trust revoke <file>` (admin) and `trust revocations`.
    pub(crate) fn revocation_call(&mut self, c: &Cred, a: &[&str], out: &mut Vec<String>) {
        let name = "trust";
        match a {
            ["revocations"] => match &self.revocation {
                None => out.push(String::from("no revocation list installed")),
                Some(r) => {
                    out.push(format!("{}Revocation list generation {}: {} image(s), {} package rule(s), {} developer(s)", style::HEAD, r.generation, r.images.len(), r.packages.len(), r.developers.len()));
                    for (d, n) in &r.images { out.push(format!("  image    {}  {}", &aurora_crypto::hex(d)[..16], n)); }
                    for (p, v) in &r.packages { out.push(format!("  package  {} up to {}.{}.{}", p, v.0, v.1, v.2)); }
                    for d in &r.developers { out.push(format!("  developer {}", d)); }
                }
            },
            ["revoke", file] => {
                if !c.admin { out.push(err(name, "only the admin installs revocation lists")); return; }
                let p = self.abs(file);
                let signed = match self.fs.read_file(c, &p) { Ok(b) => b, Err(e) => { out.push(err(name, e.as_str())); return; } };
                let r = match self.open_revocation(&signed) { Ok(r) => r, Err(e) => { out.push(err(name, e)); return; } };
                if let Some(old) = &self.revocation {
                    if r.generation <= old.generation { out.push(err(name, format!("this list is generation {}; generation {} is installed, and lists only move forward", r.generation, old.generation))); return; }
                }
                let w = if self.fs.root.stat(&Cred::KERNEL, FILE).is_ok() { self.fs.root.write_file(&Cred::KERNEL, FILE, &signed, false) }
                    else { self.fs.root.provision_file(FILE, aurafs::SYSTEM_UID, Sphere::System, NodeKind::File, &signed) };
                if let Err(e) = w { out.push(err(name, e.as_str())); return; }
                let _ = self.fs.root.sync();
                self.host.revocation_changed(&signed);
                let msg = format!("revocation list generation {} installed: {} image(s), {} package rule(s), {} developer(s)", r.generation, r.images.len(), r.packages.len(), r.developers.len());
                self.revocation = Some(r);
                self.audit(None, &msg);
                out.push(format!("{}{}; revoked programs no longer start", style::OK, msg));
            }
            _ => out.push(err(name, "usage: trust [program] | trust revocations | trust revoke <file>")),
        }
    }
}
