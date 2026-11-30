//! ChaCha20 generator with fast key erasure and mandatory successful seeding.
use chacha20::cipher::{KeyIvInit, StreamCipher};
use chacha20::ChaCha20;
use sha2::{Digest, Sha256};
use zeroize::{Zeroize, Zeroizing};

type Source = fn() -> Option<u64>;
const BYTE_LIMIT: usize = 64 * 1024;
const CALL_LIMIT: u32 = 256;

struct Pool {
    source: Source,
    key: [u8; 32],
    since: usize,
    calls: u32,
    reseeds: u64,
    total: u64,
}
static POOL: spin::Mutex<Pool> = spin::Mutex::new(Pool::new(host_word));

#[cfg(unix)]
fn host_word() -> Option<u64> {
    use std::io::Read;
    let mut word = Zeroizing::new([0u8; 8]);
    std::fs::File::open("/dev/urandom").ok()?.read_exact(&mut *word).ok()?;
    Some(u64::from_le_bytes(*word))
}

#[cfg(not(unix))]
fn host_word() -> Option<u64> { None }

impl Pool {
    const fn new(source: Source) -> Self {
        Self { source, key: [0; 32], since: 0, calls: 0, reseeds: 0, total: 0 }
    }

    fn reseed(&mut self, source: Source) -> Option<()> {
        let mut seed = Zeroizing::new([0u8; 64]);
        for word in seed.chunks_exact_mut(8) {
            word.copy_from_slice(&source()?.to_le_bytes());
        }
        let mut h = Sha256::new();
        h.update(b"aurora-rng-v2");
        h.update(self.key);
        h.update(seed.as_ref());
        let mut digest = h.finalize();
        self.key.copy_from_slice(&digest);
        digest.as_mut_slice().zeroize();
        self.source = source;
        self.since = 0;
        self.calls = 0;
        self.reseeds = self.reseeds.saturating_add(1);
        Some(())
    }

    fn fill(&mut self, mut out: &mut [u8]) -> Option<()> {
        while !out.is_empty() {
            if self.reseeds == 0 || self.since == BYTE_LIMIT || self.calls >= CALL_LIMIT {
                self.reseed(self.source)?;
            }
            let n = out.len().min(BYTE_LIMIT - self.since);
            let (chunk, rest) = out.split_at_mut(n);
            let mut c = ChaCha20::new((&self.key).into(), &[0u8; 12].into());
            self.key.zeroize();
            c.apply_keystream(&mut self.key);
            chunk.fill(0);
            c.apply_keystream(chunk);
            self.since += n;
            self.calls += 1;
            self.total = self.total.saturating_add(n as u64);
            out = rest;
        }
        Some(())
    }
}

/// Installs and immediately seeds from a trusted source. A failed sample leaves
/// the previous state unchanged. Callers must not boot on failure.
#[must_use]
pub fn set_entropy(source: Source) -> bool { POOL.lock().reseed(source).is_some() }

/// Fails closed if a required seed or reseed cannot be acquired. The output
/// buffer is cleared even if a large request failed after producing a prefix.
pub fn fill(out: &mut [u8]) {
    let result = POOL.lock().fill(out);
    if result.is_none() {
        out.zeroize();
        panic!("cryptographic entropy unavailable");
    }
}

pub fn bytes<const N: usize>() -> [u8; N] { let mut b = [0; N]; fill(&mut b); b }
pub fn u64() -> u64 { u64::from_le_bytes(bytes::<8>()) }

/// (bytes generated, successful seeds/reseeds) for `random status`.
pub fn stats() -> (u64, u64) { let p = POOL.lock(); (p.total, p.reseeds) }

#[cfg(test)]
mod tests {
    use super::*;
    use core::sync::atomic::{AtomicU64, Ordering};

    fn fixture_word() -> Option<u64> {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        Some(COUNTER.fetch_add(1, Ordering::Relaxed))
    }

    #[test]
    fn unavailable_seed_never_marks_pool_ready_or_replaces_key() {
        let mut p = Pool::new(|| None);
        let mut out = [0xa5; 16];
        assert_eq!(p.fill(&mut out), None);
        assert_eq!(p.reseeds, 0);
        assert_eq!(out, [0xa5; 16]);
        p.reseed(fixture_word).unwrap();
        let key = p.key;
        assert_eq!(p.reseed(|| None), None);
        assert_eq!(p.key, key);
        assert_eq!(p.reseeds, 1);
        p.fill(&mut out).unwrap();
        assert_ne!(p.key, key);
    }

    #[test]
    fn large_requests_and_many_small_requests_reseed_at_limits() {
        let mut p = Pool::new(fixture_word);
        let mut out = alloc::vec![0; BYTE_LIMIT + 11];
        p.fill(&mut out).unwrap();
        assert_eq!((p.reseeds, p.since, p.calls), (2, 11, 1));
        for _ in 0..CALL_LIMIT {
            p.fill(&mut [0]).unwrap();
        }
        assert_eq!((p.reseeds, p.since, p.calls), (3, 1, 1));
    }
}
