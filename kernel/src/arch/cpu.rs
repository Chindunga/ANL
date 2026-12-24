//! The CPU instructions the kernel uses outside its assembly stubs: the time stamp counter, control and
//! model-specific registers, and port I/O.
//!
//! These are plain functions because the instructions cannot break memory safety by themselves in ring 0. What a
//! port or a register *does* is the caller's business: ports are named by constants or come from the firmware's
//! tables, and a driver's port numbers are checked against its own BARs before they get here (`udrv`).
use x86_64::instructions::port::{Port, PortRead, PortWrite};
use x86_64::registers::model_specific::Msr;

pub const EFER: u32 = 0xC000_0080;

#[inline]
pub fn rdtsc() -> u64 {
    // SAFETY: every x86-64 CPU has RDTSC, and ring 0 may always run it.
    unsafe { core::arch::x86_64::_rdtsc() }
}

fn inp<T: PortRead>(p: u16) -> T {
    // SAFETY: port I/O in ring 0 does not touch memory; the port is the caller's choice (module text).
    unsafe { Port::<T>::new(p).read() }
}
fn out<T: PortWrite>(p: u16, v: T) {
    // SAFETY: as `inp`.
    unsafe { Port::<T>::new(p).write(v) }
}
#[inline] pub fn in8(p: u16) -> u8 { inp(p) }
#[inline] pub fn in16(p: u16) -> u16 { inp(p) }
#[inline] pub fn in32(p: u16) -> u32 { inp(p) }
#[inline] pub fn out8(p: u16, v: u8) { out(p, v) }
#[inline] pub fn out16(p: u16, v: u16) { out(p, v) }
#[inline] pub fn out32(p: u16, v: u32) { out(p, v) }

/// One register of the CMOS clock.
pub fn cmos(r: u8) -> u8 { out8(0x70, r); in8(0x71) }
pub fn cmos_w(r: u8, v: u8) { out8(0x70, r); out8(0x71, v) }

pub fn cr0() -> u64 {
    let v: u64;
    // SAFETY: reading a control register in ring 0 has no side effect.
    unsafe { core::arch::asm!("mov {}, cr0", out(reg) v, options(nomem, nostack, preserves_flags)) };
    v
}
pub fn cr4() -> u64 {
    let v: u64;
    // SAFETY: as `cr0`.
    unsafe { core::arch::asm!("mov {}, cr4", out(reg) v, options(nomem, nostack, preserves_flags)) };
    v
}

/// Reads a model-specific register the CPU is known to have (EFER, and the APIC and FS bases of long mode); one it
/// lacks raises #GP.
pub fn rdmsr(m: u32) -> u64 {
    // SAFETY: reading a register that exists does not touch memory.
    unsafe { Msr::new(m).read() }
}
/// # Safety
/// The value must keep the running kernel valid: EFER with long mode and no-execute on, a TLS base below the user limit.
pub unsafe fn wrmsr(m: u32, v: u64) {
    // SAFETY: the caller's promise.
    unsafe { Msr::new(m).write(v) }
}
