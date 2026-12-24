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

/// Test images: heap use in a timer interrupt that stopped the kernel task, which may hold the heap's lock. It must
/// stay 0 (docs/KERNEL-INVARIANTS.md §1); shown by `cpu`.
#[cfg(feature = "test-serial")]
pub static IN_TICK: AtomicU64 = AtomicU64::new(0);
#[cfg(feature = "test-serial")]
static WATCH: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
/// Counts heap use on CPU 0 until dropped (with `on`; interrupts are off).
#[cfg(feature = "test-serial")]
pub fn watch(on: bool) -> Watch { WATCH.store(on, Ordering::Relaxed); Watch }
#[cfg(feature = "test-serial")]
pub struct Watch;
#[cfg(feature = "test-serial")]
impl Drop for Watch { fn drop(&mut self) { WATCH.store(false, Ordering::Relaxed); } }
#[inline]
fn note_use() {
    #[cfg(feature = "test-serial")]
    if WATCH.load(Ordering::Relaxed) && crate::smp::cpu() == 0 { IN_TICK.fetch_add(1, Ordering::Relaxed); }
}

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
/// # Safety
/// `user` came from `alloc(l)`; it may have been freed since, if nothing reused it.
pub unsafe fn verify(user: *mut u8, l: Layout) -> Damage {
    let u = user as usize;
    // SAFETY: the caller's block has a 16-byte header before it (`GUARDED_ALIGN`: larger alignments never get here).
    let (size, c) = unsafe { (*((u - 16) as *const u64), *((u - 8) as *const u64)) };
    let want = cookie(u, l.size());
    if c == want ^ FREED { return Damage::Freed; }
    if c != want || size != l.size() as u64 { return Damage::Header; }
    // SAFETY: the header is intact, so the block really is `l.size()` bytes with a red zone after it.
    let red = unsafe { core::slice::from_raw_parts(user.add(l.size()), RED) };
    if red.iter().any(|&b| b != RED_BYTE) { return Damage::RedZone; }
    Damage::None
}

/// Blocks with a larger alignment (page frames, huge pages, DMA buffers) are passed through unguarded: a header
/// would cost a whole alignment unit each.
const GUARDED_ALIGN: usize = 16;

// ------------------------------------------------------------------ slab caches
/// Size classes (whole guarded blocks, header and red zone included). Small blocks come from 4 KiB slab pages of
/// one class each: no searching, no fragmentation of the general heap, and blocks of different sizes never share
/// a page. A free slot's first 8 bytes link it to the next free slot; the guarded header after them stays intact,
/// so a double free is still recognised.
const CLASSES: [usize; 11] = [48, 64, 80, 96, 128, 160, 192, 256, 320, 384, 512];
const SLAB_PAGE: usize = 4096;
struct Slabs { free: [usize; CLASSES.len()], pages: [u32; CLASSES.len()], used: [u32; CLASSES.len()] }
static SLABS: crate::klock::Mutex<Slabs> = crate::klock::Mutex::new(Slabs { free: [0; CLASSES.len()], pages: [0; CLASSES.len()], used: [0; CLASSES.len()] });
fn class_of(n: usize) -> Option<usize> { CLASSES.iter().position(|&c| n <= c) }

unsafe fn slab_alloc(k: usize) -> *mut u8 {
    let mut s = SLABS.lock();
    if s.free[k] == 0 {
        // A new page for this class, cut into slots and threaded onto the free list.
        // SAFETY: a valid layout of a size that is not zero.
        let page = unsafe { INNER.alloc(Layout::from_size_align(SLAB_PAGE, SLAB_PAGE).unwrap()) };
        if page.is_null() { return page; }
        let c = CLASSES[k];
        let n = SLAB_PAGE / c;
        for i in (0..n).rev() {
            let slot = page as usize + i * c;
            // SAFETY: slot `i` of the new page, which nobody else knows; slots are at least 48 bytes, 16-aligned.
            unsafe { *(slot as *mut usize) = s.free[k]; }
            s.free[k] = slot;
        }
        s.pages[k] += 1;
    }
    let slot = s.free[k];
    // SAFETY: a free slot of this class; its first word links to the next one.
    s.free[k] = unsafe { *(slot as *const usize) };
    s.used[k] += 1;
    slot as *mut u8
}
unsafe fn slab_free(k: usize, slot: *mut u8) {
    let mut s = SLABS.lock();
    // SAFETY: the slot was handed out by `slab_alloc(k)` and is the caches' again.
    unsafe { *(slot as *mut usize) = s.free[k]; }
    s.free[k] = slot as usize;
    s.used[k] = s.used[k].saturating_sub(1);
}
/// (slab pages, slots in use, size classes).
pub fn slab_stats() -> (u32, u32, usize) {
    x86_64::instructions::interrupts::without_interrupts(|| { let s = SLABS.lock(); (s.pages.iter().sum(), s.used.iter().sum(), CLASSES.len()) })
}

// SAFETY: blocks come from `INNER` or a slab page, large enough for header, block and red zone (`inner`), aligned
// to 16 or passed through with their own alignment; both allocators are locked.
unsafe impl GlobalAlloc for Hardened {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        note_use();
        // SAFETY: the caller's layout, unchanged.
        if l.align() > GUARDED_ALIGN { return unsafe { INNER.alloc(l) }; }
        let Some(il) = inner(l) else { return core::ptr::null_mut() };
        // SAFETY: `inner` made a valid layout that is not empty, and class `k` holds it.
        let base = match class_of(il.size()) { Some(k) => unsafe { slab_alloc(k) }, None => unsafe { INNER.alloc(il) } };
        if base.is_null() { return base; }
        // SAFETY: `head` bytes are part of the block just made.
        let user = unsafe { base.add(head(l.align())) };
        // SAFETY: header, block and red zone all lie in the block just made, whose size `inner` counted.
        unsafe {
            *((user as usize - 16) as *mut u64) = l.size() as u64;
            *((user as usize - 8) as *mut u64) = cookie(user as usize, l.size());
            core::ptr::write_bytes(user.add(l.size()), RED_BYTE, RED);
        }
        user
    }
    unsafe fn dealloc(&self, user: *mut u8, l: Layout) {
        note_use();
        // SAFETY: the caller's block and layout, passed through as `alloc` did.
        if l.align() > GUARDED_ALIGN { return unsafe { INNER.dealloc(user, l) }; }
        // SAFETY: a block of `alloc` with the same layout, as the caller promises.
        match unsafe { verify(user, l) } {
            Damage::None => {}
            d => {
                CAUGHT.fetch_add(1, Ordering::Relaxed);
                panic!("kernel heap: {} at {:#x} ({} bytes)", match d { Damage::Freed => "double free", Damage::Header => "block header overwritten", _ => "write past the end of a block" }, user as usize, l.size());
            }
        }
        let Some(il) = inner(l) else { return };
        // SAFETY: `verify` found the block whole; from here nobody uses it, and it goes back where it came from.
        unsafe {
            *((user as usize - 8) as *mut u64) = cookie(user as usize, l.size()) ^ FREED;
            // A use after free reads the poison pattern instead of stale data (the first POISON_MAX bytes, so
            // freeing large buffers stays cheap).
            core::ptr::write_bytes(user, POISON, l.size().min(POISON_MAX));
            match class_of(il.size()) { Some(k) => slab_free(k, user.sub(head(l.align()))), None => INNER.dealloc(user.sub(head(l.align())), il) }
        }
    }
}

/// A zeroed 4 KiB frame, or None at once if the heap is busy or full: for paths that must not wait for the heap
/// lock (a page fault on the CPU whose kernel task may hold it).
pub fn frame_nowait() -> Option<u64> {
    let l = Layout::from_size_align(4096, 4096).unwrap();
    let p = INNER.try_lock()?.allocate_first_fit(l).ok()?.as_ptr();
    // SAFETY: the 4096 bytes just allocated.
    unsafe { core::ptr::write_bytes(p, 0, 4096) };
    Some(p as u64)
}
/// Sets up the heap; `seed` (from the CPU's random generator when it has one) makes the cookies unpredictable.
/// # Safety
/// Called once, before anything allocates, with memory only the heap uses from then on.
pub unsafe fn init(start: *mut u8, size: usize, seed: Option<u64>) {
    if let Some(s) = seed { SECRET.store(s | 1, Ordering::Relaxed); }
    // SAFETY: the caller's promise.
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
    // SAFETY: every write is to this test's own block, its red zone or its header, which it puts back before freeing.
    // The reads after `dealloc` look at a slot that is still mapped and that nothing takes before the next `alloc`.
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
        // Small blocks come from the slab caches: a freed slot is the next one handed out for that size.
        let q = ALLOC.alloc(l);
        let reused = q == p;
        if !q.is_null() { ALLOC.dealloc(q, l); }
        clean && overrun && header && freed && reused
    }
}
