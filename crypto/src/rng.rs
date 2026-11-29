//! Kernel CSPRNG: a ChaCha20 DRBG with fast key erasure (the design used by
//! OpenBSD arc4random and Linux since 5.17). Each request generates a fresh
//! ChaCha20 block stream; its first 32 bytes replace the key before any output
//! is returned, so a later compromise cannot reveal earlier output. The pool
//! is seeded from the installed entropy source (RDRAND, else TSC jitter),
//! mixed through SHA-256, and reseeded every 64 KiB of output or 256 calls.
use chacha20::cipher::{KeyIvInit, StreamCipher};
use chacha20::ChaCha20;
use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use sha2::{Digest, Sha256};
use zeroize::Zeroize;

struct Pool { key: [u8; 32], seeded: bool, since: usize, calls: u32, reseeds: u64 }
static POOL: spin::Mutex<Pool> = spin::Mutex::new(Pool { key: [0; 32], seeded: false, since: 0, calls: 0, reseeds: 0 });
static SOURCE: AtomicUsize = AtomicUsize::new(0);
static FALLBACK: AtomicU64 = AtomicU64::new(0x6a09_e667_f3bc_c908);
static TOTAL: AtomicU64 = AtomicU64::new(0);

/// Installs the hardware entropy source; also forces a reseed.
pub fn set_entropy(f: fn() -> u64) {
    SOURCE.store(f as usize, Ordering::SeqCst);
    POOL.lock().seeded = false;
}
pub fn has_entropy_source() -> bool { SOURCE.load(Ordering::SeqCst) != 0 }

fn sample() -> u64 {
    let p = SOURCE.load(Ordering::SeqCst);
    if p != 0 { let f: fn() -> u64 = unsafe { core::mem::transmute(p) }; return f(); }
    // Host builds without a source (unit tests, tools): deterministic but unique.
    FALLBACK.fetch_add(0x9e37_79b9_7f4a_7c15, Ordering::SeqCst)
}

fn reseed(p: &mut Pool) {
    let mut h = Sha256::new();
    h.update(b"aurora-rng-v1");
    h.update(p.key);
    for _ in 0..8 { h.update(sample().to_le_bytes()); }
    p.key.copy_from_slice(&h.finalize());
    p.seeded = true; p.since = 0; p.calls = 0; p.reseeds += 1;
}

/// Fills `out` with cryptographically secure random bytes.
pub fn fill(out: &mut [u8]) {
    let mut p = POOL.lock();
    if !p.seeded || p.since > 64 * 1024 || p.calls >= 256 { reseed(&mut p); }
    let mut c = ChaCha20::new(&p.key.into(), &[0u8; 12].into());
    let mut next = [0u8; 32];
    c.apply_keystream(&mut next);
    for b in out.iter_mut() { *b = 0; }
    c.apply_keystream(out);
    p.key = next;
    next.zeroize();
    p.since += out.len(); p.calls += 1;
    TOTAL.fetch_add(out.len() as u64, Ordering::Relaxed);
}

pub fn bytes<const N: usize>() -> [u8; N] { let mut b = [0u8; N]; fill(&mut b); b }
pub fn u64() -> u64 { u64::from_le_bytes(bytes::<8>()) }

/// (bytes generated, reseeds) for `random status`.
pub fn stats() -> (u64, u64) { (TOTAL.load(Ordering::Relaxed), POOL.lock().reseeds) }
