//! Kernel watchdog. CPU 0's timer checks, every tick, that the kernel task and every application processor
//! make progress, and says so on the serial line when one does not:
//!
//! - the kernel task busy for `SPIN_TICKS` without a pass of its loop or a doze (spinning with interrupts on);
//! - no pass of the kernel loop for `LOOP_TICKS`, even though it dozes (waiting on something that never comes);
//! - an application processor without a timer tick for `AP_TICKS` (stuck with interrupts off, or dead).
//!
//! The report names the loop phase and, for a busy kernel task, the code address it was interrupted at
//! (with the image base, so it can be looked up in the kernel's symbol table). It runs in the timer interrupt:
//! no allocation, no locks. The kernel logs the end of a kernel-task stall when its loop runs again.
//! The watchdog warns; it does not restart anything (a stuck kernel task has nothing above it to restart it).
use core::fmt::Write;
use core::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering::Relaxed};
use crate::arch::{gdt::MAXCPU, idt::TICKS};

pub const SPIN_TICKS: u64 = 500;
pub const LOOP_TICKS: u64 = 3000;
pub const AP_TICKS: u64 = 300;

/// Steps of the kernel loop, for the reports.
pub const PHASES: [&str; 13] = ["input", "network", "shell and services", "service calls", "storage housekeeping",
    "desktop", "power", "driver requests", "memory and swap", "process exits", "sessions", "redraw", "media"];
pub const INPUT: u8 = 0; pub const NETWORK: u8 = 1; pub const SERVICES: u8 = 2; pub const CALLS: u8 = 3;
pub const STORAGE: u8 = 4; pub const DESKTOP: u8 = 5; pub const POWER: u8 = 6; pub const DRIVERS: u8 = 7;
pub const MEMORY: u8 = 8; pub const EXITS: u8 = 9; pub const SESSIONS: u8 = 10; pub const REDRAW: u8 = 11;
pub const MEDIA: u8 = 12;

static ARMED: AtomicBool = AtomicBool::new(false);
static LOOP_AT: AtomicU64 = AtomicU64::new(0);
static SPIN_AT: AtomicU64 = AtomicU64::new(0);
static PHASE: AtomicU8 = AtomicU8::new(0);
/// The phase a stall was reported in, for the line that ends it.
static FIRED_PHASE: AtomicU8 = AtomicU8::new(0);
static SPIN_FIRED: AtomicBool = AtomicBool::new(false);
static LOOP_FIRED: AtomicBool = AtomicBool::new(false);
static AP_AT: [AtomicU64; MAXCPU] = [const { AtomicU64::new(0) }; MAXCPU];
static AP_FIRED: [AtomicBool; MAXCPU] = [const { AtomicBool::new(false) }; MAXCPU];
/// Episodes so far: kernel task busy, kernel loop waiting, application processor silent.
pub static SPINS: AtomicU64 = AtomicU64::new(0);
pub static WAITS: AtomicU64 = AtomicU64::new(0);
pub static AP_STALLS: AtomicU64 = AtomicU64::new(0);
/// Test images: the next timer tick on application processor 1 spins this many CPU-0 ticks with interrupts off.
#[cfg(feature = "test-serial")]
pub static WEDGE_AP: AtomicU64 = AtomicU64::new(0);

fn now() -> u64 { TICKS.load(Relaxed) }
fn name(p: u8) -> &'static str { PHASES.get(p as usize).copied().unwrap_or("?") }
fn phase_name() -> &'static str { name(PHASE.load(Relaxed)) }

/// Starts watching; called once, just before the kernel loop.
pub fn arm() {
    let t = now();
    LOOP_AT.store(t, Relaxed); SPIN_AT.store(t, Relaxed);
    for a in &AP_AT { a.store(t, Relaxed); }
    ARMED.store(true, Relaxed);
}

/// The top of each pass of the kernel loop. Logs the end of a stall seen since the last pass.
pub fn pass() {
    let t = now();
    let (spun, waited) = (t.saturating_sub(SPIN_AT.load(Relaxed)), t.saturating_sub(LOOP_AT.load(Relaxed)));
    let log = |l: alloc::string::String| { crate::serial::write_line(&l); crate::log_push(l); };
    if SPIN_FIRED.swap(false, Relaxed) { log(alloc::format!("[ ok ] watchdog: kernel task free again after {} ms busy in {}", spun * 10, name(FIRED_PHASE.load(Relaxed)))); }
    if LOOP_FIRED.swap(false, Relaxed) { log(alloc::format!("[ ok ] watchdog: kernel loop ran again after {} ms in {}", waited * 10, name(FIRED_PHASE.load(Relaxed)))); }
    LOOP_AT.store(t, Relaxed); SPIN_AT.store(t, Relaxed);
    PHASE.store(INPUT, Relaxed);
}
pub fn phase(p: u8) { PHASE.store(p, Relaxed); }
/// The kernel task gave CPU 0 up for a while (it is waiting, not spinning).
pub fn dozed() { SPIN_AT.store(now(), Relaxed); }
/// A timer tick on an application processor.
pub fn ap_tick(cpu: usize) {
    if cpu < MAXCPU { AP_AT[cpu].store(now(), Relaxed); }
    #[cfg(feature = "test-serial")]
    if cpu == 1 {
        let n = WEDGE_AP.swap(0, Relaxed);
        if n != 0 { let until = now() + n; while now() < until { core::hint::spin_loop(); } AP_AT[cpu].store(now(), Relaxed); }
    }
}

/// CPU 0's timer tick. `kernel` holds the interrupted code address when the kernel task was the one running.
/// `parked`: the application processors are being put to sleep and have no ticks.
pub fn check(kernel: Option<u64>, parked: bool) {
    if !ARMED.load(Relaxed) { return; }
    let t = now();
    let spun = t.saturating_sub(SPIN_AT.load(Relaxed));
    if spun >= SPIN_TICKS && !SPIN_FIRED.load(Relaxed) {
        if let Some(rip) = kernel {
            SPIN_FIRED.store(true, Relaxed);
            FIRED_PHASE.store(PHASE.load(Relaxed), Relaxed);
            SPINS.fetch_add(1, Relaxed);
            let base = crate::KASLR[1].load(Relaxed);
            let mut b = crate::heapless_fmt::Buf::new();
            let _ = write!(b, "[warn] watchdog: kernel task busy {} ms without a pause in {}, at {:#x}", spun * 10, phase_name(), rip);
            if base != 0 && rip >= base { let _ = write!(b, " (image {:#x} + {:#x})", base, rip - base); }
            crate::serial::write_line(b.as_str());
        }
    }
    let waited = t.saturating_sub(LOOP_AT.load(Relaxed));
    if waited >= LOOP_TICKS && !LOOP_FIRED.load(Relaxed) && !SPIN_FIRED.load(Relaxed) {
        LOOP_FIRED.store(true, Relaxed);
        FIRED_PHASE.store(PHASE.load(Relaxed), Relaxed);
        WAITS.fetch_add(1, Relaxed);
        let mut b = crate::heapless_fmt::Buf::new();
        let _ = write!(b, "[warn] watchdog: kernel loop waiting {} ms in {}", waited * 10, phase_name());
        crate::serial::write_line(b.as_str());
    }
    if crate::smp::TIMER_COUNT.load(Relaxed) == 0 { return; }
    for cpu in 1..crate::smp::online().min(MAXCPU) {
        if !crate::smp::ap_online(cpu) { continue; }
        if parked { AP_AT[cpu].store(t, Relaxed); continue; }
        let quiet = t.saturating_sub(AP_AT[cpu].load(Relaxed));
        let fired = AP_FIRED[cpu].load(Relaxed);
        if quiet >= AP_TICKS && !fired {
            AP_FIRED[cpu].store(true, Relaxed);
            AP_STALLS.fetch_add(1, Relaxed);
            let mut b = crate::heapless_fmt::Buf::new();
            let _ = write!(b, "[warn] watchdog: cpu {} has had no timer tick for {} ms", cpu, quiet * 10);
            crate::serial::write_line(b.as_str());
        } else if fired && quiet < 2 {
            AP_FIRED[cpu].store(false, Relaxed);
            let mut b = crate::heapless_fmt::Buf::new();
            let _ = write!(b, "[ ok ] watchdog: cpu {} ticks again", cpu);
            crate::serial::write_line(b.as_str());
        }
    }
}
