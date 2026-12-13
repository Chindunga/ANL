//! The kernel entropy pool. Interrupts and a CPU timing-jitter collector stir 32 words without locks (safe in
//! any interrupt handler); `word` hashes the pool with SHA-256 for each draw and folds the hash back, so earlier
//! outputs cannot be recomputed from a later state. The ChaCha20 generator (`aurora_crypto::rng`) is seeded and
//! reseeded from `word`.
//!
//! With a CPU generator (RDSEED or RDRAND) every word is the generator's output XORed with a pool draw, so the
//! pool can only add to it. Without one, the pool is the source: the boot collects `BOOT_SAMPLES` jitter samples
//! first, and the timer, keyboard and mouse keep adding to it.
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

const WORDS: usize = 32;
static POOL: [AtomicU64; WORDS] = [const { AtomicU64::new(0) }; WORDS];
static EVENTS: AtomicU64 = AtomicU64::new(0);
static DRAWS: AtomicU64 = AtomicU64::new(0);
static JITTER: AtomicU64 = AtomicU64::new(0);
/// Set once the pool holds enough to stand alone (only needed without a CPU generator).
static READY: AtomicBool = AtomicBool::new(false);
/// Jitter samples the boot collects before the pool may be used without a CPU generator.
pub const BOOT_SAMPLES: u64 = 8192;

#[inline]
pub fn tsc() -> u64 { unsafe { core::arch::x86_64::_rdtsc() } }

/// Stirs one event into the pool: the time stamp counter now and `data`. Lock-free.
#[inline]
pub fn add(data: u64) {
    let n = EVENTS.fetch_add(1, Relaxed);
    let v = (tsc() ^ data.rotate_left(29)).rotate_left((n % 63) as u32 + 1);
    POOL[n as usize % WORDS].fetch_xor(v.wrapping_mul(0x9E37_79B9_7F4A_7C15), Relaxed);
}

/// CPU timing jitter: times `rounds` short memory walks whose duration varies with caches, branch prediction,
/// the TLB, interrupts and (under emulation) the host, and stirs each duration in.
pub fn jitter(rounds: u64) {
    static mut BUF: [u64; 512] = [0; 512];
    let buf = unsafe { &mut *core::ptr::addr_of_mut!(BUF) };
    let mut x = tsc() | 1;
    for r in 0..rounds {
        let t0 = tsc();
        // A walk whose addresses depend on the previous timings.
        for k in 0..64u64 {
            let i = ((x >> 7) ^ k.wrapping_mul(0x5851_F42D)) as usize % buf.len();
            buf[i] = buf[i].wrapping_add(x).rotate_left(5);
            x ^= buf[(i * 7 + 3) % buf.len()];
        }
        let d = tsc().wrapping_sub(t0);
        x = x.wrapping_add(d).rotate_left(13);
        add(d ^ r << 48);
    }
    JITTER.fetch_add(rounds, Relaxed);
}

/// Collects the boot samples, so the pool can stand alone when the CPU has no generator.
pub fn prime() {
    if !READY.load(Relaxed) {
        jitter(BOOT_SAMPLES);
        READY.store(true, Relaxed);
    }
}

/// One 64-bit draw from the pool alone (no CPU generator): SHA-256 of the pool, a counter and the time stamp
/// counter, folded back into the pool.
pub fn pool_word() -> u64 {
    let n = DRAWS.fetch_add(1, Relaxed);
    let mut snap = [0u8; WORDS * 8 + 24];
    for (i, w) in POOL.iter().enumerate() { snap[i * 8..i * 8 + 8].copy_from_slice(&w.load(Relaxed).to_le_bytes()); }
    snap[WORDS * 8..WORDS * 8 + 8].copy_from_slice(&n.to_le_bytes());
    snap[WORDS * 8 + 8..WORDS * 8 + 16].copy_from_slice(&EVENTS.load(Relaxed).to_le_bytes());
    snap[WORDS * 8 + 16..].copy_from_slice(&tsc().to_le_bytes());
    let h = aurora_crypto::sha256(&[b"aurora-entropy-pool-v1", &snap]);
    for b in snap.iter_mut() { *b = 0; }
    // Fold the hash back: the next state depends on this draw, and this draw cannot be recovered from it.
    for (k, c) in h.chunks_exact(8).enumerate() {
        let v = u64::from_le_bytes(c.try_into().unwrap());
        POOL[(n as usize * 4 + k) % WORDS].fetch_xor(v.rotate_left(k as u32 * 16 + 1), Relaxed);
    }
    u64::from_le_bytes(h[24..32].try_into().unwrap())
}

/// The seed source of the kernel's generator: the CPU generator mixed with the pool, or the pool alone once it
/// is primed. None until then on a CPU without a generator, so nothing is ever seeded from too little.
pub fn word() -> Option<u64> {
    let p = pool_word();
    match crate::hardware_entropy() {
        Some(h) => Some(h ^ p),
        None if READY.load(Relaxed) => Some(p),
        None => None,
    }
}

/// (events stirred in, jitter samples, pool draws, primed).
pub fn stats() -> (u64, u64, u64, bool) { (EVENTS.load(Relaxed), JITTER.load(Relaxed), DRAWS.load(Relaxed), READY.load(Relaxed)) }
