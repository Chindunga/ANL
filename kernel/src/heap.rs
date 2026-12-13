//! Kernel heap with hardening: every ordinary block (alignment up to 16 bytes) carries a guarded header and a red zone after it, freed memory is
//! poisoned, and a double free or an overrun is caught when the block is freed (the kernel stops with a report
//! instead of corrupting the heap silently).
//!
//! Layout of one block (inner allocation from the linked-list heap):
//!
//! ```text
//! base [16 bytes, free-list node when free] ... [size: u64][cookie: u64] | user bytes (size) | red zone (RED bytes of RED_BYTE)
//!                                   ^ returned pointer (aligned to the request, at least 16)
//! ```
//! The cookie is `address ^ size ^ secret`, with a per-boot secret; a freed block's cookie is flipped by `FREED`.
use core::alloc::{GlobalAlloc, Layout};
use core::sync::atomic::{AtomicU64, Ordering};
use linked_list_allocator::LockedHeap;

const RED: usize = 8;
const RED_BYTE: u8 = 0xFD;
const POISON: u8 = 0xDE;
const POISON_MAX: usize = 512;
const FREED: u64 = 0xF4EE_D0D0_F4EE_D0D0;

static INNER: LockedHeap = LockedHeap::empty();
static SECRET: AtomicU64 = AtomicU64::new(0x9E37_79B9_7F4A_7C15);
pub static CAUGHT: AtomicU64 = AtomicU64::new(0);

struct Hardened;
#[global_allocator]
static ALLOC: Hardened = Hardened;

/// Header size for an alignment: 16 bytes the list allocator may use for its free-list node once the block is
/// freed, then size and cookie, keeping the user pointer aligned.
fn head(align: usize) -> usize { align.max(32) }
fn inner(l: Layout) -> Option<Layout> {
    let h = head(l.align());
    // Whole 16-byte units keep the free list's holes aligned, so later requests do not skip over slivers.
    let n = h.checked_add(l.size())?.checked_add(RED)?.checked_add(15)? & !15;
    Layout::from_size_align(n, l.align().max(16)).ok()
}
fn cookie(user: usize, size: usize) -> u64 { (user as u64) ^ (size as u64).rotate_left(29) ^ SECRET.load(Ordering::Relaxed) }

/// What is wrong with a block, if anything.
#[derive(Debug, PartialEq, Eq)]
pub enum Damage { None, Freed, Header, RedZone }

/// Checks the block at `user` (allocated with `l`) without freeing it.
pub unsafe fn verify(user: *mut u8, l: Layout) -> Damage {
    let u = user as usize;
    let (size, c) = unsafe { (*((u - 16) as *const u64), *((u - 8) as *const u64)) };
    let want = cookie(u, l.size());
    if c == want ^ FREED { return Damage::Freed; }
    if c != want || size != l.size() as u64 { return Damage::Header; }
    let red = unsafe { core::slice::from_raw_parts(user.add(l.size()), RED) };
    if red.iter().any(|&b| b != RED_BYTE) { return Damage::RedZone; }
    Damage::None
}

/// Blocks with a larger alignment (page frames, huge pages, DMA buffers) are passed through unguarded: a header
/// would cost a whole alignment unit each.
const GUARDED_ALIGN: usize = 16;

unsafe impl GlobalAlloc for Hardened {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        if l.align() > GUARDED_ALIGN { return unsafe { INNER.alloc(l) }; }
        let Some(il) = inner(l) else { return core::ptr::null_mut() };
        let base = unsafe { INNER.alloc(il) };
        if base.is_null() { return base; }
        let user = unsafe { base.add(head(l.align())) };
        unsafe {
            *((user as usize - 16) as *mut u64) = l.size() as u64;
            *((user as usize - 8) as *mut u64) = cookie(user as usize, l.size());
            core::ptr::write_bytes(user.add(l.size()), RED_BYTE, RED);
        }
        user
    }
    unsafe fn dealloc(&self, user: *mut u8, l: Layout) {
        if l.align() > GUARDED_ALIGN { return unsafe { INNER.dealloc(user, l) }; }
        match unsafe { verify(user, l) } {
            Damage::None => {}
            d => {
                CAUGHT.fetch_add(1, Ordering::Relaxed);
                panic!("kernel heap: {} at {:#x} ({} bytes)", match d { Damage::Freed => "double free", Damage::Header => "block header overwritten", _ => "write past the end of a block" }, user as usize, l.size());
            }
        }
        let Some(il) = inner(l) else { return };
        unsafe {
            *((user as usize - 8) as *mut u64) = cookie(user as usize, l.size()) ^ FREED;
            // A use after free reads the poison pattern instead of stale data (the first POISON_MAX bytes, so
            // freeing large buffers stays cheap).
            core::ptr::write_bytes(user, POISON, l.size().min(POISON_MAX));
            INNER.dealloc(user.sub(head(l.align())), il);
        }
    }
}

/// Sets up the heap; `seed` (from the CPU's random generator when it has one) makes the cookies unpredictable.
pub unsafe fn init(start: *mut u8, size: usize, seed: Option<u64>) {
    if let Some(s) = seed { SECRET.store(s | 1, Ordering::Relaxed); }
    unsafe { INNER.lock().init(start, size) };
}

/// (used, total) bytes of the kernel heap, headers and red zones included.
pub fn stats() -> (usize, usize) {
    x86_64::instructions::interrupts::without_interrupts(|| { let h = INNER.lock(); (h.used(), h.size()) })
}

/// Boot self-test: an overrun into a block's red zone and a second free are both recognised (without stopping
/// the kernel: the damage is checked with `verify`, then repaired before the block is freed).
pub fn self_test() -> bool {
    let l = Layout::from_size_align(40, 8).unwrap();
    unsafe {
        let p = ALLOC.alloc(l);
        if p.is_null() { return false; }
        let clean = verify(p, l) == Damage::None;
        *p.add(40) = 0;
        let overrun = verify(p, l) == Damage::RedZone;
        *p.add(40) = RED_BYTE;
        *((p as usize - 8) as *mut u64) ^= 1;
        let header = verify(p, l) == Damage::Header;
        *((p as usize - 8) as *mut u64) ^= 1;
        ALLOC.dealloc(p, l);
        // The block is free now and its header says so; nothing reuses it before this check.
        let freed = verify(p, l) == Damage::Freed && *p == POISON;
        clean && overrun && header && freed
    }
}
