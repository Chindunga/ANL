//! Volatile MMIO helpers.
#[inline] pub fn r32(a: u64) -> u32 { unsafe { core::ptr::read_volatile(a as *const u32) } }
#[inline] pub fn r8(a: u64) -> u8 { unsafe { core::ptr::read_volatile(a as *const u8) } }
/// Spins until `f()` is true or roughly `n` iterations elapse.
pub fn wait(mut n: u64, f: impl Fn() -> bool) -> bool {
    while n > 0 { if f() { return true; } core::hint::spin_loop(); n -= 1; }
    false
}
