pub mod gdt;
pub mod idt;
pub mod pic;

/// CPU protection features found and switched on by [`harden_cpu`].
#[derive(Clone, Copy, Default)]
pub struct Hardening { pub nx: bool, pub smep: bool, pub smap: bool, pub umip: bool }

/// Turns on EFER.NXE (no-execute pages) and, where the CPU has them, CR4
/// SMEP (the kernel never runs user pages), SMAP (the kernel never touches
/// user pages directly; it reads them through the identity map instead) and
/// UMIP (ring 3 cannot read GDT/IDT addresses). Called on every CPU.
/// `cr4` = false sets only NXE (before the kernel's own tables are loaded:
/// firmware tables may mark kernel memory user-accessible).
pub fn harden_cpu(cr4_too: bool) -> Hardening {
    use core::arch::x86_64::{__cpuid, __cpuid_count};
    let ext = unsafe { __cpuid(0x8000_0001) };
    let l7 = unsafe { __cpuid_count(7, 0) };
    let h = Hardening { nx: ext.edx & (1 << 20) != 0, smep: l7.ebx & (1 << 7) != 0, smap: l7.ebx & (1 << 20) != 0, umip: l7.ecx & (1 << 2) != 0 };
    unsafe {
        if h.nx {
            let (lo, hi): (u32, u32);
            core::arch::asm!("rdmsr", in("ecx") 0xC000_0080u32, out("eax") lo, out("edx") hi);
            core::arch::asm!("wrmsr", in("ecx") 0xC000_0080u32, in("eax") lo | 1 << 11, in("edx") hi);
        }
        if !cr4_too { return h; }
        let mut cr4: u64;
        core::arch::asm!("mov {}, cr4", out(reg) cr4);
        if h.smep { cr4 |= 1 << 20; }
        if h.smap { cr4 |= 1 << 21; }
        if h.umip { cr4 |= 1 << 11; }
        core::arch::asm!("mov cr4, {}", in(reg) cr4);
    }
    h
}

/// Physical range of the loaded kernel image (UEFI loads it identity mapped).
pub fn image_range() -> (u64, u64) {
    extern "C" { static __ImageBase: u8; }
    let base = unsafe { core::ptr::addr_of!(__ImageBase) as u64 };
    let pe = base + unsafe { core::ptr::read_unaligned((base + 0x3C) as *const u32) } as u64;
    let size = unsafe { core::ptr::read_unaligned((pe + 24 + 56) as *const u32) } as u64;
    (base, base + size)
}
