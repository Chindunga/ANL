//! Argon2id for PINs, HKDF-SHA256 to split the result into independent keys.
use argon2::{Algorithm, Argon2, Params, Version};
use hkdf::Hkdf;
use sha2::Sha256;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cost { pub m_kib: u32, pub t: u32, pub p: u32 }
/// OWASP Password Storage Cheat Sheet (2023) minimum for Argon2id.
pub const DEFAULT: Cost = Cost { m_kib: 19 * 1024, t: 2, p: 1 };
/// Bounds accepted from an accounts file, so a tampered entry cannot make
/// sign-in allocate gigabytes or spin forever.
pub fn sane(c: Cost) -> bool { (8..=256 * 1024).contains(&c.m_kib) && (1..=16).contains(&c.t) && c.p == 1 }

/// Argon2id(secret, salt) -> 32-byte master key.
pub fn argon2id(secret: &[u8], salt: &[u8], c: Cost) -> Option<[u8; 32]> {
    let params = Params::new(c.m_kib, c.t, c.p, Some(32)).ok()?;
    let mut out = [0u8; 32];
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params).hash_password_into(secret, salt, &mut out).ok()?;
    Some(out)
}

/// HKDF-SHA256 expand with a context label.
pub fn derive(ikm: &[u8], salt: &[u8], info: &[u8]) -> [u8; 32] {
    let mut out = [0u8; 32];
    Hkdf::<Sha256>::new(Some(salt), ikm).expand(info, &mut out).expect("hkdf length");
    out
}
