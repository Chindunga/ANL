//! XChaCha20-Poly1305. Wire format: `nonce (24) || ciphertext || tag (16)`.
use alloc::vec::Vec;
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};

pub const NONCE: usize = 24;
pub const TAG: usize = 16;
pub const OVERHEAD: usize = NONCE + TAG;

pub fn seal(key: &[u8; 32], aad: &[u8], pt: &[u8]) -> Vec<u8> {
    let n = crate::rng::bytes::<NONCE>();
    let c = XChaCha20Poly1305::new(key.into());
    let ct = c.encrypt(XNonce::from_slice(&n), Payload { msg: pt, aad }).expect("xchacha20poly1305 encrypt");
    let mut out = Vec::with_capacity(OVERHEAD + pt.len());
    out.extend_from_slice(&n);
    out.extend_from_slice(&ct);
    out
}

/// Returns `None` if the blob was altered, the key is wrong, or `aad` differs.
pub fn open(key: &[u8; 32], aad: &[u8], blob: &[u8]) -> Option<Vec<u8>> {
    if blob.len() < OVERHEAD { return None; }
    let c = XChaCha20Poly1305::new(key.into());
    c.decrypt(XNonce::from_slice(&blob[..NONCE]), Payload { msg: &blob[NONCE..], aad }).ok()
}
