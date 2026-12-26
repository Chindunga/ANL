//! The audit log: security events in `/var/log/audit.log`, each record authenticated by a key that evolves
//! with every record (forward integrity, in the manner of Schneier and Kelsey).
//!
//! Record `n` is `n<TAB>time<TAB>user<TAB>event<TAB>tag`, where `tag = HMAC-SHA256(k_n, prev_tag || n || time ||
//! user || event)` and `k_{n+1} = SHA-256("aurora-audit evolve" || k_n)`. Only the newest key is kept on disk
//! (in `/etc/aura/audit.key`, with the number of the record it signs next), so whoever reads it later cannot
//! forge or change a record written before. The first key is kept sealed to the admin's escrow key; the admin
//! checks the whole chain from it with `audit verify`.

use crate::*;
use aurora_crypto::{hex, sealbox, sha256, unhex};

pub const LOG: &str = "/var/log/audit.log";
pub const KEY: &str = "/etc/aura/audit.key";
const AAD: &[u8] = b"aurora-audit 1";
/// Denials recorded per minute before the rest of that minute is counted instead.
const DENIALS_PER_MINUTE: u32 = 30;

/// HMAC-SHA256.
pub fn hmac(key: &[u8; 32], msg: &[&[u8]]) -> [u8; 32] {
    let (mut ipad, mut opad) = ([0x36u8; 64], [0x5cu8; 64]);
    for i in 0..32 { ipad[i] ^= key[i]; opad[i] ^= key[i]; }
    let mut parts: Vec<&[u8]> = Vec::with_capacity(msg.len() + 1);
    parts.push(&ipad);
    parts.extend_from_slice(msg);
    let inner = sha256(&parts);
    sha256(&[&opad, &inner])
}

pub fn evolve(k: &[u8; 32]) -> [u8; 32] { sha256(&[b"aurora-audit evolve", k]) }

fn tag_of(k: &[u8; 32], prev: &[u8; 32], n: u64, time: u64, user: &str, event: &str) -> [u8; 32] {
    hmac(k, &[prev, format!("{}\t{}\t{}\t{}", n, time, user, event).as_bytes()])
}

/// Text that cannot break the record format.
fn clean(s: &str) -> String { s.chars().map(|c| if c == '\t' || c.is_control() { ' ' } else { c }).take(300).collect() }

/// The writer's state.
#[derive(Default)]
pub struct State {
    /// The key for record `next`, and the tag of the record before it.
    key: Option<[u8; 32]>,
    next: u64,
    prev: [u8; 32],
    /// The first key, sealed to the admin's escrow key, and (once the admin signed in) opened.
    sealed: Vec<u8>,
    first: Option<[u8; 32]>,
    /// Denials this minute: (minute, recorded, held back).
    denials: (u64, u32, u32),
    /// Events that could not be written (the disk full, or a write error) since the last record that was. The
    /// next record that can be written is preceded by one that says how many, so a gap is never silent.
    lost: u64,
}

impl Drop for State {
    fn drop(&mut self) {
        for k in [self.key.as_mut(), self.first.as_mut()].into_iter().flatten() { k.iter_mut().for_each(|b| unsafe { core::ptr::write_volatile(b, 0) }); }
    }
}

/// One record as read back.
pub struct Record { pub n: u64, pub time: u64, pub user: String, pub event: String, pub tag: [u8; 32] }

pub fn parse(line: &str) -> Option<Record> {
    let f: Vec<&str> = line.split('\t').collect();
    if f.len() != 5 { return None; }
    Some(Record { n: f[0].parse().ok()?, time: f[1].parse().ok()?, user: f[2].to_string(), event: f[3].to_string(), tag: unhex(f[4])?.try_into().ok()? })
}

/// Checks a whole log from its first key. Returns the number of records, or the first problem.
pub fn verify(text: &str, first: &[u8; 32]) -> Result<u64, String> {
    let (mut k, mut prev, mut n) = (*first, [0u8; 32], 0u64);
    for (i, line) in text.lines().enumerate() {
        let r = parse(line).ok_or_else(|| format!("line {} is not a record", i + 1))?;
        if r.n != n { return Err(format!("line {}: record {} where {} was expected (records removed or added)", i + 1, r.n, n)); }
        if tag_of(&k, &prev, r.n, r.time, &r.user, &r.event) != r.tag { return Err(format!("record {} was changed (its tag does not match)", r.n)); }
        prev = r.tag;
        k = evolve(&k);
        n += 1;
    }
    Ok(n)
}

impl<D: BlockDevice, H: Host> Session<D, H> {
    /// Reads the writer's state at boot; starts a log if there is none.
    pub fn audit_load(&mut self) {
        // No log yet: it starts with the first event once there is an admin key to seal its first key to.
        let Ok(b) = self.fs.root.read_file(&Cred::KERNEL, KEY) else { return };
        let text = String::from_utf8_lossy(&b).into_owned();
        let mut l = text.lines();
        let (Some(next), Some(key), Some(prev), sealed) = (l.next().and_then(|v| v.parse::<u64>().ok()), l.next().and_then(unhex), l.next().and_then(unhex), l.next().and_then(unhex))
            else { return };
        let (Ok(mut key), Ok(prev)) = (<[u8; 32]>::try_from(key), <[u8; 32]>::try_from(prev)) else { return };
        let (mut next, mut prev) = (next, prev);
        // A record written just before a crash, whose key change was not saved: step past it.
        if let Ok(log) = self.fs.root.read_file(&Cred::KERNEL, LOG) {
            if let Some(last) = String::from_utf8_lossy(&log).lines().last().and_then(parse) {
                while next <= last.n { key = evolve(&key); next += 1; prev = last.tag; }
            }
        }
        self.audit = State { key: Some(key), next, prev, sealed: sealed.unwrap_or_default(), first: None, denials: (0, 0, 0), lost: 0 };
    }

    /// Starts a new log, and answers its first event. Its first key is sealed to the admin's escrow key, so there must be one.
    fn audit_start(&mut self) -> Option<String> {
        let p = self.admin_public()?;
        let (k, fs) = (&Cred::KERNEL, &mut self.fs.root);
        // One whose key is lost cannot be added to. It stays beside the new one.
        let mut first = String::from("audit log started");
        if fs.stat(k, KEY).is_ok() { fs.remove(k, KEY).ok()?; first.push_str("; the key of the one before was damaged"); }
        if fs.stat(k, LOG).is_ok() {
            let old = (1..).map(|n| format!("{LOG}.{n}")).find(|p| fs.stat(k, p).is_err())?;
            fs.rename(k, LOG, &old).ok()?;
            first = format!("audit log started; the one before is {old}, and its key is lost");
        }
        let mut k: [u8; 32] = aurora_crypto::rng::bytes();
        self.audit = State { key: Some(k), next: 0, prev: [0; 32], sealed: sealbox::seal(&p, AAD, &k), first: Some(k), denials: (0, 0, 0), lost: 0 };
        k.iter_mut().for_each(|b| unsafe { core::ptr::write_volatile(b, 0) });
        if self.audit_save().is_err() { self.audit.key = None; return None; }
        Some(first)
    }

    fn audit_save(&mut self) -> Result<(), FsError> {
        let Some(k) = self.audit.key else { return Ok(()) };
        let t = format!("{}\n{}\n{}\n{}\n", self.audit.next, hex(&k), hex(&self.audit.prev), hex(&self.audit.sealed));
        if self.fs.root.stat(&Cred::KERNEL, KEY).is_ok() { self.fs.root.write_file(&Cred::KERNEL, KEY, t.as_bytes(), false) }
        else { self.fs.root.provision_file(KEY, aurafs::SYSTEM_UID, Sphere::Private, NodeKind::File, t.as_bytes()) }
    }

    /// At the admin's sign-in: opens the first key (for `audit verify`), and seals it if it never was.
    pub(crate) fn audit_unseal(&mut self, escrow_secret: &[u8; 32]) {
        if self.audit.sealed.is_empty() { return; }
        self.audit.first = sealbox::open(escrow_secret, AAD, &self.audit.sealed).and_then(|k| k.try_into().ok());
    }

    /// Records an event. `user` defaults to the signed-in account.
    pub fn audit(&mut self, user: Option<&str>, event: &str) {
        if self.audit.key.is_none() { if let Some(first) = self.audit_start() { self.audit(Some("kernel"), &first); } }
        if self.audit.key.is_none() { return; }
        // Events lost before this one are recorded first, as one record with their number.
        if self.audit.lost > 0 {
            let lost = self.audit.lost;
            if !self.audit_write("kernel", &format!("{} audit record(s) could not be written before this one (disk full or write error)", lost)) {
                self.audit.lost += 1;
                return;
            }
            self.audit.lost = 0;
        }
        let user = clean(user.unwrap_or(&self.me.name));
        if !self.audit_write(&user, &clean(event)) { self.audit.lost += 1; }
    }

    /// Appends one record and moves the key on. False if the log could not be written; the chain is unchanged.
    fn audit_write(&mut self, user: &str, event: &str) -> bool {
        let Some(k) = self.audit.key else { return false };
        let (n, time) = (self.audit.next, self.host.epoch());
        let tag = tag_of(&k, &self.audit.prev, n, time, user, event);
        let line = format!("{}\t{}\t{}\t{}\t{}\n", n, time, user, event, hex(&tag));
        let r = if self.fs.root.stat(&Cred::KERNEL, LOG).is_ok() { self.fs.root.log(LOG, line.as_bytes()) }
            else { self.fs.root.provision_file(LOG, aurafs::SYSTEM_UID, Sphere::Private, NodeKind::File, line.as_bytes()) };
        if r.is_err() { return false; }
        // The old key is gone once the new one is saved.
        self.audit.key = Some(evolve(&k));
        self.audit.next += 1;
        self.audit.prev = tag;
        let _ = self.audit_save();
        let _ = self.fs.root.sync();
        true
    }

    /// Events not written since the last record that was (shown by `audit` and `sys`).
    pub fn audit_lost(&self) -> u64 { self.audit.lost }

    /// Records a refusal, at most `DENIALS_PER_MINUTE` a minute; the rest are counted in one record.
    pub fn audit_denial(&mut self, user: Option<&str>, event: &str) {
        let minute = self.host.uptime_ms() / 60_000;
        let (m, _, held) = self.audit.denials;
        if m != minute {
            if held > 0 { self.audit(None, &format!("{} more refusal(s) in the minute before were not recorded one by one", held)); }
            self.audit.denials = (minute, 0, 0);
        }
        if self.audit.denials.1 >= DENIALS_PER_MINUTE { self.audit.denials.2 += 1; return; }
        self.audit.denials.1 += 1;
        self.audit(user, event);
    }

    /// `audit [<n> | verify]` (admin).
    pub fn audit_call(&mut self, c: &Cred, a: &[&str], out: &mut Vec<String>) {
        let name = "audit";
        if !c.admin { out.push(err(name, "only the admin reads the audit log")); return; }
        let log = String::from_utf8_lossy(&self.fs.root.read_file(&Cred::KERNEL, LOG).unwrap_or_default()).into_owned();
        match a {
            ["verify"] => {
                let Some(first) = self.audit.first else {
                    out.push(err(name, "the first key opens at the admin's sign-in; sign in again"));
                    return;
                };
                match verify(&log, &first) {
                    Ok(n) if n == self.audit.next => {
                        out.push(format!("{}all {} record(s) are intact and in order", style::OK, n));
                        if self.audit.lost > 0 { out.push(format!("{}{} event(s) since the last record could not be written (disk full or write error)", style::ERR, self.audit.lost)); }
                    }
                    Ok(n) => out.push(err(name, format!("{} record(s) check out, but {} were written: the newest were removed", n, self.audit.next))),
                    Err(e) => out.push(err(name, e)),
                }
            }
            [] | [_] => {
                let want = match a.first() { None => 20, Some(v) => match v.parse::<usize>() { Ok(n) if n > 0 => n, _ => { out.push(err(name, "usage: audit [<count> | verify]")); return; } } };
                let lines: Vec<&str> = log.lines().collect();
                let zone = self.host.zone();
                out.push(format!("{}{:>6}  {:<16}  {:<10} event", style::HEAD, "#", "time", "user"));
                for l in &lines[lines.len().saturating_sub(want)..] {
                    match parse(l) {
                        Some(r) => out.push(format!("{:>6}  {:<16}  {:<10} {}", r.n, crate::backup::when(r.time, zone), r.user, r.event)),
                        None => out.push(format!("{}  (not a record) {}", style::DIM, l.chars().take(60).collect::<String>())),
                    }
                }
                if self.audit.lost > 0 { out.push(format!("{}{} newer event(s) could not be written (disk full or write error)", style::ERR, self.audit.lost)); }
            }
            _ => out.push(err(name, "usage: audit [<count> | verify]")),
        }
    }
}

/// What to record for a call that changes who can do what, without secrets (PINs, passphrases); None for
/// calls that are not recorded.
pub fn describe(id: u8, a: &[&str]) -> Option<String> {
    use crate::calls::*;
    let first = |n: usize| a.iter().take(n).copied().collect::<Vec<_>>().join(" ");
    Some(match id {
        BECOME => format!("became {}", first(1)),
        ENROL => format!("enrolled account {}", first(1)),
        REPIN => String::from("changed own PIN"),
        UNLOCK => String::from("unlocked the screen"),
        PERMIT | REVOKE | POLICY_ | GRANT | QUOTA | END if !a.is_empty() => format!("{} {}", crate::def(id)?.name, first(4)),
        INSTALL | UNINSTALL | TRUST | SEAL | SHARE | SHRED | ALLOW if !a.is_empty() => format!("{} {}", crate::def(id)?.name, first(3)),
        PKG if matches!(a.first(), Some(&"install") | Some(&"remove")) => format!("pkg {}", first(3)),
        // Passphrases and PINs follow the second word, so nothing past it is kept (`keys` keeps its action).
        VAULT if !a.is_empty() => format!("vault {}", first(1)),
        VOLUMES if a.len() >= 3 && a[0] == "keys" => format!("volumes keys {} {}", a[1], a[2]),
        VOLUMES if a.len() >= 2 && a[0] != "keys" => format!("volumes {}", first(2)),
        BACKUP if matches!(a.first(), Some(&"to") | Some(&"off") | Some(&"every") | Some(&"restore")) => format!("backup {}", first(2)),
        BACKUP if matches!(a.first(), Some(&"now") | Some(&"verify")) => format!("backup {}", first(1)),
        CHECK | DISK if !a.is_empty() => format!("{} {}", crate::def(id)?.name, first(1)),
        POWER if matches!(a.first(), Some(&"off") | Some(&"sleep")) => format!("power {}", first(1)),
        RESTART => String::from("restart"),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::calls::*;
    #[test]
    fn records_hold_no_secrets() {
        for (id, a) in [(ENROL, &["carol", "4444"][..]), (REPIN, &["1111", "9999"][..]), (BECOME, &["alice", "1111"][..]), (UNLOCK, &["1111"][..]),
                        (VAULT, &["rotate", "1111"][..]), (VOLUMES, &["unlock", "data", "hunter22"][..]), (VOLUMES, &["encrypt", "usb0", "hunter22"][..]),
                        (VOLUMES, &["keys", "data", "add", "hunter22"][..]), (BACKUP, &["to", "stick", "hunter22"][..])] {
            let d = describe(id, a).unwrap();
            for secret in ["4444", "9999", "1111", "hunter22"] { assert!(!d.contains(secret), "{} in {:?}", secret, d); }
        }
    }
}
