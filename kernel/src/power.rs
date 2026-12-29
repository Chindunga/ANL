//! Sleep and wake (ACPI S3, suspend to RAM) with an RTC wake alarm, and the
//! daily sleep schedule kept in `/etc/aura/power`.
//!
//! Going to sleep:
//!   1. sync the disk, park the application processors, save PCI config space;
//!   2. arm the CMOS RTC alarm and the ACPI RTC wake enable (PM1 RTC_EN);
//!   3. point the FACS firmware waking vector at the real-mode trampoline
//!      (the same one the APs use) whose 64-bit entry is `aurora_s3_resume`;
//!   4. save the callee-saved registers and stack pointer, then write
//!      SLP_TYP(S3) | SLP_EN to PM1a_CNT.
//! Waking: the firmware runs its S3 resume path and jumps to the waking
//! vector; the trampoline enters long mode on the kernel's page tables and
//! `aurora_s3_resume` returns into `sleep_now` as if the sleep call returned.
//! Everything that lost power is then brought back: CPU tables, PIC/PIT,
//! local APIC, PCI BARs, the display mode, the SATA disk, the USB and PS/2
//! controllers, the network card (with a fresh DHCP lease) and the APs.
use crate::{serial, smp, Sess};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

/// Seconds requested by `power sleep` (0 = none pending).
static PENDING: AtomicU64 = AtomicU64::new(0);
static PENDING_AT: AtomicU64 = AtomicU64::new(0);
/// Stack pointer saved by `aurora_s3_sleep`.
#[unsafe(no_mangle)]
static AURORA_S3_RSP: AtomicU64 = AtomicU64::new(0);
/// Minute stamp (day * 1440 + minute) when the schedule last fired.
static FIRED: AtomicU64 = AtomicU64::new(u64::MAX);
static LAST_CHECK: AtomicU64 = AtomicU64::new(0);
static SLEEPS: AtomicU64 = AtomicU64::new(0);
static LAST: crate::klock::Mutex<String> = crate::klock::Mutex::new(String::new());

#[repr(C, align(16))]
struct WakeStack([u8; 8192]);
static mut WAKE_STACK: WakeStack = WakeStack([0; 8192]);

core::arch::global_asm!(r#"
.global aurora_s3_sleep
.global aurora_s3_resume
// sysv64: rdi = PM1a_CNT port, rsi = SLP_TYP | SLP_EN. Returns 1 after a
// wake, 0 if the machine was still running 3 s after the write.
aurora_s3_sleep:
    push rbx
    push rbp
    push r12
    push r13
    push r14
    push r15
    mov qword ptr [rip + AURORA_S3_RSP], rsp
    mov rdx, rdi
    mov rax, rsi
    wbinvd
    out dx, ax
    mov rcx, qword ptr [rip + {ticks}]
    add rcx, 300
    sti
2:
    hlt
    cmp qword ptr [rip + {ticks}], rcx
    jb 2b
    cli
    pop r15
    pop r14
    pop r13
    pop r12
    pop rbp
    pop rbx
    xor eax, eax
    ret
aurora_s3_resume:
    mov rsp, qword ptr [rip + AURORA_S3_RSP]
    pop r15
    pop r14
    pop r13
    pop r12
    pop rbp
    pop rbx
    mov eax, 1
    ret
"#, ticks = sym crate::arch::idt::TICKS);

unsafe extern "sysv64" {
    fn aurora_s3_sleep(port: u64, value: u64) -> u64;
    fn aurora_s3_resume();
}

pub struct Plan { pub secs: u64, pub why: String }

pub use aurora_drvpack::sleep::Phase;
use aurora_drvpack::sleep::{Step, RESUME_MS, SUSPEND_MS};
/// The machine-wide power state (`Phase` as a number; see `aurora_drvpack::sleep` for the transitions).
static PHASE: core::sync::atomic::AtomicU8 = core::sync::atomic::AtomicU8::new(0);
const PHASES: [Phase; 5] = [Phase::Running, Phase::Preparing, Phase::Quiescing, Phase::Suspended, Phase::Resuming];
/// The last sleep cycles and driver checks, newest last.
static CYCLES: crate::klock::Mutex<Vec<String>> = crate::klock::Mutex::new(Vec::new());
const CYCLES_KEPT: usize = 8;
static CHECK: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

pub fn phase() -> Phase { PHASES[(PHASE.load(Ordering::SeqCst) as usize).min(4)] }

/// Moves the machine to `to`. A move the state machine does not allow is made anyway (the hardware has the
/// last word) but logged, so a broken sequence shows.
pub fn enter(to: Phase) {
    let from = phase();
    if from == to { return; }
    if !from.allows(to) { serial::write_line(&format!("[warn] power: state {} -> {} is out of order", from.name(), to.name())); }
    PHASE.store(PHASES.iter().position(|&p| p == to).unwrap_or(0) as u8, Ordering::SeqCst);
    serial::write_line(&format!("[info] power: state {} -> {}", from.name(), to.name()));
}

fn remember(line: String) {
    let mut c = CYCLES.lock();
    if c.len() >= CYCLES_KEPT { c.remove(0); }
    c.push(line);
}

fn round_text(h: &aurora_drvpack::sleep::Handshake) -> String {
    let (ok, failed, late, slowest) = h.summary();
    format!("{} {}/{} in {} ms{}", h.step.name(), ok, ok + failed + late, slowest,
        if failed + late > 0 { format!(" ({} failed, {} late: restart requested)", failed, late) } else { String::new() })
}

/// `power check`: asks for a driver suspend and resume without sleeping (run by the main loop).
pub fn request_check() { CHECK.store(true, Ordering::SeqCst); }

/// Runs a requested driver check: every contract driver suspends, then resumes, as around a real sleep but
/// with the machine running. Drivers that miss a deadline are contained the same way. Returns the log.
pub fn check_due() -> Option<Vec<String>> {
    if !CHECK.swap(false, Ordering::SeqCst) || phase() != Phase::Running { return None; }
    serial::write_line("[ ok ] power: driver check: suspend, then resume, without sleeping");
    let (a, mut log) = crate::udrv::pm_round(Step::Suspend, SUSPEND_MS);
    let (b, more) = crate::udrv::pm_round(Step::Resume, RESUME_MS);
    log.extend(more);
    let line = format!("check: {}, {}", round_text(&a), round_text(&b));
    log.push(format!("[ ok ] power: driver check done: {}", line));
    remember(line);
    for l in &log { serial::write_line(l); }
    Some(log)
}

/// Queues a sleep for the main loop (after the shell has its reply).
pub fn request(secs: u64) {
    PENDING_AT.store(crate::arch::idt::TICKS.load(Ordering::SeqCst), Ordering::SeqCst);
    PENDING.store(secs, Ordering::SeqCst);
}

fn local_now() -> crate::rtc::Time { crate::rtc::local() }

/// A pending `power sleep`, or the daily schedule reaching its sleep minute.
pub fn due(s: &mut Sess) -> Option<Plan> {
    let t = crate::arch::idt::TICKS.load(Ordering::Relaxed);
    // Half a second's grace so the shell's reply reaches the screen first.
    if PENDING.load(Ordering::SeqCst) != 0 && t >= PENDING_AT.load(Ordering::SeqCst) + 50 {
        let p = PENDING.swap(0, Ordering::SeqCst);
        return Some(Plan { secs: p, why: String::from("requested") });
    }
    // With powerd running, the schedule is its decision.
    if crate::pwrport::running() { return None; }
    if t < LAST_CHECK.load(Ordering::Relaxed) + 100 { return None; }
    LAST_CHECK.store(t, Ordering::Relaxed);
    let (sl, wk) = aush::read_schedule(&mut s.fs)?;
    let now = local_now();
    let minute = (now.hour * 60 + now.minute) as u32;
    let stamp = now.epoch() / 60;
    if minute != sl || FIRED.load(Ordering::Relaxed) == stamp { return None; }
    FIRED.store(stamp, Ordering::Relaxed);
    let secs = ((wk + 1440 - minute) % 1440) as u64 * 60;
    Some(Plan { secs, why: format!("schedule (wake {:02}:{:02})", wk / 60, wk % 60) })
}

use crate::arch::cpu::{cmos, cmos_w, in16, out16, out8};

/// Arms the RTC alarm `secs` from now (hours:minutes:seconds match).
fn arm_alarm(secs: u64) -> (u8, u8, u8) {
    while cmos(0x0A) & 0x80 != 0 { core::hint::spin_loop(); }
    let b = cmos(0x0B);
    let bin = b & 0x04 != 0;
    let dec = |v: u8| if bin { v } else { (v >> 4) * 10 + (v & 0xF) };
    let enc = |v: u8| if bin { v } else { (v / 10) << 4 | (v % 10) };
    let now = dec(cmos(0x04) & 0x7F) as u64 * 3600 + dec(cmos(0x02)) as u64 * 60 + dec(cmos(0x00)) as u64;
    let at = (now + secs) % 86_400;
    let (h, m, s) = ((at / 3600) as u8, (at / 60 % 60) as u8, (at % 60) as u8);
    cmos_w(0x01, enc(s)); cmos_w(0x03, enc(m)); cmos_w(0x05, enc(h));
    cmos_w(0x0B, b | 0x20 | 0x02); // alarm interrupt on, 24-hour mode
    let _ = cmos(0x0C); // clear pending flags
    (h, m, s)
}

/// Bochs/QEMU standard VGA (PCI 1234:1111): restores the linear framebuffer
/// mode. Uses the DISPI registers in BAR2 (MMIO at +0x500) when present, the
/// legacy 0x1CE/0x1CF ports otherwise, then turns the attribute controller's
/// palette source back on so the screen is not blanked.
fn restore_display(pci: &[crate::drivers::pci::Dev], w: usize, h: usize, stride: usize) -> bool {
    let Some(d) = pci.iter().find(|d| d.vendor == 0x1234 && d.device == 0x1111) else { return false };
    let mmio = { let b = d.bar(2); if b != 0 && d.read(0x18) & 1 == 0 { crate::paging::map_mmio(b, 0x1000); Some(b + 0x500) } else { None } };
    let wr = |i: u16, v: u16| match mmio {
        // SAFETY: registers 0 to 9 of the DISPI block, inside the page of BAR2 mapped above.
        Some(m) => unsafe { core::ptr::write_volatile((m + i as u64 * 2) as *mut u16, v) },
        None => { out16(0x1CE, i); out16(0x1CF, v) }
    };
    wr(4, 0); wr(1, w as u16); wr(2, h as u16); wr(3, 32); wr(6, stride as u16); wr(7, h as u16); wr(8, 0); wr(9, 0); wr(4, 0x41);
    out8(0x3C2, 0xC3); // misc output: colour, RAM enabled
    let _ = crate::arch::cpu::in8(0x3DA); // reset the attribute flip-flop
    out8(0x3C0, 0x20); // palette address source: display on
    true
}

/// Seconds since midnight from the CMOS clock (second resolution).
fn cmos_secs() -> u64 {
    while cmos(0x0A) & 0x80 != 0 { core::hint::spin_loop(); }
    let bin = cmos(0x0B) & 0x04 != 0;
    let dec = |v: u8| (if bin { v } else { (v >> 4) * 10 + (v & 0xF) }) as u64;
    dec(cmos(0x04) & 0x7F) * 3600 + dec(cmos(0x02)) * 60 + dec(cmos(0x00))
}

pub fn status(acpi: Option<&crate::drivers::acpi::Acpi>) -> Vec<String> {
    let mut v = alloc::vec![format!("{}Power", aurora_gfx::provider::style::HEAD)];
    match acpi {
        Some(a) => {
            v.push(format!("  off      ACPI S5 (SLP_TYP {})", a.slp_typ_a));
            match a.slp_typ_s3 {
                Some(t) => v.push(format!("  sleep    ACPI S3 suspend to RAM (SLP_TYP {}), FACS at {:#x}, RTC alarm wake", t, a.facs)),
                None => v.push(String::from("  sleep    not available: the firmware's DSDT has no \\_S3 package")),
            }
        }
        None => v.push(String::from("  no ACPI tables")),
    }
    if let Some(a) = acpi {
        v.push(format!("  devices  {}", crate::acpi_events::describe(a)));
        // Readings come from acpid, which runs the firmware's AML outside the kernel.
        v.extend(crate::acpisvc::report());
        for l in crate::acpi_events::recent() { v.push(format!("  event    {}", l)); }
    }
    v.push(format!("  state    {}", phase().name()));
    v.push(format!("  drivers  {}", crate::udrv::pm_report()));
    // The kernel's mechanisms as they are now (read back), whoever asked for them.
    v.extend(crate::pwrprov::report());
    for l in CYCLES.lock().iter() { v.push(format!("  cycle    {}", l)); }
    v.extend(crate::runtime_pm::report());
    v.extend(crate::iommu::report());
    v.extend(crate::pwrport::report());
    v.push(format!("  slept    {} time(s) since boot{}", SLEEPS.load(Ordering::Relaxed),
        { let l = LAST.lock(); if l.is_empty() { String::new() } else { format!("; last: {}", l) } }));
    v
}

/// What woke the machine last (`WAKE_SRC_*` of the power port), for powerd.
pub static LAST_WAKE: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// Puts the machine to sleep and brings everything back after the wake.
/// Returns the lines for the screen, and whether the machine slept (the screen is locked then).
pub fn sleep_now(s: &mut Sess, locks: &crate::fslock::Locks<crate::proc::CallReq>, plan: Plan, fb: &crate::video::Framebuffer) -> (Vec<String>, bool) {
    let say = |l: String| { serial::write_line(&l); (alloc::vec![l], false) };
    let (cnt, typ, facs, evt, evt_len) = match &s.host.hw.acpi {
        Some(a) => match a.slp_typ_s3 { Some(t) if a.facs != 0 => (a.pm1a_cnt, t, a.facs, a.pm1a_evt, a.pm1_evt_len), _ => (0, 0, 0, 0, 0) },
        None => (0, 0, 0, 0, 0),
    };
    let wake = smp::WAKE_PAGE.load(Ordering::SeqCst);
    // Without powerd the kernel prepares on its own (there are no clients to tell).
    if phase() == Phase::Running { enter(Phase::Preparing); }
    // Finish the durability preflight before requesting any driver's suspension.
    let synced = if crate::faultinj::fail(crate::faultinj::Point::SleepFlush) || !crate::memserve::flush_writebacks(s, locks) { Err(aurafs::FsError::Io) }
        else { s.fs.sync_all().and_then(|_| aurafs::BlockDevice::flush(s.fs.device_as_it_is())) };
    if let Err(e) = synced {
        enter(Phase::Running);
        remember(format!("S3 refused: storage flush failed: {}", e.as_str()));
        return say(format!("[fail] power: sleep cancelled: storage flush failed: {}", e.as_str()));
    }
    if cnt == 0 || wake == 0 || evt == 0 {
        enter(Phase::Running);
        return say(String::from("[fail] power: ACPI S3 is not available on this machine"));
    }
    // Devices after services: the drivers that took the power contract finish their work and stop DMA.
    enter(Phase::Quiescing);
    let (down, down_log) = crate::udrv::pm_round(Step::Suspend, SUSPEND_MS);
    for l in &down_log { serial::write_line(l); }
    if let Err(why) = crate::udrv::suspend_barrier(&down) {
        enter(Phase::Resuming);
        let (up, up_log) = crate::udrv::pm_round(Step::Resume, RESUME_MS);
        for l in &up_log { serial::write_line(l); }
        remember(format!("S3 refused: {}; {}, {}", why, round_text(&down), round_text(&up)));
        enter(Phase::Running);
        return say(format!("[fail] power: sleep cancelled: {}", why));
    }
    if !crate::proc::park_aps() {
        // The rendezvous was cancelled; all APs keep their original stacks and tasks.
        // No ACPI registers were written and no controller lost power.
        enter(Phase::Resuming);
        let (up, up_log) = crate::udrv::pm_round(Step::Resume, RESUME_MS);
        for l in &up_log { serial::write_line(l); }
        remember(format!("S3 refused: CPU park timed out; {}, {}", round_text(&down), round_text(&up)));
        enter(Phase::Running);
        return say(String::from("[fail] power: sleep cancelled: not every CPU parked"));
    }
    s.host.drivers.sleeping();
    serial::write_line(&format!("[ ok ] power: going to sleep (ACPI S3) for {} s, reason: {}", plan.secs, plan.why));

    x86_64::instructions::interrupts::disable();
    // PCI config space (header type 0 registers) loses its values in S3.
    let saved: Vec<[u32; 16]> = s.host.hw.pci.iter().map(|d| core::array::from_fn(|i| d.read(i as u8 * 4))).collect();
    let (cr0, cr4, efer) = { use crate::arch::cpu::*; (cr0(), cr4(), rdmsr(EFER)) };
    let (ah, am, asec) = arm_alarm(plan.secs);
    out16(evt, 0xFFFF); // clear every PM1 status bit (write 1 to clear)
    out16(evt + evt_len as u16 / 2, 1 << 10 | 1 << 8); // wake on RTC alarm or power button
    // SAFETY: the firmware's FACS (checked and mapped when the plan was made): the waking vector at 12, the length
    // at 4, and the 64-bit vector at 24 only where the table is long enough to have it.
    unsafe {
        core::ptr::write_volatile((facs + 12) as *mut u32, wake as u32);
        if core::ptr::read_volatile((facs + 4) as *const u32) >= 32 { core::ptr::write_volatile((facs + 24) as *mut u64, 0); }
    }
    let top = (core::ptr::addr_of!(WAKE_STACK) as u64 + 8192) & !0xF;
    smp::install_trampoline(wake, crate::paging::kernel_root(), top, 0, aurora_s3_resume as usize as u64);
    serial::write_line(&format!("[ ok ] power: RTC alarm at {:02}:{:02}:{:02} (CMOS time), waking vector {:#x}", ah, am, asec, wake));
    let t_sleep = cmos_secs();
    enter(Phase::Suspended);
    // SAFETY: interrupts are off, the other CPUs are parked, and the trampoline above brings the CPU back here.
    let woke = unsafe { aurora_s3_sleep(cnt as u64, ((typ as u64) << 10) | 1 << 13) };

    // ---- back from the firmware (or the sleep never happened)
    // SAFETY: the values this CPU ran with before the sleep, on the same page tables.
    unsafe {
        core::arch::asm!("mov cr4, {}", in(reg) cr4);
        crate::arch::cpu::wrmsr(crate::arch::cpu::EFER, efer);
        core::arch::asm!("mov cr0, {}", in(reg) cr0);
    }
    crate::arch::gdt::init_cpu(0);
    crate::arch::idt::load();
    enter(Phase::Resuming);
    if woke == 0 {
        x86_64::instructions::interrupts::enable();
        smp::forget_aps();
        crate::proc::unpark();
        for l in smp::start_aps() { serial::write_line(&l); }
        // The devices kept power, but their drivers were told to stop: let them go back to work.
        let (up, up_log) = crate::udrv::pm_round(Step::Resume, RESUME_MS);
        for l in &up_log { serial::write_line(l); }
        remember(format!("S3 refused: {}, {}", round_text(&down), round_text(&up)));
        enter(Phase::Running);
        return say(String::from("[fail] power: the machine did not enter S3 (still running 3 s after SLP_EN)"));
    }
    for (d, regs) in s.host.hw.pci.iter().zip(saved.iter()) {
        for i in 4..10u8 { d.write(0x10 + (i - 4) * 4, regs[i as usize]); }
        d.write(0x3C, regs[15]);
        // No memory access yet for what a driver runs: the IOMMU that confines it is still off.
        let hold = if crate::drivers::pci::host_part(d.class, d.subclass) { 0 } else { 4 };
        d.write(0x04, regs[1] & 0xFFFF & !hold);
    }
    // Before the devices' own accesses and interrupts, which go through its tables.
    if crate::iommu::resume() {
        for (d, regs) in s.host.hw.pci.iter().zip(saved.iter()) {
            // UHCI and HDA drivers own bus-master enable once their DMA schedules
            // and stream addresses are valid again after platform reset.
            let hold = if matches!((d.class, d.subclass, d.prog_if), (0x0C, 0x03, 0x00) | (0x04, 0x03, _)) { 4 } else { 0 };
            d.write(0x04, regs[1] & 0xFFFF & !hold);
        }
    }
    let sts = in16(evt);
    out16(evt, 0xFFFF);
    let _ = cmos(0x0C);
    crate::arch::pic::init(100);
    smp::lapic_enable(false);
    crate::udrv::rearm_irqs();
    crate::ups2::resume();
    crate::uchr::resume();
    x86_64::instructions::interrupts::enable();
    let vga = !fb.shadow && restore_display(&s.host.hw.pci, fb.w, fb.h, fb.stride);
    // The timer stood still meanwhile.
    crate::rtc::follow_chip(true);
    crate::timeport::slept();
    let slept = (cmos_secs() + 86_400 - t_sleep) % 86_400;
    let reason = if sts & (1 << 10) != 0 { "RTC alarm" } else if sts & (1 << 8) != 0 { "power button" } else { "wake event" };
    LAST_WAKE.store(if sts & (1 << 10) != 0 { crate::pwrport::ipc::WAKE_SRC_RTC } else if sts & (1 << 8) != 0 { crate::pwrport::ipc::WAKE_SRC_BUTTON } else { crate::pwrport::ipc::WAKE_SRC_UNKNOWN }, Ordering::Relaxed);
    crate::keyboard::slept();
    serial::write_line(&format!("[ ok ] power: resumed from S3 after about {} s (woken by {})", slept, reason));
    // Devices lost power: bring them back.
    let mut log: Vec<String> = Vec::new();
    if fb.shadow {
        crate::udrv::resume();
        log.push(String::from("[ ok ] resume: screen buffer kept; display driver asked to set its device up again"));
    } else {
        log.push(String::from(if vga { "[ ok ] resume: display mode restored (Bochs DISPI)" } else { "[warn] resume: unknown display adapter, framebuffer mode not restored" }));
    }
    // Controllers in the kernel first (USB sticks need their bus back).
    s.host.hw.resume(&mut |l| log.push(l));
    // The processors that run user-mode drivers, before any disk: the storage driver sets its controller up again.
    smp::forget_aps();
    crate::proc::unpark();
    for l in smp::start_aps() { log.push(l); }
    log.push(format!("[ ok ] resume: {} CPU(s) online", smp::online()));
    // Contract drivers set their devices up again before anything asks them for work.
    let (up, up_log) = crate::udrv::pm_round(Step::Resume, RESUME_MS);
    log.extend(up_log);
    match s.fs.device_as_it_is().restart() { true => log.push(String::from("[ ok ] resume: root disk restarted")), false => log.push(String::from("[fail] resume: root disk did not come back")) }
    for (name, ok) in s.fs.restart_mounts() {
        log.push(if ok { format!("[ ok ] resume: /media/{} disk restarted", name) } else { format!("[fail] resume: /media/{} disk did not come back", name) });
    }
    s.host.hw.resume_net(&mut |l| log.push(l));
    s.host.hw.resume_audio(&mut |l| log.push(l));
    for l in &log { serial::write_line(l); }
    let n = SLEEPS.fetch_add(1, Ordering::Relaxed) + 1;
    *LAST.lock() = format!("{} s asleep, woken by {} ({})", slept, reason, plan.why);
    remember(format!("sleep #{}: {}, {}", n, round_text(&down), round_text(&up)));
    enter(Phase::Running);
    let (lines, _) = say(format!("power: awake after about {} s asleep (woken by {}); sleep #{} since boot", slept, reason, n));
    (lines, true)
}
