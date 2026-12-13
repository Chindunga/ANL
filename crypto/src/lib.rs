//! AuroraOS cryptography. Every primitive is an audited open-source
//! implementation (RustCrypto, dalek-cryptography); this crate only picks
//! parameters and wire formats so the kernel, AuraFS and the shell agree.
//!
//! | Need | Primitive |
//! |---|---|
//! | random numbers | ChaCha20 generator with fast key erasure and mandatory trusted entropy |
//! | file and key encryption | XChaCha20-Poly1305 (192-bit random nonces, 128-bit tags) |
//! | PIN stretching | Argon2id v1.3, m = 19 MiB, t = 2, p = 1 (OWASP 2023 minimum) |
//! | key separation | HKDF-SHA256 |
//! | admin key escrow | X25519 sealed box (ephemeral key, HKDF, XChaCha20-Poly1305) |
//! | program signatures | Ed25519 |
//! | disk sectors | BEAR wide-block cipher from keyed SHA-256 and XChaCha20 |
#![no_std]
extern crate alloc;
#[cfg(any(test, unix))] extern crate std;

use alloc::string::String;
use alloc::vec::Vec;

pub mod rng;
pub mod aead;
pub mod kdf;
pub mod sealbox;
pub mod sign;
pub mod update;
pub mod wide;

/// SHA-256 over the concatenation of `parts` (for the kernel's entropy pool).
pub fn sha256(parts: &[&[u8]]) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    for p in parts { h.update(p); }
    h.finalize().into()
}

pub fn hex(b: &[u8]) -> String {
    const H: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(b.len() * 2);
    for &x in b { s.push(H[(x >> 4) as usize] as char); s.push(H[(x & 15) as usize] as char); }
    s
}
pub fn unhex(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 { return None; }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok()).collect()
}
pub fn unhex_n<const N: usize>(s: &str) -> Option<[u8; N]> { unhex(s)?.try_into().ok() }

/// Constant-time equality.
pub fn ct_eq(a: &[u8], b: &[u8]) -> bool { a.len() == b.len() && a.iter().zip(b).fold(0u8, |d, (x, y)| d | (x ^ y)) == 0 }

#[cfg(test)]
mod tests;
