//! Ed25519 program signatures. A signed program is `ELF || "AURASIG1" || sig (64)`;
//! the signature covers the ELF bytes and the program name.
use alloc::vec::Vec;
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};

pub const TRAILER: &[u8; 8] = b"AURASIG1";
pub const SIG_LEN: usize = 64;

fn message(name: &str, body: &[u8]) -> Vec<u8> {
    let mut m = Vec::with_capacity(body.len() + name.len() + 16);
    m.extend_from_slice(b"aurora program v1\0");
    m.extend_from_slice(name.as_bytes());
    m.push(0);
    m.extend_from_slice(body);
    m
}

pub fn public_of(seed: &[u8; 32]) -> [u8; 32] { SigningKey::from_bytes(seed).verifying_key().to_bytes() }

/// Appends the signature trailer (used by the build-time signing tool).
pub fn sign_program(seed: &[u8; 32], name: &str, body: &[u8]) -> Vec<u8> {
    let sig = SigningKey::from_bytes(seed).sign(&message(name, body));
    let mut out = body.to_vec();
    out.extend_from_slice(TRAILER);
    out.extend_from_slice(&sig.to_bytes());
    out
}

#[derive(Debug, PartialEq, Eq)]
pub enum Check { Unsigned, Invalid, Valid }

/// Splits a signed program and checks it. Returns the ELF body on success.
pub fn verify_program<'a>(public: &[u8; 32], name: &str, file: &'a [u8]) -> (Check, &'a [u8]) {
    let t = TRAILER.len() + SIG_LEN;
    if file.len() < t || &file[file.len() - t..file.len() - SIG_LEN] != TRAILER { return (Check::Unsigned, file); }
    let body = &file[..file.len() - t];
    let Ok(sig) = <[u8; 64]>::try_from(&file[file.len() - SIG_LEN..]) else { return (Check::Invalid, body) };
    let Ok(vk) = VerifyingKey::from_bytes(public) else { return (Check::Invalid, body) };
    match vk.verify_strict(&message(name, body), &Signature::from_bytes(&sig)) {
        Ok(()) => (Check::Valid, body),
        Err(_) => (Check::Invalid, body),
    }
}

/// Short key fingerprint for display: first 8 bytes of SHA-256, hex.
pub fn fingerprint(public: &[u8; 32]) -> alloc::string::String {
    use sha2::Digest;
    crate::hex(&sha2::Sha256::digest(public)[..8])
}
