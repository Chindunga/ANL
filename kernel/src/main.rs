//! AuroraOS kernel entry. Boots via UEFI, takes ownership of the machine
//! (exits boot services), installs its own GDT/IDT, drives the PIC, PIT,
//! PS/2 input decoding (the i8042 is served from ring 3), CMOS clock, ATA disk (AuraFS) and COM1, and runs
//! the Aurora desktop with its window manager and Aura Shell.
#![deny(clippy::undocumented_unsafe_blocks)] // every unsafe block says why it is sound (KERNEL-INVARIANTS section 2)
#![no_std]
#![no_main]
#![feature(abi_x86_interrupt)]

extern crate alloc;

#[macro_use]
mod log;
mod settings;
mod programs;
mod services;
mod bootdrv;
mod displays;
mod monitor;
mod host;
mod console;
mod calls;
mod agents;
mod pressure;
mod logkeep;
mod outring;
mod stop;
mod stoprec;
mod rootfs;
mod storplug;
mod early;
mod passes;
mod memserve;
mod filemap;
mod backing;
mod desk;
mod evloop;
mod arch;
mod trial;
mod ubay;
mod usensor;
mod ata;
mod drivers;
mod heap;
mod irqstorm;
mod klock;
mod watchdog;
mod faultinj;
mod devlife;
mod udesk;
mod surface;
mod hw;
mod paging;
mod proc;
mod shm;
mod chan;
mod entropy;
mod iosched;
mod fslock;
mod frameset;
mod owned;
mod swap;
mod keyboard;
mod keyrepeat;
mod mouse;
mod rtc;
mod serial;
mod smp;
mod power;
mod video;
mod player;
mod udrv;
mod driver_guard;
mod restart;
mod ublk;
mod usnd;
mod uusb;
mod usbprn;
mod ups2;
mod uchr;
mod uirq;
mod ufs;
mod pwrport;
mod pwrprov;
mod acpisvc;
mod soundport;
mod docport;
mod speechport;
mod still;
mod printport;
mod timeport;
mod together;
mod updateport;
mod intel_media;
mod telemetry;
mod hotplug;
mod measure;
mod acpi_events;
mod iommu;
mod runtime_pm;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use aurafs::{AuraFs, BlockDevice, Cred};
use aurora_gfx::{Event, Fonts, Redraw};
use aurora_gfx::compositor::Side;
use aush::{Host, MemInfo, Session};
use proc::sysabi;
use aurora_gfx::provider::{Effect, Found, Item, Provider, Run};
use alloc::collections::VecDeque;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use uefi::boot::{self, AllocateType, MemoryType};
use uefi::mem::memory_map::MemoryMap;
use uefi::prelude::*;
use uefi::proto::console::gop::{GraphicsOutput, PixelFormat};
use log::*;
use settings::*;
use programs::*;
use services::*;
use bootdrv::*;
use displays::*;
use host::*;
use console::*;
use calls::*;
use rootfs::*;
use storplug::*;
use early::*;
use passes::*;
use desk::*;

const HEAP_MIB: usize = 128;

/// Pages for what devices and the start of other CPUs must reach: below 4 GiB (devices with 32-bit addresses take their
/// buffers from the kernel's heap, and a CPU loads the page table's address in 32-bit mode). Above, if there is no room below.
pub(crate) fn low_pages(pages: usize) -> Option<core::ptr::NonNull<u8>> {
    [AllocateType::MaxAddress(0xFFFF_FFFF), AllocateType::AnyPages].into_iter()
        .find_map(|t| boot::allocate_pages(t, MemoryType::LOADER_DATA, pages).ok())
}

const VERSION: &str = "AuroraOS 0.9.0 \"Lumen\"";

/// The desktop's typefaces (for a desktop drawn in the kernel).
pub(crate) fn fonts() -> Fonts { Fonts::new(FONT_REGULAR, FONT_SEMIBOLD, FONT_MONO) }
static FONT_REGULAR: &[u8] = include_bytes!("../../assets/fonts/Inter-Regular-sub.ttf");
static FONT_SEMIBOLD: &[u8] = include_bytes!("../../assets/fonts/Inter-SemiBold-sub.ttf");
static FONT_ARABIC: &[u8] = include_bytes!("../../assets/fonts/NotoSansArabic-sub.ttf");
static FONT_HEBREW: &[u8] = include_bytes!("../../assets/fonts/NotoSansHebrew-sub.ttf");
static FONT_MONO: &[u8] = include_bytes!("../../assets/fonts/JetBrainsMono-Regular-sub.ttf");

/// Logs the first HID report each legacy controller delivers per device role.
fn first_report(bus: &str, role: uusb::Role) {
    use core::sync::atomic::AtomicBool;
    if role == uusb::Role::Media { return; }
    static SEEN: [AtomicBool; 4] = [const { AtomicBool::new(false) }; 4];
    let i = (bus == "uhci") as usize * 2 + (role == uusb::Role::Mouse) as usize;
    if !SEEN[i].swap(true, Ordering::Relaxed) {
        serial::write_line(&format!("[ ok ] usb: first {} report received through {}", if i % 2 == 1 { "mouse" } else { "keyboard" }, bus));
    }
}
static USB_KEYS_SEEN: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

const NATIVE_PROBE: bool = cfg!(feature = "native-gpu-probe");
const PERFORMANCE_LIVE: bool = cfg!(feature = "performance-live");
const RAM_ONLY: bool = NATIVE_PROBE || PERFORMANCE_LIVE;
#[cfg(all(feature = "performance-live", any(feature = "native-gpu-probe", feature = "test-accounts", feature = "test-serial")))]
compile_error!("performance-live must be built separately from other diagnostic modes");
const TEST_SERIAL: bool = cfg!(feature = "test-serial");
/// The RTC alarm set when acpid asks for sleep (the lid closed, a critical battery); the power button wakes
/// the machine sooner.
const LID_SLEEP_SECS: u64 = 12 * 3600;
use aush::seed::PendingEnrollment;

pub(crate) type Sess = Session<Disk, Kernel>;

/// The firmware's entry point. It holds no stack buffer, so it has no cookie of its own to go stale when the
/// cookie is set; everything else runs in `efi_start`, which gets the random one.
#[entry]
fn efi_main() -> Status {
    init_stack_cookie();
    efi_start()
}

#[inline(never)]
fn efi_start() -> Status {
    serial::init();
    serial::write_line("");
    // Firmware randomness (EFI_RNG_PROTOCOL), when there is one, goes into the entropy pool first.
    FW_RNG.store(firmware_entropy(), Ordering::Relaxed);
    // The places for a report of the end of this run, which may still hold the last one's (`stop.rs`).
    stop::reserve();
    // Continue in a copy of the kernel at a random address; the firmware's copy is wiped once the kernel's own
    // page tables are in place (a failure on the way returns through it, so it stays intact until then).
    if let Some((old, new, size)) = if cfg!(feature = "no-kaslr") { None } else { kaslr_move() } {
        let at = (kernel_main as usize as u64).wrapping_add(new.wrapping_sub(old));
        // SAFETY: `kernel_main` at its place in the relocated copy, with its own type.
        let main: extern "C" fn(u64, u64, u64) -> Status = unsafe { core::mem::transmute(at as usize) };
        return main(old, new, size);
    }
    kernel_main(0, 0, 0)
}

extern "C" fn kernel_main(old: u64, new: u64, size: u64) -> Status {
    for (k, v) in [old, new, size].into_iter().enumerate() { KASLR[k].store(v, Ordering::Relaxed); }
    let fw_flag = |name| {
        let mut byte = [0u8; 1];
        uefi::runtime::get_variable(name, &uefi::runtime::VariableVendor::GLOBAL_VARIABLE, &mut byte)
            .ok().and_then(|(data, _)| data.first().copied())
    };
    match (fw_flag(uefi::cstr16!("SecureBoot")), fw_flag(uefi::cstr16!("SetupMode"))) {
        (Some(1), Some(0)) => serial::write_line("[ ok ] UEFI Secure Boot reported enabled (user mode)"),
        (Some(0), _) => serial::write_line("[info] UEFI Secure Boot reported disabled"),
        _ => serial::write_line("[info] UEFI Secure Boot state unavailable or inconsistent"),
    }
    if !arch::supports_nx() {
        serial::write_line("[fail] AuroraOS requires CPU NX support");
        return Status::UNSUPPORTED;
    }
    let image = {
        use uefi::proto::loaded_image::LoadedImage;
        let Ok(loaded) = boot::open_protocol_exclusive::<LoadedImage>(boot::image_handle()) else {
            return Status::LOAD_ERROR;
        };
        trial::take_nonce(&loaded);
        trial::read_info();
        let (base, size) = loaded.info();
        // After the KASLR move the kernel runs from its copy, not from where the firmware loaded it.
        let (base, size) = if new != 0 { (new as *const core::ffi::c_void, size) } else { (base, size) };
        if base.is_null() || base as u64 % 4096 != 0 || size < 4096 { return Status::LOAD_ERROR; }
        // Only borrow the header, not sections containing mutable statics.
        // SAFETY: the firmware loaded the image at `base` with at least one page (checked), and nothing writes its header.
        let header = unsafe { core::slice::from_raw_parts(base.cast::<u8>(), 4096) };
        let Some(image) = arch::pe::Image::parse(base as u64, header, size) else {
            serial::write_line("[fail] unsupported kernel PE page layout");
            return Status::LOAD_ERROR;
        };
        image
    };

    // 1. Framebuffer from the firmware's Graphics Output Protocol.
    let gop_handle = boot::get_handle_for_protocol::<GraphicsOutput>().ok();
    let fb = if let Some(handle) = gop_handle {
        monitor::from_firmware(handle);
        let mut gop = boot::open_protocol_exclusive::<GraphicsOutput>(handle).expect("open GOP");
        // virtio-gpu (and other Blt-only adapters) give no framebuffer: the
        // desktop draws into RAM and a user-mode driver shows it. Prefer 1280x800.
        let blt_only = matches!(gop.current_mode_info().pixel_format(), PixelFormat::BltOnly);
        if RAM_ONLY && blt_only {
            serial::write_line("[warn] RAM-only diagnostics require a linear GOP framebuffer; leaving firmware in control");
            return Status::UNSUPPORTED;
        }
        // The modes the firmware offers, and the one set on the boot volume (`display mode`), if it is offered.
        let (wanted, keep) = read_display_conf().unwrap_or((None, false));
        {
            let mut d = DISPLAY_MODES.lock();
            (d.wanted, d.keep) = (wanted, keep);
            for m in gop.modes() {
                let (w, h) = m.info().resolution();
                let px = !matches!(m.info().pixel_format(), PixelFormat::BltOnly) || blt_only;
                let r = (w.min(u16::MAX as usize) as u16, h.min(u16::MAX as usize) as u16);
                if px && d.n < d.modes.len() && !d.modes[..d.n].contains(&r) { let n = d.n; d.modes[n] = r; d.n += 1; }
            }
        }
        // Else the mode the screen is made for, if it has more pixels than the one that is set: a firmware may start with a coarse
        // picture, which the screen then enlarges.
        let (fw, fh) = gop.current_mode_info().resolution();
        let own = monitor::of(0).filter(|m| wanted.is_none() && !keep && !blt_only && !m.is_window()).map(|m| (m.px.0 as usize, m.px.1 as usize))
            .filter(|&(w, h)| w >= fw && h >= fh && (w, h) != (fw, fh));
        let pick = wanted.map(|(w, h)| (w as usize, h as usize)).or(if blt_only { Some((1280, 800)) } else { own });
        if let Some(res) = pick {
            if gop.current_mode_info().resolution() != res {
                let want = gop.modes().find(|m| m.info().resolution() == res && (blt_only || !matches!(m.info().pixel_format(), PixelFormat::BltOnly)));
                if let Some(m) = want { if gop.set_mode(&m).is_ok() { let mut d = DISPLAY_MODES.lock(); (d.applied, d.own) = (wanted.is_some(), own.is_some()); } }
            } else if wanted.is_some() { DISPLAY_MODES.lock().applied = true; }
        }
        let mi = gop.current_mode_info();
        let (w, h) = mi.resolution();
        DISPLAY_MODES.lock().current = (w as u32, h as u32);
        if blt_only {
            // Blt-only GOP: the virtio GPU, whose driver can show more outputs from the same buffer: room for
            // three extended ones as wide as the primary output.
            ram_framebuffer(w, h, (1 + aurora_gfx::compositor::MAX_EXT) * w)
        } else {
            let rgb = matches!(mi.pixel_format(), PixelFormat::Rgb);
            let ptr = gop.frame_buffer().as_mut_ptr() as *mut u32;
            video::Framebuffer { ptr, w, h, stride: mi.stride(), rgb, shadow: false }
        }
    } else {
        if RAM_ONLY {
            serial::write_line("[warn] RAM-only diagnostics require a linear GOP framebuffer");
            return Status::UNSUPPORTED;
        }
        // An adapter without a GOP ROM can be initialized by a staged display
        // driver after boot services exit. Without a match, output is serial-only.
        ram_framebuffer(1280, 800, 1280)
    };
    // Account for linear GOP too, without exposing it to display driver grants.
    video::stats::BOOT_BUFFER.store((fb.stride as u64).saturating_mul(fb.h as u64).saturating_mul(4),
        core::sync::atomic::Ordering::Relaxed);
    if fb.shadow {
        let mut s = video::SCREEN.lock();
        s.phys = fb.ptr as u64; s.w = fb.w as u32; s.h = fb.h as u32; s.stride = fb.stride as u32;
        s.regions.resize(fb.w as u32, fb.h as u32);
        drop(s);
        // The GPU layer buffer (`video::layer`): a header page and room for a layer as large as the screen.
        let pages = 1 + (fb.w * fb.h * 4).div_ceil(4096);
        if let Some(p) = low_pages(pages) {
            // SAFETY: the pages just allocated.
            unsafe { core::ptr::write_bytes(p.as_ptr(), 0, pages * 4096) };
            video::layer::BUF.store(p.as_ptr() as u64, Ordering::Relaxed);
            video::layer::CAP.store((fb.w * fb.h) as u64, Ordering::Relaxed);
        }
    }

    // 2. Kernel heap carved out of loader memory before we own the machine.
    let pages = HEAP_MIB * 1024 * 1024 / 4096;
    let heap = low_pages(pages).expect("heap pages");
    // SAFETY: called once, with pages just allocated for the heap alone; nothing has allocated from it yet.
    unsafe { heap::init(heap.as_ptr(), pages * 4096, Some(boot_entropy())) };

    klog!("{}", VERSION);
    for l in stop::look_back() { klog!("{}", l); }
    let heap_ok = heap::self_test();
    klog!("{} Kernel heap: guarded headers, red zones and poisoning on; self-test {}", if heap_ok { "[ ok ]" } else { "[FAIL]" }, if heap_ok { "caught an overrun, a damaged header and a double free" } else { "did not catch the damage" });
    klog!("[ ok ] Kernel heap: slab caches for blocks up to 512 bytes in {} size classes", heap::slab_stats().2);
    if PERFORMANCE_LIVE { klog!("[info] performance-live: RAM-only diagnostic; storage, network and USB drivers disabled"); }
    let native_probe = if NATIVE_PROBE {
        klog!("[info] native GPU live probe: RAM root, storage controllers disabled");
        let probe = read_native_probe();
        if probe.is_none() { klog!("[warn] native GPU live probe: could not read driver from EFI boot volume"); }
        probe
    } else { None };
    let enrollment_verifier = if RAM_ONLY || cfg!(feature = "test-accounts") { None } else { read_enrollment_verifier() };
    if gop_handle.is_none() { klog!("[info] no UEFI GOP; using {}x{} RAM screen buffer for a staged display driver", fb.w, fb.h); }
    else if fb.shadow { klog!("[ ok ] UEFI GOP {}x{} Blt only (no framebuffer): desktop draws into a {} KiB RAM screen buffer at {:#x} for the display driver", fb.w, fb.h, fb.w * fb.h * 4 / 1024, fb.ptr as usize); }
    else { klog!("[ ok ] UEFI GOP {}x{} {}", fb.w, fb.h, if fb.rgb { "RGB" } else { "BGR" }); }
    klog!("[ ok ] Heap {} MiB at {:#x}", HEAP_MIB, heap.as_ptr() as usize);

    // ACPI root pointer from the firmware configuration table.
    let rsdp = uefi::system::with_config_table(|t| {
        t.iter().find(|e| e.guid == uefi::table::cfg::ACPI2_GUID)
            .or_else(|| t.iter().find(|e| e.guid == uefi::table::cfg::ACPI_GUID))
            .map(|e| e.address as u64)
    });

    // 3. Leave firmware boot services: from here the kernel owns the hardware.
    // SAFETY: no boot-services pointer or protocol is used after this line.
    let mmap = unsafe { boot::exit_boot_services(None) };
    for l in hw::after_firmware() { klog!("{}", l); }
    let usable: u64 = mmap.entries()
        .filter(|d| matches!(d.ty, MemoryType::CONVENTIONAL | MemoryType::BOOT_SERVICES_CODE | MemoryType::BOOT_SERVICES_DATA))
        .map(|d| d.page_count * 4096)
        .sum();
    let ram: Vec<(u64, u64)> = mmap.entries()
        .filter(|d| matches!(d.ty, MemoryType::CONVENTIONAL | MemoryType::LOADER_CODE | MemoryType::LOADER_DATA | MemoryType::BOOT_SERVICES_CODE
            | MemoryType::BOOT_SERVICES_DATA | MemoryType::RUNTIME_SERVICES_CODE | MemoryType::RUNTIME_SERVICES_DATA | MemoryType::ACPI_RECLAIM | MemoryType::ACPI_NON_VOLATILE))
        .map(|d| (d.phys_start, d.phys_start + d.page_count * 4096)).collect();
    let top = mmap.entries().map(|d| d.phys_start + d.page_count * 4096).max().unwrap_or(4 << 30);
    // Free RAM for the frame pool (page tables, programs' pages, shared memory), outside the heap and the image.
    let free_ram: Vec<(u64, u64)> = mmap.entries().filter(|d| d.ty == MemoryType::CONVENTIONAL)
        .map(|d| (d.phys_start, d.phys_start + d.page_count * 4096)).collect();
    // Two free pages below 1 MiB: the AP start-up trampoline and the S3 wake vector.
    let mut low: Vec<u64> = Vec::new();
    for d in mmap.entries().filter(|d| d.ty == MemoryType::CONVENTIONAL) {
        for i in 0..d.page_count {
            let a = d.phys_start + i * 4096;
            if a >= 0x8000 && a + 4096 <= 0x9F000 && low.len() < 2 { low.push(a); }
        }
    }
    if let Some(&a) = low.first() { smp::TRAMPOLINE.store(a, Ordering::SeqCst); }
    if let Some(&a) = low.get(1) { smp::WAKE_PAGE.store(a, Ordering::SeqCst); }
    // LOADER_DATA includes the heap arena. Count other reserved RAM once,
    // then add only the occupied part of the arena in a live sample.
    let ram_total: u64 = ram.iter().map(|&(start, end)| end - start).sum();
    let ram_fixed = ram_total.saturating_sub(usable).saturating_sub((pages * 4096) as u64)
        .saturating_add(low.len() as u64 * 4096);
    klog!("[ ok ] Exited boot services, {} MiB usable", usable / (1024 * 1024));
    klog!("[ ok ] Serial COM1 115200 8N1");

    // 4. CPU tables, interrupts, timer, keyboard, mouse.
    arch::gdt::init();
    klog!("[ ok ] GDT + TSS loaded (double-fault stack)");
    paging::set_nx(arch::harden_cpu(false).nx);
    let gib = paging::init(ram, top, &image, &low);
    let hard = arch::harden_cpu(true);
    assert!(hard.nx && arch::supervisor_write_protected() && paging::image_permissions_match(&image));
    klog!("[ ok ] Paging: own PML4, {} GiB identity-mapped", gib);
    let pool = paging::add_ram(&free_ram);
    proc::memory_found(pool);
    klog!("[ ok ] Frames: {} MiB of free RAM for page tables and programs' memory, apart from the {} MiB kernel heap; people's programs may use {} MiB together", pool >> 20, HEAP_MIB, proc::program_memory() >> 8);
    klog!("[ ok ] NX: EFER.NXE on; kernel image W^X, supervisor write protection; {} AP/S3 trampoline exceptions", low.len());
    let (k_old, k_new, k_size) = (KASLR[0].load(Ordering::Relaxed), KASLR[1].load(Ordering::Relaxed), KASLR[2].load(Ordering::Relaxed));
    if k_new != 0 {
        // Nothing runs from the firmware's copy any more: fill it with breakpoints so it offers no code to reuse.
        // SAFETY: the firmware's copy of the image, which nothing runs from or points into since the move.
        unsafe { core::ptr::write_bytes(k_old as *mut u8, 0xCC, k_size as usize) };
        klog!("[ ok ] KASLR: kernel image ({} KiB) moved from {:#x} to {:#x} at boot; the firmware's copy is wiped", k_size / 1024, k_old, k_new);
    } else if cfg!(feature = "no-kaslr") {
        klog!("[info] KASLR: off in this build; kernel image at {:#x}", image.base);
    } else {
        klog!("[warn] KASLR: kernel image left at {:#x} (no random generator, relocation table or free room)", image.base);
    }
    klog!("{} SMEP {}, SMAP {}, UMIP {}: {}",
        if hard.smep && hard.smap { "[ ok ]" } else { "[warn]" }, onoff(hard.smep), onoff(hard.smap), onoff(hard.umip),
        match (hard.smep, hard.smap) {
            (true, true) => "the kernel cannot run or touch user pages directly",
            (false, true) => "the kernel cannot touch user pages directly, but this CPU lets it run them",
            (true, false) => "the kernel cannot run user pages, but this CPU lets it touch them",
            (false, false) => "this CPU does not keep the kernel from running or touching user pages",
        });
    let cet = core::arch::x86_64::__cpuid_count(7, 0);
    let (cet_ss, cet_ibt) = (cet.ecx & (1 << 7) != 0, cet.edx & (1 << 20) != 0);
    klog!("[ ok ] Kernel hardening: random stack cookie, KCFI type checks on indirect calls; CET in this CPU: shadow stack {}, IBT {} (not enabled)",
        if cet_ss { "yes" } else { "no" }, if cet_ibt { "yes" } else { "no" });
    if !fb.shadow { paging::map_mmio(fb.ptr as u64, (fb.stride * fb.h * 4) as u64); }
    stop::init(&fb, &image);
    let acpi = rsdp.and_then(|r| drivers::acpi::parse(r, gib << 30));
    match &acpi {
        Some(a) => klog!("[ ok ] ACPI {} rev {}: {} CPU(s), {} I/O APIC, tables {}", a.oem, a.revision, a.cpus, a.ioapics, a.tables.join(" ")),
        None => klog!("[warn] ACPI tables not found"),
    }
    if let Some(a) = &acpi {
        klog!("{}", acpi_events::init(a));
        klog!("[ ok ] acpi: {}", acpi_events::describe(a));
    }
    // A table that is there but damaged counts as one that says nothing: the hardware exists, so isolation is required.
    let dma_table = |name: &str, found: fn(&drivers::acpi::Acpi) -> Option<(u64, usize)>| {
        let a = acpi.as_ref().filter(|a| a.tables.iter().any(|t| t == name))?;
        // SAFETY: `parse` found the table whole, and ACPI tables stay mapped and unchanged.
        Some(found(a).map_or(&[][..], |(t, n)| unsafe { core::slice::from_raw_parts(t as *const u8, n) }))
    };
    klog!("{}", iommu::init(dma_table("DMAR", |a| a.dmar), dma_table("IVRS", |a| a.ivrs), gib << 30));
    let tpm = measure::init(acpi.as_ref().and_then(|a| a.tpm2));
    klog!("{} {}", if measure::present() { "[ ok ]" } else { "[info]" }, tpm);
    measure::measure(measure::PCR_BOOT, VERSION.as_bytes(), &format!("kernel {}", VERSION));
    if let Some(a) = &acpi {
        smp::init(a.lapic, &a.apic_ids);
        match a.slp_typ_s3 {
            Some(_) if RAM_ONLY => klog!("[info] power: S3 disabled during RAM-only diagnostics"),
            Some(t) if a.facs != 0 => klog!("[ ok ] power: ACPI S3 sleep available (SLP_TYP {}, FACS {:#x}), wake by RTC alarm", t, a.facs),
            _ => klog!("[warn] power: firmware offers no ACPI S3 (sleep disabled)"),
        }
    }
    let media_topology = acpi.as_ref().map_or(intel_media::Topology::Absent, |a| a.intel_media);
    if NATIVE_PROBE {
        use intel_media::Topology::*;
        let disposition = match media_topology {
            Absent => "no DMAR table",
            Invalid => "invalid or duplicate DMAR table",
            Unrouted => "DMAR does not route the root IGD",
            Reserved => "DMAR reports an IGD or unresolved reserved-memory scope",
            Candidate(_) => "DMAR route candidate only; no isolated domain installed",
        };
        klog!("[info] Intel VCS: {}; DMA submission disabled", disposition);
    }
    assert!(paging::user_policy_self_check(), "user paging policy failed");
    klog!("[ ok ] User paging policy: W^X and complete syscall buffer validation");
    proc::init();
    proc::set_boot_unix(rtc::read().epoch());
    arch::idt::init();
    x86_64::instructions::interrupts::int3();
    let bp = arch::idt::BREAKPOINTS.load(Ordering::SeqCst);
    klog!("{} IDT loaded, int3 handled ({})", if bp == 1 { "[ ok ]" } else { "[fail]" }, bp);
    arch::pic::init(100);
    x86_64::instructions::interrupts::enable();
    let t0 = arch::idt::TICKS.load(Ordering::SeqCst);
    let mut spins = 0u64;
    while arch::idt::TICKS.load(Ordering::SeqCst) < t0 + 10 && spins < 2_000_000_000 {
        core::hint::spin_loop();
        spins += 1;
    }
    let ticks = arch::idt::TICKS.load(Ordering::SeqCst) - t0;
    klog!("{} PIC remapped, PIT timer {} Hz ({} ticks)", if ticks >= 10 { "[ ok ]" } else { "[fail]" }, 100, ticks);
    if acpi.is_some() {
        let per = smp::calibrate();
        smp::lapic_enable(false);
        klog!("[ ok ] smp: local APIC timer calibrated, {} counts per 10 ms", per);
        for l in smp::start_aps() { klog!("{}", l); }
        klog!("[ ok ] smp: {} CPU(s) online; user processes run on cpu1+, desktop on cpu0", smp::online());
    }

    let now = rtc::now();
    klog!("[ ok ] RTC {} (UTC)", now.iso());
    let cpu_rng = hardware_entropy().is_some();
    if !cpu_rng { entropy::prime(); }
    if !aurora_crypto::rng::set_entropy(entropy::word) {
        panic!("entropy unavailable; refusing to initialize storage or accounts");
    }
    let (events, jitter, _, _) = entropy::stats();
    let fw = match FW_RNG.load(Ordering::Relaxed) { 0 => String::new(), n => format!(", {} bytes from the firmware", n) };
    if cpu_rng {
        klog!("[ ok ] random: ChaCha20 DRBG seeded from the CPU generator mixed with the entropy pool ({} events, {} jitter samples{}), fast key erasure", events, jitter, fw);
    } else {
        klog!("[warn] random: no CPU generator; ChaCha20 DRBG seeded from the entropy pool alone ({} events, {} jitter samples{}); interrupts keep adding to it", events, jitter, fw);
    }
    if TEST_SERIAL { klog!("[warn] test serial tracing enabled; do not enter real credentials or data"); }
    klog!("[ ok ] crypto: Argon2id PINs, XChaCha20-Poly1305 files, X25519 escrow, Ed25519 programs (key {})", aurora_crypto::sign::fingerprint(SIGNING_PUB));

    // 5. Devices, then the root volume.
    let acpi = acpi.map(|mut a| { if RAM_ONLY { a.t.slp_typ_s3 = None; } a });
    let (mut hw, mut probes) = hw::bring_up(acpi, RAM_ONLY, &mut |l| klog!("{}", l));
    // (Where a driver shows the screen, that will say.)
    if monitor::news() || !fb.shadow { klog!("{}", monitor::adopt(fb.w, fb.h)); }
    let mut drivers = udrv::Drivers::new(media_topology);
    if !RAM_ONLY {
        let mut all = Vec::new();
        for (name, img, _, _) in BOOT_DRIVERS { all.extend_from_slice(name.as_bytes()); all.push(0); all.extend_from_slice(&aurora_crypto::sha256(&[img])); }
        measure::measure(measure::PCR_BOOT, &all, &format!("built-in drivers: {} signed images", BOOT_DRIVERS.len()));
        let disks = start_storage(&mut drivers, &mut hw.pci, &mut |l| klog!("{}", l));
        for (i, d) in disks.into_iter().enumerate() { probes.insert(i, hw::Probe::User(d)); }
        // Controllers whose disks can come and go after boot, with the disks they serve now.
        for d in hw.pci.iter() {
            let kind = match (d.class, d.subclass) { (0x01, 0x06) => "sata", (0x01, 0x04) => "sas", _ => continue };
            let bdf = (d.bus, d.dev, d.func);
            if !ublk::ready(bdf) { continue; }
            let b = ubay::Bay::new(bdf, kind);
            klog!("[ ok ] storage: {} bay {:02x}:{:02x}.{} watched for disks arriving and leaving ({} now)", kind, bdf.0, bdf.1, bdf.2, b.disks.len());
            hw.bays.push(b);
        }
    }
    start_sound(&mut drivers, &mut hw, &mut |l| klog!("{}", l));
    start_usb(&mut drivers, &mut hw, &mut |l| klog!("{}", l));
    start_bmc(&mut drivers, &mut hw, &mut |l| klog!("{}", l));
    start_ps2(&mut drivers, &mut |l| klog!("{}", l));
    start_legacy(&mut drivers, &mut |l| klog!("{}", l));
    start_hostile(&mut drivers, &mut hw.pci, &mut |l| klog!("{}", l));
    let mut drives = Vec::new();
    let (mut fs, disk, others) = if RAM_ONLY {
        let (fs, label) = ram_root(now.epoch(), &mut drives);
        (fs, label, Vec::new())
    } else { mount_root(now.epoch(), probes, &mut drives, enrollment_verifier) };
    hw.drives = drives;
    let rec = format!("{} mount #{} {}\n", now.iso(), fs.mounts(), VERSION);
    let _ = fs.log("/var/log/boot.log", rec.as_bytes());
    let _ = fs.sync();
    let written = {
        let _ = aush::seed::ensure_layout(&mut fs);
        // What is there from the last start stays; the digest of the packed file says which version it is.
        let mut own = aush::installed::Installed::read(&mut fs);
        let unpacked = |img: &[u8]| apppkg::packed::unpack(img).ok_or(aurafs::FsError::NoMemory);
        let mut samples = alloc::vec![("appdemo", SAMPLE_APP), ("hello-tool", SAMPLE_TOOL), ("sandboxapp", SAMPLE_SANDBOX), ("hwcheck", SAMPLE_HWCHECK), ("nettest", SAMPLE_NETTEST), ("tlsget", SAMPLE_TLSGET)];
        #[cfg(feature = "test-serial")]
        samples.extend([("iowriter", SAMPLE_IOWRITER), ("netlimit", SAMPLE_NETLIMIT)]);
        samples.extend(APPS);
        let mut files: Vec<(String, &[u8])> = samples.into_iter().map(|(n, img)| (format!("/System/Library/Packages/{}.aap", n), img)).collect();
        #[cfg(feature = "test-serial")]
        {
            if fs.stat(&Cred::KERNEL, "/System/Library/Testing").is_err() { let _ = fs.provision_dir("/System/Library/Testing", 0, aurafs::Sphere::System); }
            files.push((String::from("/System/Library/Testing/appdemo-1.1.0.aap"), SAMPLE_APPDEMO_NEXT));
        }
        for (path, img) in files {
            if let Err(e) = own.put(&mut fs, &path, &aurora_crypto::sha256(&[img]), || unpacked(img)) { klog!("[warn] {} not written: {}", path, e.as_str()); }
        }
        for (title, img) in SEALED_APPS {
            match own.seal_app(&mut fs, title, &aurora_crypto::sha256(&[img]), || unpacked(img)) {
                Ok(true) => klog!("[ ok ] {} put in /System/Applications", title),
                Ok(false) => {}
                Err(e) => klog!("[warn] {} not put in /System/Applications: {}", title, e.as_str()),
            }
        }
        #[cfg(feature = "test-serial")]
        for (name, der) in TEST_CAS {
            let path = format!("/System/Library/Certificates/{}", name);
            if fs.stat(&Cred::KERNEL, &path).is_err() { let _ = fs.provision_file(&path, 0, aurafs::Sphere::System, aurafs::NodeKind::File, der); }
        }
        let mut all = Vec::new();
        let mut installed = 0;
        for (name, img) in PROGRAMS {
            let of = aurora_crypto::sha256(&[img]);
            all.extend_from_slice(name.as_bytes()); all.push(0); all.extend_from_slice(&of);
            match own.put(&mut fs, &format!("/bin/{}", name), &of, || unpacked(img)) {
                Ok(_) => installed += 1,
                Err(e) => klog!("[warn] /bin/{} not written: {}", name, e.as_str()),
            }
        }
        measure::measure(measure::PCR_BOOT, &all, &format!("built-in programs: {} signed images", PROGRAMS.len()));
        let wrote = own.wrote;
        if let Err(e) = own.finish(&mut fs) { klog!("[warn] what is installed could not be recorded: {}", e.as_str()); }
        (installed, wrote)
    };
    let _ = fs.sync();
    klog!("[ ok ] Installed {} user programs in /bin (ring 3, own address space each); {} file(s) of the system written anew", written.0, written.1);
    let u = fs.usage();
    klog!("[ ok ] AuraFS: {} of {} KiB free, {} inodes free", u.free_blocks * 4, u.blocks * 4, u.free_inodes);

    // 6. Session + desktop.
    let display = if fb.shadow { format!("{}x{} RAM screen buffer (user-mode display driver)", fb.w, fb.h) } else { format!("{}x{} UEFI GOP", fb.w, fb.h) };
    let host = Kernel { phys: usable, cpu: hw::cpu_brand(), display, disk, hw, drivers, swap: None, new_disks: Vec::new(), new_printers: Vec::new(), jobs: Vec::new(), rec: None };
    let user = "alice";
    #[cfg(feature = "test-accounts")]
    let mut session = Session::new(fs, host, user);
    #[cfg(not(feature = "test-accounts"))]
    let mut session = Session::new_locked(fs, host);
    session.audit(Some("kernel"), &format!("system started: {}", VERSION));
    let mended = rootfs::REPAIRS.load(Ordering::Relaxed);
    if mended > 0 { session.audit(Some("kernel"), &format!("the system disk was repaired at the start: {} line(s) in {}", mended, aush::mended::LOG)); }
    if let Ok(list) = session.fs.root.read_file(&Cred::KERNEL, aush::revoke::FILE) {
        match set_revocation(&list) {
            Ok(g) => klog!("[ ok ] revocation list generation {} in force", g),
            Err(e) => klog!("[FAIL] revocation list {}: {}; nothing revoked", aush::revoke::FILE, e),
        }
    }
    // The Terminal is text-only on every image except the scripted diagnostic one.
    session.strict_surface = !TEST_SERIAL;
    {
        let mut drives = core::mem::take(&mut session.host.hw.drives);
        mount_others(&mut session.fs, others, &mut drives, now.epoch(), &mut session.host.swap);
        // Files mapped shared are read and written through the kernel's page cache.
        session.fs.cache = Some(&shm::CACHE);
        session.host.hw.drives = drives;
        mount_usb_sticks(&mut session, now.epoch());
        if let Some(l) = trial::bind_volume(&mut session.fs) { klog!("{}", l); }
        session.mounts_changed();
    }
    // The service manager is the first process, before drivers and the shell.
    // With initd, the port daemons (powerd, ...) are its units: it starts them and the kernel no longer does.
    proc::set_init_managed(INIT_ON);
    if INIT_ON { start_init(); }
    if NATIVE_PROBE {
        session.host.drivers.start_native_probe(native_probe, &mut session.host.hw.pci, &verify_owned, &mut |l| klog!("{}", l));
    } else if !PERFORMANCE_LIVE {
        start_drivers(&mut session, fb.shadow);
    }
    let mut session = Console { s: session, queue: VecDeque::new(), shell: u32::MAX, fresh_cwd: false, player: None, feed: None, still: None,
        resource: telemetry::Recorder::default(), ram_total, ram_fixed,
        shell_restarts: apppkg::Restarts::new(SHELL_RESTART_LIMIT, SHELL_RESTART_WINDOW_MS),
        init_restarts: apppkg::Restarts::new(INIT_RESTART_LIMIT, INIT_RESTART_WINDOW_MS),
        pending: VecDeque::new(), once: Vec::new(), refused: Vec::new(),
        locks: fslock::Locks::default(), watches: fslock::Watches::default(), shown: fslock::Shown::default(), files: aush::files::Files::new(|p| proc::group_of(p).unwrap_or(p)), net_waits: Vec::new(), job_waits: Vec::new(), stop_line: 0, net_waits_ms: 0,
        elev: VecDeque::new(), elev_refused: Vec::new(), account_ids: Vec::new(), parked_shells: Vec::new(), been: Vec::new(), switch: None, leaving: None, warned: None };
    if cfg!(feature = "test-accounts") {
        match start_shell(&mut session) {
            Some(pid) => { agents::signed_in(session.s.me.uid, &session.s.me.name, pid); klog!("[ ok ] Aura Shell ready in user mode (/bin/aush pid {}, ring 3), session {}  -  type `calls` in Terminal", pid, user) }
            None => klog!("[warn] Aura Shell running in the kernel (user-mode shell failed to start)"),
        }
    }
    klog!("[ ok ] Desktop ready  -  Super+Space opens Find, Super+L locks the screen (also after 5 min idle)");
    let term = LOG.lock().clone();
    let mut desktop = udesk::Screen::new(fb.w, fb.h, fonts, &mut session, term, now.bar());
    if PERFORMANCE_LIVE {
        // This image has no persistent volumes or credentials to unlock.
        use aurora_gfx::desktop::{App, Event, Key};
        desktop.idle_reset(&mut session);
        desktop.close(App::Terminal, &mut session);
        desktop.close(App::Files, &mut session);
        desktop.ensure_open(App::TaskManager, &mut session);
        for _ in 0..2 { desktop.handle(Event::Key(Key::SwitchTab(false)), &mut session); }
    } else {
        desktop.lock("boot", &mut session);
    }
    fb.present(desktop.render(&mut session).0);
    { let (u, _) = heap::stats(); serial::write_line(&format!("[ ok ] First frame presented ({} KiB of kernel heap in use, {} KiB of it block cache)", u / 1024, BC_BLOCKS.load(Ordering::Relaxed) as usize * aurafs::BLOCK / 1024)); }
    // Boot time for the performance baseline: from the kernel's first timer tick to the first frame.
    FIRST_FRAME_MS.store(arch::idt::TICKS.load(Ordering::Relaxed) * 10, Ordering::Relaxed);
    serial::write_line(&format!("[info] boot: first frame after {} ms of kernel uptime", FIRST_FRAME_MS.load(Ordering::Relaxed)));
    desk_trace(desktop.take_trace());

    // 7. The event loop.
    evloop::run(Desk::new(desktop, fb, now.minute), &mut session, media_topology)
}
