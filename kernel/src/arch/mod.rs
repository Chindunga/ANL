pub mod gdt;
pub mod idt;
pub mod pic;
pub mod pe;

/// CPU protection features found and switched on by [`harden_cpu`].
#[derive(Clone, Copy, Default)]
pub struct Hardening { pub nx: bool, pub smep: bool, pub smap: bool, pub umip: bool }

pub fn supports_nx() -> bool {
    use core::arch::x86_64::__cpuid;
    __cpuid(0x8000_0000).eax >= 0x8000_0001 && __cpuid(0x8000_0001).edx & (1 << 20) != 0
}

pub fn supervisor_write_protected() -> bool {
    let cr0: u64;
    unsafe { core::arch::asm!("mov {}, cr0", out(reg) cr0); }
    cr0 & (1 << 16) != 0
}

/// Turns on EFER.NXE (no-execute pages) and, where the CPU has them, CR4
/// SMEP (the kernel never runs user pages), SMAP (the kernel never touches
/// user pages directly; it reads them through the identity map instead) and
/// UMIP (ring 3 cannot read GDT/IDT addresses). Called on every CPU.
/// `cr4` = false sets only NXE (before the kernel's own tables are loaded:
/// firmware tables may mark kernel memory user-accessible).
/// Protections in force on the calling CPU, read back from its control registers:
/// bit 0 SMEP, bit 1 SMAP, bit 2 UMIP, bit 3 supervisor write protection, bit 4 NX.
pub fn guards_in_force() -> u8 {
    let (cr0, cr4): (u64, u64);
    unsafe {
        core::arch::asm!("mov {}, cr0", out(reg) cr0);
        core::arch::asm!("mov {}, cr4", out(reg) cr4);
    }
    let efer = unsafe { x86_64::registers::model_specific::Msr::new(0xC000_0080).read() };
    (((cr4 >> 20) & 1) | ((cr4 >> 21) & 1) << 1 | ((cr4 >> 11) & 1) << 2 | ((cr0 >> 16) & 1) << 3 | ((efer >> 11) & 1) << 4) as u8
}

pub fn harden_cpu(cr4_too: bool) -> Hardening {
    use core::arch::x86_64::__cpuid_count;
    let l7 = __cpuid_count(7, 0);
    let h = Hardening { nx: supports_nx(), smep: l7.ebx & (1 << 7) != 0, smap: l7.ebx & (1 << 20) != 0, umip: l7.ecx & (1 << 2) != 0 };
    unsafe {
        if h.nx {
            let (lo, hi): (u32, u32);
            core::arch::asm!("rdmsr", in("ecx") 0xC000_0080u32, out("eax") lo, out("edx") hi);
            core::arch::asm!("wrmsr", in("ecx") 0xC000_0080u32, in("eax") lo | 1 << 11, in("edx") hi);
        }
        if !cr4_too { return h; }
        let mut cr0: u64;
        core::arch::asm!("mov {}, cr0", out(reg) cr0);
        core::arch::asm!("mov cr0, {}", in(reg) cr0 | (1 << 16)); // supervisor write protection
        let mut cr4: u64;
        core::arch::asm!("mov {}, cr4", out(reg) cr4);
        if h.smep { cr4 |= 1 << 20; }
        if h.smap { cr4 |= 1 << 21; }
        if h.umip { cr4 |= 1 << 11; }
        core::arch::asm!("mov cr4, {}", in(reg) cr4);
    }
    h
}
