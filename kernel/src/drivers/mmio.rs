//! Volatile MMIO helpers.
#[inline] pub fn r32(a: u64) -> u32 { unsafe { core::ptr::read_volatile(a as *const u32) } }
#[inline] pub fn w32(a: u64, v: u32) { unsafe { core::ptr::write_volatile(a as *mut u32, v) } }
#[inline] pub fn r64(a: u64) -> u64 { (r32(a) as u64) | (r32(a + 4) as u64) << 32 }
#[inline] pub fn w64(a: u64, v: u64) { w32(a, v as u32); w32(a + 4, (v >> 32) as u32) }
#[inline] pub fn r8(a: u64) -> u8 { unsafe { core::ptr::read_volatile(a as *const u8) } }
/// Spins until `f()` is true or roughly `n` iterations elapse.
pub fn wait(mut n: u64, f: impl Fn() -> bool) -> bool {
    while n > 0 { if f() { return true; } core::hint::spin_loop(); n -= 1; }
    false
}
/// Copies an ATA/NVMe ASCII field, trimming padding.
pub fn ascii(bytes: &[u8]) -> alloc::string::String {
    let s: alloc::string::String = bytes.iter().map(|&b| if (0x20..0x7F).contains(&b) { b as char } else { ' ' }).collect();
    alloc::string::String::from(s.trim())
}
