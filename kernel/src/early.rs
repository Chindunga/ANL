//! Before anything else: the move to a random address, the stack cookie, randomness from the CPU and the firmware,
//! and the self-tests of these protections.
use super::*;

pub(crate) fn onoff(b: bool) -> &'static str { if b { "on" } else { "off (CPU lacks it)" } }

pub(crate) fn has_rdrand() -> bool { core::arch::x86_64::__cpuid(1).ecx & (1 << 30) != 0 }

/// Bytes the firmware's RNG protocol gave the entropy pool at boot (0: none).
pub(crate) static FW_RNG: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// Stirs 64 bytes from EFI_RNG_PROTOCOL into the pool, if the firmware has it; returns how many.
pub(crate) fn firmware_entropy() -> u64 {
    use uefi::proto::rng::Rng;
    let Ok(h) = uefi::boot::get_handle_for_protocol::<Rng>() else { return 0 };
    let Ok(mut rng) = uefi::boot::open_protocol_exclusive::<Rng>(h) else { return 0 };
    let mut buf = [0u8; 64];
    if rng.get_rng(None, &mut buf).is_err() { return 0; }
    for c in buf.chunks_exact(8) { entropy::add(u64::from_le_bytes(c.try_into().unwrap())); }
    buf.fill(0);
    64
}

/// A random word before the generator is seeded (KASLR, the heap cookie): the CPU generator mixed with the
/// pool, or the pool alone after collecting its boot jitter samples.
pub(crate) fn boot_entropy() -> u64 {
    if let Some(w) = entropy::word() { return w; }
    entropy::prime();
    entropy::word().unwrap_or_else(entropy::pool_word)
}

/// Prefer the CPU's seed instruction; a supported CPU random instruction is
/// also accepted. Failure is explicit and never replaced by a timer value.
pub(crate) fn hardware_entropy() -> Option<u64> {
    let max_leaf = core::arch::x86_64::__cpuid(0).eax;
    if max_leaf >= 7 && core::arch::x86_64::__cpuid_count(7, 0).ebx & (1 << 18) != 0 {
        for _ in 0..64 {
            let (v, ok): (u64, u8);
            // SAFETY: the CPU reports the instruction; it only writes the two registers named.
            unsafe { core::arch::asm!("rdseed {0}", "setc {1}", out(reg) v, out(reg_byte) ok) };
            if ok == 1 { return Some(v); }
            core::hint::spin_loop();
        }
    }
    if has_rdrand() {
        for _ in 0..10 {
            let (v, ok): (u64, u8);
            // SAFETY: the CPU reports the instruction; it only writes the two registers named.
            unsafe { core::arch::asm!("rdrand {0}", "setc {1}", out(reg) v, out(reg_byte) ok) };
            if ok == 1 { return Some(v); }
            core::hint::spin_loop();
        }
    }
    None
}

/// KASLR: where the firmware loaded the kernel, where it runs now, and the image size (all 0 if it did not move).
pub(crate) static KASLR: [core::sync::atomic::AtomicU64; 3] = [const { core::sync::atomic::AtomicU64::new(0) }; 3];

/// KASLR: copies the kernel image to a random free place between 16 MiB and 4 GiB (4 KiB steps, chosen with the
/// CPU's random generator), applies the image's base relocations to the copy, and returns (old, new, size).
/// Runs first, before anything keeps a pointer into the image; None leaves the kernel where the firmware put it.
pub(crate) fn kaslr_move() -> Option<(u64, u64, u64)> {
    use uefi::proto::loaded_image::LoadedImage;
    let (base, size) = {
        let loaded = boot::open_protocol_exclusive::<LoadedImage>(boot::image_handle()).ok()?;
        let (b, s) = loaded.info();
        (b as u64, s)
    };
    if base % 4096 != 0 || size < 4096 { return None; }
    // SAFETY: the firmware loaded the image at `base` with at least one page (checked), and nothing writes its header.
    let header = unsafe { core::slice::from_raw_parts(base as *const u8, 4096) };
    let (rva, rsize) = arch::pe::reloc_dir(header)?;
    let size = size.div_ceil(4096) * 4096;
    let seed = boot_entropy();
    let (lo_limit, hi_limit) = (16u64 << 20, 4u64 << 30);
    let map = boot::memory_map(MemoryType::LOADER_DATA).ok()?;
    // Every 4 KiB-aligned place in free memory where the whole image fits; pick one of them at random.
    let slots = |d: &uefi::mem::memory_map::MemoryDescriptor| -> u64 {
        if d.ty != MemoryType::CONVENTIONAL { return 0; }
        let lo = d.phys_start.max(lo_limit);
        let hi = (d.phys_start + d.page_count * 4096).min(hi_limit);
        if hi < lo + size { 0 } else { (hi - lo - size) / 4096 + 1 }
    };
    let total: u64 = map.entries().map(slots).sum();
    if total == 0 { return None; }
    let mut pick = seed % total;
    let mut new = 0;
    for d in map.entries() {
        let n = slots(d);
        if pick < n { new = d.phys_start.max(lo_limit) + pick * 4096; break; }
        pick -= n;
    }
    drop(map);
    if new == 0 || new == base { return None; }
    let pages = (size / 4096) as usize;
    let dst = boot::allocate_pages(AllocateType::Address(new), MemoryType::LOADER_CODE, pages).ok()?;
    // SAFETY: `dst` is `size` bytes just allocated, and the firmware's image is mapped whole: its size was rounded up to pages, which is how the firmware loads it.
    let copy = unsafe {
        core::ptr::copy_nonoverlapping(base as *const u8, dst.as_ptr(), size as usize);
        core::slice::from_raw_parts_mut(dst.as_ptr(), size as usize)
    };
    if arch::pe::relocate(copy, rva, rsize, new.wrapping_sub(base)).is_none() {
        // SAFETY: the pages allocated above, and `copy` is not used again.
        unsafe { let _ = boot::free_pages(dst, pages); }
        return None;
    }
    Some((base, new, size))
}

/// The stack cookie (MSVC-style, which LLVM uses on this target): functions with a buffer on the stack
/// store it (mixed with the stack pointer) on entry and check it before returning. Set once at entry.
#[no_mangle]
pub static mut __security_cookie: u64 = 0x2B99_2DDF_A232_5F0D;

/// Called before a protected function returns, with the stored value (mixed back with the stack pointer).
#[no_mangle]
pub extern "C" fn __security_check_cookie(value: u64) {
    // SAFETY: an aligned static, written once before any protected function runs.
    if value != unsafe { core::ptr::read_volatile(core::ptr::addr_of!(__security_cookie)) } {
        panic!("kernel stack smashing detected: a stack buffer overran its function's cookie");
    }
}

/// A random cookie from the CPU generator (with the time stamp counter mixed in, and as the whole value on
/// a CPU with neither instruction). Runs before any protected function is on the stack.
#[inline(never)]
pub(crate) fn init_stack_cookie() {
    let tsc = arch::cpu::rdtsc();
    let r = hardware_entropy().unwrap_or(0) ^ tsc.rotate_left(29) ^ 0x9E37_79B9_7F4A_7C15;
    // SAFETY: an aligned static; only the boot CPU runs, and no function that saved the old value returns after this.
    unsafe { core::ptr::write_volatile(core::ptr::addr_of_mut!(__security_cookie), r | 1) };
}

/// Test images only: deliberately break the kernel's own hardening, which must stop the machine with a
/// named panic (`kselftest stack` overruns a stack buffer, `kselftest cfi` makes a wrongly typed call).
#[cfg(feature = "test-serial")]
pub(crate) mod harden_selftest {
    use core::hint::black_box;
    #[inline(never)]
    fn overrun(n: usize) -> u8 {
        // One copy, so the destination pointer is read once: a byte-by-byte loop could overwrite a spilled
        // copy of its own pointer (it sits just above the buffer) and go on writing somewhere else entirely.
        let mut buf = [0u8; 32];
        static FILL: [u8; 256] = [0x41; 256];
        // SAFETY: deliberately none: a self-test that overruns its own buffer to see the stack cookie stop the kernel.
        unsafe { core::ptr::copy_nonoverlapping(FILL.as_ptr(), black_box(buf.as_mut_ptr()), n.min(FILL.len())) };
        black_box(&buf);
        buf[0]
    }
    #[inline(never)]
    fn takes_two(a: u64, b: u64) -> u64 { a ^ b }
    pub fn run(what: &str) {
        crate::serial::write_line(&alloc::format!("kselftest: {}", what));
        let (what, arg) = what.trim().split_once(' ').unwrap_or((what, ""));
        match what {
            "stack" => { black_box(overrun(black_box(128))); }
            // A panic whose report goes wrong half way: the rest of it must still be done.
            "stop-broken" => { crate::stop::BROKEN.store(true, core::sync::atomic::Ordering::Relaxed); panic!("asked to by a self-test"); }
            // The watchdog: the kernel task spins 7 s with interrupts on; then CPU 1 spins 4 s with them off.
            "hang" => {
                let until = crate::arch::idt::TICKS.load(core::sync::atomic::Ordering::Relaxed) + 700;
                while crate::arch::idt::TICKS.load(core::sync::atomic::Ordering::Relaxed) < until { core::hint::spin_loop(); }
                crate::serial::write_line("kselftest: hang over");
                return;
            }
            // An interrupt storm: self-IPIs on the first driver's message vector, until the kernel sees it.
            "storm" => {
                use core::sync::atomic::Ordering::Relaxed;
                let Some((v, on)) = crate::udrv::first_vector() else { crate::serial::write_line("kselftest: storm needs a driver with MSI"); return };
                let ticks = &crate::arch::idt::TICKS;
                crate::serial::write_line(&alloc::format!("kselftest: the device of vector {:#x} may {}", v, if on { "send" } else { "not send" }));
                if arg == "state" { return; }
                let until = ticks.load(Relaxed) + if arg == "brief" { 5 } else { 200 };
                let mut sent = 0u64;
                while ticks.load(Relaxed) < until {
                    crate::smp::lapic_write(0x300, v as u32 | 1 << 18);
                    while crate::smp::lapic_read(0x300) & 1 << 12 != 0 { core::hint::spin_loop(); }
                    sent += 1;
                }
                crate::serial::write_line(&alloc::format!("kselftest: storm of {} messages on vector {:#x} over", sent, v));
                return;
            }
            "wedge-cpu" => {
                if crate::smp::online() < 2 { crate::serial::write_line("kselftest: wedge-cpu needs two CPUs"); return; }
                crate::watchdog::WEDGE_AP.store(400, core::sync::atomic::Ordering::Relaxed);
                crate::smp::resched(1); // (its timer may be off)
                return;
            }
            // The other processors take no timer interrupts for 40 s, or until the next call: programs there must
            // still take turns.
            "lost-ticks" => {
                use core::sync::atomic::Ordering::Relaxed;
                let now = crate::arch::idt::TICKS.load(Relaxed);
                let on = crate::proc::DEAF_UNTIL.load(Relaxed) <= now;
                crate::proc::DEAF_UNTIL.store(if on { now + 4000 } else { 0 }, Relaxed);
                crate::serial::write_line(if on { "kselftest: timer interrupts of the other processors ignored for 40 s" } else { "kselftest: timer interrupts of the other processors taken again" });
                return;
            }
            // Processors take their time to leave a task's stack for 40 s, or until the next call: nobody else may be
            // on it meanwhile.
            "slow-exit" => {
                use core::sync::atomic::Ordering::Relaxed;
                let (until, watched, shared) = &crate::proc::SLOW_EXIT;
                let now = crate::arch::idt::TICKS.load(Relaxed);
                if until.load(Relaxed) <= now {
                    crate::proc::STACK_WAITS.store(0, Relaxed); watched.store(0, Relaxed); shared.store(0, Relaxed);
                    until.store(now + 4000, Relaxed);
                    crate::serial::write_line("kselftest: processors leave a task's stack slowly for 40 s");
                } else {
                    until.store(0, Relaxed);
                    crate::serial::write_line(&alloc::format!("kselftest: {} switches watched, {} stacks in use by two processors, {} waits for one", watched.load(Relaxed), shared.load(Relaxed), crate::proc::STACK_WAITS.load(Relaxed)));
                }
                return;
            }
            "cfi" => {
                let right: fn(u64, u64) -> u64 = takes_two;
                // SAFETY: deliberately none: a self-test that calls through the wrong type to see the CFI check stop the kernel.
                let wrong: fn(&str) -> u64 = unsafe { core::mem::transmute(black_box(right as *const ())) };
                black_box(black_box(wrong)("not two numbers"));
            }
            _ => {}
        }
        crate::serial::write_line("kselftest: the kernel carried on (BAD)");
    }
}
