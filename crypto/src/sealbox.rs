//! X25519 sealed boxes: anyone with the recipient's public key can encrypt,
//! only the holder of the secret key can open. Format:
//! `ephemeral public key (32) || XChaCha20-Poly1305 blob`.
use alloc::vec::Vec;
use x25519_dalek::{PublicKey, StaticSecret};

pub fn public_of(secret: &[u8; 32]) -> [u8; 32] { PublicKey::from(&StaticSecret::from(*secret)).to_bytes() }
pub fn new_secret() -> [u8; 32] { crate::rng::bytes::<32>() }

fn box_key(shared: &[u8; 32], eph: &[u8; 32], to: &[u8; 32]) -> [u8; 32] {
    let mut salt = [0u8; 64];
    salt[..32].copy_from_slice(eph);
    salt[32..].copy_from_slice(to);
    crate::kdf::derive(shared, &salt, b"aurora sealbox v1")
}

pub fn seal(to: &[u8; 32], aad: &[u8], pt: &[u8]) -> Vec<u8> {
    let es = StaticSecret::from(crate::rng::bytes::<32>());
    let ep = PublicKey::from(&es).to_bytes();
    let shared = es.diffie_hellman(&PublicKey::from(*to));
    let k = box_key(shared.as_bytes(), &ep, to);
    let mut out = Vec::from(ep);
    out.extend_from_slice(&crate::aead::seal(&k, aad, pt));
    out
}

pub fn open(secret: &[u8; 32], aad: &[u8], blob: &[u8]) -> Option<Vec<u8>> {
    if blob.len() < 32 { return None; }
    let ep: [u8; 32] = blob[..32].try_into().ok()?;
    let s = StaticSecret::from(*secret);
    let me = PublicKey::from(&s).to_bytes();
    let shared = s.diffie_hellman(&PublicKey::from(ep));
    if !shared.was_contributory() { return None; }
    crate::aead::open(&box_key(shared.as_bytes(), &ep, &me), aad, &blob[32..])
}
