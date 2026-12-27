//! The scheduler: timer ticks and entry stubs, choosing and switching tasks, wake-ups, lending CPU 0, parking.
use super::*;

pub static SCHED_PASSES: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

pub static TIMER_SCANS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// Set when a task was made ready; the next scheduler pass sends idle application processors a reschedule interrupt.
pub(super) static KICK: AtomicBool = AtomicBool::new(false);

#[path = "park_gate.rs"]
mod park_gate;
static PARK_GATE: park_gate::ParkGate = park_gate::ParkGate::new();

/// The kernel's doorbell: a server rang it (`msg_send` to pid 0) since the kernel last looked.
pub(super) static BELL: AtomicBool = AtomicBool::new(false);

/// Per CPU: a ready server outranks the running task, so the next reschedule interrupt switches.
pub(super) static PREEMPT_ASK: [AtomicBool; MAXCPU] = [const { AtomicBool::new(false) }; MAXCPU];

pub static BELLS: AtomicU64 = AtomicU64::new(0);

/// Reschedule interrupts sent to a busy CPU because a woken server outranked what ran there.
pub static PREEMPTS: AtomicU64 = AtomicU64::new(0);

/// Wake-to-run latency of servers woken by a message or a nudge: count, sum and worst (TSC cycles).
pub static WAKES: AtomicU64 = AtomicU64::new(0);

pub(super) static WAKE_SUM: AtomicU64 = AtomicU64::new(0);

pub(super) static WAKE_MAX: AtomicU64 = AtomicU64::new(0);

pub(super) use crate::arch::cpu::rdtsc;

/// TSC cycles per clock tick (0 until a second has passed), and the (tick, TSC) its present measurement began at.
static CYCLES_PER_TICK: AtomicU64 = AtomicU64::new(0);
static RATE_FROM: (AtomicU64, AtomicU64) = (AtomicU64::new(0), AtomicU64::new(0));

/// CPU 0's tick: measures the TSC against the clock, a second at a time. A sleep restarts the TSC, and a crowded
/// host stretches single seconds, so each measurement moves the rate by an eighth.
fn measure_rate() {
    let (t, c) = (TICKS.load(Ordering::Relaxed), rdtsc());
    let (t0, c0) = (RATE_FROM.0.load(Ordering::Relaxed), RATE_FROM.1.load(Ordering::Relaxed));
    let whole = c0 != 0 && c > c0 && t > t0;
    if whole && t - t0 < 100 { return; }
    if whole {
        let (new, old) = ((c - c0) / (t - t0), CYCLES_PER_TICK.load(Ordering::Relaxed));
        CYCLES_PER_TICK.store(if old == 0 { new } else { (old * 7 + new) / 8 }, Ordering::Relaxed);
    }
    RATE_FROM.0.store(t, Ordering::Relaxed);
    RATE_FROM.1.store(c, Ordering::Relaxed);
}

/// TSC cycles per microsecond (0 until a second has passed).
pub fn tsc_per_us() -> u64 { CYCLES_PER_TICK.load(Ordering::Relaxed) / 10_000 }

/// Cycles as microseconds (0 while the TSC rate is not known yet).
pub fn tsc_us(cycles: u64) -> u64 { match tsc_per_us() { 0 => 0, r => cycles / r } }

/// (wake-ups measured, average and worst wake-to-run latency in microseconds) of servers.
pub fn wake_latency() -> (u64, u64, u64) {
    let n = WAKES.load(Ordering::Relaxed);
    (n, if n == 0 { 0 } else { tsc_us(WAKE_SUM.load(Ordering::Relaxed) / n) }, tsc_us(WAKE_MAX.load(Ordering::Relaxed)))
}

/// Marks a process the kernel started as a server: the high class, wake-up preemption and the doorbell.
/// Marks a server as interactive (see `Task::interactive`); it must be a server already.
pub fn mark_interactive(pid: u32) {
    without_interrupts(|| { let mut lock = SCHED.lock(); let s = &mut *lock; if let Some(t) = find(&mut s.tasks, pid) { t.interactive = t.service; } })
}

/// Waits for the next interrupt unless a server rang the doorbell since the last look. For kernel code that
/// waits on a server: the server's answer ends the wait at once instead of at the next timer tick.
pub fn doze() {
    x86_64::instructions::interrupts::disable();
    if BELL.swap(false, Ordering::AcqRel) { x86_64::instructions::interrupts::enable(); serve_memory_quick(); return; }
    // CPU 0 is lent to any ready program while the kernel has nothing to do; the next tick or a doorbell gives it
    // back (`KDOZE` is cleared there and the kernel task outranks everything again).
    if smp::online() > 1 && smp::cpu() == 0 && !PARK_GATE.active() {
        crate::klock::check_none_held("doze");
        KDOZE.store(true, Ordering::Release);
        if ready_for_cpu0() { smp::resched_bsp(); }
    }
    // `sti; hlt` with nothing in between: a doorbell interrupt that arrives now still ends the halt.
    halted();
    crate::watchdog::dozed();
    KDOZE.store(false, Ordering::Release);
    // A doorbell (a program waiting on a memory call): serve what needs no file or new process now, not after
    // the rest of the kernel loop's pass (`perfbase` mmap: 5.5 ms a map and unmap before).
    if BELL.swap(false, Ordering::AcqRel) { serve_memory_quick(); }
}

/// Set while the kernel task halts CPU 0. It holds no lock then; at any other time it may hold one.
static HALTED: AtomicBool = AtomicBool::new(false);

/// `sti; hlt` for the kernel task, which must hold no lock.
pub fn halted() {
    HALTED.store(true, Ordering::Release);
    x86_64::instructions::interrupts::enable_and_hlt();
    HALTED.store(false, Ordering::Release);
    awake(0);
}

/// How often each processor came out of its halt: what keeps an idle machine from saving power.
static AWAKE: [AtomicU64; MAXCPU] = [const { AtomicU64::new(0) }; MAXCPU];
pub fn awake(cpu: usize) { AWAKE[cpu].fetch_add(1, Ordering::Relaxed); }

/// Wake-ups are counted over this many ticks, for `power wakes`.
const WAKES_TICKS: u64 = 1000;

/// CPU 0's tick: the counts of the last [`WAKES_TICKS`] are what is shown, and the next ones begin.
fn count_wakes(s: &mut Sched, now: u64) {
    if now.saturating_sub(s.wakes_from) < WAKES_TICKS { return; }
    s.wakes_over = now - s.wakes_from;
    s.wakes_from = now;
    for (cpu, w) in s.awake.iter_mut().enumerate() { let n = AWAKE[cpu].load(Ordering::Relaxed); *w = (n, n - w.0); }
    for t in s.tasks.iter_mut().flatten() { t.wakes = (0, t.wakes.0); }
}

/// What woke the machine in the last ten seconds: each processor from its halt, each program from its wait. How often
/// other people's programs do is for administrators to know; here they are one line.
pub fn wakes_report(uid: u32, admin: bool) -> Vec<String> {
    let (over, cpus, mut rows) = without_interrupts(|| {
        let s = SCHED.lock();
        let rows: Vec<(u32, u32, String)> = s.tasks.iter().flatten().filter(|t| t.pid != 0 && t.wakes.1 != 0)
            .map(|t| if admin || t.uid == uid || t.service { (t.wakes.1, t.pid, text(&t.name)) } else { (t.wakes.1, 0, String::new()) }).collect();
        (s.wakes_over, s.awake, rows)
    });
    if over == 0 { return alloc::vec![String::from("  counted over ten seconds: not yet")]; }
    let rate = |n: u64| { let t = n * 1000 / over; format!("{:>5}.{}", t / 10, t % 10) };
    let mut v = alloc::vec![format!("\u{5}  WAKE-UPS A SECOND, over the last {} s", over / 100)];
    for cpu in 0..smp::online().min(MAXCPU) {
        let why = if cpu == 0 { "  (100 are the clock)" } else if smp::timer_off(cpu) { "  (asleep, no timer)" } else { "" };
        v.push(format!("  {}  CPU {}{}", rate(cpus[cpu].1), cpu, why));
    }
    rows.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    v.push(format!("  {}  all programs", rate(rows.iter().map(|r| r.0 as u64).sum())));
    v.extend(rows.iter().filter(|r| r.1 != 0).map(|(n, pid, name)| format!("  {}    {} (pid {})", rate(*n as u64), name, pid)));
    let others: u64 = rows.iter().filter(|r| r.1 == 0).map(|r| r.0 as u64).sum();
    if others != 0 { v.push(format!("  {}    other people's programs", rate(others))); }
    v
}

/// Whether the interrupt being handled on `cpu` stopped the kernel task at work. It may hold the heap's lock or any
/// other, so the handler must not allocate, free or touch a program's memory: it would wait for that lock for ever.
fn kernel_at_work(s: &Sched, cpu: usize) -> bool {
    cpu == 0 && s.cur[0] == 0 && !HALTED.load(Ordering::Acquire) && !KDOZE.load(Ordering::Acquire) && LEND.load(Ordering::Acquire) == 0
}

/// Set while the kernel task dozes on CPU 0: user programs may run there meanwhile.
pub(super) static KDOZE: AtomicBool = AtomicBool::new(false);

/// CPU time programs had on CPU 0 while the kernel dozed, in parts of a tick (`TICK`), for reports.
pub static CPU0_LENT: AtomicU64 = AtomicU64::new(0);

/// Test images: application processors ignore their timer until this tick (`kselftest lost-ticks`).
#[cfg(feature = "test-serial")]
pub static DEAF_UNTIL: AtomicU64 = AtomicU64::new(0);

/// Times CPU 0 stepped in for another CPU's timer (`late_cpus`).
pub static LATE_CPUS: AtomicU64 = AtomicU64::new(0);

/// Whether a program could use CPU 0 now (called with interrupts off, on CPU 0).
pub(super) fn ready_for_cpu0() -> bool {
    let Some(s) = SCHED.try_lock() else { return false };
    s.tasks.iter().enumerate().any(|(i, t)| i != 0 && t.as_ref().is_some_and(|t| t.pid != 0 && eligible(t, 0, true)))
}

/// The kernel wants CPU 0 back (a doorbell or its tick).
pub(super) fn kernel_wants_cpu0() { KDOZE.store(false, Ordering::Release); }

/// A request the kernel task serves (memory, spawn, file): rings its doorbell so the request is served now, not
/// at the next timer tick. The caller blocks until then, so a program cannot ring it faster than it is served.
/// Measured by `perfbase` (mmap and unmap of 1 MiB: 20 ms, two ticks, before this).
pub(super) fn ask_kernel() {
    BELL.store(true, Ordering::Release);
    kernel_wants_cpu0();
    smp::wake_bsp();
}

/// Registers the running kernel as task 0 (pid 0), pinned to CPU 0.
pub fn init() {
    without_interrupts(|| {
        let mut lock = SCHED.lock(); let s = &mut *lock;
        let mut t = blank(0, 0, "kernel", "system");
        t.on = 0; t.pin = 0; t.last = 0;
        s.tasks[0] = Some(t);
        s.cur[0] = 0;
        s.idle[0] = 0;
    });
}

/// Called on an AP before it enables interrupts: its boot stack becomes its idle task.
pub fn register_idle(cpu: usize) {
    let mut lock = SCHED.lock(); let s = &mut *lock;
    let slot = (1..MAX).rev().find(|&i| s.tasks[i].is_none()).expect("task slot for idle");
    let mut t = blank(0, 0, "idle", "system");
    t.idle = true; t.on = cpu as u8; t.pin = cpu as u8; t.last = cpu as u8;
    s.tasks[slot] = Some(t);
    s.cur[cpu] = slot;
    s.idle[cpu] = slot;
    s.busy[cpu] = 0;
    s.quiet[cpu] = 0;
    s.load_ready[cpu] = false;
    s.charged[cpu] = TICKS.load(Ordering::Relaxed);
    s.charged_tsc[cpu] = rdtsc();
}

core::arch::global_asm!(r#"
.global aurora_timer_entry
.global aurora_apic_timer_entry
.global aurora_resched_entry
.global aurora_syscall_entry
.global aurora_page_wait_entry
.macro SAVE
    push rax
    push rbx
    push rcx
    push rdx
    push rsi
    push rdi
    push rbp
    push r8
    push r9
    push r10
    push r11
    push r12
    push r13
    push r14
    push r15
    sub rsp, 512
    fxsave [rsp]
    mov rdi, rsp
.endm
.macro RESTORE
    // `WayOut`: the stack to go on with, and what says that this processor is still on the old one.
    mov rsp, rax
    test rdx, rdx
    jz 2f
    mov qword ptr [rdx], 0
2:
    fxrstor [rsp]
    add rsp, 512
    pop r15
    pop r14
    pop r13
    pop r12
    pop r11
    pop r10
    pop r9
    pop r8
    pop rbp
    pop rdi
    pop rsi
    pop rdx
    pop rcx
    pop rbx
    pop rax
    iretq
.endm
aurora_timer_entry:
    SAVE
    call {timer}
    RESTORE
aurora_apic_timer_entry:
    SAVE
    call {apic_timer}
    RESTORE
aurora_resched_entry:
    SAVE
    call {resched}
    RESTORE
aurora_syscall_entry:
    SAVE
    call {syscall}
    RESTORE
aurora_page_wait_entry:
    SAVE
    call {page_wait}
    RESTORE
"#, timer = sym timer_out, apic_timer = sym apic_timer_out, resched = sym resched_out, syscall = sym syscall_out, page_wait = sym page_wait_out);

/// What an entry stub goes on with (in `rax` and `rdx`): the saved frame of the task that runs now, and the mark to
/// clear once the processor is off the stack of the one that ran before.
#[repr(C)]
pub(super) struct WayOut { rsp: u64, left: *const AtomicUsize }

/// Per CPU: the task it has just switched from (slot and one), until it is off that task's kernel stack.
///
/// The rest of the handler and the way out run on that stack with the scheduler's lock released, so another processor
/// may pick the task by then. It must not run it yet: the task's next call would be handled on the same stack, over
/// the frames this processor still returns through (until 2026-12-25: now and then a general protection fault at the
/// end of a call, or a wrong value in a register).
#[repr(align(64))]
struct Leaving(AtomicUsize);
static LEAVING: [Leaving; MAXCPU] = [const { Leaving(AtomicUsize::new(0)) }; MAXCPU];

/// Times a processor waited for another to be off a task's stack.
pub static STACK_WAITS: AtomicU64 = AtomicU64::new(0);

/// Whether a processor other than `cpu` is still on the kernel stack of the task in `slot`. Asked with the scheduler's
/// lock held.
pub(super) fn stack_in_use(slot: usize, cpu: usize) -> bool {
    LEAVING.iter().enumerate().any(|(c, l)| c != cpu && l.0.load(Ordering::Acquire) == slot + 1)
}

/// The end of every entry: `rsp` is the frame the stub saved, `next` the one to go on with.
fn way_out(rsp: u64, next: u64) -> WayOut {
    if next == rsp { return WayOut { rsp, left: core::ptr::null() }; }
    let cpu = smp::cpu();
    #[cfg(feature = "test-serial")]
    linger(cpu);
    WayOut { rsp: next, left: &LEAVING[cpu].0 }
}

/// `kselftest slow-exit`: until this tick a processor takes 3 ms more for every fourth way off a task's stack, and
/// looks whether anyone else wrote there: as when a hypervisor takes the processor away just then. (The kernel looks
/// for an answer for up to a millisecond before it lends CPU 0, so less finds nothing.) The switches watched, and
/// those where someone did.
#[cfg(feature = "test-serial")]
pub static SLOW_EXIT: (AtomicU64, AtomicU64, AtomicU64) = (AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0));

#[cfg(feature = "test-serial")]
#[inline(never)]
fn linger(cpu: usize) {
    static TURN: AtomicU64 = AtomicU64::new(0);
    if TICKS.load(Ordering::Relaxed) >= SLOW_EXIT.0.load(Ordering::Relaxed) || LEAVING[cpu].0.load(Ordering::Relaxed) == 0 { return; }
    if TURN.fetch_add(1, Ordering::Relaxed) % 4 != 0 { return; }
    let mark = rdtsc() | 1;
    let mut mine = [mark; 32];
    let at = core::hint::black_box(&mut mine);
    let most = tsc_per_us() * 3000;
    while rdtsc().saturating_sub(mark) < most { core::hint::spin_loop(); }
    SLOW_EXIT.1.fetch_add(1, Ordering::Relaxed);
    // SAFETY: the local array, read as it is in memory now.
    if at.iter().any(|w| unsafe { core::ptr::read_volatile(w) } != mark) { SLOW_EXIT.2.fetch_add(1, Ordering::Relaxed); }
}

extern "sysv64" fn timer_out(rsp: u64) -> WayOut { way_out(rsp, timer_rust(rsp)) }
extern "sysv64" fn apic_timer_out(rsp: u64) -> WayOut { way_out(rsp, apic_timer_rust(rsp)) }
extern "sysv64" fn resched_out(rsp: u64) -> WayOut { way_out(rsp, resched_rust(rsp)) }
extern "sysv64" fn syscall_out(rsp: u64) -> WayOut { way_out(rsp, syscall_rust(rsp)) }
extern "sysv64" fn page_wait_out(rsp: u64) -> WayOut { way_out(rsp, page_wait_rust(rsp)) }

unsafe extern "C" {
    fn aurora_timer_entry();
    fn aurora_apic_timer_entry();
    fn aurora_resched_entry();
    fn aurora_syscall_entry();
    fn aurora_page_wait_entry();
}

pub fn timer_entry() -> u64 { aurora_timer_entry as usize as u64 }

pub fn apic_timer_entry() -> u64 { aurora_apic_timer_entry as usize as u64 }

pub fn resched_entry() -> u64 { aurora_resched_entry as usize as u64 }

pub fn syscall_entry() -> u64 { aurora_syscall_entry as usize as u64 }

pub fn page_wait_entry() -> u64 { aurora_page_wait_entry as usize as u64 }

/// Puts the task that took a page fault to sleep until its page is there (`Resolved::Wait`). Called by the fault
/// handler, which runs on the task's own kernel stack: the trap saves a ring-0 frame there, the task sleeps on it,
/// and when it runs again the handler returns and the access is made again. Before, the handler returned at once
/// and the program faulted in a loop until the page came (R-18: 17 to 75 s of CPU for a 4 s program).
pub fn page_wait() {
    // SAFETY: vector 0x81 is the kernel's own gate; it saves and restores every register, and the fault handler
    // holds no lock here.
    unsafe { core::arch::asm!("int 0x81") };
}

fn page_wait_rust(rsp: u64) -> u64 {
    let cpu = smp::cpu();
    let mut lock = SCHED.lock(); let s = &mut *lock;
    let cur = s.cur[cpu];
    let Some(t) = s.tasks[cur].as_mut() else { return rsp };
    // The page may have come between the fault and this trap; the task may have been ended by another CPU.
    if t.state == State::Ready {
        if t.pagein == 0 && t.nowait == 0 { return rsp; }
        sleep_for_page(t);
    }
    switch(s, cpu, rsp)
}

/// Marks `t` as waiting for the kernel task's swap service, and rings for it. The time limit is only a safety net:
/// `serve_swap` ends the wait.
pub(super) fn sleep_for_page(t: &mut Task) {
    t.state = State::Paging(TICKS.load(Ordering::Relaxed) + 2);
    PAGE_WAITS.fetch_add(1, Ordering::Relaxed);
    if t.pagein != 0 { PAGE_WANTED.store(true, Ordering::Release); }
    ask_kernel();
}
/// Times a task slept for a page instead of faulting in a loop.
pub static PAGE_WAITS: AtomicU64 = AtomicU64::new(0);

/// The clock page (ABI 1.7): one frame, mapped read-only into every process, rewritten on each tick.
pub(super) static TIME_FRAME: AtomicU64 = AtomicU64::new(0);

/// Lowest address of the clock page; each process gets it at a random page above this.
pub const TIME_BASE: u64 = paging::USER_BASE + 0x3C_0000_0000;

/// The clock page's frame, made and filled the first time a process needs it.
pub(super) fn time_frame() -> Option<u64> {
    let f = TIME_FRAME.load(Ordering::Acquire);
    if f != 0 { return Some(f); }
    let new = crate::owned::Frame::new()?;
    match TIME_FRAME.compare_exchange(0, new.at(), Ordering::AcqRel, Ordering::Acquire) {
        Ok(_) => { update_time_page(TICKS.load(Ordering::Relaxed)); Some(new.keep()) }
        Err(other) => Some(other),
    }
}

/// Rewrites the clock page under its sequence lock. Only the CPU 0 timer (and the first fill) write it.
pub(super) fn update_time_page(ticks: u64) {
    use sysabi::timepage::*;
    let f = TIME_FRAME.load(Ordering::Acquire);
    if f == 0 { return; }
    let at = |o: usize| (f as usize + o) as *mut u64;
    // SAFETY: the clock page is never freed once `TIME_FRAME` names it; the offset is inside it and aligned.
    let seq = unsafe { &*(at(OFF_SEQ) as *const AtomicU64) };
    let s0 = seq.load(Ordering::Relaxed);
    seq.store(s0 | 1, Ordering::Relaxed);
    core::sync::atomic::fence(Ordering::Release);
    // SAFETY: as above; programs only read the page, through the sequence number.
    unsafe {
        core::ptr::write_volatile((f as usize + OFF_MAGIC) as *mut u32, MAGIC);
        core::ptr::write_volatile((f as usize + OFF_VERSION) as *mut u32, VERSION);
        core::ptr::write_volatile(at(OFF_MS), ticks * 10);
        core::ptr::write_volatile(at(OFF_UNIX), unix_at(ticks));
        core::ptr::write_volatile(at(OFF_TICK_MS), 10);
        core::ptr::write_volatile(at(OFF_ZONE) as *mut i64, crate::settings::zone_for_programs());
    }
    core::sync::atomic::fence(Ordering::Release);
    seq.store((s0 | 1) + 1, Ordering::Release);
}

/// PIT tick on CPU 0: advances the clock and schedules CPU 0.
fn timer_rust(rsp: u64) -> u64 {
    crate::telemetry::wake();
    let ticks = TICKS.fetch_add(1, Ordering::Relaxed) + 1;
    crate::entropy::add(ticks);
    update_time_page(ticks);
    crate::arch::pic::eoi(0);
    // The watchdog looks at the interrupted code only when it is the kernel task's (ring 0, not dozing).
    // SAFETY: the stub passes the address of the frame it has just saved on this CPU's stack.
    let f = unsafe { &*(rsp as *const Frame) };
    crate::watchdog::check((f.cs & 3 == 0 && !KDOZE.load(Ordering::Relaxed)).then_some(f.rip), PARK_GATE.active());
    // Every tick the kernel gets CPU 0 back to run its loop; it lends it again when it dozes.
    kernel_wants_cpu0();
    #[cfg(feature = "test-serial")]
    let _watch = crate::heap::watch(f.cs & 3 == 0 && !HALTED.load(Ordering::Relaxed));
    tick(0, rsp)
}

/// The scheduler's lock for an interrupt handler, waited for a little (100 us at most). The processor that asks another
/// for a pass does so from its own, with the lock held, so the other one always found it taken when it was quick:
/// giving up at once lost the request, and the program there went on running. Never waits for long: the holder may be
/// waiting for this processor to answer an interrupt.
fn sched_soon() -> Option<impl core::ops::DerefMut<Target = Sched>> {
    if let Some(l) = SCHED.try_lock() { return Some(l); }
    let (t0, most) = (rdtsc(), tsc_per_us() * 100);
    while rdtsc().saturating_sub(t0) < most {
        core::hint::spin_loop();
        if let Some(l) = SCHED.try_lock() { LOCK_WAITS.fetch_add(1, Ordering::Relaxed); return Some(l); }
    }
    LOCK_MISSES.fetch_add(1, Ordering::Relaxed);
    None
}
/// Scheduling interrupts that had to wait for the lock, and those that gave up.
pub static LOCK_WAITS: AtomicU64 = AtomicU64::new(0);
pub static LOCK_MISSES: AtomicU64 = AtomicU64::new(0);

/// Reschedule interrupt on an idle application processor: pick up the task that was just woken.
fn resched_rust(rsp: u64) -> u64 {
    smp::eoi();
    let cpu = smp::cpu();
    crate::watchdog::answered(cpu);
    let Some(mut lock) = sched_soon() else { return rsp };
    let s = &mut *lock;
    // CPU 0 is only woken (the kernel's doorbell); an application processor looks for the best task, which may
    // be a woken server that outranks the one it was running.
    if PARK_GATE.active() {
        // The parking IPI must hand off a busy AP too, even if its LAPIC timer stopped.
        if cpu == 0 { return rsp; }
        charge(s, cpu);
        let idle = s.idle[cpu];
        return park_switch(s, cpu, rsp, idle);
    }
    // On CPU 0 a lent server may take over (or give CPU 0 back once it is no longer lent).
    if cpu == 0 { return if LEND.load(Ordering::Relaxed) != 0 || s.cur[0] != 0 || KDOZE.load(Ordering::Relaxed) { switch(s, 0, rsp) } else { rsp }; }
    // A busy CPU switches only when `kick_idle` asked for it, so ordinary wake-ups keep nice shares intact.
    let asked = cpu < MAXCPU && PREEMPT_ASK[cpu].swap(false, Ordering::AcqRel);
    if s.cur[cpu] != s.idle[cpu] && !asked { return rsp; }
    switch(s, cpu, rsp)
}

/// LAPIC timer tick on an application processor.
fn apic_timer_rust(rsp: u64) -> u64 {
    smp::eoi();
    let cpu = smp::cpu();
    crate::watchdog::ap_tick(cpu);
    #[cfg(feature = "test-serial")]
    if TICKS.load(Ordering::Relaxed) < DEAF_UNTIL.load(Ordering::Relaxed) { return rsp; }
    tick(cpu, rsp)
}

/// CPU time is charged in parts of a tick: a million or so (2^20) make one.
pub const TICK: u64 = 1 << 20;

/// Charges the task on `cpu` for the time since this CPU was last charged, and counts it as busy or idle.
///
/// By the time that passed, not by this CPU's timer interrupts: some of those never arrive. They fall together when
/// the scheduler lock is busy or a hypervisor runs the CPU late (a guest on a crowded host took 1 in 50), and a
/// local timer can stop in deep idle states. Charged on every pass, so each task pays for exactly what it ran.
pub(super) fn charge(s: &mut Sched, cpu: usize) {
    let (now, tsc) = (TICKS.load(Ordering::Relaxed), rdtsc());
    let ticks = now.saturating_sub(core::mem::replace(&mut s.charged[cpu], now));
    let cycles = tsc.saturating_sub(core::mem::replace(&mut s.charged_tsc[cpu], tsc));
    let n = match CYCLES_PER_TICK.load(Ordering::Relaxed) {
        0 => ticks.min(100) * TICK,
        // An idle processor without its timer: its first pass in a long while.
        _ if ticks > 100 && s.cur[cpu] == s.idle[cpu] => ticks * TICK,
        rate => cycles.min(rate * 100) * TICK / rate,
    };
    if n == 0 { return; }
    let c = s.cur[cpu];
    if cpu == 0 && c != 0 && s.tasks[c].as_ref().is_some_and(|t| t.pid != 0) { CPU0_LENT.fetch_add(n, Ordering::Relaxed); }
    // Fair share between accounts: a user program's weighted run time grows with the number of busy programs of
    // its account and shrinks with the account's weight.
    // Counted once per tick for the account the CPU runs: a walk over every task on each pass would cost more than
    // the pass.
    let share = s.tasks[c].as_ref().filter(|t| !t.service && !t.idle && t.pid != 0).map(|t| t.uid).map(|uid| {
        let (at, of, busy, w) = s.share_now[cpu];
        if (at, of) == (now, uid) { return (busy, w); }
        let busy = s.tasks.iter().flatten().filter(|o| o.uid == uid && o.state == State::Ready && !o.service && !o.idle && o.pid != 0).count().max(1) as u64;
        let w = s.shares.iter().find(|e| e.0 == uid).map_or(sysabi::SHARES_DEFAULT, |e| e.1 as u64);
        // A parked session keeps running, at a fraction of its share: the person at the screen comes first.
        let w = if s.parked.contains(&uid) { (w / PARKED_SHARE_DIV).max(1) } else { w };
        s.share_now[cpu] = (now, uid, busy, w);
        (busy, w)
    });
    let (idle, rt) = match s.tasks[c].as_mut() {
        Some(t) => {
            t.part += n;
            t.ticks += t.part / TICK;
            t.part %= TICK;
            let step = vrun_step(t.nice) * n / 1024;
            t.vrun = t.vrun.saturating_add(share.map_or(step, |(busy, w)| step.saturating_mul(busy * sysabi::SHARES_DEFAULT) / w));
            (t.idle, class(t) as u64 == sysabi::PRIO_REALTIME)
        }
        None => (true, false),
    };
    s.rt_credit[cpu] = (s.rt_credit[cpu] + n as i64 * (sysabi::RT_SHARE as i64 - if rt { 100 } else { 0 })).clamp(0, RT_FULL);
    // Spent: the others get a whole tick, not the sliver after which some credit is back.
    if s.rt_credit[cpu] == 0 { s.rt_spent[cpu] = true; } else if s.rt_credit[cpu] >= TICK as i64 * sysabi::RT_SHARE as i64 { s.rt_spent[cpu] = false; }
    if idle { s.quiet[cpu] += n } else { s.busy[cpu] += n }
    // busy/quiet form a one-second window: publish it, then start the next one.
    if s.busy[cpu] + s.quiet[cpu] >= 100 * TICK {
        s.load[cpu] = (s.busy[cpu] * 100 / (s.busy[cpu] + s.quiet[cpu])) as u8;
        s.load_ready[cpu] = true;
        s.busy[cpu] = 0; s.quiet[cpu] = 0;
    }
}

/// Real-time credit when full: one tick, in hundredths of a part.
pub(super) const RT_FULL: i64 = 100 * TICK as i64;

/// A CPU without a scheduling pass for this many ticks has lost its timer, or nearly.
const LATE_TICKS: u64 = 3;

/// CPU 0's tick stands in for the timer of the other processors:
/// - one that runs one task while others wait for it: without a pass there, that task would keep the CPU for good;
/// - an idle one, whose timer is off. Whoever makes a task ready wakes one ([`kick_idle`]); here is what that missed (a
///   request that found the lock taken, a task that was held back for some ticks).
fn late_cpus(s: &mut Sched) {
    if PARK_GATE.active() { return; }
    let now = TICKS.load(Ordering::Relaxed);
    let online = smp::online().min(MAXCPU);
    for c in 1..online {
        if s.idle[c] == usize::MAX { continue; }
        let idle = s.cur[c] == s.idle[c];
        if if idle { !smp::timer_off(c) } else { now.saturating_sub(s.charged[c]) < LATE_TICKS } { continue; }
        // A second without a pass there is a second without work.
        if idle && now.saturating_sub(s.charged[c]) >= 100 { s.load[c] = 0; s.load_ready[c] = true; }
        if s.tasks.iter().enumerate().any(|(i, t)| i != s.cur[c] && t.as_ref().is_some_and(|t| t.on == NONE && eligible(t, c, online > 1))) {
            if idle { crate::watchdog::called(c); smp::resched(c); continue; }
            LATE_CPUS.fetch_add(1, Ordering::Relaxed);
            PREEMPT_ASK[c].store(true, Ordering::Release);
            smp::resched(c);
        }
    }
}

pub(super) fn tick(cpu: usize, rsp: u64) -> u64 {
    if cpu == 0 { measure_rate(); }
    let Some(mut lock) = sched_soon() else { return rsp };
    let s = &mut *lock;
    charge(s, cpu);
    if cpu == 0 { late_cpus(s); count_wakes(s, TICKS.load(Ordering::Relaxed)); }
    if let Some(t) = s.tasks[s.cur[cpu]].as_mut() {
        if t.cpu_limit != 0 && t.ticks >= t.cpu_limit && t.state != State::Dead && !t.idle && t.pid != 0 {
            t.state = State::Dead; t.code = sysabi::EXIT_CPU_LIMIT; t.died = TICKS.load(Ordering::Relaxed);
        }
    }
    if cpu != 0 && PARK_GATE.active() {
        // Sleep is pending: hand the current task back and fall into the idle loop.
        let i = s.idle[cpu];
        return park_switch(s, cpu, rsp, i);
    }
    let rsp = switch(s, cpu, rsp);
    // Nothing to run in a whole tick: no more of them until there is. (Not as soon as it is idle: most of the time the next
    // work comes within the tick, and stopping and starting would cost more.)
    if cpu != 0 && s.cur[cpu] == s.idle[cpu] { smp::stop_timer(cpu); }
    rsp
}

/// Thermal throttle: of every `THROTTLE_STEPS` ticks, this many are taken from applications (0: none). Set by
/// the kernel from `acpid`'s thermal policy; capped at `THROTTLE_MAX` so applications always make progress.
pub(super) static THROTTLE: AtomicU32 = AtomicU32::new(0);

pub const THROTTLE_STEPS: u64 = 8;

pub const THROTTLE_MAX: u32 = 6;

pub fn set_throttle(level: u32) -> u32 { let l = level.min(THROTTLE_MAX); THROTTLE.store(l, Ordering::Relaxed); l }

pub fn throttle() -> u32 { THROTTLE.load(Ordering::Relaxed) }

/// Applications sit out the throttled ticks; system servers (drivers, file systems, power, desktop), real-time
/// and high-class tasks and the kernel do not, so a hot machine stays responsive and its I/O keeps going.
pub(super) fn throttled_now(t: &Task) -> bool {
    let l = THROTTLE.load(Ordering::Relaxed);
    l != 0 && t.pid != 0 && !t.service && (class(t) as u64) <= sysabi::PRIO_NORMAL && TICKS.load(Ordering::Relaxed) % THROTTLE_STEPS < l as u64
}

pub(super) fn eligible(t: &Task, cpu: usize, user_cpus: bool) -> bool {
    if t.state != State::Ready || t.idle || t.stopped || (t.on != NONE && t.on as usize != cpu) { return false; }
    if throttled_now(t) { return false; }
    if t.pin != NONE { return t.pin as usize == cpu; }
    if PARK_GATE.active() { return cpu == 0 && !user_cpus; }
    // User programs go to the application processors when there are any; CPU 0 is lent to the interactive
    // server the kernel is waiting for (it would only doze otherwise).
    // While the kernel dozes, any program may use CPU 0 too.
    !user_cpus || cpu != 0 || KDOZE.load(Ordering::Relaxed) || (t.interactive && t.pid != 0 && t.pid == LEND.load(Ordering::Relaxed))
}

/// The interactive server CPU 0 is lent to while the kernel waits for it (0: none).
pub(super) static LEND: AtomicU32 = AtomicU32::new(0);

/// Lends CPU 0 to `pid` (an interactive server) until [`unlend`]: the kernel is about to wait for it.
pub fn lend(pid: u32) {
    crate::klock::check_none_held("lend");
    LEND.store(pid, Ordering::Release);
    if smp::online() > 1 { smp::resched_bsp(); }
}

pub fn unlend() { LEND.store(0, Ordering::Release); }

pub(super) fn park_switch(s: &mut Sched, cpu: usize, rsp: u64, next: usize) -> u64 {
    let cur = s.cur[cpu];
    if let Some(t) = s.tasks[cur].as_mut() { t.rsp = rsp; t.on = NONE; }
    run(s, cpu, next)
}

/// Saves `rsp` for the task on `cpu` and picks the next runnable one.
pub(super) fn switch(s: &mut Sched, cpu: usize, rsp: u64) -> u64 {
    charge(s, cpu);
    let now = TICKS.load(Ordering::Relaxed);
    let cur = s.cur[cpu];
    if let Some(t) = s.tasks[cur].as_mut() { t.rsp = rsp; t.on = NONE; }
    SCHED_PASSES.fetch_add(1, Ordering::Relaxed);
    deliver_parked(s);
    // A task that just blocked registers its timeout; tasks only ever block through here.
    match s.tasks[cur].as_ref().map(|t| t.state) {
        Some(State::Paging(u) | State::Sleeping(u) | State::MsgWait(u) | State::Futex(u) | State::ChanWait(u)) => s.next_wake = s.next_wake.min(u),
        Some(State::WaitChild(_)) => s.child_wait = true,
        _ => {}
    }
    if let Some(t) = s.tasks[cur].as_mut().filter(|t| !matches!(t.state, State::Ready | State::Dead)) { t.wakes.0 += 1; }
    if now >= s.next_wake {
        TIMER_SCANS.fetch_add(1, Ordering::Relaxed);
        let mut next = u64::MAX;
        for t in s.tasks.iter_mut().flatten() {
            if let State::Sleeping(until) | State::Paging(until) = t.state { if now >= until { t.state = State::Ready; KICK.store(true, Ordering::Relaxed); } }
            if let State::MsgWait(until) | State::Futex(until) | State::ChanWait(until) = t.state {
                if now >= until { t.set_return(Errno::Again.ret()); t.state = State::Ready; t.cuntil = 0; KICK.store(true, Ordering::Relaxed); }
            }
            if let State::Paging(u) | State::Sleeping(u) | State::MsgWait(u) | State::Futex(u) | State::ChanWait(u) = t.state { next = next.min(u); }
        }
        s.next_wake = next;
        if PI_ACTIVE.load(Ordering::Relaxed) { pi_boost(s); }
    }
    // Left for the next pass when the kernel task was stopped at work: a wait's answer goes to the program's memory.
    if s.child_wait && !kernel_at_work(s, cpu) { wake_waiters(s); }
    let user_cpus = smp::online() > 1;
    // Real-time first (until it has used its share of this second), then the highest class; a task that keeps
    // waiting gains ground, so no class starves. Within a score, the least weighted run time goes first (nice).
    let rt_ok = !s.rt_spent[cpu];
    let mut floor = u64::MAX;
    for t in s.tasks.iter().flatten() { if eligible(t, cpu, user_cpus) { floor = floor.min(t.vrun); } }
    if floor != u64::MAX { s.vclock[cpu] = s.vclock[cpu].max(floor); }
    // A task back from a long sleep starts near the others instead of owning the CPU until it catches up.
    let low = s.vclock[cpu].saturating_sub(VRUN_SLACK);
    let mut next = usize::MAX;
    let (mut best, mut best_v) = (i64::MIN, u64::MAX);
    for k in 1..=MAX {
        let i = (cur + k) % MAX;
        if let Some(t) = s.tasks[i].as_mut() {
            if eligible(t, cpu, user_cpus) {
                if t.vrun < low { t.vrun = low; }
                let score = score(t, rt_ok);
                // `kselftest slow-exit`: just the task whose stack another processor is still on, or the test waits for luck.
                #[cfg(feature = "test-serial")]
                let score = if now < SLOW_EXIT.0.load(Ordering::Relaxed) && stack_in_use(i, cpu) { i64::MAX - 1 } else { score };
                if score > best || (score == best && t.vrun < best_v) { best = score; best_v = t.vrun; next = i; }
            }
        }
    }
    if next != usize::MAX {
        // Waiting counts in ticks, not passes: extra passes (a woken server preempting, a task blocking) must not
        // age the others faster, or the wait bonus would wash out nice shares.
        let age = cpu < MAXCPU && s.aged[cpu] != now;
        if age { s.aged[cpu] = now; }
        // Waiting is counted per class: when a task runs, the tasks of its class that could have run here stop
        // waiting too. Within a class the weighted run time alone decides (it cannot starve anyone: the one
        // that runs falls behind), so nice values and account weights keep their shares; the wait bonus only
        // lets a lower class through when higher ones keep the CPU. (Counted per task, it let any task run one
        // tick in nine whatever its weight: a user at weight 128 got 17 ticks against 44 where it should get 6.)
        let ran = s.tasks[next].as_ref().filter(|t| t.pid != 0 && !t.idle).map(|t| (class(t), class(t) as u64 == sysabi::PRIO_REALTIME));
        for i in 0..MAX {
            let ok = s.tasks[i].as_ref().is_some_and(|t| eligible(t, cpu, user_cpus));
            if let Some(t) = s.tasks[i].as_mut() {
                let same = ran.is_some_and(|(c, rt)| !rt && class(t) == c);
                if i == next || (ok && same) { t.wait = 0; } else if ok && age { t.wait = t.wait.saturating_add(1); }
            }
        }
    }
    if next == usize::MAX { next = s.idle[cpu]; }
    if next == usize::MAX { next = cur; }
    if KICK.swap(false, Ordering::Relaxed) { kick_idle(s, cpu, next); }
    run(s, cpu, next)
}

/// Weighted run time added per 1024 parts of a tick: nice 0 adds 1024, each step of nice changes the share by about a quarter.
pub(super) const NICE_WEIGHT: [u32; 40] = [
    88761, 71755, 56483, 46273, 36291, 29154, 23254, 18705, 14949, 11916,
    9548, 7620, 6100, 4904, 3906, 3121, 2501, 1991, 1586, 1277,
    1024, 820, 655, 526, 423, 335, 272, 215, 172, 137,
    110, 87, 70, 56, 45, 36, 29, 23, 18, 15,
];

pub(super) const VRUN_SLACK: u64 = 4 * TICK;

pub(super) fn vrun_step(nice: i8) -> u64 { (1024u64 * 1024) / NICE_WEIGHT[(nice as i32 + 20).clamp(0, 39) as usize] as u64 }

/// Scheduling score: real-time tasks above all others while they have share left; throttled real-time tasks
/// only run when nothing else wants the CPU.
/// A task's scheduling class with what it inherits through priority-inheritance locks.
pub(super) fn class(t: &Task) -> u8 { t.prio.max(t.boost) }

pub(super) fn score(t: &Task, rt_ok: bool) -> i64 {
    // The kernel task on CPU 0: first whenever it is awake, last while it dozes or waits for a lent server.
    if t.pid == 0 && !t.idle {
        return if KDOZE.load(Ordering::Relaxed) || LEND.load(Ordering::Relaxed) != 0 { i64::MIN + 1 } else { i64::MAX };
    }
    if class(t) as u64 == sysabi::PRIO_REALTIME { return if rt_ok { (1 << 40) + t.wait as i64 } else { -1 }; }
    // An interactive server (the desktop) is half a class up: a busy server of its class does not take turns with
    // it. It blocks again within milliseconds, so the other does not starve.
    class(t) as i64 * 16 + (t.wait / 8) as i64 + if t.interactive { 8 } else { 0 }
}

/// Sends a reschedule interrupt to each other application processor that sits idle while a ready task could run
/// there. `cpu` is about to run `next`.
pub(super) fn kick_idle(s: &Sched, cpu: usize, next: usize) {
    if PARK_GATE.active() { return; }
    let user_cpus = smp::online() > 1;
    let mut kicked = 0usize;
    for c in 1..smp::online().min(MAXCPU) {
        if c == cpu || s.idle[c] == usize::MAX { continue; }
        if s.cur[c] == s.idle[c] {
            if s.tasks.iter().enumerate().any(|(i, t)| i != next && t.as_ref().is_some_and(|t| eligible(t, c, user_cpus))) { smp::resched(c); kicked += 1; }
            continue;
        }
        // A busy CPU is interrupted when a ready server is a whole class above the task it runs.
        let Some((running, run_prio, run_ia)) = s.tasks[s.cur[c]].as_ref().map(|t| (score(t, !s.rt_spent[c]), class(t), t.interactive)) else { continue };
        let ready = || s.tasks.iter().enumerate().filter(|(i, _)| *i != next).filter_map(|(_, t)| t.as_ref()).filter(|t| t.service && eligible(t, c, user_cpus));
        let best = ready().map(|t| score(t, !s.rt_spent[c])).max();
        // The desktop does not wait behind a busy server of its own class (a decoder, say), only behind real time.
        let urgent = !run_ia && run_prio as u64 != sysabi::PRIO_REALTIME && ready().any(|t| t.interactive && class(t) >= run_prio);
        // `kselftest lost-ticks`: only CPU 0's step-in (`late_cpus`) makes a pass there, so the test does not depend on
        // which processor the polling drivers happen to sit on.
        #[cfg(feature = "test-serial")]
        if TICKS.load(Ordering::Relaxed) < DEAF_UNTIL.load(Ordering::Relaxed) { continue; }
        if urgent || best.is_some_and(|b| b >= running + 16) { PREEMPTS.fetch_add(1, Ordering::Relaxed); PREEMPT_ASK[c].store(true, Ordering::Release); smp::resched(c); }
    }
    // CPU 0 while the kernel task dozes there: it takes what the idle application processors woken above cannot.
    if user_cpus && cpu != 0 && KDOZE.load(Ordering::Relaxed) && s.cur[0] == 0 {
        let ready = s.tasks.iter().enumerate().filter(|(i, t)| *i != next && *i != 0 && t.as_ref().is_some_and(|t| t.pid != 0 && eligible(t, 0, user_cpus))).count();
        if ready > kicked { smp::resched_bsp(); }
    }
}

/// Sends the pending reschedule interrupts now (for wake-ups made outside a scheduler pass).
pub fn flush_kick() {
    if !KICK.load(Ordering::Relaxed) { return; }
    without_interrupts(|| {
        let Some(s) = SCHED.try_lock() else { return };
        if KICK.swap(false, Ordering::Relaxed) { kick_idle(&s, smp::cpu(), usize::MAX); }
    });
}

/// Notes that a task became ready outside the scheduler, so an idle CPU can be woken for it.
pub(super) fn woke() { KICK.store(true, Ordering::Relaxed); }

/// Wakes tasks blocked in `wait` whose child has ended.
pub(super) fn wake_waiters(s: &mut Sched) {
    let mut waiting = false;
    for i in 0..MAX {
        let Some(State::WaitChild(target)) = s.tasks[i].as_ref().map(|t| t.state) else { continue };
        let me = s.tasks[i].as_ref().unwrap().pid;
        let req = s.tasks[i].as_ref().unwrap().req;
        if let Some(r) = collect_child(s, me, target, req.0, req.1) {
            let t = s.tasks[i].as_mut().unwrap();
            t.set_return(r);
            t.state = State::Ready;
            woke();
        } else { waiting = true; }
    }
    s.child_wait = waiting;
}

/// How many context switches the scheduler trace keeps.
pub(super) const SWITCH_TRACE: usize = 64;

pub(super) fn run(s: &mut Sched, cpu: usize, next: usize) -> u64 {
    let prev = s.cur[cpu];
    let pid_at = |s: &Sched, i: usize| s.tasks.get(i).and_then(|t| t.as_ref()).map(|t| t.pid).unwrap_or(0);
    let (from, to) = (pid_at(s, prev), pid_at(s, next));
    if next != prev {
        // Another processor has just switched from it: it takes a few instructions to be off its stack, and needs
        // nothing from this one for them.
        if stack_in_use(next, cpu) {
            STACK_WAITS.fetch_add(1, Ordering::Relaxed);
            while stack_in_use(next, cpu) { core::hint::spin_loop(); }
        }
        LEAVING[cpu].0.store(prev + 1, Ordering::Release);
    }
    let t = s.tasks[next].as_mut().unwrap();
    if cpu != 0 && !t.idle { smp::start_timer(cpu); }
    t.on = cpu as u8;
    t.last = cpu as u8;
    if t.kstack_top != 0 { gdt::set_rsp0(cpu, t.kstack_top); }
    let (cr3, nrsp) = (t.cr3, t.rsp);
    if x86_64::registers::control::Cr3::read_raw().0.start_address().as_u64() != cr3 {
        // SAFETY: the root of a live space (the scheduler lock is held, and a space outlives its tasks); every root
        // maps the kernel the same way.
        unsafe { core::arch::asm!("mov cr3, {}", in(reg) cr3, options(nostack)) };
    }
    x86_64::registers::model_specific::FsBase::write(x86_64::VirtAddr::new(t.tls));
    if next != prev {
        s.switches += 1;
        // Scheduler trace (roadmap §14.2): the last switches, as (tick, CPU, from pid, to pid), in a fixed ring.
        let at = s.trace_at % SWITCH_TRACE;
        s.trace[at] = (TICKS.load(Ordering::Relaxed), cpu as u8, from, to);
        s.trace_at = s.trace_at.wrapping_add(1);
    }
    if t.woke_tsc != 0 {
        let lat = rdtsc().saturating_sub(t.woke_tsc);
        t.woke_tsc = 0;
        WAKES.fetch_add(1, Ordering::Relaxed);
        WAKE_SUM.fetch_add(lat, Ordering::Relaxed);
        WAKE_MAX.fetch_max(lat, Ordering::Relaxed);
    }
    s.cur[cpu] = next;
    if s.tasks[next].as_ref().is_some_and(|t| t.sig_pending != 0 && t.pid != 0 && !t.idle && !t.thread && t.rsp != 0) {
        // SAFETY: a stopped task's `rsp` is the whole frame saved on its own kernel stack; the lock is held.
        deliver(s, next, unsafe { &mut *(nrsp as *mut Frame) });
    }
    nrsp
}

/// Wakes `pid` early from a timed sleep (a user-mode driver polling its mailbox has new work). A task held
/// for `release` stays held.
pub fn nudge(pid: u32) {
    without_interrupts(|| {
        // From an interrupt the scheduler lock may be held by another CPU: the wake-up is parked, and the next
        // scheduling pass on any CPU (at the latest the next 10 ms tick) delivers it.
        let Some(mut lock) = SCHED.try_lock() else { park_nudge(pid); return };
    let s = &mut *lock;
        wake_sleeper(s, pid);
    });
    flush_kick();
}

/// Wake-ups `nudge` could not deliver at once (0: empty slot).
pub(super) static NUDGE_PARKED: [AtomicU32; 8] = [const { AtomicU32::new(0) }; 8];

pub(super) static NUDGE_ANY: AtomicBool = AtomicBool::new(false);

pub(super) fn park_nudge(pid: u32) {
    if !NUDGE_PARKED.iter().any(|p| p.load(Ordering::Relaxed) == pid) {
        // When every slot is taken the wake-up is lost; the task still wakes at the end of its sleep.
        let _ = NUDGE_PARKED.iter().find(|p| p.compare_exchange(0, pid, Ordering::Relaxed, Ordering::Relaxed).is_ok());
    }
    NUDGE_ANY.store(true, Ordering::Release);
}

pub(super) fn wake_sleeper(s: &mut Sched, pid: u32) {
    if let Some(t) = find(&mut s.tasks, pid) {
        match t.state {
            State::Sleeping(u) if u != u64::MAX => { t.state = State::Ready; woke(); if t.service { t.woke_tsc = rdtsc(); } }
            State::Sleeping(_) | State::Dead => {}
            _ => t.nudged = true,
        }
    }
}

/// Delivers parked wake-ups (scheduler lock held).
pub(super) fn deliver_parked(s: &mut Sched) {
    if !NUDGE_ANY.swap(false, Ordering::Acquire) { return; }
    for p in &NUDGE_PARKED {
        let pid = p.swap(0, Ordering::Relaxed);
        if pid != 0 { wake_sleeper(s, pid); }
    }
}

/// True once if a request or a server rang the kernel's doorbell since the last look.
pub fn take_bell() -> bool { BELL.swap(false, Ordering::AcqRel) }

/// Sets the priority class of a process the kernel started (before it runs).
pub fn set_prio(pid: u32, prio: u64) {
    without_interrupts(|| { let mut lock = SCHED.lock(); let s = &mut *lock; if let Some(t) = find(&mut s.tasks, pid) { t.prio = prio.min(sysabi::PRIO_HIGH) as u8; } })
}

/// Keeps a process on one CPU. A process kept on CPU 0 runs only while the kernel lends it that CPU ([`lend`]).
pub fn set_pin(pid: u32, cpu: usize) {
    without_interrupts(|| { let mut lock = SCHED.lock(); let s = &mut *lock; if let Some(t) = find(&mut s.tasks, pid) { t.pin = cpu as u8; } })
}

/// Live processes of `uid` as (pid, name), lowest pid first.
/// A parked session's programs run at this fraction of their account's CPU weight.
pub const PARKED_SHARE_DIV: u64 = 4;

/// The accounts whose sessions are parked in the background (at most 4 are kept).
pub fn set_parked(uids: &[u32]) {
    without_interrupts(|| {
        let mut lock = SCHED.lock(); let s = &mut *lock;
        s.parked = [u32::MAX; 4];
        for (i, u) in uids.iter().take(4).enumerate() { s.parked[i] = *u; }
    })
}

pub fn parking() -> bool { PARK_GATE.active() }

/// Called on the AP's idle stack, interrupts disabled. Only a committed rendezvous halts forever.
pub fn parked(cpu: usize) {
    let generation = PARK_GATE.generation();
    loop {
        match PARK_GATE.acknowledge(cpu, generation) {
            park_gate::Action::Run => return,
            park_gate::Action::Wait => core::hint::spin_loop(),
            park_gate::Action::Halt => loop { x86_64::instructions::hlt(); },
        }
    }
}

/// Asks every online AP to put its task back in the table. Commit the park only when all
/// acknowledge; if time expires, release the waiting APs and leave the live scheduler intact.
pub fn park_aps() -> bool {
    let want = (1..MAXCPU).filter(|&cpu| smp::ap_online(cpu)).fold(0u32, |m, cpu| m | (1 << cpu));
    if !PARK_GATE.begin() { return false; }
    let inject_timeout = crate::faultinj::fail(crate::faultinj::Point::SleepPark);
    let until = TICKS.load(Ordering::SeqCst).saturating_add(100);
    for cpu in 1..MAXCPU { smp::resched(cpu); }
    loop {
        if !inject_timeout && PARK_GATE.commit(want) { return true; }
        if TICKS.load(Ordering::SeqCst) >= until { break; }
        core::hint::spin_loop();
    }
    let _ = PARK_GATE.cancel();
    // Some APs may have been waiting with interrupts off. The reschedule is delivered when they
    // return to the idle loop; those that never parked are still running their original tasks.
    for cpu in 1..MAXCPU { smp::resched(cpu); }
    false
}

/// After wake: drop the old idle tasks (the APs restart with fresh stacks).
pub fn unpark() {
    without_interrupts(|| {
        let mut lock = SCHED.lock(); let s = &mut *lock;
        for c in 1..MAXCPU {
            let i = s.idle[c];
            if i != usize::MAX && i < MAX { s.tasks[i] = None; }
            s.idle[c] = usize::MAX;
            LEAVING[c].0.store(0, Ordering::Release);
        }
        for t in s.tasks.iter_mut().flatten() { if t.pid != 0 { t.on = NONE; } }
    });
    PARK_GATE.after_reset();
}
