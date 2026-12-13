//! A tweakable wide-block cipher for disk sectors: BEAR (Anderson and Biham, 1996) built from keyed SHA-256
//! and XChaCha20. It is length-preserving and deterministic, and every bit of a block depends on every bit of
//! the plaintext, so equal blocks at different addresses or a one-bit change anywhere look unrelated. Like any
//! length-preserving disk encryption it gives confidentiality, not integrity: whoever can write the disk can
//! replace a block with an older ciphertext of the same block.
//!
//! The block is split into `L` (32 bytes) and `R` (the rest). With tweak `t` (the block number):
//! `L ^= H(k1, t, R)`; `R ^= XChaCha20(k2, nonce = SHA-256(t, L)[..24])`; `L ^= H(k3, t, R)`, where
//! `H(k, t, x) = SHA-256(k || t || x)`. Decryption runs the three steps backwards.

use chacha20::cipher::{KeyIvInit, StreamCipher};
use chacha20::XChaCha20;
use sha2::{Digest, Sha256};

/// The three subkeys, derived from one 256-bit volume key with HKDF.
#[derive(Clone)]
pub struct Keys { k1: [u8; 32], k2: [u8; 32], k3: [u8; 32] }

impl Keys {
    pub fn new(key: &[u8; 32]) -> Self {
        let d = |what: &[u8]| crate::kdf::derive(key, b"aurora wide-block v1", what);
        Self { k1: d(b"hash 1"), k2: d(b"stream"), k3: d(b"hash 2") }
    }
}

impl Drop for Keys {
    fn drop(&mut self) { for k in [&mut self.k1, &mut self.k2, &mut self.k3] { k.iter_mut().for_each(|b| *b = 0); } }
}

fn mix(k: &[u8; 32], t: u64, r: &[u8], l: &mut [u8]) {
    let h = Sha256::new().chain_update(k).chain_update(t.to_le_bytes()).chain_update(r).finalize();
    for (a, b) in l.iter_mut().zip(h.iter()) { *a ^= b; }
}

fn stream(k: &[u8; 32], t: u64, l: &[u8], r: &mut [u8]) {
    let n = Sha256::new().chain_update(b"aurora wide-block nonce").chain_update(t.to_le_bytes()).chain_update(l).finalize();
    XChaCha20::new(k.into(), n[..24].into()).apply_keystream(r);
}

/// Encrypts `block` (more than 32 bytes) in place under tweak `t`.
pub fn encrypt(k: &Keys, t: u64, block: &mut [u8]) {
    let (l, r) = block.split_at_mut(32);
    mix(&k.k1, t, r, l);
    stream(&k.k2, t, l, r);
    mix(&k.k3, t, r, l);
}

pub fn decrypt(k: &Keys, t: u64, block: &mut [u8]) {
    let (l, r) = block.split_at_mut(32);
    mix(&k.k3, t, r, l);
    stream(&k.k2, t, l, r);
    mix(&k.k1, t, r, l);
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn round_trip_and_diffusion() {
        let k = Keys::new(&[7; 32]);
        let plain: alloc::vec::Vec<u8> = (0..4096u32).map(|i| (i * 31 % 251) as u8).collect();
        let mut a = plain.clone();
        encrypt(&k, 5, &mut a);
        assert_ne!(a, plain);
        let mut back = a.clone();
        decrypt(&k, 5, &mut back);
        assert_eq!(back, plain);
        // Another block number, a one-bit change at the end, or another key: unrelated ciphertexts.
        let diff = |x: &[u8], y: &[u8]| x.iter().zip(y).filter(|(p, q)| p != q).count();
        let mut b = plain.clone();
        encrypt(&k, 6, &mut b);
        assert!(diff(&a, &b) > 4000);
        let mut c = plain.clone();
        c[4095] ^= 1;
        encrypt(&k, 5, &mut c);
        assert!(diff(&a, &c) > 4000, "the first bytes change too");
        let mut d = plain.clone();
        encrypt(&Keys::new(&[8; 32]), 5, &mut d);
        assert!(diff(&a, &d) > 4000);
        // Zero blocks do not show through.
        let mut z = vec![0u8; 4096];
        encrypt(&k, 9, &mut z);
        assert!(z.iter().filter(|&&x| x == 0).count() < 64);
    }
}
