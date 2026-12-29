//! Swap bookkeeping. A swapped page is a slot in its owner's address space: either compressed in kernel
//! memory, or inside a cluster file on disk. Cluster files are sealed with a key that exists only in RAM
//! for this boot (XChaCha20-Poly1305), so stale files are unreadable after a restart and are deleted.
use alloc::collections::BTreeMap;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// Bytes held in kernel memory (compressed pages and raw pages waiting for the disk).
pub static RAM_BYTES: AtomicU64 = AtomicU64::new(0);
pub static DISK_PAGES: AtomicU64 = AtomicU64::new(0);
pub static DISK_READS: AtomicU64 = AtomicU64::new(0);
/// Pages brought in from disk before a program asked for them.
pub static READ_AHEAD: AtomicU64 = AtomicU64::new(0);
pub static DISK_WRITES: AtomicU64 = AtomicU64::new(0);
pub static RECLAIMED: AtomicU64 = AtomicU64::new(0);
/// Pages the disk may hold (12 MiB) and pages written together in one cluster file.
pub const DISK_MAX_PAGES: u64 = 3072;
pub const CLUSTER_PAGES: usize = 32;
/// Memory-held swap above this many bytes is moved to disk.
pub const SPILL_AT: u64 = 1 << 20;

struct State { key: Option<[u8; 32]>, next: u32, live: BTreeMap<u32, u32>, dead: Vec<u32>, off_until: u64 }
static STATE: crate::klock::Mutex<State> = crate::klock::Mutex::new(State { key: None, next: 1, live: BTreeMap::new(), dead: Vec::new(), off_until: 0 });

/// Where a swapped page is. A `Ram` buffer of 4096 bytes is stored uncompressed.
/// `Limbo` is a page of a running process that has been unmapped but whose frame is kept until every CPU has
/// dropped its cached translation (then it is compressed and the frame is freed).
pub enum Slot { Ram(Vec<u8>), Disk { cluster: u32, idx: u16 }, Limbo(Option<crate::owned::Frame>, u64) }
#[path = "swap_epoch.rs"]
mod epoch;
static EPOCH: epoch::Epoch = epoch::Epoch::new();
/// Close the set of limbo pages eligible for the upcoming shootdown. Call with SCHED held.
pub fn begin_flush() -> u64 { EPOCH.begin() }
/// Pages in limbo that wait for a TLB shootdown.
pub static LIMBO: AtomicU64 = AtomicU64::new(0);
impl Slot {
    pub fn ram(data: Vec<u8>) -> Slot { RAM_BYTES.fetch_add(data.len() as u64, Relaxed); Slot::Ram(data) }
    /// Takes the stored bytes out of an in-memory slot (leaving it empty, with the counters kept right).
    pub fn take_ram(&mut self) -> Option<Vec<u8>> {
        match self { Slot::Ram(d) => { RAM_BYTES.fetch_sub(d.len() as u64, Relaxed); Some(core::mem::take(d)) } _ => None }
    }
    /// Takes the frame out of a limbo slot (the slot then owns nothing).
    pub fn take_limbo(&mut self) -> Option<crate::owned::Frame> {
        match self {
            Slot::Limbo(f, _) => { let f = f.take(); if f.is_some() { LIMBO.fetch_sub(1, Relaxed); } f }
            _ => None,
        }
    }
    /// Call with SCHED held, after clearing the PTE. New pages cannot join a closed epoch.
    pub fn limbo(f: crate::owned::Frame) -> Slot {
        LIMBO.fetch_add(1, Relaxed);
        Slot::Limbo(Some(f), EPOCH.stamp())
    }
    pub fn ready_after(&self, through: u64) -> bool {
        matches!(self, Slot::Limbo(Some(_), stamp) if epoch::Epoch::covers(through, *stamp))
    }
    pub fn disk(cluster: u32, idx: u16) -> Slot { DISK_PAGES.fetch_add(1, Relaxed); Slot::Disk { cluster, idx } }
}
impl Drop for Slot {
    fn drop(&mut self) {
        match self {
            Slot::Ram(d) => { RAM_BYTES.fetch_sub(d.len() as u64, Relaxed); }
            Slot::Limbo(f, _) => { if f.is_some() { LIMBO.fetch_sub(1, Relaxed); } } // frame released by its handle
            Slot::Disk { cluster, .. } => {
                DISK_PAGES.fetch_sub(1, Relaxed);
                let mut st = STATE.lock();
                if let Some(n) = st.live.get_mut(cluster) { *n -= 1; if *n == 0 { st.live.remove(cluster); st.dead.push(*cluster); } }
            }
        }
    }
}

static PENDING: [AtomicU64; 64] = [const { AtomicU64::new(0) }; 64];
/// Notes that the running code needed the disk-swapped page at `va` (a system call buffer).
pub fn want(va: u64) { PENDING[crate::smp::cpu() & 63].store(va, Relaxed); }
pub fn take_want() -> u64 { PENDING[crate::smp::cpu() & 63].swap(0, Relaxed) }

pub fn new_cluster() -> u32 { let mut st = STATE.lock(); let id = st.next; st.next += 1; id }
/// Records how many pages of a freshly written cluster are really swapped there; none means the file can go.
pub fn register(id: u32, used: u32) { let mut st = STATE.lock(); if used == 0 { st.dead.push(id); } else { st.live.insert(id, used); } }
pub fn take_dead() -> Vec<u32> { core::mem::take(&mut STATE.lock().dead) }
/// Pages the disk swap area may hold: `DISK_MAX_PAGES` in files on the root volume, more on a swap partition.
pub static DISK_CAPACITY: AtomicU64 = AtomicU64::new(DISK_MAX_PAGES);
pub fn disk_ok(now: u64) -> bool { STATE.lock().off_until <= now && DISK_PAGES.load(Relaxed) + CLUSTER_PAGES as u64 <= DISK_CAPACITY.load(Relaxed) }
/// Whether `n` more pages fit in the swap kept in memory even if none of them shrinks, those in limbo included. Asked
/// before a page is compressed: with the swap full, a program that needs one page would otherwise have every page of
/// every program compressed in vain, with the scheduler locked.
pub fn room(n: u64) -> bool { RAM_BYTES.load(Relaxed) + (LIMBO.load(Relaxed) + n) * 4096 <= crate::proc::sysabi::SWAP_MAX_BYTES }
pub fn disk_failed(now: u64) { STATE.lock().off_until = now + 3000; }
pub fn spill_due(now: u64) -> bool { RAM_BYTES.load(Relaxed) > SPILL_AT && disk_ok(now) }

fn key() -> [u8; 32] {
    let mut st = STATE.lock();
    *st.key.get_or_insert_with(aurora_crypto::rng::bytes::<32>)
}
/// Packs pages into one sealed blob: count, lengths, data.
pub fn encode(id: u32, pages: &[&[u8]]) -> Vec<u8> {
    let mut plain: Vec<u8> = Vec::new();
    plain.extend_from_slice(&(pages.len() as u16).to_le_bytes());
    for p in pages { plain.extend_from_slice(&(p.len() as u16).to_le_bytes()); }
    for p in pages { plain.extend_from_slice(p); }
    aurora_crypto::aead::seal(&key(), &id.to_le_bytes(), &plain)
}
/// Opens a cluster blob and returns its pages (as stored), or None if anything about it is wrong.
pub fn decode(id: u32, blob: &[u8]) -> Option<Vec<Vec<u8>>> {
    let plain = aurora_crypto::aead::open(&key(), &id.to_le_bytes(), blob)?;
    let n = u16::from_le_bytes([*plain.first()?, *plain.get(1)?]) as usize;
    if n > CLUSTER_PAGES { return None; }
    let mut off = 2 + n * 2;
    let mut pages = Vec::with_capacity(n);
    for i in 0..n {
        let len = u16::from_le_bytes([*plain.get(2 + i * 2)?, *plain.get(3 + i * 2)?]) as usize;
        pages.push(plain.get(off..off + len)?.to_vec());
        off += len;
    }
    Some(pages)
}
