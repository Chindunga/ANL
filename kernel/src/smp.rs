//! Multi-processor support: local APIC, timer calibration, and application
//! processor (AP) start-up with INIT-SIPI-SIPI.
//!
//! A 4 KiB trampoline below 1 MiB takes a CPU from 16-bit real mode straight
//! into 64-bit long mode on the kernel's own page tables, then jumps to Rust.
//! The same trampoline is reused as the ACPI S3 waking vector (see `power.rs`).
//!
//! Scheduling policy (in `proc.rs`): CPU 0 runs the kernel task (desktop,
//! drivers, system calls served by the kernel) and every other CPU runs user
//! programs, so user work is offloaded from the core that draws the desktop.
use crate::arch::gdt::MAXCPU;
use crate::arch::idt::TICKS;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};

pub const TIMER_VECTOR: u8 = 0x40;
pub const SPURIOUS_VECTOR: u8 = 0xFF;
/// Inter-processor interrupt that makes a CPU drop all its cached user translations.
pub const FLUSH_VECTOR: u8 = 0xFD;
/// Inter-processor interrupt that makes an idle CPU look for work at once instead of at its next tick.
pub const RESCHED_VECTOR: u8 = 0xFC;
pub static RESCHEDS: AtomicU64 = AtomicU64::new(0);
/// Sends the reschedule interrupt to one application processor.
pub fn resched(cpu: usize) {
    if cpu == 0 || cpu >= MAXCPU || !ap_online(cpu) { return; }
    let id = apic_id_of(cpu);
    if id == u32::MAX { return; }
    RESCHEDS.fetch_add(1, Ordering::Relaxed);
    x86_64::instructions::interrupts::without_interrupts(|| {
        lapic_write(0x310, id << 24);
        // Fixed delivery, physical destination, level assert.
        lapic_write(0x300, 0x4000 | RESCHED_VECTOR as u32);
    });
}
/// Set once a processor stops the machine with a panic; the others halt at the interrupt it sends them.
pub static STOPPED: AtomicBool = AtomicBool::new(false);

/// The last step of a panic: every other processor halts where it is, also one with interrupts off. Whatever went
/// wrong here may have left the kernel's data half changed, and nothing may go on to write files from it.
pub fn stop_others() {
    STOPPED.store(true, Ordering::SeqCst);
    if !READY.load(Ordering::Relaxed) { return; }
    let me = cpu();
    for c in 0..MAXCPU {
        let id = apic_id_of(c);
        if c == me || id == u32::MAX || (c != 0 && !ap_online(c)) { continue; }
        for _ in 0..1_000_000 { if lapic_read(0x300) & 1 << 12 == 0 { break; } core::hint::spin_loop(); }
        lapic_write(0x310, id << 24);
        // Non-maskable, physical destination, level assert.
        lapic_write(0x300, 0x4400);
    }
}
/// Interrupts CPU 0 out of a halt (the kernel's doorbell); it does nothing else there.
pub fn wake_bsp() {
    if smp_cpu_is_bsp() { return; }
    let id = apic_id_of(0);
    if id == u32::MAX { return; }
    x86_64::instructions::interrupts::without_interrupts(|| {
        lapic_write(0x310, id << 24);
        lapic_write(0x300, 0x4000 | RESCHED_VECTOR as u32);
    });
}
fn smp_cpu_is_bsp() -> bool { cpu() == 0 }
/// A reschedule interrupt to CPU 0, from any CPU (itself included): CPU 0 looks again at what it should run.
pub fn resched_bsp() {
    let id = apic_id_of(0);
    if id == u32::MAX { return; }
    x86_64::instructions::interrupts::without_interrupts(|| {
        lapic_write(0x310, id << 24);
        lapic_write(0x300, 0x4000 | RESCHED_VECTOR as u32);
    });
}
/// Shootdown generation: raised by each `shootdown` after the page tables changed.
static FLUSH_GEN: AtomicU64 = AtomicU64::new(0);
/// The generation each CPU had read before its last full TLB flush. A CPU whose value is at least a shootdown's
/// generation has dropped every translation older than that shootdown. A plain count of acknowledgements is not
/// enough: a late answer to a shootdown that timed out would be counted for the next one, which could then free
/// frames another CPU still has cached.
static FLUSH_SEEN: [AtomicU64; MAXCPU] = [const { AtomicU64::new(0) }; MAXCPU];
pub static SHOOTDOWNS: AtomicU64 = AtomicU64::new(0);
/// Shootdowns that ended without every CPU answering.
pub static SHOOTDOWN_TIMEOUTS: AtomicU64 = AtomicU64::new(0);

/// Runs on the CPU that receives the flush interrupt.
pub fn flush_ipi() {
    let g = FLUSH_GEN.load(Ordering::SeqCst);
    x86_64::instructions::tlb::flush_all();
    FLUSH_SEEN[cpu()].fetch_max(g, Ordering::SeqCst);
    eoi();
}
/// TLB shootdown: every other online CPU drops its cached translations and acknowledges. Must be called with
/// interrupts enabled and without holding the scheduler lock (a CPU waiting for that lock could not answer).
/// Returns false if some CPU did not answer in time.
pub fn shootdown() -> bool {
    let g = FLUSH_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    x86_64::instructions::tlb::flush_all();
    SHOOTDOWNS.fetch_add(1, Ordering::Relaxed);
    let me = cpu();
    FLUSH_SEEN[me].fetch_max(g, Ordering::SeqCst);
    if online() <= 1 { return true; }
    let answered = || (0..MAXCPU).all(|c| c == me || (c != 0 && !ap_online(c)) || FLUSH_SEEN[c].load(Ordering::SeqCst) >= g);
    // Destination shorthand: all excluding self, fixed delivery, level assert.
    lapic_write(0x300, 0x000C_4000 | FLUSH_VECTOR as u32);
    for _ in 0..200_000_000u64 { if answered() { return true; } core::hint::spin_loop(); }
    SHOOTDOWN_TIMEOUTS.fetch_add(1, Ordering::Relaxed);
    false
}

static LAPIC: AtomicU64 = AtomicU64::new(0xFEE0_0000);
static READY: AtomicBool = AtomicBool::new(false);
/// APIC ID of each logical CPU index (index 0 = bootstrap processor).
static APIC_IDS: [AtomicU32; MAXCPU] = [const { AtomicU32::new(u32::MAX) }; MAXCPU];
static ONLINE: AtomicUsize = AtomicUsize::new(1);
static STARTED: [AtomicBool; MAXCPU] = [const { AtomicBool::new(false) }; MAXCPU];
/// Protections each CPU reported after it hardened itself (see `arch::guards_in_force`).
static GUARDS: [core::sync::atomic::AtomicU8; MAXCPU] = [const { core::sync::atomic::AtomicU8::new(0) }; MAXCPU];
fn on(v: u8, bit: u8) -> &'static str { if v & bit != 0 { "on" } else { "off" } }
/// LAPIC timer count for one 10 ms slice (divide-by-16).
pub static TIMER_COUNT: AtomicU32 = AtomicU32::new(0);
/// Trampoline page (physical, below 1 MiB) for APs and for the S3 waking vector.
pub static TRAMPOLINE: AtomicU64 = AtomicU64::new(0);
pub static WAKE_PAGE: AtomicU64 = AtomicU64::new(0);

fn reg(off: u64) -> u64 { LAPIC.load(Ordering::Relaxed) + off }
pub fn lapic_read(off: u64) -> u32 { crate::drivers::mmio::r32(reg(off)) }
pub fn lapic_write(off: u64, v: u32) { crate::drivers::mmio::w32(reg(off), v) }
pub fn lapic_id() -> u32 { lapic_read(0x20) >> 24 }
pub fn eoi() { lapic_write(0xB0, 0); }

/// Index of the CPU executing this code (0 before SMP start-up).
pub fn cpu() -> usize {
    if !READY.load(Ordering::Relaxed) { return 0; }
    let id = lapic_id();
    (0..MAXCPU).find(|&i| APIC_IDS[i].load(Ordering::Relaxed) == id).unwrap_or(0)
}
pub fn online() -> usize { ONLINE.load(Ordering::SeqCst) }
pub fn ap_online(cpu: usize) -> bool { STARTED[cpu].load(Ordering::SeqCst) }
pub fn apic_id_of(cpu: usize) -> u32 { APIC_IDS[cpu].load(Ordering::Relaxed) }

// ------------------------------------------------------------ trampoline
core::arch::global_asm!(r#"
.global aurora_tramp_start
.global aurora_tramp_end
.global aurora_tramp_jmp
.global aurora_tramp_gdtr
.global aurora_tramp_gdt
.global aurora_tramp_data
.balign 4096
aurora_tramp_start:
.code16
    cli
    cld
    mov ax, cs
    mov ds, ax
    .att_syntax
    lgdtl (aurora_tramp_gdtr - aurora_tramp_start)
    .intel_syntax noprefix
    mov eax, cr4
    or eax, 0x620
    mov cr4, eax
    .att_syntax
    movl (aurora_tramp_data - aurora_tramp_start), %eax
    .intel_syntax noprefix
    mov cr3, eax
    mov ecx, 0xC0000080
    rdmsr
    or eax, 0x900
    wrmsr
    mov eax, cr0
    or eax, 0x80000003
    and eax, 0xFFFFFFFB
    mov cr0, eax
    .byte 0x66, 0xEA
aurora_tramp_jmp:
    .long 0
    .word 0x08
.code64
tramp_long:
    mov ax, 0x10
    mov ds, ax
    mov es, ax
    mov ss, ax
    xor eax, eax
    mov fs, ax
    mov gs, ax
    mov rsp, qword ptr [rip + aurora_tramp_data + 8]
    mov rdi, qword ptr [rip + aurora_tramp_data + 16]
    mov rax, qword ptr [rip + aurora_tramp_data + 24]
    push 0
    jmp rax
.balign 8
aurora_tramp_gdtr:
    .word 23
    .long 0
.balign 8
aurora_tramp_gdt:
    .quad 0
    .quad 0x00AF9A000000FFFF
    .quad 0x00CF92000000FFFF
aurora_tramp_data:
    .quad 0
    .quad 0
    .quad 0
    .quad 0
aurora_tramp_end:
.text
"#);

unsafe extern "C" {
    static aurora_tramp_start: u8;
    static aurora_tramp_end: u8;
    static aurora_tramp_jmp: u8;
    static aurora_tramp_gdtr: u8;
    static aurora_tramp_gdt: u8;
    static aurora_tramp_data: u8;
}

fn off(sym: *const u8) -> u64 { sym as u64 - &raw const aurora_tramp_start as u64 }

/// Copies the trampoline to `page` and fills in its parameters.
/// `cr3` must be below 4 GiB (true for the identity-mapped kernel tables).
pub fn install_trampoline(page: u64, cr3: u64, stack: u64, arg: u64, entry: u64) {
    // SAFETY: `page` is a page below 1 MiB that boot set aside for this, identity mapped; the trampoline is shorter
    // than a page, and its parameters lie inside it.
    unsafe {
        let src = &aurora_tramp_start as *const u8;
        let len = &aurora_tramp_end as *const u8 as u64 - src as u64;
        core::ptr::copy_nonoverlapping(src, page as *mut u8, len as usize);
        let w32 = |o: u64, v: u32| core::ptr::write_unaligned((page + o) as *mut u32, v);
        let w64 = |o: u64, v: u64| core::ptr::write_unaligned((page + o) as *mut u64, v);
        // Far jump target: the 64-bit label right after the jump.
        w32(off(&aurora_tramp_jmp), (page + off(&aurora_tramp_jmp) + 6) as u32);
        w32(off(&aurora_tramp_gdtr) + 2, (page + off(&aurora_tramp_gdt)) as u32);
        let d = off(&aurora_tramp_data);
        w64(d, cr3);
        w64(d + 8, stack);
        w64(d + 16, arg);
        w64(d + 24, entry);
    }
}

// ------------------------------------------------------------ local APIC
/// Enables this CPU's local APIC (spurious vector 0xFF) and, if calibrated,
/// its periodic 10 ms timer on `TIMER_VECTOR`.
pub fn lapic_enable(timer: bool) {
    lapic_write(0xF0, 0x100 | SPURIOUS_VECTOR as u32);
    lapic_write(0x80, 0); // task priority: accept everything
    if timer && TIMER_COUNT.load(Ordering::Relaxed) != 0 {
        lapic_write(0x3E0, 0x3); // divide by 16
        lapic_write(0x320, 0x20000 | TIMER_VECTOR as u32);
        lapic_write(0x380, TIMER_COUNT.load(Ordering::Relaxed));
    }
}

/// Measures the LAPIC timer against the PIT (interrupts must be enabled).
pub fn calibrate() -> u32 {
    lapic_write(0xF0, 0x100 | SPURIOUS_VECTOR as u32);
    lapic_write(0x3E0, 0x3);
    lapic_write(0x320, 0x10000); // masked, one-shot
    let t0 = TICKS.load(Ordering::SeqCst);
    while TICKS.load(Ordering::SeqCst) == t0 { core::hint::spin_loop(); }
    lapic_write(0x380, u32::MAX);
    let t1 = TICKS.load(Ordering::SeqCst);
    while TICKS.load(Ordering::SeqCst) < t1 + 10 { core::hint::spin_loop(); }
    let used = u32::MAX - lapic_read(0x390);
    lapic_write(0x380, 0);
    let per = (used / 10).max(1000);
    TIMER_COUNT.store(per, Ordering::SeqCst);
    per
}

/// Application processors that stopped their timer: they have nothing to run.
static TIMER_OFF: [AtomicBool; MAXCPU] = [const { AtomicBool::new(false) }; MAXCPU];
pub fn timer_off(cpu: usize) -> bool { TIMER_OFF.get(cpu).is_some_and(|t| t.load(Ordering::Acquire)) }
/// Stops the timer of `cpu`, the processor this runs on (interrupts off). A processor with nothing to do then sleeps until
/// someone has work for it ([`resched`]), instead of looking for some 100 times a second.
pub fn stop_timer(cpu: usize) {
    if TIMER_COUNT.load(Ordering::Relaxed) == 0 || timer_off(cpu) { return; }
    lapic_write(0x380, 0);
    TIMER_OFF[cpu].store(true, Ordering::Release);
}
/// Starts it again before a task runs there: time slices end with it.
pub fn start_timer(cpu: usize) {
    if !timer_off(cpu) { return; }
    TIMER_OFF[cpu].store(false, Ordering::Release);
    lapic_write(0x380, TIMER_COUNT.load(Ordering::Relaxed));
}

fn wait_ticks(n: u64) {
    let t = TICKS.load(Ordering::SeqCst);
    while TICKS.load(Ordering::SeqCst) < t + n { core::hint::spin_loop(); }
}
fn spin(n: u64) { for _ in 0..n { core::hint::spin_loop(); } }

fn send_ipi(apic: u32, low: u32) {
    lapic_write(0x310, apic << 24);
    lapic_write(0x300, low);
    for _ in 0..1_000_000 { if lapic_read(0x300) & (1 << 12) == 0 { break; } core::hint::spin_loop(); }
}

/// Records the MADT processor list and the LAPIC base.
pub fn init(lapic: u64, ids: &[u32]) {
    if lapic != 0 { LAPIC.store(lapic, Ordering::SeqCst); crate::paging::map_mmio(lapic, 4096); }
    let me = lapic_id();
    APIC_IDS[0].store(me, Ordering::SeqCst);
    let mut n = 1;
    for &id in ids {
        if id == me || n >= MAXCPU { continue; }
        APIC_IDS[n].store(id, Ordering::SeqCst);
        n += 1;
    }
    READY.store(true, Ordering::SeqCst);
}

/// Starts every application processor. Returns log lines.
pub fn start_aps() -> Vec<alloc::string::String> {
    let mut log = Vec::new();
    let page = TRAMPOLINE.load(Ordering::SeqCst);
    if page == 0 { log.push("[warn] smp: no free page below 1 MiB for the AP trampoline".into()); return log; }
    let cr3 = crate::paging::kernel_root();
    for cpu in 1..MAXCPU {
        let id = APIC_IDS[cpu].load(Ordering::SeqCst);
        if id == u32::MAX { break; }
        if STARTED[cpu].load(Ordering::SeqCst) { continue; }
        let stack = alloc::boxed::Box::leak(alloc::vec![0u8; 64 * 1024].into_boxed_slice());
        let top = (stack.as_ptr() as u64 + stack.len() as u64) & !0xF;
        install_trampoline(page, cr3, top, cpu as u64, ap_entry as usize as u64);
        send_ipi(id, 0x4500);           // INIT
        wait_ticks(1);
        let vec = (page >> 12) as u32;
        send_ipi(id, 0x4600 | vec);     // STARTUP
        spin(200_000);
        if !STARTED[cpu].load(Ordering::SeqCst) { send_ipi(id, 0x4600 | vec); }
        let t = TICKS.load(Ordering::SeqCst);
        while !STARTED[cpu].load(Ordering::SeqCst) && TICKS.load(Ordering::SeqCst) < t + 50 { core::hint::spin_loop(); }
        if STARTED[cpu].load(Ordering::SeqCst) {
            log.push(alloc::format!("[ ok ] smp: cpu{} (APIC {}) online in long mode, LAPIC timer 100 Hz", cpu, id));
            // Every CPU must enforce what the bootstrap processor enforces.
            let (g, boot) = (GUARDS[cpu].load(Ordering::SeqCst), crate::arch::guards_in_force());
            let missing = boot & !g;
            log.push(alloc::format!("{} smp: cpu{} SMEP {}, SMAP {}, UMIP {}, write protection {}, NX {}{}", if missing == 0 { "[ ok ]" } else { "[warn]" }, cpu,
                on(g, 1), on(g, 2), on(g, 4), on(g, 8), on(g, 16), if missing == 0 { ", same as cpu0" } else { ", weaker than cpu0" }));
        } else {
            log.push(alloc::format!("[warn] smp: cpu{} (APIC {}) did not answer INIT-SIPI-SIPI", cpu, id));
        }
    }
    log
}

/// Parks every AP (used before S3 sleep); they restart with `start_aps` after wake.
pub fn forget_aps() {
    for cpu in 1..MAXCPU { STARTED[cpu].store(false, Ordering::SeqCst); }
    ONLINE.store(1, Ordering::SeqCst);
}

/// First Rust code on an application processor.
extern "sysv64" fn ap_entry(cpu: u64) -> ! {
    let cpu = cpu as usize;
    assert!(crate::arch::harden_cpu(true).nx && crate::arch::supervisor_write_protected());
    GUARDS[cpu].store(crate::arch::guards_in_force(), Ordering::SeqCst);
    crate::arch::gdt::init_cpu(cpu);
    crate::arch::idt::load();
    TIMER_OFF[cpu].store(false, Ordering::Release);
    lapic_enable(true);
    crate::proc::register_idle(cpu);
    STARTED[cpu].store(true, Ordering::SeqCst);
    ONLINE.fetch_add(1, Ordering::SeqCst);
    loop {
        // Interrupts are off from the look to the halt: one that says "park" in between ends the halt. No tick would.
        x86_64::instructions::interrupts::disable();
        if crate::proc::parking() { crate::proc::parked(cpu); loop { x86_64::instructions::hlt(); } }
        x86_64::instructions::interrupts::enable_and_hlt();
        crate::proc::awake(cpu);
    }
}
