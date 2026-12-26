//! Accounts and their keys, stored in `/etc/aura/users` (Private to the admin).
//! Format, one account per line:
//! `uid:name:role:pin-record:home:vault`
//!
//! PIN record (0.8): `argon2id$m=<KiB>,t=<passes>,p=1$<salt hex>$<verifier hex>`.
//! Argon2id turns `aurora:<name>:<pin>` into a 32-byte master secret; HKDF-SHA256
//! splits it into a *verifier* (stored, compared in constant time) and a
//! *key-encryption key* (never stored).
//!
//! Vault: `v1,<wrapped file key>,<escrow>,<admin secret>,<admin public>`
//! - wrapped file key: the user's random 256-bit AuraFS key, XChaCha20-Poly1305
//!   under the key-encryption key, so only the right PIN can unlock the files.
//!   While that key is being changed (`vault rotate`) the one before follows it,
//!   here and in the escrow, as some files have it still;
//! - escrow: the same file key in an X25519 sealed box to the admin's public
//!   key, which is how the single admin keeps full access;
//! - admin only: the admin's X25519 secret, wrapped under the admin's KEK, and
//!   the matching public key.
//!
//! Older records still sign in once and are upgraded at that sign-in:
//! PBKDF2-HMAC-SHA256 (0.7) and salted FNV-1a (0.6 and earlier).
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use aurafs::Keys;
use aurora_crypto::{aead, ct_eq, kdf, sealbox, unhex_n};
pub use aurora_crypto::{hex, unhex};
use core::sync::atomic::{AtomicU32, Ordering};
use sha2::Sha256;
use zeroize::Zeroizing;

static COST_M: AtomicU32 = AtomicU32::new(kdf::DEFAULT.m_kib);
static COST_T: AtomicU32 = AtomicU32::new(kdf::DEFAULT.t);

/// Argon2id cost for new records (tests lower it; the OS uses the default).
pub fn set_cost(c: kdf::Cost) { COST_M.store(c.m_kib, Ordering::SeqCst); COST_T.store(c.t, Ordering::SeqCst); }
pub fn cost() -> kdf::Cost { kdf::Cost { m_kib: COST_M.load(Ordering::SeqCst), t: COST_T.load(Ordering::SeqCst), p: 1 } }

/// Installs the hardware entropy source for the kernel CSPRNG.
pub fn salt() -> [u8; 16] { aurora_crypto::rng::bytes::<16>() }

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Vault {
    pub wrapped: Vec<u8>,
    pub escrow: Option<Vec<u8>>,
    pub admin_secret: Option<Vec<u8>>,
    pub admin_public: Option<[u8; 32]>,
}

#[derive(Clone, Debug)]
pub struct Account { pub uid: u32, pub name: String, pub admin: bool, pub pin: String, pub home: String, pub vault: Option<Vault> }

/// Result of a successful PIN check.
pub struct Unlocked { pub legacy: bool, pub kek: Option<[u8; 32]> }

fn secret(name: &str, pin: &str) -> Zeroizing<String> { Zeroizing::new(format!("aurora:{}:{}", name, pin)) }

/// New Argon2id record and its key-encryption key.
pub fn record(name: &str, pin: &str) -> (String, [u8; 32]) {
    let c = cost();
    let s = salt();
    let m = kdf::argon2id(secret(name, pin).as_bytes(), &s, c).expect("argon2id");
    let v = kdf::derive(&m, &s, b"aurora pin verifier");
    let k = kdf::derive(&m, &s, b"aurora key encryption key");
    (format!("argon2id$m={},t={},p=1${}${}", c.m_kib, c.t, hex(&s), hex(&v)), k)
}

fn pbkdf2_record(name: &str, pin: &str, salt: &[u8], rounds: u32) -> String {
    let mut out = [0u8; 32];
    pbkdf2::pbkdf2_hmac::<Sha256>(format!("{}:{}", name, pin).as_bytes(), salt, rounds, &mut out);
    format!("pbkdf2-sha256${}${}${}", rounds, hex(salt), hex(&out))
}
fn legacy_hash(name: &str, pin: &str) -> String { format!("{:08x}", aurafs::name_hash(&format!("aurora:{}:{}", name, pin))) }

/// Checks a PIN. `None` means wrong (or a malformed / out-of-bounds record).
pub fn check(acc: &Account, pin: &str) -> Option<Unlocked> {
    let p: Vec<&str> = acc.pin.split('$').collect();
    if p.len() == 4 && p[0] == "argon2id" {
        let mut c = kdf::Cost { m_kib: 0, t: 0, p: 1 };
        for kv in p[1].split(',') {
            match kv.split_once('=') {
                Some(("m", v)) => c.m_kib = v.parse().ok()?,
                Some(("t", v)) => c.t = v.parse().ok()?,
                Some(("p", v)) => c.p = v.parse().ok()?,
                _ => return None,
            }
        }
        if !kdf::sane(c) { return None; }
        let s = unhex(p[2])?;
        let want = unhex(p[3])?;
        let m = kdf::argon2id(secret(&acc.name, pin).as_bytes(), &s, c)?;
        let v = kdf::derive(&m, &s, b"aurora pin verifier");
        if !ct_eq(&v, &want) { return None; }
        return Some(Unlocked { legacy: false, kek: Some(kdf::derive(&m, &s, b"aurora key encryption key")) });
    }
    if p.len() == 4 && p[0] == "pbkdf2-sha256" {
        let (Ok(rounds), Some(s)) = (p[1].parse::<u32>(), unhex(p[2])) else { return None };
        if rounds == 0 || rounds > 10_000_000 { return None; }
        return ct_eq(pbkdf2_record(&acc.name, pin, &s, rounds).as_bytes(), acc.pin.as_bytes()).then_some(Unlocked { legacy: true, kek: None });
    }
    if acc.pin.len() == 8 && ct_eq(legacy_hash(&acc.name, pin).as_bytes(), acc.pin.as_bytes()) { return Some(Unlocked { legacy: true, kek: None }); }
    None
}

/// The file key as it is wrapped: with the one before, if files may have that still.
fn key_bytes(k: &Keys) -> Zeroizing<Vec<u8>> { Zeroizing::new([&k.now[..], k.before.as_ref().map_or(&[], |b| &b[..])].concat()) }
fn keys_from(b: Vec<u8>) -> Option<Keys> {
    let b = Zeroizing::new(b);
    let before = match b.len() { 32 => None, 64 => Some(b[32..].try_into().ok()?), _ => return None };
    Some(Keys { now: b[..32].try_into().ok()?, before })
}

fn aad(uid: u32, what: &str) -> Vec<u8> { format!("aurora vault v1 uid={} {}", uid, what).into_bytes() }

impl Account {
    /// A new account with a fresh file key (and, for the admin, an escrow key
    /// pair). `escrow_to` is the admin's public key. Returns the file key.
    pub fn create(uid: u32, name: &str, admin: bool, pin: &str, home: &str, escrow_to: Option<[u8; 32]>) -> (Self, [u8; 32]) {
        let (rec, kek) = record(name, pin);
        let fk = aurora_crypto::rng::bytes::<32>();
        let mut v = Vault { wrapped: aead::seal(&kek, &aad(uid, "file key"), &fk), ..Default::default() };
        if admin {
            let xs = sealbox::new_secret();
            v.admin_public = Some(sealbox::public_of(&xs));
            v.admin_secret = Some(aead::seal(&kek, &aad(uid, "escrow secret"), &xs));
        } else if let Some(to) = escrow_to {
            v.escrow = Some(sealbox::seal(&to, &aad(uid, "escrow"), &fk));
        }
        (Self { uid, name: name.to_string(), admin, pin: rec, home: home.to_string(), vault: Some(v) }, fk)
    }

    /// Unwraps the file key with a KEK from [`check`].
    pub fn file_key(&self, kek: &[u8; 32]) -> Option<Keys> {
        keys_from(aead::open(kek, &aad(self.uid, "file key"), &self.vault.as_ref()?.wrapped)?)
    }
    /// Another file key, for the same PIN and (`to`) the administrator.
    pub fn set_file_key(&mut self, kek: &[u8; 32], fk: &Keys, to: Option<[u8; 32]>) {
        let Some(v) = self.vault.as_mut() else { return };
        v.wrapped = aead::seal(kek, &aad(self.uid, "file key"), &key_bytes(fk));
        v.escrow = None;
        if let (false, Some(to)) = (self.admin, to) { self.set_escrow(&to, fk); }
    }
    /// The admin's X25519 escrow secret.
    pub fn escrow_secret(&self, kek: &[u8; 32]) -> Option<[u8; 32]> {
        aead::open(kek, &aad(self.uid, "escrow secret"), self.vault.as_ref()?.admin_secret.as_ref()?)?.try_into().ok()
    }
    /// Opens this account's escrowed file key with the admin's secret.
    pub fn escrowed_key(&self, admin_secret: &[u8; 32]) -> Option<Keys> {
        keys_from(sealbox::open(admin_secret, &aad(self.uid, "escrow"), self.vault.as_ref()?.escrow.as_ref()?)?)
    }
    pub fn set_escrow(&mut self, to: &[u8; 32], fk: &Keys) {
        if let Some(v) = self.vault.as_mut() { v.escrow = Some(sealbox::seal(to, &aad(self.uid, "escrow"), &key_bytes(fk))); }
    }

    /// Sets a new PIN, re-wrapping the existing keys (or creating them for an
    /// account upgraded from a pre-0.8 record). Returns the file key and, for
    /// the admin, the escrow secret.
    pub fn rekey(&mut self, pin: &str, fk: Option<Keys>, admin_secret: Option<[u8; 32]>, escrow_to: Option<[u8; 32]>) -> (Keys, Option<[u8; 32]>) {
        let (rec, kek) = record(&self.name, pin);
        let fk = fk.unwrap_or_else(|| Keys::from(aurora_crypto::rng::bytes::<32>()));
        let old = self.vault.take().unwrap_or_default();
        let mut v = Vault { wrapped: aead::seal(&kek, &aad(self.uid, "file key"), &key_bytes(&fk)), escrow: old.escrow, ..Default::default() };
        let mut out_xs = None;
        if self.admin {
            let xs = admin_secret.unwrap_or_else(sealbox::new_secret);
            v.admin_public = Some(sealbox::public_of(&xs));
            v.admin_secret = Some(aead::seal(&kek, &aad(self.uid, "escrow secret"), &xs));
            out_xs = Some(xs);
        }
        self.pin = rec;
        self.vault = Some(v);
        if !self.admin { if let Some(to) = escrow_to { if self.vault.as_ref().unwrap().escrow.is_none() { self.set_escrow(&to, &fk); } } }
        (fk, out_xs)
    }
}

/// Short description of how an account's PIN and keys are stored.
pub fn scheme(acc: &Account) -> String {
    let p: Vec<&str> = acc.pin.split('$').collect();
    let pin = if p.len() == 4 && p[0] == "argon2id" {
        let m: u32 = p[1].split(',').find_map(|x| x.strip_prefix("m=")).and_then(|v| v.parse().ok()).unwrap_or(0);
        let t = p[1].split(',').find_map(|x| x.strip_prefix("t=")).unwrap_or("?");
        format!("Argon2id {} MiB, {} passes", m / 1024, t)
    } else if p.len() == 4 && p[0] == "pbkdf2-sha256" { format!("PBKDF2-HMAC-SHA256 {} rounds (upgraded at next sign-in)", p[1]) }
    else { String::from("legacy FNV-1a (upgraded at next sign-in)") };
    let keys = match &acc.vault {
        None => String::from("no file key yet"),
        Some(v) if acc.admin => format!("file key wrapped; X25519 escrow key {}", v.admin_public.map(|p| aurora_crypto::sign::fingerprint(&p)).unwrap_or_default()),
        Some(v) => format!("file key wrapped{}", if v.escrow.is_some() { ", escrowed to admin" } else { ", escrow pending" }),
    };
    format!("{}; {}", pin, keys)
}

fn opt_hex(v: &Option<Vec<u8>>) -> String { v.as_ref().map(|b| hex(b)).unwrap_or_else(|| "-".into()) }
fn parse_opt(s: &str) -> Option<Vec<u8>> { if s == "-" { None } else { unhex(s) } }

pub fn format_users(a: &[Account]) -> String {
    let mut s = String::new();
    for x in a {
        s.push_str(&format!("{}:{}:{}:{}:{}", x.uid, x.name, if x.admin { "admin" } else { "user" }, x.pin, x.home));
        if let Some(v) = &x.vault {
            s.push_str(&format!(":v1,{},{},{},{}", hex(&v.wrapped), opt_hex(&v.escrow), opt_hex(&v.admin_secret),
                v.admin_public.map(|p| hex(&p)).unwrap_or_else(|| "-".into())));
        }
        s.push('\n');
    }
    s
}

/// The accounts of a file that is whole: every line is an account, no name or number is there twice, and there is an administrator.
pub fn parse_whole(body: &str) -> Option<Vec<Account>> {
    let all = parse_users(body);
    let good = all.iter().any(|a| a.uid == 0 && a.admin && a.name == "admin" && a.home == "/root")
        && all.len() == body.lines().count()
        && all.iter().enumerate().all(|(i, a)| {
            a.uid < 65534 && (a.uid == 0 || a.name != "admin")
                && !a.name.is_empty() && a.name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
                && !all[..i].iter().any(|b| a.uid == b.uid || a.name == b.name)
        });
    good.then_some(all)
}

pub fn parse_users(t: &str) -> Vec<Account> {
    t.lines().filter_map(|l| {
        let p: Vec<&str> = l.split(':').collect();
        if !(p.len() == 5 || p.len() == 6) || p[3].is_empty() { return None; }
        let vault = p.get(5).and_then(|v| {
            let f: Vec<&str> = v.split(',').collect();
            if f.len() != 5 || f[0] != "v1" { return None; }
            Some(Vault { wrapped: unhex(f[1])?, escrow: parse_opt(f[2]), admin_secret: parse_opt(f[3]), admin_public: if f[4] == "-" { None } else { unhex_n::<32>(f[4]) } })
        });
        Some(Account {
            uid: p[0].parse().ok()?, name: p[1].to_string(), admin: p[2] == "admin" && p[0] == "0",
            pin: p[3].to_string(), home: p[4].to_string(), vault,
        })
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    fn cheap() { set_cost(kdf::Cost { m_kib: 64, t: 1, p: 1 }); }
    #[test]
    fn pbkdf2_matches_rfc7914_vector() {
        let mut out = [0u8; 64];
        pbkdf2::pbkdf2_hmac::<Sha256>(b"passwd", b"salt", 1, &mut out);
        assert_eq!(&hex(&out)[..32], "55ac046e56e3089fec1691c22544b605");
    }
    #[test]
    fn argon2id_pins_wrap_and_escrow() {
        cheap();
        let (admin, _) = Account::create(0, "admin", true, "0000", "/root", None);
        let apub = admin.vault.as_ref().unwrap().admin_public.unwrap();
        let (a, fk) = Account::create(1000, "alice", false, "1111", "/home/alice", Some(apub));
        let (b, _) = Account::create(1000, "alice", false, "1111", "/home/alice", Some(apub));
        assert_ne!(a.pin, b.pin, "salts differ");
        assert!(check(&a, "1112").is_none());
        let back = parse_users(&format_users(&[admin.clone(), a.clone()]));
        assert_eq!(back[1].vault, a.vault);
        let u = check(&back[1], "1111").unwrap();
        assert!(!u.legacy);
        let fk = Keys::from(fk);
        assert_eq!(back[1].file_key(&u.kek.unwrap()).unwrap(), fk);
        // The admin reaches alice's key only through escrow.
        let ak = check(&back[0], "0000").unwrap().kek.unwrap();
        let xs = back[0].escrow_secret(&ak).unwrap();
        assert_eq!(back[1].escrowed_key(&xs).unwrap(), fk);
        assert!(back[1].file_key(&ak).is_none(), "admin's KEK does not open alice's wrap");
        // Changing the PIN keeps the file key.
        let mut a2 = back[1].clone();
        assert_eq!(a2.rekey("4242", Some(fk), None, Some(apub)).0, fk);
        assert!(check(&a2, "1111").is_none());
        let kek = check(&a2, "4242").unwrap().kek.unwrap();
        assert_eq!(a2.file_key(&kek).unwrap(), fk);
        // Two keys while the first is being changed: for the person, for the administrator, and after a new PIN.
        let two = Keys { now: [5; 32], before: Some(fk.now) };
        a2.set_file_key(&kek, &two, Some(apub));
        let mut a3 = parse_users(&format_users(&[a2.clone()])).remove(0);
        assert_eq!((a3.file_key(&kek), a3.escrowed_key(&xs)), (Some(two), Some(two)));
        assert_eq!(a3.rekey("4343", Some(two), None, Some(apub)).0, two);
        assert_eq!((a3.file_key(&check(&a3, "4343").unwrap().kek.unwrap()), a3.escrowed_key(&xs)), (Some(two), Some(two)));
        assert_eq!(format!("{two:?}"), "Keys(2)");
        // Tampered cost parameters are rejected rather than obeyed.
        let mut t = a2.clone(); t.pin = t.pin.replace("m=64", "m=99999999");
        assert!(check(&t, "4242").is_none());
    }
    #[test]
    fn older_records_still_sign_in() {
        let mk = |pin: String| Account { uid: 1001, name: "bob".into(), admin: false, pin, home: "/home/bob".into(), vault: None };
        let old = mk(legacy_hash("bob", "2222"));
        assert!(check(&old, "2222").unwrap().legacy);
        assert!(check(&old, "0000").is_none());
        let p = mk(pbkdf2_record("bob", "2222", b"0123456789abcdef", 10_000));
        assert!(check(&p, "2222").unwrap().legacy);
        assert_eq!(parse_users("1001:bob:user:abcd1234:/home/bob\n").len(), 1, "0.7 five-field lines parse");
    }
}
