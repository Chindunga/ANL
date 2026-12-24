//! Volatile access to device registers and to driver mailboxes (`udrv`): a base address and an offset.
//!
//! What every caller guarantees: the base is a device register block the kernel mapped (`paging::map_mmio`), or a
//! mailbox that `Space::mailbox` accepted (page-aligned, contiguous, inside one DMA buffer of its driver) used
//! inside one of the `udrv::*_with` calls, which hold the grant lock so the buffer cannot be freed; and base plus
//! offset stays inside it. The other side (a device, a ring-3 driver) may change the bytes at any time, so nothing
//! here makes a reference to them: a value read is a copy, and the caller checks the copy.
use alloc::vec::Vec;
use core::ptr::{copy_nonoverlapping, read_volatile, write_volatile};

#[inline]
pub fn r32(a: u64) -> u32 {
    // SAFETY: see the module text; mapped, aligned to the access, and never referenced.
    unsafe { read_volatile(a as *const u32) }
}
#[inline]
pub fn w32(a: u64, v: u32) {
    // SAFETY: as `r32`.
    unsafe { write_volatile(a as *mut u32, v) }
}
#[inline]
pub fn r64(a: u64) -> u64 {
    // SAFETY: as `r32`.
    unsafe { read_volatile(a as *const u64) }
}
#[inline]
pub fn w64(a: u64, v: u64) {
    // SAFETY: as `r32`.
    unsafe { write_volatile(a as *mut u64, v) }
}
#[inline]
pub fn r8(a: u64) -> u8 {
    // SAFETY: as `r32`.
    unsafe { read_volatile(a as *const u8) }
}
#[inline]
pub fn w8(a: u64, v: u8) {
    // SAFETY: as `r32`.
    unsafe { write_volatile(a as *mut u8, v) }
}

/// The same, as base and offset.
#[inline] pub fn rd32(b: u64, o: usize) -> u32 { r32(b + o as u64) }
#[inline] pub fn wr32(b: u64, o: usize, v: u32) { w32(b + o as u64, v) }
#[inline] pub fn rd8(b: u64, o: usize) -> u8 { r8(b + o as u64) }
#[inline] pub fn wr8(b: u64, o: usize, v: u8) { w8(b + o as u64, v) }

/// Copies `out.len()` bytes at `b + o` out of a mailbox.
pub fn get(b: u64, o: usize, out: &mut [u8]) {
    // SAFETY: the caller keeps the span inside the mailbox (module text); `out` is the kernel's own memory.
    unsafe { copy_nonoverlapping((b + o as u64) as *const u8, out.as_mut_ptr(), out.len()) }
}
/// `n` bytes at `b + o` of a mailbox, as a copy.
pub fn bytes(b: u64, o: usize, n: usize) -> Vec<u8> { let mut v = alloc::vec![0u8; n]; get(b, o, &mut v); v }
/// Copies `data` into a mailbox at `b + o`.
pub fn put(b: u64, o: usize, data: &[u8]) {
    // SAFETY: as `get`, the other way round.
    unsafe { copy_nonoverlapping(data.as_ptr(), (b + o as u64) as *mut u8, data.len()) }
}
/// Clears `n` bytes at the start of a mailbox.
pub fn clear(b: u64, n: usize) {
    // SAFETY: as `put`.
    unsafe { core::ptr::write_bytes(b as *mut u8, 0, n) }
}

/// Spins until `f()` is true or roughly `n` iterations elapse.
pub fn wait(mut n: u64, f: impl Fn() -> bool) -> bool {
    while n > 0 { if f() { return true; } core::hint::spin_loop(); n -= 1; }
    false
}
