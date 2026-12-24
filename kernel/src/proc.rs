//! Processes: ring-3 programs in private address spaces, a preemptive
//! round-robin scheduler that runs on every CPU, and the `int 0x80` gate.
//!
//! Task 0 is the kernel itself (desktop, drivers and the system service that
//! answers `call` requests); it is pinned to CPU 0. When application
//! processors are online, user programs run only on them, so heavy user work
//! never slows the core that draws the desktop. Each AP has an idle task that
//! halts until its LAPIC timer fires.
//!
//! Interrupt paths (timers, syscalls, faults) never allocate and only take
//! the scheduler lock. Blocking system calls (`read`, `call`) park the task;
//! the kernel task fills in the reply from its own context and wakes it.
use crate::arch::{gdt, idt::TICKS};
use crate::paging::{self, Space, USER_BASE, USER_END};
use crate::smp;
use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use gdt::MAXCPU;
use x86_64::instructions::interrupts::without_interrupts;

#[allow(dead_code)]
#[path = "../../abi/console.rs"]
mod console_abi;
use console_abi::*;
#[allow(dead_code)]
#[path = "../../abi/syscall.rs"]
pub(crate) mod sysabi;
use sysabi::Errno;

// Driver system calls: only for a process the kernel started as the user-mode
// driver of one PCI device (see `udrv`). Anyone else gets u64::MAX.
/// dev(buf, cap): the granted device's ids and BARs. Served by the kernel task.
pub const SYS_DEV: u64 = 0x80;
/// cfg(offset, value): read (value = u64::MAX) or write one 32-bit config register; BARs are read-only.
pub const SYS_CFG: u64 = 0x81;
/// map(bar) -> address of that memory BAR in the caller (uncached). Served by the kernel task.
pub const SYS_MAP: u64 = 0x82;
/// dma(pages) -> address of zeroed, physically contiguous memory. Served by the kernel task.
pub const SYS_DMA: u64 = 0x83;
/// phys(address) -> physical address of the caller's DMA or screen memory (for the device).
pub const SYS_PHYS: u64 = 0x84;
/// screen(op, buf): 0 maps the screen buffer and writes its size (served by the kernel task; the width is the
/// row stride), 6 does the same and writes width, height and stride,
/// 1 takes the area drawn since the last call, 2 reports the screen shown.
pub const SYS_SCREEN: u64 = 0x85;
pub const SYS_PROBE_READ: u64 = 0x86;
pub const SYS_NIC: u64 = 0x88;
pub const SYS_BLK: u64 = 0x89;
pub const SYS_SND: u64 = 0x8a;
pub const SYS_USB: u64 = 0x8b;
pub const SYS_PIO: u64 = sysabi::SYS_PIO;
/// Request one kernel-generated Intel VCS completion probe, with no arguments.
pub const SYS_VCS_PROBE: u64 = 0x87;
pub const DEV_BASE: u64 = USER_BASE + 0x20_0000_0000;
pub const DMA_BASE: u64 = USER_BASE + 0x30_0000_0000;
pub const SCREEN_BASE: u64 = USER_BASE + 0x38_0000_0000;
/// The GPU layer buffer (`video::layer`), mapped for a display driver by `screen` op 10.
pub const LAYER_BASE: u64 = USER_BASE + 0x3C_0000_0000;

const MAX: usize = 96;
const NONE: u8 = 0xFF;
const KSTACK: usize = 64 * 1024;
const USTACK_PAGES: u64 = 16;
const STACK_TOP: u64 = USER_BASE + 0x7F_0000_0000;
const LOAD_BIAS: u64 = USER_BASE + 0x40_0000;
/// Random bits (in pages) of each region's start; see `spawn_as`.
pub const ASLR_IMAGE_BITS: u32 = 23;
pub const ASLR_HEAP_BITS: u32 = 22;
pub const ASLR_MMAP_BITS: u32 = 21;
pub const ASLR_TIME_BITS: u32 = 24;
pub const ASLR_STACK_BITS: u32 = 24;
// The windows must stay apart (offsets from USER_BASE).
const _: () = assert!(0x40_0000 + (1u64 << (ASLR_IMAGE_BITS + 12)) + (256 << 20) <= sysabi::HEAP_OFFSET);
const _: () = assert!(sysabi::HEAP_OFFSET + (1u64 << (ASLR_HEAP_BITS + 12)) + sysabi::HEAP_MAX_PAGES * 4096 <= 0x18_0000_0000);
const _: () = assert!(0x18_0000_0000 + (1u64 << (ASLR_MMAP_BITS + 12)) + (16u64 << 30) <= 0x1F_0000_0000);
const _: () = assert!(0x3C_0000_0000 + (1u64 << (ASLR_TIME_BITS + 12)) < 0x7F_0000_0000 - (1u64 << (ASLR_STACK_BITS + 12)) - (USTACK_PAGES + 1) * 4096);
const OUT: usize = 8192;
const REQUEST_MAX: u64 = 8192;
const REPLY_MAX: u64 = 64 * 1024;

/// Register image saved by the assembly entry stubs (lowest address first).
#[repr(C)]
pub struct Frame {
    fx: [u8; 512],
    r15: u64, r14: u64, r13: u64, r12: u64, r11: u64, r10: u64, r9: u64, r8: u64,
    rbp: u64, rdi: u64, rsi: u64, rdx: u64, rcx: u64, rbx: u64, rax: u64,
    rip: u64, cs: u64, rflags: u64, rsp: u64, ss: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum State { Ready, Sleeping(u64), MsgWait(u64), Futex(u64), ChanWait(u64), WaitChild(u32), Input, Call, Driver, Grow, Dead }

struct Task {
    pid: u32, uid: u32, name: [u8; 16], user: [u8; 16],
    /// Real and saved user ids, with their account names (ABI 1.9). `uid` and `user` are the effective ones,
    /// which every rights check uses.
    ruid: u32, suid: u32, ruser: [u8; 16], suser: [u8; 16],
    state: State, rsp: u64, cr3: u64, kstack_top: u64,
    kstack: Option<Box<[u8]>>,
    /// The address space it runs in: a process owns it, its threads name the same one (`thread` is set for them).
    space: Option<SpaceId>, thread: bool,
    out: [u8; OUT], head: usize, tail: usize,
    ticks: u64, started: u64, code: i64, fault: (u64, u64, u64),
    /// User stack pointer and flags at a fault, and the program image: load bias and its executable span.
    fault_ctx: (u64, u64), image: (u64, u64, u64),
    /// General registers at the fault, for the crash report (see `FAULT_REGS`).
    fault_regs: [u64; 15],
    /// CPU it is running on now, CPU it may run on (NONE = any user CPU), last CPU.
    on: u8, pin: u8, last: u8, idle: bool,
    /// Blocking request: (ptr, len, reply ptr, reply cap) and whether the kernel took it.
    req: (u64, u64, u64, u64), taken: bool, died: u64,
    /// Permissions the app's signed manifest declares (0 for built-in programs).
    declared: u16,
    /// Anonymous pages this task has grown (`SYS_MEM_GROW`) and its message queue.
    /// Parent pid (0 none, MAX collected), thread group leader pid, scheduling class, ticks waited, CPU limit in ticks (0 none), FS base, kind of setup request, anonymous region offset.
    /// Nice value (-20..=19) and weighted run time, which orders tasks of one class.
    nice: i8, vrun: u64,
    /// Class inherited from threads waiting on priority-inheritance locks this task owns (0 none).
    boost: u8,
    /// Started from an app package (its declared permissions apply), or started by such a process: a child or an
    /// `exec` of an app runs on its behalf, with at most its permissions (roadmap §7.3, inheritance).
    app: bool,
    /// The app a task runs on behalf of: its grants, policy and data folders are looked up under this name (the
    /// program's own name for an app package; the parent's app for its children). Zero when `app` is false.
    appname: [u8; 16],
    parent: u32, group: u32, prio: u8, wait: u32, cpu_limit: u64, tls: u64, svc: u8, hbase: u64,
    /// Pages of heap and mappings together the process may hold (`limit` `LIMIT_MEMORY`; 0: no limit of its own).
    mem_limit: u64,
    /// Fifth and sixth setup arguments, tick of the first page fault that found no free frame, and whether the last fault hit a guard page.
    req2: (u64, u64), nowait: u64, guard: bool, pagein: u64, pwait: (u64, u64, u64),
    heap: u64, mbox: [[u8; sysabi::MSG_MAX + 4]; sysabi::MSG_DEPTH], mlen: [u8; sysabi::MSG_DEPTH], mhead: u8, mcount: u8,
    /// Wants an `exit <pid>` message when a child ends (`WNOTIFY`); its parent has been told it ended.
    notify_exit: bool, exit_told: bool,
    /// A stop or continue the parent has not collected with `wait` (the signal, 0 none); set on the group leader.
    stop_note: u8,
    /// A `nudge` arrived while the task was awake: its next `sleep` returns at once (no lost wake-up).
    nudged: bool,
    /// A server the kernel started (driver, netd, fsd, mediad, a system daemon): its wake-ups preempt ordinary
    /// work, and it may ring the kernel's doorbell. When it was last made ready by a message or a nudge (TSC).
    service: bool, woke_tsc: u64,
    /// A server someone is waiting on to see something (the desktop): it also preempts its own class.
    interactive: bool,
    /// Signals (on the process leader): pending bits, handlers (0 default, 1 ignore, else an address), the
    /// trampoline the kernel enters, and whether a handler is running. Process group and session ids.
    sig_pending: u32, sig_handlers: [u64; 32], sig_tramp: u64, in_handler: bool, pgid: u32, sid: u32,
    /// Blocked signals (on the process leader) and whether this thread is stopped (SIGSTOP, SIGTSTP).
    sig_mask: u32, stopped: bool,
    /// The argument and environment block it was started with (`SPAWN_ARGS`, `args`).
    args: Vec<u8>,
    /// `chan_wait` (ABI 1.6): the channels and whether the message queue are watched, the deadline kept across
    /// restarts of the call, and whether this process's handles were closed when it ended.
    cwait: [u32; sysabi::WAIT_MAX], cmail: bool, cuntil: u64, hclosed: bool,
    /// System-call filter (ABI 1.7): the groups of calls still allowed, and whether a refused call ends the process.
    allow: u32, strict: bool,
    /// Path limits (ABI 1.8), shared by the process's threads; None until the process names its first path.
    veil: Option<alloc::sync::Arc<apppkg::Veil>>,
    /// When the pending `call` was made (ticks), for the IO scheduler.
    call_at: u64,
}

/// What a signal frame on the user stack holds: the whole saved frame.
const _: () = assert!(core::mem::size_of::<Frame>() as u64 == sysabi::SIGFRAME_BYTES);
/// Flags a program may set through `sigreturn` (carry, parity, adjust, zero, sign, direction, overflow).
const USER_RFLAGS: u64 = 0xCD5;

struct Sched {
    tasks: [Option<Task>; MAX], spaces: Spaces, cur: [usize; MAXCPU], idle: [usize; MAXCPU],
    next_pid: u32, switches: u64, trace: [(u64, u8, u32, u32); SWITCH_TRACE], trace_at: usize, busy: [u64; MAXCPU], quiet: [u64; MAXCPU],
    /// Busy percentage per CPU over the last full second (100 ticks).
    load: [u8; MAXCPU],
    load_ready: [bool; MAXCPU],
    /// Ticks real-time tasks ran in the current one-second window, and the weighted run time floor, per CPU.
    /// Real-time credit per CPU in hundredths of a tick: every tick adds `RT_SHARE`, a real-time tick costs 100,
    /// capped at 100 and floored at 0. Real-time tasks run first only while it is above 0, so over any stretch
    /// they get at most about 95% of the CPU (19 ticks in 20), wherever a second starts.
    rt_credit: [i64; MAXCPU], vclock: [u64; MAXCPU],
    /// The tick in which each CPU last aged its waiting tasks (once per tick, however often it switches).
    aged: [u64; MAXCPU],
    /// Earliest timeout of a sleeping or waiting task (the per-tick scan only runs once it has passed), and
    /// whether some task waits for a child.
    next_wake: u64, child_wait: bool,
    /// Accounts with a CPU weight other than the default (`cpu_shares`): (uid, weight), uid `u32::MAX` unused.
    shares: [(u32, u32); 16],
    /// Accounts whose session is parked in the background (fast user switching): their programs get
    /// 1/`PARKED_SHARE_DIV` of their CPU weight. `u32::MAX`: unused.
    parked: [u32; 4],
    /// Children that ended and were cleared away before their parent collected them: (parent, pid, code). A
    /// `wait` still finds them, as long as the parent lives.
    exits: Vec<(u32, u32, i64)>,
}
static SCHED: crate::klock::Mutex<Sched> = crate::klock::sched(Sched {
    tasks: [const { None }; MAX], spaces: Spaces::new(), cur: [0; MAXCPU], idle: [usize::MAX; MAXCPU],
    next_pid: 2, switches: 0, trace: [(0, 0, 0, 0); SWITCH_TRACE], trace_at: 0, busy: [0; MAXCPU], quiet: [0; MAXCPU], load: [0; MAXCPU], load_ready: [false; MAXCPU],
    rt_credit: [100; MAXCPU], vclock: [0; MAXCPU], aged: [u64::MAX; MAXCPU],
    next_wake: 0, child_wait: false,
    shares: [(u32::MAX, 0); 16],
    parked: [u32::MAX; 4],
    exits: Vec::new(),
});
/// Exit records kept per parent at most; a parent that never collects loses the oldest first.
const EXITS_PER_PARENT: usize = 128;

fn keep_exit(s: &mut Sched, r: (u32, u32, i64)) {
    if s.exits.iter().filter(|e| e.0 == r.0).count() >= EXITS_PER_PARENT {
        if let Some(i) = s.exits.iter().position(|e| e.0 == r.0) { s.exits.remove(i); }
    }
    s.exits.push(r);
}
pub static SCHED_PASSES: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
pub static TIMER_SCANS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
/// Set when a task was made ready; the next scheduler pass sends idle application processors a reschedule interrupt.
static KICK: AtomicBool = AtomicBool::new(false);
static PARKING: AtomicBool = AtomicBool::new(false);
/// The kernel's doorbell: a server rang it (`msg_send` to pid 0) since the kernel last looked.
static BELL: AtomicBool = AtomicBool::new(false);
/// Per CPU: a ready server outranks the running task, so the next reschedule interrupt switches.
static PREEMPT_ASK: [AtomicBool; MAXCPU] = [const { AtomicBool::new(false) }; MAXCPU];
pub static BELLS: AtomicU64 = AtomicU64::new(0);
/// Reschedule interrupts sent to a busy CPU because a woken server outranked what ran there.
pub static PREEMPTS: AtomicU64 = AtomicU64::new(0);
/// Wake-to-run latency of servers woken by a message or a nudge: count, sum and worst (TSC cycles).
pub static WAKES: AtomicU64 = AtomicU64::new(0);
static WAKE_SUM: AtomicU64 = AtomicU64::new(0);
static WAKE_MAX: AtomicU64 = AtomicU64::new(0);
/// (tick, TSC) when the scheduler first ran, to turn TSC cycles into microseconds.
static TSC_REF: (AtomicU64, AtomicU64) = (AtomicU64::new(0), AtomicU64::new(0));

fn rdtsc() -> u64 { unsafe { core::arch::x86_64::_rdtsc() } }
/// TSC cycles per microsecond, measured against the timer since boot (0 until a second has passed).
pub fn tsc_per_us() -> u64 {
    let (t0, c0) = (TSC_REF.0.load(Ordering::Relaxed), TSC_REF.1.load(Ordering::Relaxed));
    let t = TICKS.load(Ordering::Relaxed);
    if c0 == 0 || t < t0 + 100 { return 0; }
    rdtsc().saturating_sub(c0) / ((t - t0) * 10_000)
}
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
/// For the panic report: the task this CPU was running (pid and name), without waiting for the scheduler lock.
/// None if the lock is held (often by the panicking code itself) or the CPU was idle in the kernel.
pub fn panic_context(cpu: usize) -> Option<(u32, [u8; 16])> {
    let s = SCHED.try_lock()?;
    let t = s.tasks.get(*s.cur.get(cpu)?)?.as_ref()?;
    (!t.idle).then_some((t.pid, t.name))
}
/// Why a process stopped, when it did not end on its own: a fault, out of memory, or a panic (exit code 101,
/// what `aurora_userland`'s panic handler exits with). None for an ordinary exit, an ended-by-request one, or
/// a process still running. Asked while the process is dead but not yet collected, and for a while after
/// (`RECENT_CRASHES`).
pub fn crash_reason(pid: u32) -> Option<String> {
    let live = without_interrupts(|| {
        let mut lock = SCHED.lock(); let s = &mut *lock;
        find(&mut s.tasks, pid).map(|t| if t.state == State::Dead { why_stopped(t.code, t.fault.0) } else { None })
    });
    match live {
        Some(r) => r,
        None => without_interrupts(|| RECENT_CRASHES.lock().iter().find(|c| c.0 == pid).map(|c| c.1.clone())),
    }
}
fn why_stopped(code: i64, fault: u64) -> Option<String> {
    if fault != 0 {
        let what = match fault { 14 => "a page fault", 13 => "a general protection fault", 6 => "an invalid instruction", FAULT_DIVIDE => "a divide error", FAULT_CFI => "a control-flow integrity violation", _ => "a fault" };
        return Some(String::from(what));
    }
    match code { c if c == sysabi::EXIT_OOM => Some(String::from("the system ran out of memory")), 101 => Some(String::from("the program panicked")), _ => None }
}
/// Crashed processes already collected: (pid, why), the newest last.
static RECENT_CRASHES: crate::klock::Mutex<Vec<(u32, String)>> = crate::klock::Mutex::new(Vec::new());
/// The name of task `pid`, if it is alive.
pub fn name_of(pid: u32) -> Option<String> {
    without_interrupts(|| { let mut lock = SCHED.lock(); let s = &mut *lock; find(&mut s.tasks, pid).map(|t| text(&t.name)) })
}
/// The live service `name` that initd started (system account, child of initd), if there is one.
pub fn init_service(name: &str) -> Option<u32> {
    without_interrupts(|| {
        let s = SCHED.lock();
        let init = init_pid();
        s.tasks.iter().flatten().find(|t| init != 0 && t.parent == init && t.uid == SERVICE_UID && t.state != State::Dead && !t.idle && name_is(&t.name, name)).map(|t| t.pid)
    })
}
/// The live daemon `name` that initd started under any account (powerd runs under its own), if there is one.
pub fn init_child(name: &str) -> Option<u32> {
    without_interrupts(|| {
        let s = SCHED.lock();
        let init = init_pid();
        s.tasks.iter().flatten().find(|t| init != 0 && t.parent == init && t.state != State::Dead && !t.idle && name_is(&t.name, name)).map(|t| t.pid)
    })
}
pub fn mark_service(pid: u32) {
    without_interrupts(|| { let mut lock = SCHED.lock(); let s = &mut *lock; if let Some(t) = find(&mut s.tasks, pid) { t.service = true; t.prio = t.prio.max(sysabi::PRIO_HIGH as u8); } })
}

/// Waits for the next interrupt unless a server rang the doorbell since the last look. For kernel code that
/// waits on a server: the server's answer ends the wait at once instead of at the next timer tick.
pub fn doze() {
    x86_64::instructions::interrupts::disable();
    if BELL.swap(false, Ordering::AcqRel) { x86_64::instructions::interrupts::enable(); serve_memory_quick(); return; }
    // CPU 0 is lent to any ready program while the kernel has nothing to do; the next tick or a doorbell gives it
    // back (`KDOZE` is cleared there and the kernel task outranks everything again).
    if smp::online() > 1 && smp::cpu() == 0 && !PARKING.load(Ordering::Relaxed) {
        crate::klock::check_none_held("doze");
        KDOZE.store(true, Ordering::Release);
        if ready_for_cpu0() { smp::resched_bsp(); }
    }
    // `sti; hlt` with nothing in between: a doorbell interrupt that arrives now still ends the halt.
    x86_64::instructions::interrupts::enable_and_hlt();
    crate::watchdog::dozed();
    KDOZE.store(false, Ordering::Release);
    // A doorbell (a program waiting on a memory call): serve what needs no file or new process now, not after
    // the rest of the kernel loop's pass (`perfbase` mmap: 5.5 ms a map and unmap before).
    if BELL.swap(false, Ordering::AcqRel) { serve_memory_quick(); }
}
/// Set while the kernel task dozes on CPU 0: user programs may run there meanwhile.
static KDOZE: AtomicBool = AtomicBool::new(false);
/// CPU 0 handed to programs while the kernel dozed (ticks), for `mem_stat`-style reports.
pub static CPU0_LENT_TICKS: AtomicU64 = AtomicU64::new(0);
/// Timer ticks a CPU took while the scheduler lock was busy (another CPU held it): charged with its next tick,
/// so a program's CPU time, its CPU limit and its fair share do not depend on lock contention. Before, those
/// ticks were lost: two spinners on a 2-CPU guest were charged under half the time they ran (`schedbench`).
static MISSED: [AtomicU64; MAXCPU] = [const { AtomicU64::new(0) }; MAXCPU];
/// Whether a program could use CPU 0 now (called with interrupts off, on CPU 0).
fn ready_for_cpu0() -> bool {
    let Some(s) = SCHED.try_lock() else { return false };
    s.tasks.iter().enumerate().any(|(i, t)| i != 0 && t.as_ref().is_some_and(|t| t.pid != 0 && eligible(t, 0, true)))
}
/// The kernel wants CPU 0 back (a doorbell or its tick).
fn kernel_wants_cpu0() { KDOZE.store(false, Ordering::Release); }
/// A request the kernel task serves (memory, spawn, file): rings its doorbell so the request is served now, not
/// at the next timer tick. The caller blocks until then, so a program cannot ring it faster than it is served.
/// Measured by `perfbase` (mmap and unmap of 1 MiB: 20 ms, two ticks, before this).
fn ask_kernel() {
    BELL.store(true, Ordering::Release);
    kernel_wants_cpu0();
    smp::wake_bsp();
}
/// Account of the service manager and the services it starts ("system").
pub const SERVICE_UID: u32 = 901;
/// Pid of the running service manager (initd), 0 when none. Nobody may end it.
static INIT_PID: AtomicU32 = AtomicU32::new(0);
/// Whether pid 1 was handed out (it is only ever given to initd, once).
static PID1_TAKEN: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
pub fn set_init(pid: u32) { INIT_PID.store(pid, Ordering::Relaxed); }
pub fn init_pid() -> u32 { INIT_PID.load(Ordering::Relaxed) }
fn is_init(pid: u32) -> bool { pid != 0 && pid == init_pid() }
/// Daemons that own a kernel port (a domain the kernel serves through them). Only initd may start them, by
/// name: it decides when they run and restarts them by its unit policy; the kernel gives each its account,
/// sandbox and control block and refuses everyone else (docs/DAEMONS.md).
pub const INIT_PORTS: &[&str] = &["powerd", "netd", "acpid", "speechd", "printd"];
/// Whether initd supervises the port daemons in this image (false where no initd runs: then the kernel starts
/// them itself, as before).
static INIT_MANAGED: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
pub fn set_init_managed(on: bool) { INIT_MANAGED.store(on, Ordering::Relaxed); }
pub fn init_managed() -> bool { INIT_MANAGED.load(Ordering::Relaxed) }
static PARKED: AtomicUsize = AtomicUsize::new(0);

/// Names an address space in the scheduler's table. A number, not a pointer: once the space is gone (its process
/// ended, or `exec` replaced it) every lookup with an old name gives None, even if the slot is used again.
#[derive(Clone, Copy, PartialEq, Eq)]
struct SpaceId { slot: u8, gen: u32 }

/// Every process's address space. Reached only through the scheduler's guard, so a `Space` can be used only while
/// SCHED is held, and the compiler checks it (docs/KERNEL-INVARIANTS.md §3, invariant S-1).
struct Spaces { slots: [Option<Space>; MAX], gens: [u32; MAX] }
const _: () = assert!(MAX <= u8::MAX as usize);

impl Spaces {
    const fn new() -> Self { Spaces { slots: [const { None }; MAX], gens: [0; MAX] } }
    /// Takes ownership of `sp`; None (and `sp` is freed) if the table is full, which it cannot be while each space
    /// belongs to one of at most `MAX` tasks.
    fn add(&mut self, sp: Space) -> Option<SpaceId> {
        let i = self.slots.iter().position(|s| s.is_none())?;
        self.gens[i] = self.gens[i].wrapping_add(1);
        self.slots[i] = Some(sp);
        Some(SpaceId { slot: i as u8, gen: self.gens[i] })
    }
    fn valid(&self, id: SpaceId) -> bool { self.gens[id.slot as usize] == id.gen }
    fn get(&self, id: SpaceId) -> Option<&Space> { if self.valid(id) { self.slots[id.slot as usize].as_ref() } else { None } }
    fn get_mut(&mut self, id: SpaceId) -> Option<&mut Space> { if self.valid(id) { self.slots[id.slot as usize].as_mut() } else { None } }
    /// Moves a space out, for its owner to free or park once the lock is let go.
    fn take(&mut self, id: SpaceId) -> Option<Space> { if self.valid(id) { self.slots[id.slot as usize].take() } else { None } }
}

impl Task {
    /// The address space this task runs in: its own, or its process's for a thread.
    fn sp<'a>(&self, all: &'a Spaces) -> Option<&'a Space> { all.get(self.space?) }
    fn sp_mut<'a>(&self, all: &'a mut Spaces) -> Option<&'a mut Space> { all.get_mut(self.space?) }
    /// The address space it owns: None for a thread, so sums over all tasks count each space once.
    fn own<'a>(&self, all: &'a Spaces) -> Option<&'a Space> { if self.thread { None } else { self.sp(all) } }
    fn own_mut<'a>(&self, all: &'a mut Spaces) -> Option<&'a mut Space> { if self.thread { None } else { self.sp_mut(all) } }
}

fn fixed(s: &str) -> [u8; 16] { let mut b = [0u8; 16]; for (i, c) in s.bytes().take(16).enumerate() { b[i] = c; } b }
/// A task name equals `n` (no allocation).
fn name_is(b: &[u8; 16], n: &str) -> bool { b[..b.iter().position(|&c| c == 0).unwrap_or(16)] == *n.as_bytes() }
fn text(b: &[u8; 16]) -> String { String::from_utf8_lossy(&b[..b.iter().position(|&c| c == 0).unwrap_or(16)]).into_owned() }

fn blank(pid: u32, uid: u32, name: &str, user: &str) -> Task {
    Task { pid, uid, name: fixed(name), user: fixed(user), ruid: uid, suid: uid, ruser: fixed(user), suser: fixed(user), state: State::Ready, rsp: 0, cr3: paging::kernel_root(), kstack_top: 0,
        kstack: None, space: None, thread: false, out: [0; OUT], head: 0, tail: 0, ticks: 0, started: TICKS.load(Ordering::Relaxed), code: 0,
        fault: (0, 0, 0), fault_ctx: (0, 0), fault_regs: [0; 15], image: (0, 0, 0), on: NONE, pin: NONE, last: NONE, idle: false, req: (0, 0, 0, 0), taken: false, died: 0, declared: 0,
        nice: 0, vrun: 0, boost: 0, app: false, appname: [0; 16],
        parent: 0, group: pid, prio: 1, wait: 0, cpu_limit: 0, tls: 0, svc: 0, hbase: 0, mem_limit: 0, req2: (0, 0), nowait: 0, guard: false, pagein: 0, pwait: (0, 0, 0),
        heap: 0, mbox: [[0; sysabi::MSG_MAX + 4]; sysabi::MSG_DEPTH], mlen: [0; sysabi::MSG_DEPTH], mhead: 0, mcount: 0,
        notify_exit: false, exit_told: false, stop_note: 0, nudged: false, service: false, woke_tsc: 0, interactive: false,
        sig_pending: 0, sig_handlers: [0; 32], sig_tramp: 0, in_handler: false, pgid: pid, sid: pid,
        sig_mask: 0, stopped: false, args: Vec::new(),
        cwait: [0; sysabi::WAIT_MAX], cmail: false, cuntil: 0, hclosed: false, allow: sysabi::ALLOW_ALL, strict: false, veil: None, call_at: 0 }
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
}

// ---------------------------------------------------------------- entry stubs
core::arch::global_asm!(r#"
.global aurora_timer_entry
.global aurora_apic_timer_entry
.global aurora_resched_entry
.global aurora_syscall_entry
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
    mov rsp, rax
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
"#, timer = sym timer_rust, apic_timer = sym apic_timer_rust, resched = sym resched_rust, syscall = sym syscall_rust);

unsafe extern "C" {
    fn aurora_timer_entry();
    fn aurora_apic_timer_entry();
    fn aurora_resched_entry();
    fn aurora_syscall_entry();
}
pub fn timer_entry() -> u64 { aurora_timer_entry as usize as u64 }
pub fn apic_timer_entry() -> u64 { aurora_apic_timer_entry as usize as u64 }
pub fn resched_entry() -> u64 { aurora_resched_entry as usize as u64 }
pub fn syscall_entry() -> u64 { aurora_syscall_entry as usize as u64 }

/// The clock page (ABI 1.7): one frame, mapped read-only into every process, rewritten on each tick.
static TIME_FRAME: AtomicU64 = AtomicU64::new(0);
/// Lowest address of the clock page; each process gets it at a random page above this.
pub const TIME_BASE: u64 = paging::USER_BASE + 0x3C_0000_0000;

/// The clock page's frame, made and filled the first time a process needs it.
fn time_frame() -> Option<u64> {
    let f = TIME_FRAME.load(Ordering::Acquire);
    if f != 0 { return Some(f); }
    let new = paging::try_frame_pub()?;
    unsafe { core::ptr::write_bytes(new as *mut u8, 0, 4096); }
    match TIME_FRAME.compare_exchange(0, new, Ordering::AcqRel, Ordering::Acquire) {
        Ok(_) => { update_time_page(TICKS.load(Ordering::Relaxed)); Some(new) }
        Err(other) => { paging::free_frame(new); Some(other) }
    }
}

/// Rewrites the clock page under its sequence lock. Only the CPU 0 timer (and the first fill) write it.
fn update_time_page(ticks: u64) {
    use sysabi::timepage::*;
    let f = TIME_FRAME.load(Ordering::Acquire);
    if f == 0 { return; }
    let at = |o: usize| (f as usize + o) as *mut u64;
    let seq = unsafe { &*(at(OFF_SEQ) as *const AtomicU64) };
    let s0 = seq.load(Ordering::Relaxed);
    seq.store(s0 | 1, Ordering::Relaxed);
    core::sync::atomic::fence(Ordering::Release);
    unsafe {
        core::ptr::write_volatile((f as usize + OFF_MAGIC) as *mut u32, MAGIC);
        core::ptr::write_volatile((f as usize + OFF_VERSION) as *mut u32, VERSION);
        core::ptr::write_volatile(at(OFF_MS), ticks * 10);
        core::ptr::write_volatile(at(OFF_UNIX), BOOT_UNIX.load(Ordering::Relaxed) + ticks / 100);
        core::ptr::write_volatile(at(OFF_TICK_MS), 10);
    }
    core::sync::atomic::fence(Ordering::Release);
    seq.store((s0 | 1) + 1, Ordering::Release);
}

/// PIT tick on CPU 0: advances the clock and schedules CPU 0.
extern "sysv64" fn timer_rust(rsp: u64) -> u64 {
    crate::telemetry::wake();
    let ticks = TICKS.fetch_add(1, Ordering::Relaxed) + 1;
    crate::entropy::add(ticks);
    update_time_page(ticks);
    crate::arch::pic::eoi(0);
    // The watchdog looks at the interrupted code only when it is the kernel task's (ring 0, not dozing).
    let f = unsafe { &*(rsp as *const Frame) };
    crate::watchdog::check((f.cs & 3 == 0 && !KDOZE.load(Ordering::Relaxed)).then_some(f.rip), PARKING.load(Ordering::Relaxed));
    // Every tick the kernel gets CPU 0 back to run its loop; it lends it again when it dozes.
    kernel_wants_cpu0();
    tick(0, rsp)
}

/// Reschedule interrupt on an idle application processor: pick up the task that was just woken.
extern "sysv64" fn resched_rust(rsp: u64) -> u64 {
    smp::eoi();
    let cpu = smp::cpu();
    let Some(mut lock) = SCHED.try_lock() else { return rsp };
    let s = &mut *lock;
    // CPU 0 is only woken (the kernel's doorbell); an application processor looks for the best task, which may
    // be a woken server that outranks the one it was running.
    if PARKING.load(Ordering::Relaxed) { return rsp; }
    // On CPU 0 a lent server may take over (or give CPU 0 back once it is no longer lent).
    if cpu == 0 { return if LEND.load(Ordering::Relaxed) != 0 || s.cur[0] != 0 || KDOZE.load(Ordering::Relaxed) { switch(s, 0, rsp) } else { rsp }; }
    // A busy CPU switches only when `kick_idle` asked for it, so ordinary wake-ups keep nice shares intact.
    let asked = cpu < MAXCPU && PREEMPT_ASK[cpu].swap(false, Ordering::AcqRel);
    if s.cur[cpu] != s.idle[cpu] && !asked { return rsp; }
    switch(s, cpu, rsp)
}

/// LAPIC timer tick on an application processor.
extern "sysv64" fn apic_timer_rust(rsp: u64) -> u64 {
    smp::eoi();
    let cpu = smp::cpu();
    crate::watchdog::ap_tick(cpu);
    tick(cpu, rsp)
}

fn tick(cpu: usize, rsp: u64) -> u64 {
    if cpu == 0 && TSC_REF.1.load(Ordering::Relaxed) == 0 { TSC_REF.0.store(TICKS.load(Ordering::Relaxed), Ordering::Relaxed); TSC_REF.1.store(rdtsc(), Ordering::Relaxed); }
    let Some(mut lock) = SCHED.try_lock() else { MISSED[cpu].fetch_add(1, Ordering::Relaxed); return rsp };
    let s = &mut *lock;
    let n = 1 + MISSED[cpu].swap(0, Ordering::Relaxed);
    let c = s.cur[cpu];
    if cpu == 0 && c != 0 && s.tasks[c].as_ref().is_some_and(|t| t.pid != 0) { CPU0_LENT_TICKS.fetch_add(n, Ordering::Relaxed); }
    // Fair share between accounts: a user program's weighted run time grows with the number of busy programs of
    // its account and shrinks with the account's weight.
    let share = s.tasks[c].as_ref().filter(|t| !t.service && !t.idle && t.pid != 0).map(|t| {
        let busy = s.tasks.iter().flatten().filter(|o| o.uid == t.uid && o.state == State::Ready && !o.service && !o.idle && o.pid != 0).count().max(1) as u64;
        let w = s.shares.iter().find(|e| e.0 == t.uid).map_or(sysabi::SHARES_DEFAULT, |e| e.1 as u64);
        // A parked session keeps running, at a fraction of its share: the person at the screen comes first.
        let w = if s.parked.contains(&t.uid) { (w / PARKED_SHARE_DIV).max(1) } else { w };
        (busy, w)
    });
    let (idle, rt) = match s.tasks[c].as_mut() {
        Some(t) => {
            t.ticks += n;
            let step = vrun_step(t.nice) * n;
            t.vrun = t.vrun.saturating_add(share.map_or(step, |(busy, w)| step * busy * sysabi::SHARES_DEFAULT / w));
            let rt = class(t) as u64 == sysabi::PRIO_REALTIME;
            if t.cpu_limit != 0 && t.ticks >= t.cpu_limit && t.state != State::Dead && !t.idle && t.pid != 0 {
                t.state = State::Dead; t.code = sysabi::EXIT_CPU_LIMIT; t.died = TICKS.load(Ordering::Relaxed);
            }
            (t.idle, rt)
        }
        None => (true, false),
    };
    s.rt_credit[cpu] = (s.rt_credit[cpu] + sysabi::RT_SHARE as i64 - if rt { 100 } else { 0 }).clamp(0, 100);
    if idle { s.quiet[cpu] += 1 } else { s.busy[cpu] += 1 }
    // busy/quiet form a one-second window: publish it, then start the next one.
    if s.busy[cpu] + s.quiet[cpu] >= 100 {
        s.load[cpu] = (s.busy[cpu] * 100 / (s.busy[cpu] + s.quiet[cpu])) as u8;
        s.load_ready[cpu] = true;
        s.busy[cpu] = 0; s.quiet[cpu] = 0;
    }
    if cpu != 0 && PARKING.load(Ordering::Relaxed) {
        // Sleep is pending: hand the current task back and fall into the idle loop.
        let i = s.idle[cpu];
        return park_switch(s, cpu, rsp, i);
    }
    switch(s, cpu, rsp)
}

/// Thermal throttle: of every `THROTTLE_STEPS` ticks, this many are taken from applications (0: none). Set by
/// the kernel from `acpid`'s thermal policy; capped at `THROTTLE_MAX` so applications always make progress.
static THROTTLE: AtomicU32 = AtomicU32::new(0);
pub const THROTTLE_STEPS: u64 = 8;
pub const THROTTLE_MAX: u32 = 6;
pub fn set_throttle(level: u32) -> u32 { let l = level.min(THROTTLE_MAX); THROTTLE.store(l, Ordering::Relaxed); l }
pub fn throttle() -> u32 { THROTTLE.load(Ordering::Relaxed) }
/// Applications sit out the throttled ticks; system servers (drivers, file systems, power, desktop), real-time
/// and high-class tasks and the kernel do not, so a hot machine stays responsive and its I/O keeps going.
fn throttled_now(t: &Task) -> bool {
    let l = THROTTLE.load(Ordering::Relaxed);
    l != 0 && t.pid != 0 && !t.service && (class(t) as u64) <= sysabi::PRIO_NORMAL && TICKS.load(Ordering::Relaxed) % THROTTLE_STEPS < l as u64
}

fn eligible(t: &Task, cpu: usize, user_cpus: bool) -> bool {
    if t.state != State::Ready || t.idle || t.stopped || (t.on != NONE && t.on as usize != cpu) { return false; }
    if throttled_now(t) { return false; }
    if t.pin != NONE { return t.pin as usize == cpu; }
    if PARKING.load(Ordering::Relaxed) { return cpu == 0 && !user_cpus; }
    // User programs go to the application processors when there are any; CPU 0 is lent to the interactive
    // server the kernel is waiting for (it would only doze otherwise).
    // While the kernel dozes, any program may use CPU 0 too.
    !user_cpus || cpu != 0 || KDOZE.load(Ordering::Relaxed) || (t.interactive && t.pid != 0 && t.pid == LEND.load(Ordering::Relaxed))
}
/// The interactive server CPU 0 is lent to while the kernel waits for it (0: none).
static LEND: AtomicU32 = AtomicU32::new(0);
/// Lends CPU 0 to `pid` (an interactive server) until [`unlend`]: the kernel is about to wait for it.
pub fn lend(pid: u32) {
    crate::klock::check_none_held("lend");
    LEND.store(pid, Ordering::Release);
    if smp::online() > 1 { smp::resched_bsp(); }
}
pub fn unlend() { LEND.store(0, Ordering::Release); }

fn park_switch(s: &mut Sched, cpu: usize, rsp: u64, next: usize) -> u64 {
    let cur = s.cur[cpu];
    if let Some(t) = s.tasks[cur].as_mut() { t.rsp = rsp; t.on = NONE; }
    run(s, cpu, next)
}

/// Saves `rsp` for the task on `cpu` and picks the next runnable one.
fn switch(s: &mut Sched, cpu: usize, rsp: u64) -> u64 {
    let now = TICKS.load(Ordering::Relaxed);
    let cur = s.cur[cpu];
    if let Some(t) = s.tasks[cur].as_mut() { t.rsp = rsp; t.on = NONE; }
    SCHED_PASSES.fetch_add(1, Ordering::Relaxed);
    deliver_parked(s);
    // A task that just blocked registers its timeout; tasks only ever block through here.
    match s.tasks[cur].as_ref().map(|t| t.state) {
        Some(State::Sleeping(u) | State::MsgWait(u) | State::Futex(u) | State::ChanWait(u)) => s.next_wake = s.next_wake.min(u),
        Some(State::WaitChild(_)) => s.child_wait = true,
        _ => {}
    }
    if now >= s.next_wake {
        TIMER_SCANS.fetch_add(1, Ordering::Relaxed);
        let mut next = u64::MAX;
        for t in s.tasks.iter_mut().flatten() {
            if let State::Sleeping(until) = t.state { if now >= until { t.state = State::Ready; KICK.store(true, Ordering::Relaxed); } }
            if let State::MsgWait(until) | State::Futex(until) | State::ChanWait(until) = t.state {
                if now >= until { unsafe { (*(t.rsp as *mut Frame)).rax = Errno::Again.ret(); } t.state = State::Ready; t.cuntil = 0; KICK.store(true, Ordering::Relaxed); }
            }
            if let State::Sleeping(u) | State::MsgWait(u) | State::Futex(u) | State::ChanWait(u) = t.state { next = next.min(u); }
        }
        s.next_wake = next;
        if PI_ACTIVE.load(Ordering::Relaxed) { pi_boost(s); }
    }
    if s.child_wait { wake_waiters(s); }
    let user_cpus = smp::online() > 1;
    // Real-time first (until it has used its share of this second), then the highest class; a task that keeps
    // waiting gains ground, so no class starves. Within a score, the least weighted run time goes first (nice).
    let rt_ok = s.rt_credit[cpu] > 0;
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

/// Weighted run time added per tick: nice 0 adds 1024, each step of nice changes the share by about a quarter.
const NICE_WEIGHT: [u32; 40] = [
    88761, 71755, 56483, 46273, 36291, 29154, 23254, 18705, 14949, 11916,
    9548, 7620, 6100, 4904, 3906, 3121, 2501, 1991, 1586, 1277,
    1024, 820, 655, 526, 423, 335, 272, 215, 172, 137,
    110, 87, 70, 56, 45, 36, 29, 23, 18, 15,
];
const VRUN_SLACK: u64 = 4 * 1024;
fn vrun_step(nice: i8) -> u64 { (1024u64 * 1024) / NICE_WEIGHT[(nice as i32 + 20).clamp(0, 39) as usize] as u64 }

/// Scheduling score: real-time tasks above all others while they have share left; throttled real-time tasks
/// only run when nothing else wants the CPU.
/// A task's scheduling class with what it inherits through priority-inheritance locks.
fn class(t: &Task) -> u8 { t.prio.max(t.boost) }
fn score(t: &Task, rt_ok: bool) -> i64 {
    // The kernel task on CPU 0: first whenever it is awake, last while it dozes or waits for a lent server.
    if t.pid == 0 && !t.idle {
        return if KDOZE.load(Ordering::Relaxed) || LEND.load(Ordering::Relaxed) != 0 { i64::MIN + 1 } else { i64::MAX };
    }
    if class(t) as u64 == sysabi::PRIO_REALTIME { return if rt_ok { (1 << 40) + t.wait as i64 } else { -1 }; }
    // An interactive server (the desktop) is half a class up: a busy server of its class does not take turns with
    // it. It blocks again within milliseconds, so the other does not starve.
    class(t) as i64 * 16 + (t.wait / 8) as i64 + if t.interactive { 8 } else { 0 }
}

/// Set while a thread waits on a priority-inheritance lock; the timer pass then keeps the owners' boosts current.
static PI_ACTIVE: AtomicBool = AtomicBool::new(false);
/// Recomputes inherited classes: each owner of a priority-inheritance lock runs at least at the class of its
/// waiters, through chains of up to 8 owners. A waiter that timed out or was interrupted no longer counts.
fn pi_boost(s: &mut Sched) {
    for t in s.tasks.iter_mut().flatten() { t.boost = 0; }
    let mut any = false;
    for _ in 0..8 {
        let mut changed = false;
        let edges: Vec<(u32, u64, u8)> = s.tasks.iter().flatten()
            .filter(|t| matches!(t.state, State::Futex(_)) && t.req.1 == 1).map(|t| (t.req.2 as u32, t.cr3, class(t))).collect();
        any |= !edges.is_empty();
        for (owner, cr3, c) in edges {
            if let Some(o) = s.tasks.iter_mut().flatten().find(|t| t.pid == owner && t.cr3 == cr3) {
                if class(o) < c { o.boost = c; changed = true; }
            }
        }
        if !changed { break; }
    }
    if !any { PI_ACTIVE.store(false, Ordering::Relaxed); }
}
/// Wakes the threads waiting on a priority-inheritance lock owned by `pid`, which has ended: they try again.
fn pi_owner_gone(s: &mut Sched, pid: u32) {
    for t in s.tasks.iter_mut().flatten() {
        if matches!(t.state, State::Futex(_)) && t.req.1 == 1 && t.req.2 == pid as u64 && t.on == NONE {
            unsafe { (*(t.rsp as *mut Frame)).rax = 1; }
            t.state = State::Ready; t.cuntil = 0; woke();
        }
    }
}
/// Sends a reschedule interrupt to each other application processor that sits idle while a ready task could run
/// there. `cpu` is about to run `next`.
fn kick_idle(s: &Sched, cpu: usize, next: usize) {
    if PARKING.load(Ordering::Relaxed) { return; }
    let user_cpus = smp::online() > 1;
    let mut kicked = 0usize;
    for c in 1..smp::online().min(MAXCPU) {
        if c == cpu || s.idle[c] == usize::MAX { continue; }
        if s.cur[c] == s.idle[c] {
            if s.tasks.iter().enumerate().any(|(i, t)| i != next && t.as_ref().is_some_and(|t| eligible(t, c, user_cpus))) { smp::resched(c); kicked += 1; }
            continue;
        }
        // A busy CPU is interrupted when a ready server is a whole class above the task it runs.
        let Some((running, run_prio, run_ia)) = s.tasks[s.cur[c]].as_ref().map(|t| (score(t, s.rt_credit[c] > 0), class(t), t.interactive)) else { continue };
        let ready = || s.tasks.iter().enumerate().filter(|(i, _)| *i != next).filter_map(|(_, t)| t.as_ref()).filter(|t| t.service && eligible(t, c, user_cpus));
        let best = ready().map(|t| score(t, s.rt_credit[c] > 0)).max();
        // The desktop does not wait behind a busy server of its own class (a decoder, say), only behind real time.
        let urgent = !run_ia && run_prio as u64 != sysabi::PRIO_REALTIME && ready().any(|t| t.interactive && class(t) >= run_prio);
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
fn woke() { KICK.store(true, Ordering::Relaxed); }

/// Wakes tasks blocked in `wait` whose child has ended.
fn wake_waiters(s: &mut Sched) {
    let mut waiting = false;
    for i in 0..MAX {
        let Some(State::WaitChild(target)) = s.tasks[i].as_ref().map(|t| t.state) else { continue };
        let me = s.tasks[i].as_ref().unwrap().pid;
        let req = s.tasks[i].as_ref().unwrap().req;
        if let Some(r) = collect_child(s, me, target, req.0, req.1) {
            let t = s.tasks[i].as_mut().unwrap();
            unsafe { (*(t.rsp as *mut Frame)).rax = r; }
            t.state = State::Ready;
            woke();
        } else { waiting = true; }
    }
    s.child_wait = waiting;
}

/// Collects one finished child of `me` (`target` 0 = any): writes its exit code to `status` and returns its pid,
/// `Srch` if `me` has no such child, or `None` if a child exists but is still running.
fn collect_child(s: &mut Sched, me: u32, target: u32, status: u64, flags: u64) -> Option<u64> {
    let mut any = false;
    let mut done = None;
    let mut change = None;
    for (i, c) in s.tasks.iter().enumerate() {
        let Some(c) = c else { continue };
        if c.idle || c.parent != me || me == 0 || (target != 0 && c.pid != target) { continue; }
        any = true;
        // Counted as ended once its handles are closed too, so the parent then sees every end it held as closed.
        if c.state == State::Dead && (c.thread || c.hclosed) && done.is_none() { done = Some(i); }
        let n = c.stop_note as u64;
        let wanted = (n == sysabi::SIGCONT && flags & sysabi::WCONTINUED != 0) || ((n == sysabi::SIGSTOP || n == sysabi::SIGTSTP) && flags & sysabi::WUNTRACED != 0);
        if c.state != State::Dead && !c.thread && wanted && change.is_none() { change = Some(i); }
    }
    // Children already cleared away, whose exit records wait for this parent.
    let record = if me == 0 { None } else { s.exits.iter().position(|e| e.0 == me && (target == 0 || e.1 == target)) };
    if record.is_some() { any = true; }
    if !any { return Some(Errno::Srch.ret()); }
    if done.is_none() {
        if let Some(k) = record {
            let (_, pid, code) = s.exits.remove(k);
            write_status(s, me, status, code);
            return Some(pid as u64);
        }
        if let Some(i) = change {
            let c = s.tasks[i].as_mut().unwrap();
            let (pid, sig) = (c.pid, core::mem::take(&mut c.stop_note) as i64);
            write_status(s, me, status, sig);
            return Some(pid as u64 | if sig as u64 == sysabi::SIGCONT { sysabi::WAIT_CONTINUED } else { sysabi::WAIT_STOPPED });
        }
    }
    let i = done?;
    let (pid, code) = { let c = s.tasks[i].as_ref().unwrap(); (c.pid, c.code) };
    let told = { let c = s.tasks[i].as_mut().unwrap(); c.parent = u32::MAX; core::mem::replace(&mut c.exit_told, true) };
    // A parent that reaps the child before collect() runs still gets its SIGCHLD.
    if !told {
        if let Some(p) = s.tasks.iter_mut().flatten().find(|t| t.pid == me) {
            if p.sig_handlers[sysabi::SIGCHLD as usize] > sysabi::SIG_IGN { p.sig_pending |= 1 << sysabi::SIGCHLD; }
        }
    }
    write_status(s, me, status, code);
    Some(pid as u64)
}
/// Writes a `wait` status to the waiting process's buffer (none when `status` is 0).
fn write_status(s: &mut Sched, me: u32, status: u64, code: i64) {
    if status == 0 { return; }
    let owner = s.tasks.iter_mut().flatten().find(|t| t.pid == me).and_then(|t| t.sp_mut(&mut s.spaces));
    if let Some(sp) = owner {
        if !sp.user_buffer(status, 8, true) { return; }
        for (k, b) in code.to_le_bytes().iter().enumerate() {
            if let Some(a) = sp.translate_w(status + k as u64) { unsafe { *(a as *mut u8) = *b; } }
        }
    }
}

/// How many context switches the scheduler trace keeps.
const SWITCH_TRACE: usize = 64;

fn run(s: &mut Sched, cpu: usize, next: usize) -> u64 {
    let prev = s.cur[cpu];
    let pid_at = |s: &Sched, i: usize| s.tasks.get(i).and_then(|t| t.as_ref()).map(|t| t.pid).unwrap_or(0);
    let (from, to) = (pid_at(s, prev), pid_at(s, next));
    let t = s.tasks[next].as_mut().unwrap();
    t.on = cpu as u8;
    t.last = cpu as u8;
    if t.kstack_top != 0 { gdt::set_rsp0(cpu, t.kstack_top); }
    let (cr3, nrsp) = (t.cr3, t.rsp);
    if x86_64::registers::control::Cr3::read_raw().0.start_address().as_u64() != cr3 {
        unsafe { core::arch::asm!("mov cr3, {}", in(reg) cr3, options(nostack)) };
    }
    unsafe { x86_64::registers::model_specific::FsBase::write(x86_64::VirtAddr::new(t.tls)); }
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
        deliver(s, next, unsafe { &mut *(nrsp as *mut Frame) });
    }
    nrsp
}

/// Posts signal `sig` to the process whose leader is at index `i`: the default action ends it (code -sig),
/// an ignored one is dropped, a handled one is marked pending and interrupts a blocking wait.
fn post_signal(s: &mut Sched, i: usize, sig: u64) {
    let now = TICKS.load(Ordering::Relaxed);
    let group = s.tasks[i].as_ref().unwrap().group;
    // CONT continues at once, blocked or not; STOP cannot be caught, ignored or blocked.
    if sig == sysabi::SIGCONT { set_stopped(s, group, false, sig); }
    if sig == sysabi::SIGSTOP { set_stopped(s, group, true, sig); return; }
    let t = s.tasks[i].as_mut().unwrap();
    let h = t.sig_handlers[sig as usize];
    let bit = 1u32 << sig;
    // A blocked signal waits, default action and all, until it is unblocked (`sigmask`).
    if sig != sysabi::SIGKILL && t.sig_mask & bit != 0 { t.sig_pending |= bit; return; }
    if sig == sysabi::SIGTSTP && h == sysabi::SIG_DFL { set_stopped(s, group, true, sig); return; }
    if sig == sysabi::SIGKILL || (h == sysabi::SIG_DFL && sig != sysabi::SIGCHLD && sig != sysabi::SIGCONT) {
        t.state = State::Dead;
        t.code = -(sig as i64);
        t.died = now;
        let (g, own, code) = (t.group, !t.thread, t.code);
        if own { end_group(s, g, code); }
        return;
    }
    if h == sysabi::SIG_IGN || h == sysabi::SIG_DFL { return; }
    t.sig_pending |= bit;
    interrupt_wait(t);
}

/// Stops or continues every thread of the process `group`. A thread running on another CPU is asked to switch.
fn set_stopped(s: &mut Sched, group: u32, stop: bool, sig: u64) {
    let mut ask = [false; MAXCPU];
    let mut changed = false;
    for t in s.tasks.iter_mut().flatten() {
        if t.group != group || t.pid == 0 || t.idle || t.state == State::Dead || t.stopped == stop { continue; }
        t.stopped = stop;
        changed = true;
        if stop && t.on != NONE && (t.on as usize) < MAXCPU { ask[t.on as usize] = true; }
    }
    // The parent hears of it: `wait` with WUNTRACED or WCONTINUED reports it, and a CHLD handler runs.
    let parent = if changed { s.tasks.iter_mut().flatten().find(|t| t.pid == group && !t.thread).map(|l| { l.stop_note = sig as u8; l.parent }) } else { None };
    if let Some(p) = parent.filter(|p| *p != 0 && *p != u32::MAX).and_then(|p| s.tasks.iter_mut().flatten().find(|t| t.pid == p && t.state != State::Dead && !t.idle)) {
        if p.sig_handlers[sysabi::SIGCHLD as usize] > sysabi::SIG_IGN { p.sig_pending |= 1 << sysabi::SIGCHLD; interrupt_wait(p); }
    }
    let me = smp::cpu();
    for (c, a) in ask.iter().enumerate() {
        if *a && c != me && c != 0 { PREEMPT_ASK[c].store(true, Ordering::Release); smp::resched(c); }
    }
    if !stop { woke(); }
}

/// A process waiting in sleep, msg_recv, futex or wait returns `Intr` when a handled signal arrives.
fn interrupt_wait(t: &mut Task) {
    if let State::Sleeping(_) | State::MsgWait(_) | State::Futex(_) | State::ChanWait(_) | State::WaitChild(_) = t.state {
        unsafe { (*(t.rsp as *mut Frame)).rax = Errno::Intr.ret(); }
        t.state = State::Ready; t.cuntil = 0; woke();
    }
}

/// If the process at `i` has a pending handled signal and is not already in a handler, saves its user
/// frame `f` on its stack and makes it enter the trampoline: `trampoline(sig, handler, frame)`.
/// When the stack cannot take the frame now (a page swapped out), the signal stays pending.
fn deliver(s: &mut Sched, i: usize, f: &mut Frame) {
    let t = s.tasks[i].as_mut().unwrap();
    let ready = t.sig_pending & !t.sig_mask;
    if ready == 0 || t.in_handler || f.cs & 3 != 3 || t.sig_tramp == 0 { return; }
    let sig = ready.trailing_zeros() as u64;
    let h = t.sig_handlers[sig as usize];
    if h <= sysabi::SIG_IGN { t.sig_pending &= !(1 << sig); return; }
    let Some(sp) = t.sp_mut(&mut s.spaces) else { return };
    let size = sysabi::SIGFRAME_BYTES;
    // Below the red zone, 16-byte aligned, with a zero return address under it.
    let Some(base) = f.rsp.checked_sub(128 + size).map(|b| b & !15) else { return };
    if base < USER_BASE + 8 || !sp.user_buffer(base - 8, size + 8, true) { return; }
    let bytes = unsafe { core::slice::from_raw_parts(f as *const Frame as *const u8, size as usize) };
    for (k, b) in bytes.iter().enumerate() { unsafe { *(sp.translate_w(base + k as u64).unwrap() as *mut u8) = *b; } }
    for k in 0..8 { unsafe { *(sp.translate_w(base - 8 + k).unwrap() as *mut u8) = 0; } }
    t.sig_pending &= !(1 << sig);
    t.in_handler = true;
    f.rip = t.sig_tramp; f.rsp = base - 8; f.rdi = sig; f.rsi = h; f.rdx = base;
    f.rflags &= !(1 << 10); // the direction flag is clear on function entry
}

/// Tracks how long a task has waited for one swapped page; false once it has waited too long.
fn pagein_wait(t: &mut Task, va: u64, now: u64) -> bool {
    let (a, start, last) = t.pwait;
    let start = if a != va || now > last + 100 { now } else { start };
    t.pwait = (va, start, now);
    now <= start + PAGEIN_TICKS
}
/// System-call traces (ABI 1.14): the traced process (its group), the tracer's group, the recorded calls, how
/// many were lost to a full ring, and whether the traced process has ended. Lock order: `SCHED`, then `TRACES`.
struct Trace { target: u32, tracer: u32, ring: alloc::collections::VecDeque<sysabi::TraceRecord>, lost: u64, ended: bool }
static TRACES: crate::klock::Mutex<Vec<Trace>> = crate::klock::Mutex::new(Vec::new());
/// Traces running, so untraced calls pay one load.
static TRACING: AtomicUsize = AtomicUsize::new(0);

/// The calling thread and its process, if that process is traced.
fn traced_caller() -> Option<(u32, u32)> {
    without_interrupts(|| {
        let s = SCHED.lock();
        let t = s.tasks[s.cur[smp::cpu()]].as_ref()?;
        if t.pid == 0 || t.idle { return None; }
        let (tid, group) = (t.pid, t.group);
        TRACES.lock().iter().any(|x| x.target == group && !x.ended).then_some((tid, group))
    })
}
fn trace_push(group: u32, r: sysabi::TraceRecord) {
    without_interrupts(|| {
        let mut tr = TRACES.lock();
        if let Some(x) = tr.iter_mut().find(|x| x.target == group && !x.ended) {
            if x.ring.len() >= sysabi::TRACE_RING { x.ring.pop_front(); x.lost += 1; }
            x.ring.push_back(r);
        }
    })
}
/// The calling thread, if its process is the one `ipc trace` follows.
fn ipc_traced() -> Option<u32> {
    without_interrupts(|| {
        let s = SCHED.lock();
        let t = s.tasks[s.cur[smp::cpu()]].as_ref()?;
        (t.pid != 0 && !t.idle && t.group == crate::chan::TRACE.load(Ordering::Relaxed)).then_some(t.pid)
    })
}
/// A process ended: its trace keeps the records until they are read; the traces it ran end.
fn trace_ended(group: u32) {
    if TRACING.load(Ordering::Relaxed) == 0 { return; }
    without_interrupts(|| {
        let mut tr = TRACES.lock();
        for x in tr.iter_mut() { if x.target == group { x.ended = true; } }
        let before = tr.len();
        tr.retain(|x| x.tracer != group);
        TRACING.fetch_sub(before - tr.len(), Ordering::Relaxed);
    })
}

/// Gate entry. A call whose buffer lies on a page that is swapped out to disk is restarted once the kernel
/// task has fetched the page, instead of failing.
extern "sysv64" fn syscall_rust(rsp: u64) -> u64 {
    let f = unsafe { &mut *(rsp as *mut Frame) };
    let nr = f.rax;
    let _ = crate::swap::take_want();
    // System-call tracing (ABI 1.14): the call and its arguments now, its result when it returns at once.
    let traced = if TRACING.load(Ordering::Relaxed) > 0 && nr != sysabi::SYS_TRACE { traced_caller() } else { None };
    let args = (f.rdi, f.rsi, f.rdx);
    // IPC tracing (`ipc trace <pid>`): the IPC calls of one process, with their results, to the serial log.
    let ipc = if crate::chan::TRACE.load(Ordering::Relaxed) != 0 { sysabi::lookup(nr).filter(|x| x.class == sysabi::Class::Ipc).and_then(|x| ipc_traced().map(|t| (x.name, t))) } else { None };
    let out = syscall_inner(rsp);
    if let Some((name, tid)) = ipc {
        let res = if out != rsp { String::from("blocked") } else if let Some(e) = sysabi::Errno::from_ret(f.rax) { format!("{:?}", e) } else { format!("{}", f.rax) };
        crate::serial::write_line(&format!("ipc: pid {} {}({:#x}, {:#x}, {:#x}) = {}", tid, name, args.0, args.1, args.2, res));
    }
    if let Some((tid, group)) = traced {
        let r = sysabi::TraceRecord { tid, nr: nr as u32, a0: args.0, a1: args.1, a2: args.2, ret: if out == rsp { f.rax } else { sysabi::TRACE_BLOCKED }, ms: TICKS.load(Ordering::Relaxed) * 10 };
        trace_push(group, r);
    }
    // The caller continues: a signal posted to it (by itself or meanwhile) runs its handler first.
    if out == rsp {
        let mut lock = SCHED.lock(); let s = &mut *lock;
        let cur = s.cur[smp::cpu()];
        if s.tasks[cur].as_ref().is_some_and(|t| t.sig_pending != 0 && t.pid != 0 && !t.idle && !t.thread && t.state == State::Ready) {
            deliver(s, cur, f);
        }
    }
    // A task this call woke may wait for an idle CPU.
    flush_kick();
    if out == rsp && f.rax == Errno::Fault.ret() {
        let va = crate::swap::take_want();
        if va != 0 {
            let mut lock = SCHED.lock(); let s = &mut *lock;
            let cur = s.cur[smp::cpu()];
            let now = TICKS.load(Ordering::Relaxed);
            let t = s.tasks[cur].as_mut().unwrap();
            if pagein_wait(t, va, now) {
                t.pagein = va;
                f.rax = nr;
                f.rip -= 2;
            }
        }
    }
    out
}
extern "sysv64" fn syscall_inner(rsp: u64) -> u64 {
    let f = unsafe { &mut *(rsp as *mut Frame) };
    let cpu = smp::cpu();
    let mut lock = SCHED.lock(); let s = &mut *lock;
    let cur = s.cur[cpu];
    // Ended from another CPU while it ran user code (`end`, a group signal, out of memory): it must not make the
    // call, which would set a new state over Dead and bring it back when the call completes.
    if s.tasks[cur].as_ref().is_some_and(|t| t.state == State::Dead && t.pid != 0 && !t.idle) { return switch(s, cpu, rsp); }
    // The system-call filter (ABI 1.7): a group the process gave up is refused before anything else runs.
    {
        let t = s.tasks[cur].as_mut().unwrap();
        let need = sysabi::needs(f.rax, f.rdx, f.r10);
        if need != 0 && t.allow & need != need {
            if !t.strict { f.rax = Errno::Perm.ret(); return rsp; }
            let now = TICKS.load(Ordering::Relaxed);
            t.state = State::Dead;
            t.died = now;
            t.code = sysabi::EXIT_SYSCALL_DENIED;
            let g = t.group;
            end_group(s, g, sysabi::EXIT_SYSCALL_DENIED);
            return switch(s, cpu, rsp);
        }
    }
    match f.rax {
        sysabi::SYS_RESTRICT => {
            if f.rsi & !sysabi::RESTRICT_KILL != 0 || f.rdi > u32::MAX as u64 { f.rax = Errno::Inval.ret(); return rsp; }
            let t = s.tasks[cur].as_ref().unwrap();
            let (g, allow, strict) = (t.group, t.allow & f.rdi as u32, t.strict || f.rsi & sysabi::RESTRICT_KILL != 0);
            // The whole process: every thread, now and later (new threads copy the leader).
            for x in s.tasks.iter_mut().flatten() { if x.group == g { x.allow = allow; x.strict = strict; } }
            f.rax = allow as u64;
            rsp
        }
        sysabi::SYS_TRACE => {
            let (me, uid, mine) = { let t = s.tasks[cur].as_ref().unwrap(); (t.pid, t.uid, t.group) };
            if me == 0 { f.rax = Errno::Perm.ret(); return rsp; }
            let pid = f.rsi as u32;
            match f.rdi {
                sysabi::TRACE_START => {
                    let Some(t) = s.tasks.iter().flatten().find(|t| t.pid == pid && pid != 0 && !t.idle && t.state != State::Dead) else { f.rax = Errno::Srch.ret(); return rsp; };
                    // The same rule as signals: own processes (admin: any user process); never initd, drivers or servers.
                    if is_init(t.pid) || crate::udrv::granted(t.pid) || t.service || (uid != 0 && t.uid != uid) { f.rax = Errno::Perm.ret(); return rsp; }
                    let group = t.group;
                    if group == mine { f.rax = Errno::Inval.ret(); return rsp; }
                    let mut tr = TRACES.lock();
                    tr.retain(|x| !(x.target == group && x.ended));
                    if tr.iter().any(|x| x.target == group) { f.rax = Errno::Exist.ret(); }
                    else if tr.len() >= sysabi::TRACE_MAX { f.rax = Errno::Again.ret(); }
                    else {
                        tr.push(Trace { target: group, tracer: mine, ring: alloc::collections::VecDeque::new(), lost: 0, ended: false });
                        TRACING.fetch_add(1, Ordering::Relaxed);
                        f.rax = 0;
                    }
                }
                sysabi::TRACE_STOP | sysabi::TRACE_READ => {
                    let group = s.tasks.iter().flatten().find(|t| t.pid == pid && pid != 0).map_or(pid, |t| t.group);
                    let mut tr = TRACES.lock();
                    let Some(i) = tr.iter().position(|x| x.target == group && x.tracer == mine) else { f.rax = Errno::Srch.ret(); return rsp; };
                    if f.rdi == sysabi::TRACE_STOP {
                        tr.remove(i);
                        TRACING.fetch_sub(1, Ordering::Relaxed);
                        f.rax = 0;
                        return rsp;
                    }
                    let Some(sp) = s.tasks[cur].as_mut().unwrap().sp_mut(&mut s.spaces) else { f.rax = Errno::Fault.ret(); return rsp; };
                    let n = (f.r10 as usize / sysabi::TRACE_RECORD).min(sysabi::TRACE_RING + 1);
                    if n == 0 { f.rax = Errno::Inval.ret(); return rsp; }
                    if !sp.user_buffer(f.rdx, (n * sysabi::TRACE_RECORD) as u64, true) { f.rax = Errno::Fault.ret(); return rsp; }
                    let x = &mut tr[i];
                    let mut done = 0;
                    if x.lost > 0 {
                        let r = sysabi::TraceRecord { nr: sysabi::TRACE_LOST, a0: x.lost, ms: TICKS.load(Ordering::Relaxed) * 10, ..Default::default() };
                        if !copy_out(sp, f.rdx, &r.to_bytes()) { f.rax = Errno::Fault.ret(); return rsp; }
                        x.lost = 0;
                        done = 1;
                    }
                    while done < n {
                        let Some(r) = x.ring.pop_front() else { break };
                        if !copy_out(sp, f.rdx + (done * sysabi::TRACE_RECORD) as u64, &r.to_bytes()) { f.rax = Errno::Fault.ret(); return rsp; }
                        done += 1;
                    }
                    // Ended: reaped, or every thread dead while its parent has yet to collect it.
                    let gone = x.ended || !s.tasks.iter().flatten().any(|t| t.group == group && !t.idle && t.state != State::Dead);
                    if done == 0 && gone {
                        tr.remove(i);
                        TRACING.fetch_sub(1, Ordering::Relaxed);
                        f.rax = Errno::Srch.ret();
                    } else { f.rax = done as u64; }
                }
                _ => f.rax = Errno::Inval.ret(),
            }
            rsp
        }
        sysabi::SYS_POWER => {
            let t = s.tasks[cur].as_mut().unwrap();
            // The process (its leader's pid) is the client; the kernel and drivers are not clients.
            let (g, admin) = (t.group, t.uid == 0);
            if t.pid == 0 || t.idle || crate::udrv::granted(t.pid) { f.rax = Errno::Perm.ret(); return rsp; }
            let sp = t.sp_mut(&mut s.spaces).unwrap();
            if f.rdi == sysabi::POWER_STATUS {
                let (ptr, cap) = (f.rsi, f.rdx.min(crate::pwrport::ipc::STATUS_MAX as u64));
                let mut buf = alloc::vec![0u8; cap as usize];
                let n = crate::pwrport::status_bytes(&mut buf);
                if n > 0 && !sp.user_buffer(ptr, n as u64, true) { f.rax = Errno::Fault.ret(); return rsp; }
                for (i, b) in buf[..n].iter().enumerate() { unsafe { *(sp.translate_w(ptr + i as u64).unwrap() as *mut u8) = *b; } }
                f.rax = n as u64;
                return rsp;
            }
            let mut name = [0u8; crate::pwrport::ipc::NAME];
            if matches!(f.rdi, sysabi::POWER_ASSERT | sysabi::POWER_SET) {
                let ptr = f.r10;
                if !sp.user_buffer(ptr, name.len() as u64, false) { f.rax = Errno::Fault.ret(); return rsp; }
                for (i, b) in name.iter_mut().enumerate() { *b = unsafe { *(sp.translate(ptr + i as u64).unwrap() as *const u8) }; }
                // Always a terminated, printable name.
                name[crate::pwrport::ipc::NAME - 1] = 0;
                if crate::pwrport::ipc::name_text(&name).is_empty() && name[0] != 0 { f.rax = Errno::Inval.ret(); return rsp; }
            }
            f.rax = crate::pwrport::call(g, admin, f.rdi, f.rsi, f.rdx, name);
            rsp
        }
        sysabi::SYS_SETUID => {
            let t = s.tasks[cur].as_ref().unwrap();
            let (g, pid) = (t.group, t.pid);
            if pid == 0 || t.idle || crate::udrv::granted(pid) || is_init(pid) { f.rax = Errno::Perm.ret(); return rsp; }
            let Ok(target) = u32::try_from(f.rsi) else { f.rax = Errno::Inval.ret(); return rsp; };
            let held = [(t.uid, t.user), (t.ruid, t.ruser), (t.suid, t.suser)];
            let name = match held.iter().find(|(u, _)| *u == target) {
                Some((_, n)) => Some(*n),
                // With admin rights, any account the system knows.
                None if t.uid == 0 => ACCOUNTS.lock().iter().find(|(u, _)| *u == target).map(|(_, n)| *n),
                None => { f.rax = Errno::Perm.ret(); return rsp; }
            };
            let Some(name) = name else { f.rax = Errno::Inval.ret(); return rsp; };
            let all = match f.rdi { sysabi::SETUID_EFFECTIVE => false, sysabi::SETUID_ALL => true, _ => { f.rax = Errno::Inval.ret(); return rsp; } };
            for x in s.tasks.iter_mut().flatten() {
                if x.group != g { continue; }
                x.uid = target; x.user = name;
                if all { x.ruid = target; x.ruser = name; x.suid = target; x.suser = name; }
            }
            f.rax = 0;
            rsp
        }
        sysabi::SYS_UNVEIL => {
            let t = s.tasks[cur].as_mut().unwrap();
            let g = t.group;
            let mut v = t.veil.as_deref().cloned().unwrap_or_default();
            let r = if f.rdi == 0 && f.rsi == 0 && f.rdx == 0 { if v.locked { Err(Errno::Perm) } else { v.locked = true; Ok(()) } }
            else if f.rsi == 0 || f.rsi > apppkg::VEIL_PATH_MAX as u64 || f.rdx > u8::MAX as u64 { Err(Errno::Inval) }
            else {
                let Some(sp) = t.sp_mut(&mut s.spaces) else { f.rax = Errno::Fault.ret(); return rsp; };
                if !sp.user_buffer(f.rdi, f.rsi, false) { f.rax = Errno::Fault.ret(); return rsp; }
                let Some(b) = user_copy(sp, f.rdi, f.rsi) else { f.rax = Errno::Fault.ret(); return rsp; };
                match core::str::from_utf8(&b) {
                    Err(_) => Err(Errno::Inval),
                    Ok(path) => v.add(path, f.rdx as u8).map_err(|e| match e {
                        apppkg::VeilError::Locked => Errno::Perm, apppkg::VeilError::Full => Errno::TooBig, _ => Errno::Inval }),
                }
            };
            f.rax = match r {
                Ok(()) => {
                    let v = Some(alloc::sync::Arc::new(v));
                    for x in s.tasks.iter_mut().flatten() { if x.group == g { x.veil = v.clone(); } }
                    0
                }
                Err(e) => e.ret(),
            };
            rsp
        }
        SYS_SAY => {
            let (ptr, len) = (f.rdi, f.rsi.min(4096));
            let t = s.tasks[cur].as_mut().unwrap();
            let Some(sp) = t.sp_mut(&mut s.spaces) else { f.rax = u64::MAX; return rsp; };
            if !sp.user_buffer(ptr, len, false) { f.rax = u64::MAX; return rsp; }
            let mut n = 0;
            while n < len {
                let next = (t.head + 1) % OUT;
                if next == t.tail { break; }
                let Some(address) = sp.translate(ptr + n) else { break; };
                t.out[t.head] = unsafe { *(address as *const u8) };
                t.head = next;
                n += 1;
            }
            // Each `say` of a driver is one kernel log line, newline or not.
            if n == len && n > 0 && t.out[(t.head + OUT - 1) % OUT] != b'\n' && crate::udrv::granted(t.pid) {
                let next = (t.head + 1) % OUT;
                if next != t.tail { t.out[t.head] = b'\n'; t.head = next; }
            }
            f.rax = n;
            rsp
        }
        SYS_UP => { f.rax = TICKS.load(Ordering::Relaxed) * 10; rsp }
        SYS_PID => { f.rax = s.tasks[cur].as_ref().unwrap().pid as u64; rsp }
        SYS_CPU => { f.rax = cpu as u64; rsp }
        // The kernel's own ABI version, so a program can never be told an older one than the calls it may use.
        SYS_CONSOLE_ABI => { f.rax = (CONSOLE_ABI.major as u64) << 32 | sysabi::ABI_MINOR as u64; rsp }
        sysabi::SYS_CALL_ASYNC => {
            let t = s.tasks[cur].as_mut().unwrap();
            if t.pid == 0 || t.idle || crate::udrv::granted(t.pid) { f.rax = Errno::Perm.ret(); return rsp; }
            let (ptr, len, h, tag) = (f.rdi, f.rsi, f.rdx as u32, f.r10 as u32);
            if len == 0 || len > REQUEST_MAX { f.rax = Errno::Inval.ret(); return rsp; }
            let Some(sp) = t.sp_mut(&mut s.spaces) else { f.rax = Errno::Fault.ret(); return rsp; };
            if !sp.user_buffer(ptr, len, false) { f.rax = Errno::Fault.ret(); return rsp; }
            let g = t.group;
            if !crate::chan::is_message(g, h) { f.rax = (if crate::chan::chan_of(g, h).is_some() { Errno::Inval } else { Errno::BadF }).ret(); return rsp; }
            if aio_outstanding(g) >= sysabi::AIO_MAX { f.rax = Errno::Again.ret(); return rsp; }
            let Some(data) = user_copy(sp, ptr, len) else { f.rax = Errno::Fault.ret(); return rsp; };
            let token = AIO_TOKEN.fetch_add(1, Ordering::Relaxed);
            let tgt = AioTarget { group: g, uid: t.uid, handle: h, tag, at: TICKS.load(Ordering::Relaxed), class: t.prio, nice: t.nice };
            AIO.lock().push((token, tgt, data));
            f.rax = 0;
            rsp
        }
        sysabi::SYS_ABI_QUERY => {
            f.rax = match sysabi::since(f.rdi) { Some(v) => v as u64 | (sysabi::needs(f.rdi, 0, 0) as u64) << 32, None => Errno::NoSys.ret() };
            rsp
        }
        SYS_YIELD => { f.rax = 0; switch(s, cpu, rsp) }
        SYS_SLEEP => {
            f.rax = 0;
            let until = TICKS.load(Ordering::Relaxed).saturating_add(f.rdi.div_ceil(10).max(1));
            let t = s.tasks[cur].as_mut().unwrap();
            // Woken while it was awake: the sleep it is entering is already over.
            if core::mem::take(&mut t.nudged) { crate::uirq::on_sleep(t.pid); return rsp; }
            if t.pid != 0 && !t.idle { t.state = State::Sleeping(until); }
            // A driver that sleeps has dealt with its device: a legacy line it waits on is unmasked again.
            crate::uirq::on_sleep(t.pid);
            switch(s, cpu, rsp)
        }
        SYS_READ | SYS_CALL => {
            let t = s.tasks[cur].as_mut().unwrap();
            // Drivers get no console and no file system: only their device.
            if t.pid == 0 || crate::udrv::granted(t.pid) { f.rax = u64::MAX; return rsp; }
            let valid = t.sp_mut(&mut s.spaces).is_some_and(|sp| {
                if f.rax == SYS_READ {
                    f.rsi != 0 && f.rsi <= REPLY_MAX && sp.user_buffer(f.rdi, f.rsi, true)
                } else {
                    f.rsi != 0 && f.rsi <= REQUEST_MAX && f.r10 <= REPLY_MAX
                        && sp.user_buffer(f.rdi, f.rsi, false)
                        && sp.user_buffer(f.rdx, f.r10, true)
                }
            });
            // Fault, so a buffer swapped to disk is fetched and the call restarted (see `syscall_rust`).
            if !valid { f.rax = Errno::Fault.ret(); return rsp; }
            t.req = (f.rdi, f.rsi, f.rdx, f.r10);
            t.taken = false;
            t.call_at = TICKS.load(Ordering::Relaxed);
            t.state = if f.rax == SYS_READ { State::Input } else { State::Call };
            // A call is served by the kernel task: wake it (a console read waits for a key anyway).
            if f.rax == SYS_CALL { ask_kernel(); }
            f.rax = 0;
            switch(s, cpu, rsp)
        }
        SYS_DEV | SYS_MAP | SYS_DMA | SYS_SCREEN | SYS_PROBE_READ | SYS_VCS_PROBE | SYS_NIC | SYS_BLK | SYS_SND | SYS_USB if !(f.rax == SYS_SCREEN && f.rdi != 0 && f.rdi != 6 && f.rdi != 10) => {
            // Setup work allocates, so the kernel task does it (it owns the heap).
            let t = s.tasks[cur].as_mut().unwrap();
            if t.pid == 0 || !crate::udrv::granted(t.pid) { f.rax = u64::MAX; return rsp; }
            t.req = (f.rax, f.rdi, f.rsi, f.rdx);
            t.taken = false;
            t.state = State::Driver;
            f.rax = 0;
            switch(s, cpu, rsp)
        }
        SYS_CFG | SYS_PHYS | SYS_SCREEN | SYS_PIO | sysabi::SYS_DRV_PM => {
            let t = s.tasks[cur].as_ref().unwrap();
            f.rax = match f.rax {
                SYS_CFG => crate::udrv::cfg(t.pid, f.rdi, f.rsi),
                sysabi::SYS_DRV_PM => crate::udrv::pm_call(t.pid, f.rdi, f.rsi, f.rdx),
                SYS_PIO => crate::udrv::pio(t.pid, f.rdi, f.rsi, f.rdx),
                SYS_SCREEN => crate::udrv::screen(t.pid, f.rdi),
                _ => if crate::udrv::dma_granted(t.pid) {
                    let va = f.rdi;
                    if va >= DMA_BASE && va < USER_BASE + 0x40_0000_0000 { t.sp(&s.spaces).and_then(|sp| sp.translate(va)).unwrap_or(0) } else { 0 }
                } else { u64::MAX },
            };
            rsp
        }
        sysabi::SYS_GETID => {
            let t = s.tasks[cur].as_ref().unwrap();
            f.rax = match f.rdi {
                sysabi::ID_PID => t.pid as u64,
                sysabi::ID_UID => t.uid as u64,
                sysabi::ID_DECLARED => t.declared as u64,
                sysabi::ID_PARENT => if t.parent == u32::MAX { 0 } else { t.parent as u64 },
                sysabi::ID_GROUP => t.group as u64,
                sysabi::ID_PGID | sysabi::ID_SID => {
                    let g = t.group;
                    let l = s.tasks.iter().flatten().find(|l| l.pid == g).unwrap_or(t);
                    if f.rdi == sysabi::ID_PGID { l.pgid as u64 } else { l.sid as u64 }
                }
                sysabi::ID_TICKS => t.ticks,
                sysabi::ID_NICE => (t.nice as i64 + 20) as u64,
                sysabi::ID_CLASS => class(t) as u64,
                sysabi::ID_ALLOW => t.allow as u64 | (t.strict as u64) << 63,
                sysabi::ID_VEIL => t.veil.as_ref().map_or(0, |v| v.entries.len() as u64 | 1 << 62 | (v.locked as u64) << 63),
                sysabi::ID_TIME_PAGE => t.sp(&s.spaces).map_or(0, |sp| sp.time_page),
                sysabi::ID_RUID => t.ruid as u64,
                sysabi::ID_SUID => t.suid as u64,
                _ => Errno::Inval.ret(),
            };
            rsp
        }
        sysabi::SYS_CLOCK => {
            let ticks = TICKS.load(Ordering::Relaxed);
            f.rax = match f.rdi {
                sysabi::CLOCK_MONOTONIC_MS => ticks * 10,
                sysabi::CLOCK_UNIX_S => BOOT_UNIX.load(Ordering::Relaxed) + ticks / 100,
                _ => Errno::Inval.ret(),
            };
            rsp
        }
        sysabi::SYS_MEM_GROW => {
            // Mapping pages allocates, so the kernel task does it (see `serve_memory`).
            let t = s.tasks[cur].as_mut().unwrap();
            if t.pid == 0 || t.idle || t.thread || crate::udrv::granted(t.pid) { f.rax = Errno::Perm.ret(); return rsp; }
            if f.rdi == 0 || f.rdi > 256 || t.heap + f.rdi > sysabi::HEAP_MAX_PAGES { f.rax = Errno::NoMem.ret(); return rsp; }
            if t.mem_limit != 0 && t.heap + f.rdi + t.sp(&s.spaces).map_or(0, |sp| sp.mapped_pages()) > t.mem_limit { f.rax = Errno::NoMem.ret(); return rsp; }
            t.req = (f.rdi, 0, 0, 0);
            t.svc = 0;
            t.taken = false;
            t.state = State::Grow;
            ask_kernel();
            f.rax = 0;
            switch(s, cpu, rsp)
        }
        sysabi::SYS_MEM_INFO => {
            let t = s.tasks[cur].as_ref().unwrap();
            f.rax = (t.heap << 32) | t.sp(&s.spaces).map(|p| p.pages() as u64).unwrap_or(0);
            rsp
        }
        sysabi::SYS_MSG_SEND => {
            let (to, ptr, len) = (f.rdi as u32, f.rsi, f.rdx);
            let (from, uid, ok) = {
                let t = s.tasks[cur].as_ref().unwrap();
                (t.pid, t.uid, t.pid != 0 && !t.idle && !crate::udrv::granted(t.pid))
            };
            if !ok { f.rax = Errno::Perm.ret(); return rsp; }
            if len == 0 || len > sysabi::MSG_MAX as u64 { f.rax = Errno::MsgSize.ret(); return rsp; }
            if to == 0 {
                // The kernel's doorbell: only servers it started may ring it. It carries no data.
                if !s.tasks[cur].as_ref().unwrap().service { f.rax = Errno::Perm.ret(); return rsp; }
                BELL.store(true, Ordering::Release);
                BELLS.fetch_add(1, Ordering::Relaxed);
                kernel_wants_cpu0();
                smp::wake_bsp();
                f.rax = 0;
                // Rung from CPU 0 itself (a program lent it): the kernel takes it back now.
                if cpu == 0 && cur != 0 { return switch(s, cpu, rsp); }
                return rsp;
            }
            let mut buf = [0u8; sysabi::MSG_MAX];
            {
                let sp = s.tasks[cur].as_mut().unwrap().sp_mut(&mut s.spaces).unwrap();
                if !sp.user_buffer(ptr, len, false) { f.rax = Errno::Fault.ret(); return rsp; }
                for i in 0..len as usize { buf[i] = unsafe { *(sp.translate(ptr + i as u64).unwrap() as *const u8) }; }
            }
            let Some(dst) = s.tasks.iter_mut().flatten().find(|t| t.pid == to && !t.idle && t.pid != 0) else { f.rax = Errno::Srch.ret(); return rsp; };
            if dst.state == State::Dead { f.rax = Errno::Srch.ret(); return rsp; }
            // A process may message its own user's processes; the admin may message anyone.
            if uid != 0 && dst.uid != uid { f.rax = Errno::Perm.ret(); return rsp; }
            if !queue_message(dst, &s.spaces, from, &buf[..len as usize]) { f.rax = Errno::Again.ret(); return rsp; }
            f.rax = 0;
            rsp
        }
        sysabi::SYS_MSG_RECV => {
            let t = s.tasks[cur].as_mut().unwrap();
            if t.pid == 0 || t.idle || crate::udrv::granted(t.pid) { f.rax = Errno::Perm.ret(); return rsp; }
            let Some(sp) = t.sp_mut(&mut s.spaces) else { f.rax = Errno::Fault.ret(); return rsp; };
            if !sp.user_buffer(f.rdi, f.rsi.max(1), true) { f.rax = Errno::Fault.ret(); return rsp; }
            if t.mcount == 0 {
                if f.rdx == 0 { f.rax = Errno::Again.ret(); return rsp; }
                // Block until a message arrives or the timeout (milliseconds) passes.
                let until = if f.rdx == sysabi::MSG_FOREVER { u64::MAX } else { TICKS.load(Ordering::Relaxed).saturating_add(f.rdx.div_ceil(10).max(1)) };
                t.req = (f.rdi, f.rsi, 0, 0);
                t.state = State::MsgWait(until);
                f.rax = Errno::Again.ret();
                return switch(s, cpu, rsp);
            }
            f.rax = pop_message(t, &s.spaces, f.rdi, f.rsi);
            rsp
        }
        sysabi::SYS_CHAN_CREATE | sysabi::SYS_CHAN_WRITE | sysabi::SYS_CHAN_READ | sysabi::SYS_CHAN_WAIT | sysabi::SYS_HANDLE_CLOSE
        | sysabi::SYS_PIPE_CREATE | sysabi::SYS_SOCK_LISTEN | sysabi::SYS_SOCK_CONNECT | sysabi::SYS_SOCK_ACCEPT => {
            let nr = f.rax;
            let (group, ok, pid, uid) = { let t = s.tasks[cur].as_ref().unwrap(); (t.group, t.pid != 0 && !t.idle && !crate::udrv::granted(t.pid), t.group, t.uid) };
            if !ok { f.rax = Errno::Perm.ret(); return rsp; }
            let Some(sp) = s.tasks[cur].as_mut().unwrap().sp_mut(&mut s.spaces) else { f.rax = Errno::Fault.ret(); return rsp; };
            match nr {
                sysabi::SYS_CHAN_CREATE | sysabi::SYS_PIPE_CREATE => {
                    if !sp.user_buffer(f.rdi, 8, true) { f.rax = Errno::Fault.ret(); return rsp; }
                    let made = if nr == sysabi::SYS_PIPE_CREATE { crate::chan::pipe(group, uid) } else { crate::chan::create(group, uid) };
                    f.rax = match made {
                        Ok((a, b)) => {
                            let mut out = [0u8; 8];
                            out[..4].copy_from_slice(&a.to_le_bytes()); out[4..].copy_from_slice(&b.to_le_bytes());
                            if copy_out(sp, f.rdi, &out) { 0 } else { let _ = crate::chan::close(group, a); let _ = crate::chan::close(group, b); Errno::Fault.ret() }
                        }
                        Err(e) => e.ret(),
                    };
                }
                sysabi::SYS_CHAN_WRITE => {
                    let (h, ptr, mut len, hptr, hn) = (f.rdi as u32, f.rsi, f.rdx, f.r10, f.r8);
                    // A byte stream takes at most one message's worth per call; the caller writes the rest after.
                    let stream = crate::chan::is_stream(group, h);
                    if stream { len = len.min(sysabi::CHAN_MSG_MAX as u64); }
                    if len > sysabi::CHAN_MSG_MAX as u64 || hn > sysabi::CHAN_HANDLES_MAX as u64 { f.rax = Errno::MsgSize.ret(); return rsp; }
                    if (len > 0 && !sp.user_buffer(ptr, len, false)) || (hn > 0 && !sp.user_buffer(hptr, hn * 4, false)) { f.rax = Errno::Fault.ret(); return rsp; }
                    let (Some(data), Some(hb)) = (user_copy(sp, ptr, len), user_copy(sp, hptr, hn * 4)) else { f.rax = Errno::Fault.ret(); return rsp; };
                    let hs: Vec<u32> = hb.chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect();
                    let uid = s.tasks[cur].as_ref().unwrap().uid;
                    f.rax = match crate::chan::write(group, h, &data, &hs, uid) { Ok((c, n)) => { wake_chan(s, c); if stream { n as u64 } else { 0 } } Err(e) => e.ret() };
                }
                sysabi::SYS_CHAN_READ => {
                    let (h, ptr, cap, hptr, hcap) = (f.rdi as u32, f.rsi, f.rdx, f.r10, f.r8);
                    let cap = cap.min(sysabi::CHAN_MSG_MAX as u64);
                    let hcap = hcap.min(sysabi::CHAN_HANDLES_MAX as u64);
                    if (cap > 0 && !sp.user_buffer(ptr, cap, true)) || (hcap > 0 && !sp.user_buffer(hptr, hcap * 4, true)) { f.rax = Errno::Fault.ret(); return rsp; }
                    f.rax = match crate::chan::read(group, h, cap as usize, hcap as usize) {
                        Ok(crate::chan::Read::Msg(data, hs)) => {
                            let hb: Vec<u8> = hs.iter().flat_map(|x| x.to_le_bytes()).collect();
                            let copied = copy_out(sp, ptr, &data) && copy_out(sp, hptr, &hb);
                            // Room was made: a writer waiting on a full pipe or queue may go on.
                            if let Some(c) = crate::chan::chan_of(group, h) { wake_chan(s, c); }
                            if copied { data.len() as u64 | (hs.len() as u64) << 32 } else { Errno::Fault.ret() }
                        }
                        Ok(crate::chan::Read::Empty) => Errno::Again.ret(),
                        Ok(crate::chan::Read::Closed) => Errno::Pipe.ret(),
                        Err(e) => e.ret(),
                    };
                }
                sysabi::SYS_HANDLE_CLOSE => {
                    f.rax = match crate::chan::close(group, f.rdi as u32) { Ok(cs) => { for c in cs { wake_chan(s, c); } 0 } Err(e) => e.ret() };
                }
                sysabi::SYS_SOCK_LISTEN | sysabi::SYS_SOCK_CONNECT => {
                    let (ptr, len) = (f.rdi, f.rsi);
                    if len == 0 || len > sysabi::SOCK_NAME_MAX as u64 { f.rax = Errno::Inval.ret(); return rsp; }
                    if !sp.user_buffer(ptr, len, false) { f.rax = Errno::Fault.ret(); return rsp; }
                    let Some(name) = user_copy(sp, ptr, len) else { f.rax = Errno::Fault.ret(); return rsp; };
                    f.rax = if nr == sysabi::SYS_SOCK_LISTEN {
                        if f.rdx & !sysabi::SOCK_PUBLIC != 0 { f.rax = Errno::Inval.ret(); return rsp; }
                        match crate::chan::listen(group, uid, &name, f.rdx & sysabi::SOCK_PUBLIC != 0) { Ok(h) => h as u64, Err(e) => e.ret() }
                    } else {
                        match crate::chan::connect(group, pid, uid, &name) { Ok((h, l)) => { wake_chan(s, l); h as u64 } Err(e) => e.ret() }
                    };
                }
                sysabi::SYS_SOCK_ACCEPT => {
                    if f.rsi != 0 && !sp.user_buffer(f.rsi, 8, true) { f.rax = Errno::Fault.ret(); return rsp; }
                    f.rax = match crate::chan::accept(group, f.rdi as u32) {
                        Ok((h, p, u)) => {
                            let mut out = [0u8; 8];
                            out[..4].copy_from_slice(&p.to_le_bytes()); out[4..].copy_from_slice(&u.to_le_bytes());
                            if f.rsi == 0 || copy_out(sp, f.rsi, &out) { h as u64 } else { let _ = crate::chan::close(group, h); Errno::Fault.ret() }
                        }
                        Err(e) => e.ret(),
                    };
                }
                _ => {
                    // chan_wait: the first ready source, else block until one is (restarted) or the deadline passes.
                    let (hptr, n, ms) = (f.rdi, f.rsi, f.rdx);
                    if n == 0 || n > sysabi::WAIT_MAX as u64 { f.rax = Errno::Inval.ret(); return rsp; }
                    if !sp.user_buffer(hptr, n * 4, false) { f.rax = Errno::Fault.ret(); return rsp; }
                    let Some(hb) = user_copy(sp, hptr, n * 4) else { f.rax = Errno::Fault.ret(); return rsp; };
                    let hs: Vec<u32> = hb.chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect();
                    let mail = s.tasks[cur].as_ref().unwrap().mcount > 0;
                    let mut chans = [0u32; sysabi::WAIT_MAX];
                    let mut found = None;
                    for (k, &h) in hs.iter().enumerate() {
                        if h == sysabi::WAIT_MAILBOX { if mail && found.is_none() { found = Some(k); } continue; }
                        match (crate::chan::ready(group, h), crate::chan::chan_of(group, h)) {
                            (Some(r), Some(c)) => { chans[k] = c; if r && found.is_none() { found = Some(k); } }
                            _ => { s.tasks[cur].as_mut().unwrap().cuntil = 0; f.rax = Errno::BadF.ret(); return rsp; }
                        }
                    }
                    let t = s.tasks[cur].as_mut().unwrap();
                    if let Some(k) = found { t.cuntil = 0; f.rax = k as u64; return rsp; }
                    let now = TICKS.load(Ordering::Relaxed);
                    let until = if t.cuntil != 0 { t.cuntil } else if ms == sysabi::MSG_FOREVER { u64::MAX } else { now.saturating_add(ms.div_ceil(10)) };
                    if ms == 0 || now >= until { t.cuntil = 0; f.rax = Errno::Again.ret(); return rsp; }
                    t.cwait = chans;
                    t.cmail = hs.contains(&sysabi::WAIT_MAILBOX);
                    t.cuntil = until;
                    t.state = State::ChanWait(until);
                    f.rax = Errno::Again.ret();
                    return switch(s, cpu, rsp);
                }
            }
            rsp
        }
        sysabi::SYS_GETRANDOM => {
            let t = s.tasks[cur].as_mut().unwrap();
            if t.pid == 0 || t.idle || crate::udrv::granted(t.pid) { f.rax = Errno::Perm.ret(); return rsp; }
            if f.rsi == 0 || f.rsi > sysabi::RANDOM_MAX { f.rax = Errno::Inval.ret(); return rsp; }
            let Some(sp) = t.sp_mut(&mut s.spaces) else { f.rax = Errno::Fault.ret(); return rsp; };
            if !sp.user_buffer(f.rdi, f.rsi, true) { f.rax = Errno::Fault.ret(); return rsp; }
            // From the kernel's ChaCha20 generator, seeded from the CPU generator and the entropy pool.
            let mut buf = [0u8; sysabi::RANDOM_MAX as usize];
            aurora_crypto::rng::fill(&mut buf[..f.rsi as usize]);
            let mut done = 0u64;
            for &b in &buf[..f.rsi as usize] {
                unsafe { *(sp.translate_w(f.rdi + done).unwrap() as *mut u8) = b; }
                done += 1;
            }
            buf.fill(0);
            f.rax = done;
            rsp
        }
        sysabi::SYS_KILL => {
            let (me, uid) = { let t = s.tasks[cur].as_ref().unwrap(); (t.pid, t.uid) };
            let pid = f.rdi as u32;
            if me == 0 { f.rax = Errno::Perm.ret(); return rsp; }
            if f.rsi & !(0xFF | sysabi::KILL_GROUP) != 0 { f.rax = Errno::Inval.ret(); return rsp; }
            let to_group = f.rsi & sysabi::KILL_GROUP != 0;
            let sig = match f.rsi & 0xFF { 0 => sysabi::SIGKILL, n => n };
            if sig >= 32 || sysabi::SIG_KNOWN & (1 << sig) == 0 { f.rax = Errno::Inval.ret(); return rsp; }
            // System servers (file systems, media, desktop) are the kernel's own helpers: nobody signals them.
            // initd may signal the port daemons it started (its own children, under their own accounts), to stop
            // them in order.
            let init_child = |t: &Task| is_init(me) && t.parent == me && INIT_PORTS.iter().any(|n| name_is(&t.name, n));
            let may = |t: &Task| !is_init(t.pid) && (init_child(t) || (!crate::udrv::granted(t.pid) && !t.service && (uid == 0 || t.uid == uid)));
            if to_group {
                // Every process of the group the caller may signal; no allocation on this path.
                let (mut found, mut sent) = (false, 0);
                for i in 0..MAX {
                    let Some(t) = s.tasks[i].as_ref() else { continue };
                    if t.idle || t.pid == 0 || t.thread || t.state == State::Dead || t.pgid != pid { continue; }
                    found = true;
                    if may(t) { post_signal(s, i, sig); sent += 1; }
                }
                f.rax = if sent > 0 { 0 } else if found { Errno::Perm.ret() } else { Errno::Srch.ret() };
            } else {
                let Some(i) = s.tasks.iter().position(|t| t.as_ref().is_some_and(|t| t.pid == pid && !t.idle && t.state != State::Dead)) else { f.rax = Errno::Srch.ret(); return rsp; };
                let t = s.tasks[i].as_ref().unwrap();
                if pid == 0 || !may(t) { f.rax = Errno::Perm.ret(); return rsp; }
                // A thread id: ending it ends that thread (as before); other signals go to its process.
                let i = if t.thread && sig != sysabi::SIGKILL {
                    let g = t.group;
                    match s.tasks.iter().position(|l| l.as_ref().is_some_and(|l| l.pid == g && l.state != State::Dead)) { Some(l) => l, None => { f.rax = Errno::Srch.ret(); return rsp; } }
                } else { i };
                post_signal(s, i, sig);
                f.rax = 0;
            }
            // Ending or stopping oneself must not return to the caller.
            if s.tasks[cur].as_ref().is_some_and(|t| t.state == State::Dead || t.stopped) { return switch(s, cpu, rsp); }
            rsp
        }
        sysabi::SYS_ARGS => {
            // Clone the leader's argument block before taking the exclusive address-space borrow.
            let (thread, group, own) = { let t = s.tasks[cur].as_ref().unwrap(); (t.thread, t.group, t.args.clone()) };
            let args = if thread { s.tasks.iter().flatten().find(|l| l.pid == group && !l.thread).map(|l| l.args.clone()).unwrap_or_default() } else { own };
            let n = args.len().min(f.rsi as usize);
            if n > 0 {
                let Some(sp) = s.tasks[cur].as_mut().unwrap().sp_mut(&mut s.spaces) else { f.rax = Errno::Fault.ret(); return rsp; };
                if !sp.user_buffer(f.rdi, n as u64, true) { f.rax = Errno::Fault.ret(); return rsp; }
                for (k, b) in args[..n].iter().enumerate() { unsafe { *(sp.translate_w(f.rdi + k as u64).unwrap() as *mut u8) = *b; } }
            }
            f.rax = args.len() as u64;
            rsp
        }
        sysabi::SYS_SIGMASK => {
            let (how, mask) = (f.rdi, f.rsi);
            if how > sysabi::SIG_SETMASK || mask > u32::MAX as u64 || (mask as u32) & !sysabi::SIG_KNOWN != 0 { f.rax = Errno::Inval.ret(); return rsp; }
            let (pid, group) = { let t = s.tasks[cur].as_ref().unwrap(); (t.pid, t.group) };
            if pid == 0 { f.rax = Errno::Perm.ret(); return rsp; }
            let Some(li) = s.tasks.iter().position(|l| l.as_ref().is_some_and(|l| l.pid == group && l.state != State::Dead)) else { f.rax = Errno::Srch.ret(); return rsp; };
            let l = s.tasks[li].as_mut().unwrap();
            let old = l.sig_mask;
            let m = mask as u32;
            let new = match how { sysabi::SIG_BLOCK => old | m, sysabi::SIG_UNBLOCK => old & !m, _ => m };
            l.sig_mask = new & !((1 << sysabi::SIGKILL) | (1 << sysabi::SIGSTOP));
            // Signals unblocked now take effect: default actions (end, stop) here, handlers on the way out.
            let freed = l.sig_pending & old & !l.sig_mask;
            for sig in 1..32u64 {
                if freed & (1 << sig) == 0 { continue; }
                let l = s.tasks[li].as_mut().unwrap();
                if l.sig_handlers[sig as usize] > sysabi::SIG_IGN { interrupt_wait(l); continue; }
                l.sig_pending &= !(1 << sig);
                post_signal(s, li, sig);
            }
            f.rax = old as u64;
            if s.tasks[cur].as_ref().is_some_and(|t| t.state == State::Dead || t.stopped) { return switch(s, cpu, rsp); }
            rsp
        }
        sysabi::SYS_SIGACTION => {
            let (sig, h, tramp) = (f.rdi, f.rsi, f.rdx);
            if sig >= 32 || sysabi::SIG_KNOWN & (1 << sig) == 0 || sig == sysabi::SIGKILL || sig == sysabi::SIGSTOP { f.rax = Errno::Inval.ret(); return rsp; }
            if h > sysabi::SIG_IGN && (!(USER_BASE..USER_END).contains(&h) || !(USER_BASE..USER_END).contains(&tramp)) { f.rax = Errno::Fault.ret(); return rsp; }
            let (pid, group) = { let t = s.tasks[cur].as_ref().unwrap(); (t.pid, t.group) };
            if pid == 0 || crate::udrv::granted(pid) { f.rax = Errno::Perm.ret(); return rsp; }
            // Handlers belong to the process (its leader), whichever thread sets them.
            let Some(l) = s.tasks.iter_mut().flatten().find(|l| l.pid == group && l.state != State::Dead) else { f.rax = Errno::Srch.ret(); return rsp; };
            let old = l.sig_handlers[sig as usize];
            l.sig_handlers[sig as usize] = h;
            if h > sysabi::SIG_IGN { l.sig_tramp = tramp; } else { l.sig_pending &= !(1 << sig); }
            f.rax = old;
            rsp
        }
        sysabi::SYS_SIGRETURN => {
            let t = s.tasks[cur].as_mut().unwrap();
            if !t.in_handler || t.thread { f.rax = Errno::Inval.ret(); return rsp; }
            let Some(sp) = t.sp_mut(&mut s.spaces) else { f.rax = Errno::Fault.ret(); return rsp; };
            let (addr, size) = (f.rdi, sysabi::SIGFRAME_BYTES);
            if !sp.user_buffer(addr, size, false) { f.rax = Errno::Fault.ret(); return rsp; }
            let mut raw = [0u8; sysabi::SIGFRAME_BYTES as usize];
            for (k, b) in raw.iter_mut().enumerate() { *b = unsafe { *(sp.translate(addr + k as u64).unwrap() as *const u8) }; }
            let mut saved: Frame = unsafe { core::ptr::read_unaligned(raw.as_ptr() as *const Frame) };
            // The program wrote this memory: only user addresses and user flags come back from it.
            if !(USER_BASE..USER_END).contains(&saved.rip) || !(USER_BASE..=USER_END).contains(&saved.rsp) { f.rax = Errno::Inval.ret(); return rsp; }
            saved.cs = f.cs; saved.ss = f.ss;
            saved.rflags = (saved.rflags & USER_RFLAGS) | 0x202;
            // MXCSR bits the CPU does not support would fault in the kernel's fxrstor.
            let mask = match u32::from_le_bytes([f.fx[28], f.fx[29], f.fx[30], f.fx[31]]) { 0 => 0xFFBF, m => m };
            let mx = u32::from_le_bytes([saved.fx[24], saved.fx[25], saved.fx[26], saved.fx[27]]) & mask;
            saved.fx[24..28].copy_from_slice(&mx.to_le_bytes());
            saved.fx[28..32].copy_from_slice(&f.fx[28..32]);
            t.in_handler = false;
            *f = saved;
            rsp
        }
        sysabi::SYS_SETPGID => {
            let (me, my_sid) = { let t = s.tasks[cur].as_ref().unwrap(); (t.pid, t.sid) };
            let target = if f.rdi == 0 { me } else { f.rdi as u32 };
            let pg = if f.rsi == 0 { target } else { f.rsi as u32 };
            let Some(ti) = s.tasks.iter().position(|t| t.as_ref().is_some_and(|t| t.pid == target && !t.thread && !t.idle && t.state != State::Dead)) else { f.rax = Errno::Srch.ret(); return rsp; };
            let (tparent, tsid) = { let t = s.tasks[ti].as_ref().unwrap(); (t.parent, t.sid) };
            if target != me && tparent != me { f.rax = Errno::Srch.ret(); return rsp; }
            if tsid != my_sid || tsid == target { f.rax = Errno::Perm.ret(); return rsp; }
            if pg != target && !s.tasks.iter().flatten().any(|t| t.pgid == pg && t.sid == my_sid && !t.thread && t.state != State::Dead) { f.rax = Errno::Perm.ret(); return rsp; }
            s.tasks[ti].as_mut().unwrap().pgid = pg;
            f.rax = 0;
            rsp
        }
        sysabi::SYS_SETSID => {
            let (me, thread) = { let t = s.tasks[cur].as_ref().unwrap(); (t.pid, t.thread) };
            if thread { f.rax = Errno::Inval.ret(); return rsp; }
            // A group leader (or a process whose id names someone's group) cannot start a session.
            if s.tasks.iter().flatten().any(|t| t.pgid == me && !t.thread && t.state != State::Dead) { f.rax = Errno::Perm.ret(); return rsp; }
            let t = s.tasks[cur].as_mut().unwrap();
            t.sid = me; t.pgid = me;
            f.rax = me as u64;
            rsp
        }
        sysabi::SYS_SVC_REPORT => {
            let (pid, thread) = { let t = s.tasks[cur].as_ref().unwrap(); (t.pid, t.thread) };
            if !is_init(pid) || thread { f.rax = Errno::Perm.ret(); return rsp; }
            let detail = match f.rdx { sysabi::SVC_TABLE => false, sysabi::SVC_DETAIL => true, _ => { f.rax = Errno::Inval.ret(); return rsp; } };
            if f.rsi as usize > if detail { sysabi::SVC_DETAIL_MAX } else { sysabi::SVC_REPORT_MAX } { f.rax = Errno::TooBig.ret(); return rsp; }
            let Some(sp) = s.tasks[cur].as_mut().unwrap().sp_mut(&mut s.spaces) else { f.rax = Errno::Fault.ret(); return rsp; };
            if f.rsi != 0 && !sp.user_buffer(f.rdi, f.rsi, false) { f.rax = Errno::Fault.ret(); return rsp; }
            // Copied a page at a time. The scheduler lock is held, so these spin locks are only ever taken in this order.
            let copy = |dst: &mut [u8]| {
                let mut i = 0usize;
                while i < dst.len() {
                    let va = f.rdi + i as u64;
                    let n = ((4096 - (va & 0xfff)) as usize).min(dst.len() - i);
                    let pa = sp.translate(va).unwrap();
                    dst[i..i + n].copy_from_slice(unsafe { core::slice::from_raw_parts(pa as *const u8, n) });
                    i += n;
                }
            };
            if detail {
                let mut r = SVC_DETAIL.lock();
                copy(&mut r.0[..f.rsi as usize]);
                r.1 = f.rsi as usize;
            } else {
                let mut r = SVC_REPORT.lock();
                copy(&mut r.0[..f.rsi as usize]);
                r.1 = f.rsi as usize;
            }
            f.rax = 0;
            rsp
        }
        sysabi::SYS_MEM_SHRINK => {
            let t = s.tasks[cur].as_mut().unwrap();
            if t.pid == 0 || t.idle || t.thread || crate::udrv::granted(t.pid) { f.rax = Errno::Perm.ret(); return rsp; }
            if f.rdi == 0 || f.rdi > t.heap { f.rax = Errno::Inval.ret(); return rsp; }
            t.req = (f.rdi, 1, 0, 0);
            t.svc = 1;
            t.taken = false;
            t.state = State::Grow;
            ask_kernel();
            f.rax = 0;
            switch(s, cpu, rsp)
        }
        sysabi::SYS_SPAWN | sysabi::SYS_EXEC => {
            let exec = f.rax == sysabi::SYS_EXEC;
            let path = f.rdx & sysabi::SPAWN_PATH != 0;
            let max = if path { sysabi::PATH_MAX } else { 16 };
            if f.rdx & !(sysabi::SPAWN_PATH | sysabi::SPAWN_HANDLE | sysabi::SPAWN_ARGS | sysabi::SPAWN_STOPPED) != 0 || (exec && f.rdx & (sysabi::SPAWN_HANDLE | sysabi::SPAWN_STOPPED) != 0) { f.rax = Errno::Inval.ret(); return rsp; }
            let with_args = f.rdx & sysabi::SPAWN_ARGS != 0;
            if with_args && f.r9 > sysabi::ARGS_MAX { f.rax = Errno::TooBig.ret(); return rsp; }
            if with_args && f.r9 > 0 && !s.tasks[cur].as_mut().unwrap().sp_mut(&mut s.spaces).is_some_and(|sp| sp.user_buffer(f.r8, f.r9, false)) { f.rax = Errno::Fault.ret(); return rsp; }
            if f.rdx & sysabi::SPAWN_HANDLE != 0 && crate::chan::chan_of(s.tasks[cur].as_ref().unwrap().group, f.r10 as u32).is_none() { f.rax = Errno::BadF.ret(); return rsp; }
            let (me, ok, bad) = { let t = s.tasks[cur].as_mut().unwrap(); (t.pid, t.pid != 0 && !t.idle && !crate::udrv::granted(t.pid), t.sp_mut(&mut s.spaces).map_or(true, |sp| f.rsi == 0 || f.rsi > max || !sp.user_buffer(f.rdi, f.rsi, false))) };
            if !ok { f.rax = Errno::Perm.ret(); return rsp; }
            if bad { f.rax = Errno::Fault.ret(); return rsp; }
            if exec {
                // The kernel's own helpers and initd stay what they are; a process with threads cannot be replaced.
                let t = s.tasks[cur].as_ref().unwrap();
                if is_init(me) || t.service || t.thread { f.rax = Errno::Perm.ret(); return rsp; }
                let g = t.group;
                if s.tasks.iter().flatten().any(|o| o.group == g && o.thread && o.state != State::Dead) { f.rax = Errno::Again.ret(); return rsp; }
            } else {
                let limit = if is_init(me) { sysabi::INIT_MAX_CHILDREN } else { sysabi::MAX_CHILDREN };
                if s.tasks.iter().flatten().filter(|c| c.parent == me && !c.idle).count() >= limit { f.rax = Errno::Again.ret(); return rsp; }
            }
            let t = s.tasks[cur].as_mut().unwrap();
            t.req = (f.rdi, f.rsi, f.rdx, f.r10);
            t.req2 = if with_args { (f.r8, f.r9) } else { (0, 0) };
            t.svc = if exec { 20 } else { 2 };
            t.taken = false;
            t.state = State::Grow;
            ask_kernel();
            f.rax = 0;
            switch(s, cpu, rsp)
        }
        sysabi::SYS_WAIT => {
            let (me, ok, bad) = { let t = s.tasks[cur].as_mut().unwrap(); (t.pid, t.pid != 0 && !t.idle && !crate::udrv::granted(t.pid), f.rsi != 0 && !t.sp_mut(&mut s.spaces).is_some_and(|sp| sp.user_buffer(f.rsi, 8, true))) };
            if !ok { f.rax = Errno::Perm.ret(); return rsp; }
            if f.rdx & !(sysabi::WNOHANG | sysabi::WNOTIFY | sysabi::WUNTRACED | sysabi::WCONTINUED) != 0 { f.rax = Errno::Inval.ret(); return rsp; }
            if f.rdx & sysabi::WNOTIFY != 0 { s.tasks[cur].as_mut().unwrap().notify_exit = true; f.rax = 0; return rsp; }
            if bad { f.rax = Errno::Fault.ret(); return rsp; }
            match collect_child(s, me, f.rdi as u32, f.rsi, f.rdx) {
                Some(r) => { f.rax = r; rsp }
                None if f.rdx & sysabi::WNOHANG != 0 => { f.rax = Errno::Again.ret(); rsp }
                None => {
                    let t = s.tasks[cur].as_mut().unwrap();
                    t.req = (f.rsi, f.rdx, 0, 0);
                    t.state = State::WaitChild(f.rdi as u32);
                    f.rax = Errno::Again.ret();
                    switch(s, cpu, rsp)
                }
            }
        }
        sysabi::SYS_THREAD => {
            let (me, group, ok, good) = { let t = s.tasks[cur].as_mut().unwrap(); (t.pid, t.group, t.pid != 0 && !t.idle && !crate::udrv::granted(t.pid),
                t.sp_mut(&mut s.spaces).is_some_and(|sp| sp.translate(f.rdi).is_some() && f.rsi >= 64 && sp.user_buffer(f.rsi - 64, 64, true))) };
            if !ok { f.rax = Errno::Perm.ret(); return rsp; }
            if !good || f.rsi & 15 != 0 { f.rax = Errno::Fault.ret(); return rsp; }
            if s.tasks.iter().flatten().filter(|c| c.group == group && c.thread && c.state != State::Dead).count() >= sysabi::MAX_THREADS { f.rax = Errno::Again.ret(); return rsp; }
            let _ = me;
            let t = s.tasks[cur].as_mut().unwrap();
            t.req = (f.rdi, f.rsi, f.rdx, 0);
            t.svc = 3;
            t.taken = false;
            t.state = State::Grow;
            ask_kernel();
            f.rax = 0;
            switch(s, cpu, rsp)
        }
        sysabi::SYS_FUTEX => {
            let (addr, op, val, to) = (f.rdi, f.rsi, f.rdx, f.r10);
            let (pid, cr3) = { let t = s.tasks[cur].as_ref().unwrap(); (t.pid, t.cr3) };
            if pid == 0 || s.tasks[cur].as_ref().unwrap().idle || crate::udrv::granted(pid) { f.rax = Errno::Perm.ret(); return rsp; }
            match op {
                sysabi::FUTEX_WAIT => {
                    if addr & 3 != 0 { f.rax = Errno::Inval.ret(); return rsp; }
                    let Some(a) = s.tasks[cur].as_mut().unwrap().sp_mut(&mut s.spaces).and_then(|sp| futex_word(sp, addr, false)) else { f.rax = Errno::Fault.ret(); return rsp; };
                    if unsafe { *(a as *const u32) } != val as u32 || to == 0 { f.rax = Errno::Again.ret(); return rsp; }
                    let until = if to == sysabi::WAIT_FOREVER { u64::MAX } else { TICKS.load(Ordering::Relaxed).saturating_add(to.div_ceil(10).max(1)) };
                    let t = s.tasks[cur].as_mut().unwrap();
                    t.req = (addr, 0, 0, 0);
                    t.state = State::Futex(until);
                    f.rax = Errno::Again.ret();
                    switch(s, cpu, rsp)
                }
                sysabi::FUTEX_WAKE => {
                    let mut left = val.min(64);
                    let mut woken = 0u64;
                    for t in s.tasks.iter_mut().flatten() {
                        if left == 0 { break; }
                        if matches!(t.state, State::Futex(_)) && t.cr3 == cr3 && t.req.0 == addr && t.req.1 == 0 && t.on == NONE {
                            unsafe { (*(t.rsp as *mut Frame)).rax = 0; }
                            t.state = State::Ready; woke();
                            left -= 1; woken += 1;
                        }
                    }
                    f.rax = woken;
                    rsp
                }
                sysabi::FUTEX_LOCK_PI => {
                    if addr & 3 != 0 { f.rax = Errno::Inval.ret(); return rsp; }
                    let Some(a) = s.tasks[cur].as_mut().unwrap().sp_mut(&mut s.spaces).and_then(|sp| futex_word(sp, addr, true)) else { f.rax = Errno::Fault.ret(); return rsp; };
                    let w = unsafe { &*(a as *const AtomicU32) };
                    let me = pid as u32 & sysabi::FUTEX_TID_MASK;
                    let owner = loop {
                        let v = w.load(Ordering::SeqCst);
                        let o = v & sysabi::FUTEX_TID_MASK;
                        if o == me { f.rax = Errno::Inval.ret(); return rsp; }
                        // Free, or its owner has ended: take it.
                        let live = o != 0 && s.tasks.iter().flatten().any(|t| t.pid == o && t.cr3 == cr3 && t.state != State::Dead);
                        if !live {
                            if w.compare_exchange(v, me | (v & sysabi::FUTEX_WAITERS), Ordering::SeqCst, Ordering::SeqCst).is_ok() { f.rax = 0; return rsp; }
                            continue;
                        }
                        if v & sysabi::FUTEX_WAITERS != 0 || w.compare_exchange(v, v | sysabi::FUTEX_WAITERS, Ordering::SeqCst, Ordering::SeqCst).is_ok() { break o; }
                    };
                    if to == 0 { f.rax = Errno::Again.ret(); return rsp; }
                    let until = if to == sysabi::WAIT_FOREVER { u64::MAX } else { TICKS.load(Ordering::Relaxed).saturating_add(to.div_ceil(10).max(1)) };
                    let t = s.tasks[cur].as_mut().unwrap();
                    t.req = (addr, 1, owner as u64, 0);
                    t.state = State::Futex(until);
                    f.rax = Errno::Again.ret();
                    PI_ACTIVE.store(true, Ordering::Relaxed);
                    pi_boost(s);
                    switch(s, cpu, rsp)
                }
                sysabi::FUTEX_UNLOCK_PI => {
                    if addr & 3 != 0 { f.rax = Errno::Inval.ret(); return rsp; }
                    let Some(a) = s.tasks[cur].as_mut().unwrap().sp_mut(&mut s.spaces).and_then(|sp| futex_word(sp, addr, true)) else { f.rax = Errno::Fault.ret(); return rsp; };
                    let w = unsafe { &*(a as *const AtomicU32) };
                    let me = pid as u32 & sysabi::FUTEX_TID_MASK;
                    if w.load(Ordering::SeqCst) & sysabi::FUTEX_TID_MASK != me { f.rax = Errno::Perm.ret(); return rsp; }
                    // The waiter of the highest class (then the longest waiting) gets the lock directly.
                    let waiting = |t: &Task| matches!(t.state, State::Futex(_)) && t.cr3 == cr3 && t.req.0 == addr && t.req.1 == 1 && t.on == NONE;
                    let count = s.tasks.iter().flatten().filter(|t| waiting(t)).count();
                    let next = s.tasks.iter().enumerate().filter_map(|(i, t)| t.as_ref().filter(|t| waiting(t)).map(|t| (i, class(t), t.wait)))
                        .max_by_key(|&(_, c, w)| (c, w)).map(|(i, _, _)| i);
                    match next {
                        None => w.store(0, Ordering::SeqCst),
                        Some(i) => {
                            let np = s.tasks[i].as_ref().unwrap().pid;
                            w.store(np & sysabi::FUTEX_TID_MASK | if count > 1 { sysabi::FUTEX_WAITERS } else { 0 }, Ordering::SeqCst);
                            for t in s.tasks.iter_mut().flatten() { if waiting(t) { t.req.2 = np as u64; } }
                            let t = s.tasks[i].as_mut().unwrap();
                            unsafe { (*(t.rsp as *mut Frame)).rax = 0; }
                            t.state = State::Ready; t.cuntil = 0; woke();
                        }
                    }
                    pi_boost(s);
                    f.rax = 0;
                    rsp
                }
                _ => { f.rax = Errno::Inval.ret(); rsp }
            }
        }
        sysabi::SYS_SETPRIO | sysabi::SYS_AFFINITY => {
            let (me, uid) = { let t = s.tasks[cur].as_ref().unwrap(); (t.pid, t.uid) };
            let pid = if f.rdi == 0 { me } else { f.rdi as u32 };
            let value = f.rsi;
            if me == 0 || s.tasks[cur].as_ref().unwrap().idle { f.rax = Errno::Perm.ret(); return rsp; }
            let call = f.rax;
            if call == sysabi::SYS_SETPRIO && value > sysabi::PRIO_REALTIME { f.rax = Errno::Inval.ret(); return rsp; }
            if call == sysabi::SYS_AFFINITY && value != NONE as u64 && value as usize >= smp::online() { f.rax = Errno::Inval.ret(); return rsp; }
            let Some(t) = s.tasks.iter_mut().flatten().find(|t| t.pid == pid && !t.idle && t.state != State::Dead) else { f.rax = Errno::Srch.ret(); return rsp; };
            if pid == 0 || crate::udrv::granted(pid) || (uid != 0 && t.uid != uid) { f.rax = Errno::Perm.ret(); return rsp; }
            if call == sysabi::SYS_SETPRIO {
                if uid != 0 && value > sysabi::PRIO_NORMAL { f.rax = Errno::Perm.ret(); return rsp; }
                f.rax = t.prio as u64;
                t.prio = value as u8;
            } else {
                if uid != 0 && value == 0 { f.rax = Errno::Perm.ret(); return rsp; }
                f.rax = if t.pin == NONE { NONE as u64 } else { t.pin as u64 };
                t.pin = value as u8;
            }
            rsp
        }
        sysabi::SYS_MSYNC => {
            let t = s.tasks[cur].as_mut().unwrap();
            if t.pid == 0 || t.idle || crate::udrv::granted(t.pid) { f.rax = Errno::Perm.ret(); return rsp; }
            let Some((start, len)) = t.sp(&s.spaces).and_then(|sp| sp.files.iter().find(|(s, _, _)| *s == f.rdi).map(|(s, n, _)| (*s, *n))) else { f.rax = Errno::Inval.ret(); return rsp; };
            // Pages swapped to disk come back first (a Fault here restarts the call once they are in).
            if !t.sp_mut(&mut s.spaces).is_some_and(|sp| sp.user_buffer(start, len, false)) { f.rax = Errno::Fault.ret(); return rsp; }
            t.req = (start, len, 0, 0);
            t.svc = 11;
            t.taken = false;
            t.state = State::Grow;
            ask_kernel();
            f.rax = 0;
            switch(s, cpu, rsp)
        }
        sysabi::SYS_NICE => {
            let (me, uid, idle) = { let t = s.tasks[cur].as_ref().unwrap(); (t.pid, t.uid, t.idle) };
            let pid = if f.rdi == 0 { me } else { f.rdi as u32 };
            let value = f.rsi as i64;
            if me == 0 || idle { f.rax = Errno::Perm.ret(); return rsp; }
            if !(sysabi::NICE_MIN..=sysabi::NICE_MAX).contains(&value) { f.rax = Errno::Inval.ret(); return rsp; }
            let Some(t) = s.tasks.iter_mut().flatten().find(|t| t.pid == pid && !t.idle && t.state != State::Dead) else { f.rax = Errno::Srch.ret(); return rsp; };
            if pid == 0 || crate::udrv::granted(pid) || is_init(pid) || (uid != 0 && t.uid != uid) { f.rax = Errno::Perm.ret(); return rsp; }
            // Only the admin may make a process more favoured.
            if uid != 0 && value < t.nice as i64 { f.rax = Errno::Perm.ret(); return rsp; }
            f.rax = (t.nice as i64 + 20) as u64;
            t.nice = value as i8;
            rsp
        }
        sysabi::SYS_OVERCOMMIT => {
            let (me, uid) = { let t = s.tasks[cur].as_ref().unwrap(); (t.pid, t.uid) };
            if me == 0 { f.rax = Errno::Perm.ret(); return rsp; }
            let old = OVERCOMMIT.load(Ordering::Relaxed);
            let (mode, ratio) = (f.rdi, f.rsi);
            if mode == sysabi::OVERCOMMIT_QUERY { f.rax = old; return rsp; }
            if uid != 0 { f.rax = Errno::Perm.ret(); return rsp; }
            if mode > sysabi::OVERCOMMIT_ALWAYS || (mode == sysabi::OVERCOMMIT_HEURISTIC && !(100..=sysabi::OVERCOMMIT_RATIO_MAX).contains(&ratio)) { f.rax = Errno::Inval.ret(); return rsp; }
            let ratio = if mode == sysabi::OVERCOMMIT_HEURISTIC { ratio } else { old >> 8 };
            OVERCOMMIT.store(mode | ratio << 8, Ordering::Relaxed);
            crate::serial::write_line(&format!("proc: commit policy {} ratio {}%, limit {} pages", ["heuristic", "strict", "always"][mode as usize], ratio, commit_limit()));
            f.rax = old;
            rsp
        }
        sysabi::SYS_CPU_SHARES => {
            let (me, uid) = { let t = s.tasks[cur].as_ref().unwrap(); (t.pid, t.uid) };
            if me == 0 { f.rax = Errno::Perm.ret(); return rsp; }
            let (who, value) = (f.rdi, f.rsi);
            if who > u32::MAX as u64 - 1 { f.rax = Errno::Inval.ret(); return rsp; }
            let who = who as u32;
            let old = s.shares.iter().find(|e| e.0 == who).map_or(sysabi::SHARES_DEFAULT, |e| e.1 as u64);
            if value == 0 { f.rax = old; return rsp; }
            if uid != 0 { f.rax = Errno::Perm.ret(); return rsp; }
            if !(sysabi::SHARES_MIN..=sysabi::SHARES_MAX).contains(&value) { f.rax = Errno::Inval.ret(); return rsp; }
            if let Some(e) = s.shares.iter_mut().find(|e| e.0 == who) {
                if value == sysabi::SHARES_DEFAULT { *e = (u32::MAX, 0); } else { e.1 = value as u32; }
            } else if value != sysabi::SHARES_DEFAULT {
                let Some(e) = s.shares.iter_mut().find(|e| e.0 == u32::MAX) else { f.rax = Errno::NoSpc.ret(); return rsp; };
                *e = (who, value as u32);
            }
            f.rax = old;
            rsp
        }
        sysabi::SYS_RLIMIT_CPU => {
            let t = s.tasks[cur].as_mut().unwrap();
            if t.pid == 0 || t.idle || crate::udrv::granted(t.pid) { f.rax = Errno::Perm.ret(); return rsp; }
            if f.rdi == 0 || f.rdi > 86_400 { f.rax = Errno::Inval.ret(); return rsp; }
            let limit = t.ticks + f.rdi * 100;
            if t.cpu_limit != 0 && limit > t.cpu_limit { f.rax = Errno::Perm.ret(); return rsp; }
            t.cpu_limit = limit;
            f.rax = 0;
            rsp
        }
        sysabi::SYS_LIMIT => {
            let (me, group) = { let t = s.tasks[cur].as_ref().unwrap(); (t.pid, t.group) };
            if me == 0 || s.tasks[cur].as_ref().unwrap().idle || crate::udrv::granted(me) { f.rax = Errno::Perm.ret(); return rsp; }
            // The caller's own process, or a child process (not a thread) it started.
            let target = if f.rdi == 0 { group } else {
                match s.tasks.iter().flatten().find(|t| t.pid == f.rdi as u32 && !t.idle && t.state != State::Dead) {
                    Some(t) if t.parent == me && !t.thread => t.group,
                    Some(_) => { f.rax = Errno::Perm.ret(); return rsp; }
                    None => { f.rax = Errno::Srch.ret(); return rsp; }
                }
            };
            let v = f.rdx;
            let leader = s.tasks.iter().flatten().find(|t| t.group == target && !t.thread);
            let (ticks, mem, allow, mapped, heap) = leader.map_or((0, 0, 0, 0, 0), |t| (t.ticks, t.mem_limit, t.allow, t.sp(&s.spaces).map_or(0, |sp| sp.mapped_pages()), t.heap));
            f.rax = match f.rsi {
                sysabi::LIMIT_CPU => {
                    if v == 0 || v > 86_400 { Errno::Inval.ret() } else {
                        let limit = ticks + v * 100;
                        let cur_limit = leader.map_or(0, |t| t.cpu_limit);
                        if cur_limit != 0 && limit > cur_limit { Errno::Perm.ret() } else {
                            for t in s.tasks.iter_mut().flatten() { if t.group == target { t.cpu_limit = limit; } }
                            v
                        }
                    }
                }
                sysabi::LIMIT_MEMORY => {
                    if v < sysabi::LIMIT_MEMORY_MIN { Errno::Inval.ret() }
                    else if mem != 0 && v > mem { Errno::Perm.ret() }
                    else if mapped + heap > v { Errno::NoMem.ret() }
                    else {
                        for t in s.tasks.iter_mut().flatten() { if t.group == target { t.mem_limit = v; } }
                        v
                    }
                }
                sysabi::LIMIT_CALLS => {
                    if v > u32::MAX as u64 { Errno::Inval.ret() } else {
                        let keep = allow & v as u32;
                        for t in s.tasks.iter_mut().flatten() { if t.group == target { t.allow = keep; } }
                        keep as u64
                    }
                }
                _ => Errno::Inval.ret(),
            };
            rsp
        }
        sysabi::SYS_SET_TLS => {
            let t = s.tasks[cur].as_mut().unwrap();
            if t.pid == 0 || t.idle || crate::udrv::granted(t.pid) { f.rax = Errno::Perm.ret(); return rsp; }
            if f.rdi != 0 && !(USER_BASE..USER_BASE + (1 << 39)).contains(&f.rdi) { f.rax = Errno::Fault.ret(); return rsp; }
            t.tls = f.rdi;
            unsafe { x86_64::registers::model_specific::FsBase::write(x86_64::VirtAddr::new(t.tls)); }
            f.rax = 0;
            rsp
        }

        sysabi::SYS_MMAP | sysabi::SYS_MUNMAP | sysabi::SYS_MPROTECT | sysabi::SYS_SHM_OPEN | sysabi::SYS_SHM_UNLINK | sysabi::SYS_PAGEOUT => {
            let nr = f.rax;
            let (me, ok) = { let t = s.tasks[cur].as_ref().unwrap(); (t.pid, t.pid != 0 && !t.idle && !crate::udrv::granted(t.pid)) };
            if !ok { f.rax = Errno::Perm.ret(); return rsp; }
            let readable = |s: &mut Sched, ptr: u64, len: u64| s.tasks[cur].as_mut().unwrap().sp_mut(&mut s.spaces).is_some_and(|sp| sp.user_buffer(ptr, len, false));
            let req = match nr {
                sysabi::SYS_MMAP => {
                    let (hint, len, prot, flags, obj, extra) = (f.rdi, f.rsi, f.rdx, f.r10, f.r8, f.r9);
                    let known = sysabi::MAP_SHM | sysabi::MAP_FILE | sysabi::MAP_PRIVATE | sysabi::MAP_POPULATE | sysabi::MAP_HUGE | sysabi::MAP_FIXED | sysabi::MAP_WRITEBACK | sysabi::MAP_SHARED;
                    if flags & sysabi::MAP_SHARED != 0 && flags & sysabi::MAP_FILE == 0 { f.rax = Errno::Inval.ret(); return rsp; }
                    if flags & sysabi::MAP_WRITEBACK != 0 && (flags & sysabi::MAP_FILE == 0 || prot & sysabi::PROT_WRITE == 0) { f.rax = Errno::Inval.ret(); return rsp; }
                    let fixed = flags & sysabi::MAP_FIXED != 0;
                    if fixed != (hint != 0) || (fixed && flags & (sysabi::MAP_HUGE | sysabi::MAP_FILE) != 0) { f.rax = Errno::Inval.ret(); return rsp; }
                    let huge = flags & sysabi::MAP_HUGE != 0;
                    if huge && (flags & !(sysabi::MAP_HUGE | sysabi::MAP_POPULATE) != 0 || len % (sysabi::HUGE_PAGES * 4096) != 0) { f.rax = Errno::Inval.ret(); return rsp; }
                    let both = flags & sysabi::MAP_SHM != 0 && flags & sysabi::MAP_FILE != 0;
                    if len == 0 || len > s.tasks[cur].as_ref().and_then(|t| t.sp(&s.spaces)).map_or(sysabi::MMAP_MAX_PAGES, |sp| sp.map_limit) * 4096 || prot & !3 != 0 || prot & 1 == 0 || flags & !known != 0 || both
                        || (flags & sysabi::MAP_PRIVATE != 0 && flags & sysabi::MAP_SHM == 0) { f.rax = Errno::Inval.ret(); return rsp; }
                    if flags & sysabi::MAP_FILE != 0 && (extra == 0 || extra > 255 || !readable(s, obj, extra)) { f.rax = Errno::Fault.ret(); return rsp; }
                    // A memory limit (`limit` LIMIT_MEMORY) counts the heap and every mapping of the process.
                    let t = s.tasks[cur].as_ref().unwrap();
                    let (heap, mem_limit) = s.tasks.iter().flatten().find(|x| x.group == t.group && !x.thread).map_or((0, 0), |x| (x.heap, x.mem_limit));
                    if mem_limit != 0 && heap + t.sp(&s.spaces).map_or(0, |sp| sp.mapped_pages()) + len.div_ceil(4096) > mem_limit { f.rax = Errno::NoMem.ret(); return rsp; }
                    (len, prot, flags, obj, (extra, hint))
                }
                sysabi::SYS_MUNMAP | sysabi::SYS_MPROTECT | sysabi::SYS_PAGEOUT => {
                    if nr == sysabi::SYS_MPROTECT && (f.rdx & !7 != 0 || f.rdx & 1 == 0 || f.rdx & 6 == 6) { f.rax = Errno::Inval.ret(); return rsp; }
                    // Generating code is for signed system programs, not for apps.
                    if nr == sysabi::SYS_MPROTECT && f.rdx & sysabi::PROT_EXEC != 0 && s.tasks[cur].as_ref().unwrap().app { f.rax = Errno::Perm.ret(); return rsp; }
                    (f.rdi, f.rsi, f.rdx, 0, (0, 0))
                }
                _ => {
                    if f.rsi == 0 || f.rsi > sysabi::SHM_NAME_MAX { f.rax = Errno::Inval.ret(); return rsp; }
                    if !readable(s, f.rdi, f.rsi) { f.rax = Errno::Fault.ret(); return rsp; }
                    (f.rdi, f.rsi, f.rdx, f.r10, (0, 0))
                }
            };
            // A lazy anonymous mapping only records a region (no frame, no file, no TLB flush): made here, on the
            // caller's CPU, instead of a round trip through the kernel task (`perfbase` mmap: 4 ms a map and unmap).
            if nr == sysabi::SYS_MMAP && req.2 & (sysabi::MAP_SHM | sysabi::MAP_FILE | sysabi::MAP_HUGE | sysabi::MAP_POPULATE) == 0 {
                let pages = req.0.div_ceil(4096);
                f.rax = if committed(s).saturating_add(pages) > commit_limit() { Errno::NoMem.ret() } else {
                    match s.tasks[cur].as_mut().unwrap().sp_mut(&mut s.spaces) {
                        Some(sp) => match sp.mmap_region(pages, req.1 & 2 != 0, paging::Kind::Anon, false, false, Vec::new(), req.4 .1) { Ok(va) => va, Err(e) => e.ret() },
                        None => Errno::Fault.ret(),
                    }
                };
                return rsp;
            }
            // Unmapping or protecting pages of a single-threaded program: no other CPU holds its translations
            // (switching address spaces drops them), so it is done here with a local flush, as the kernel task
            // would do it without a shootdown. Up to 1 MiB: this holds the scheduler lock, which every CPU needs to
            // switch tasks (8 MiB took 8 ms here); larger ranges go to the kernel task.
            if (nr == sysabi::SYS_MUNMAP || nr == sysabi::SYS_MPROTECT) && req.1 <= 1 << 20 {
                let g = s.tasks[cur].as_ref().unwrap().group;
                let alone = s.tasks.iter().flatten().filter(|o| o.group == g && o.state != State::Dead && !o.idle).count() == 1;
                if alone {
                    let r = match s.tasks[cur].as_mut().unwrap().sp_mut(&mut s.spaces) {
                        Some(sp) => { sp.defer = false; if nr == sysabi::SYS_MUNMAP { sp.munmap(req.0, req.1) } else { sp.protect(req.0, req.1, req.2 & sysabi::PROT_WRITE != 0, req.2 & sysabi::PROT_EXEC != 0) } }
                        None => Err(Errno::Fault),
                    };
                    f.rax = match r { Ok(()) => 0, Err(e) => e.ret() };
                    return rsp;
                }
            }
            let t = s.tasks[cur].as_mut().unwrap();
            t.req = (req.0, req.1, req.2, req.3);
            t.req2 = req.4;
            t.svc = match nr { sysabi::SYS_MMAP => 4, sysabi::SYS_MUNMAP => 5, sysabi::SYS_MPROTECT => 6, sysabi::SYS_SHM_OPEN => 7, sysabi::SYS_PAGEOUT => 10, _ => 8 };
            t.taken = false;
            t.state = State::Grow;
            ask_kernel();
            f.rax = 0;
            switch(s, cpu, rsp)
        }
        sysabi::SYS_MEM_STAT => {
            let t = s.tasks[cur].as_ref().unwrap();
            f.rax = match f.rdi {
                sysabi::STAT_USED => user_in_use(s),
                sysabi::STAT_BUDGET => sysabi::USER_BUDGET_PAGES,
                sysabi::STAT_MAPPED => t.sp(&s.spaces).map_or(0, |p| p.mapped_pages()),
                sysabi::STAT_REGIONS => t.sp(&s.spaces).map_or(0, |p| p.regions() as u64),
                sysabi::STAT_OOM_KILLS => OOM_KILLS.load(Ordering::Relaxed),
                sysabi::STAT_FAULTS => paging::FAULTS.load(Ordering::Relaxed),
                sysabi::STAT_SHM_PAGES => crate::shm::total_pages(),
                sysabi::STAT_SWAPPED => t.sp(&s.spaces).map_or(0, |p| p.swapped_pages()),
                sysabi::STAT_SWAP_BYTES => crate::swap::RAM_BYTES.load(Ordering::Relaxed),
                sysabi::STAT_SWAP_INS => paging::SWAP_INS.load(Ordering::Relaxed),
                sysabi::STAT_HUGE => t.sp(&s.spaces).map_or(0, |p| p.huge_pages()),
                sysabi::STAT_RECLAIMED => crate::swap::RECLAIMED.load(Ordering::Relaxed),
                sysabi::STAT_DISK_PAGES => crate::swap::DISK_PAGES.load(Ordering::Relaxed),
                sysabi::STAT_DISK_READS => crate::swap::DISK_READS.load(Ordering::Relaxed),
                sysabi::STAT_SHOOTDOWNS => smp::SHOOTDOWNS.load(Ordering::Relaxed),
                sysabi::STAT_SCHED_PASSES => SCHED_PASSES.load(Ordering::Relaxed),
                sysabi::STAT_TIMER_SCANS => TIMER_SCANS.load(Ordering::Relaxed),
                sysabi::STAT_RESCHEDS => smp::RESCHEDS.load(Ordering::Relaxed),
                sysabi::STAT_WAKES => wake_latency().0,
                sysabi::STAT_WAKE_AVG_US => wake_latency().1,
                sysabi::STAT_WAKE_MAX_US => wake_latency().2,
                sysabi::STAT_PREEMPTS => PREEMPTS.load(Ordering::Relaxed),
                sysabi::STAT_BELLS => BELLS.load(Ordering::Relaxed),
                sysabi::STAT_COMMITTED => committed(s),
                sysabi::STAT_COMMIT_LIMIT => commit_limit(),
                sysabi::STAT_SYNC_RECLAIMED => SYNC_RECLAIMED.load(Ordering::Relaxed),
                sysabi::STAT_DISK_WRITES => crate::swap::DISK_WRITES.load(Ordering::Relaxed),
                sysabi::STAT_BC_HITS..=sysabi::STAT_BC_DEV_READS => crate::bcache_stats()[(f.rdi - sysabi::STAT_BC_HITS) as usize],
                sysabi::STAT_IO_SERVED => IO_SERVED.load(Ordering::Relaxed),
                sysabi::STAT_IO_DEFERRED => IO_DEFERRED.load(Ordering::Relaxed),
                sysabi::STAT_AIO_DONE => AIO_DONE.load(Ordering::Relaxed),
                sysabi::STAT_HEAP_FREE => { let (u, t) = crate::heap::stats(); (t.saturating_sub(u) / 4096) as u64 }
                _ => Errno::Inval.ret(),
            };
            rsp
        }
        SYS_END => {
            let t = s.tasks[cur].as_mut().unwrap();
            if t.pid == 0 || t.idle { f.rax = u64::MAX; return rsp; }
            t.state = State::Dead;
            t.died = TICKS.load(Ordering::Relaxed);
            if t.fault.0 == 0 { t.code = f.rdi as i32 as i64; }
            // The process ending (or any thread faulting) takes its threads with it.
            if !t.thread || t.fault.0 != 0 { let (g, c) = (t.group, t.code); end_group(s, g, c); }
            switch(s, cpu, rsp)
        }
        _ => { f.rax = u64::MAX; rsp }
    }
}

/// Ends every thread of process `group`.
fn end_group(s: &mut Sched, group: u32, code: i64) {
    let now = TICKS.load(Ordering::Relaxed);
    for t in s.tasks.iter_mut().flatten() {
        if t.group == group && t.thread && t.state != State::Dead { t.state = State::Dead; t.code = code; t.died = now; }
    }
}

/// Queues a message (sender `from`, 0 for the kernel) and wakes a receiver blocked in `msg_recv`. False if the queue is full.
fn queue_message(dst: &mut Task, spaces: &Spaces, from: u32, data: &[u8]) -> bool {
    if dst.mcount as usize >= sysabi::MSG_DEPTH { return false; }
    let n = data.len().min(sysabi::MSG_MAX);
    let slot = (dst.mhead as usize + dst.mcount as usize) % sysabi::MSG_DEPTH;
    dst.mbox[slot][..4].copy_from_slice(&from.to_le_bytes());
    dst.mbox[slot][4..4 + n].copy_from_slice(&data[..n]);
    dst.mlen[slot] = n as u8;
    dst.mcount += 1;
    // A receiver blocked in msg_recv gets the message now.
    if let State::MsgWait(_) = dst.state {
        let (p, c) = (dst.req.0, dst.req.1);
        let r = pop_message(dst, spaces, p, c);
        unsafe { (*(dst.rsp as *mut Frame)).rax = r; }
        if r == Errno::MsgSize.ret() { /* stays queued; the receiver's buffer was too small */ }
        dst.state = State::Ready; woke();
        if dst.service { dst.woke_tsc = rdtsc(); }
    }
    if let State::ChanWait(_) = dst.state { if dst.cmail { restart_wait(dst); } }
    true
}

/// Wakes a task blocked in `chan_wait` by making it issue the call again (it then finds what is ready, or
/// blocks again until the same deadline).
fn restart_wait(t: &mut Task) {
    let f = unsafe { &mut *(t.rsp as *mut Frame) };
    f.rax = sysabi::SYS_CHAN_WAIT;
    f.rip -= 2;
    t.state = State::Ready;
    woke();
}
/// Something happened on channel `chan`: wakes the tasks waiting on it.
fn wake_chan(s: &mut Sched, chan: u32) {
    for t in s.tasks.iter_mut().flatten() {
        if let State::ChanWait(_) = t.state { if t.cwait.contains(&chan) { restart_wait(t); } }
    }
}
/// Kernel address of the futex word at `addr` (4-byte aligned, so it lies in one page). With `write`, the program
/// itself must be able to write there: a copy-on-write page is copied first, and a read-only one is refused.
fn futex_word(sp: &mut Space, addr: u64, write: bool) -> Option<u64> {
    if !sp.user_buffer(addr, 4, write) { return None; }
    if write { sp.translate_w(addr) } else { sp.translate(addr) }
}
/// Copies `len` bytes in from user space (the caller checked the range).
fn user_copy(sp: &Space, ptr: u64, len: u64) -> Option<Vec<u8>> {
    let mut v = Vec::new();
    v.try_reserve_exact(len as usize).ok()?;
    for i in 0..len { v.push(unsafe { *(sp.translate(ptr + i)? as *const u8) }); }
    Some(v)
}
fn copy_out(sp: &Space, ptr: u64, data: &[u8]) -> bool {
    for (i, b) in data.iter().enumerate() { match sp.translate_w(ptr + i as u64) { Some(a) => unsafe { *(a as *mut u8) = *b }, None => return false } }
    true
}

/// A message from the kernel (sender pid 0, which no process can forge). False if `to` is gone or its queue is full.
/// Like `kernel_send`, but only while `to`'s mailbox keeps `free` slots after it, so the kernel never crowds out
/// the messages of a server's own clients.
pub fn kernel_send_leaving(to: u32, data: &[u8], free: usize) -> bool {
    without_interrupts(|| {
        let mut lock = SCHED.lock(); let s = &mut *lock;
        match s.tasks.iter_mut().flatten().find(|t| t.pid == to && t.pid != 0 && !t.idle && t.state != State::Dead) {
            Some(t) if (t.mcount as usize) + 1 + free <= sysabi::MSG_DEPTH => queue_message(t, &s.spaces, 0, data),
            _ => false,
        }
    })
}
pub fn kernel_send(to: u32, data: &[u8]) -> bool {
    without_interrupts(|| {
        let mut lock = SCHED.lock(); let s = &mut *lock;
        match s.tasks.iter_mut().flatten().find(|t| t.pid == to && t.pid != 0 && !t.idle && t.state != State::Dead) {
            Some(t) => queue_message(t, &s.spaces, 0, data),
            None => false,
        }
    })
}

/// Unit table the service manager last published with `svc_report`.
static SVC_REPORT: crate::klock::Mutex<([u8; sysabi::SVC_REPORT_MAX], usize)> = crate::klock::Mutex::new(([0; sysabi::SVC_REPORT_MAX], 0));
pub fn service_report() -> String {
    // With interrupts off, so a syscall on this CPU cannot spin on a lock the kernel holds.
    let (buf, n) = without_interrupts(|| { let r = SVC_REPORT.lock(); (r.0, r.1) });
    String::from_utf8_lossy(&buf[..n]).into_owned()
}
pub fn clear_service_report() { without_interrupts(|| { SVC_REPORT.lock().1 = 0; SVC_DETAIL.lock().1 = 0; }); }

/// Per-unit details the service manager last published (`svc_report` kind `SVC_DETAIL`).
static SVC_DETAIL: crate::klock::Mutex<([u8; sysabi::SVC_DETAIL_MAX], usize)> = crate::klock::Mutex::new(([0; sysabi::SVC_DETAIL_MAX], 0));
/// The block of `services status <unit>`: the lines of that unit's details, or None if initd did not publish it.
pub fn service_detail(unit: &str) -> Option<Vec<String>> {
    let text = without_interrupts(|| { let r = SVC_DETAIL.lock(); String::from_utf8_lossy(&r.0[..r.1]).into_owned() });
    let head = format!("unit {}", unit);
    let mut lines = text.lines().skip_while(|l| *l != head);
    let first = lines.next()?;
    let mut v = alloc::vec![String::from(first)];
    v.extend(lines.take_while(|l| !l.starts_with("unit ")).map(String::from));
    Some(v)
}

/// Copies the oldest queued message into the task's buffer; returns its length or a negative errno.
fn pop_message(t: &mut Task, spaces: &Spaces, ptr: u64, cap: u64) -> u64 {
    let slot = t.mhead as usize;
    let n = t.mlen[slot] as usize + 4;
    let Some(sp) = t.sp(spaces) else { return Errno::Fault.ret(); };
    if (cap as usize) < n { return Errno::MsgSize.ret(); }
    for i in 0..n {
        let Some(a) = sp.translate_w(ptr + i as u64) else { return Errno::Fault.ret(); };
        unsafe { *(a as *mut u8) = t.mbox[slot][i]; }
    }
    t.mhead = ((slot + 1) % sysabi::MSG_DEPTH) as u8;
    t.mcount -= 1;
    n as u64
}


// ---------------------------------------------------------------- memory budget and out-of-memory policy
static OOM_KILLS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
/// Free kernel heap below which the system counts as out of memory.
const HEAP_RESERVE: usize = 16 << 20;
/// How long a program may wait for a page on disk, in ticks, before it is ended.
const PAGEIN_TICKS: u64 = 1500;
/// Background reclaim starts when user memory passes three quarters of the budget.
/// Pages taken from programs running on other CPUs while a request waited for room (`mem_stat` 22).
pub static SYNC_RECLAIMED: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
const HIGH_WATER: u64 = sysabi::USER_BUDGET_PAGES / 4 * 3;

/// User pages in use: resident pages of live address spaces plus shared objects.
/// System servers (`mark_service`: drivers, file systems, media, network, power, desktop) are not counted: each
/// has its own map limit, and they hold what the kernel held for them before they moved out.
fn user_in_use(s: &Sched) -> u64 {
    s.tasks.iter().flatten().filter(|t| t.state != State::Dead && !t.service).filter_map(|t| t.own(&s.spaces)).map(|sp| sp.pages() as u64).sum::<u64>() + crate::shm::total_pages()
}
/// Pages promised to all processes: their mappings (whether touched or not) and grown heaps, plus shared objects.
/// Commit policy (`overcommit`): mode and ratio in percent.
static OVERCOMMIT: AtomicU64 = AtomicU64::new(sysabi::OVERCOMMIT_HEURISTIC | sysabi::OVERCOMMIT_RATIO_DEFAULT << 8);
/// The most pages all processes may be promised under the current policy and swap space.
fn commit_limit() -> u64 {
    let p = OVERCOMMIT.load(Ordering::Relaxed);
    let swap = crate::swap::DISK_CAPACITY.load(Ordering::Relaxed);
    match p & 0xff {
        sysabi::OVERCOMMIT_STRICT => sysabi::USER_BUDGET_PAGES + swap,
        sysabi::OVERCOMMIT_ALWAYS => u64::MAX,
        _ => sysabi::USER_BUDGET_PAGES * (p >> 8) / 100 + swap,
    }
}
fn committed(s: &Sched) -> u64 {
    s.tasks.iter().flatten().filter(|t| t.state != State::Dead && !t.service && t.own(&s.spaces).is_some()).map(|t| t.own(&s.spaces).unwrap().mapped + t.heap).sum::<u64>() + crate::shm::total_pages()
}
fn over_budget(s: &Sched, extra: u64) -> bool {
    // Pages come from the RAM frame pool first and the heap after it: both count as room.
    let (used, total) = crate::heap::stats();
    let (rused, rtotal) = crate::paging::ram_frames();
    let room = total.saturating_sub(used) + rtotal.saturating_sub(rused) as usize;
    user_in_use(s) + extra > sysabi::USER_BUDGET_PAGES || room < HEAP_RESERVE + (extra as usize) * 4096
}
/// The ordinary-user process holding the most memory. The kernel, drivers, system servers (file systems, media, desktop), the admin's processes, the shell and the service manager are never chosen.
fn oom_victim(s: &Sched) -> Option<usize> {
    let mut best: Option<(usize, u64)> = None;
    for (i, t) in s.tasks.iter().enumerate() {
        let Some(t) = t else { continue };
        let Some(sp) = t.own(&s.spaces) else { continue };
        if t.state == State::Dead || t.pid == 0 || is_init(t.pid) || t.idle || t.uid == 0 || t.service || text(&t.name) == "aush" || crate::udrv::granted(t.pid) { continue; }
        let n = sp.pages() as u64;
        if n > 0 && best.is_none_or(|(_, b)| n >= b) { best = Some((i, n)); }
    }
    best.map(|(i, _)| i)
}
#[derive(PartialEq, Eq)]
enum Room { Ok, SelfKilled, Refused, Wait }
/// Makes room for `extra` pages by ending the biggest ordinary-user process, instead of refusing the request.
/// `me` is the pid asking; if it is the one ended the answer is `SelfKilled`.
/// Swaps out pages of processes that are ready, sleeping or blocked in a call (not the buffers of the call itself). Spaces running on another CPU are only touched when `deferred`: their pages go to limbo and the caller must run a TLB shootdown and `finish_limbo`.
/// Returns the pages freed.
fn reclaim(s: &mut Sched, want: u64, deferred: bool) -> u64 {
    let cpu = smp::cpu() as u8;
    let mut c: Vec<(usize, usize, bool, Vec<(u64, u64)>)> = Vec::new();
    for (i, t) in s.tasks.iter().enumerate() {
        let Some(t) = t else { continue };
        let Some(sp) = t.own(&s.spaces) else { continue };
        // System servers (file systems, media, desktop) are left alone: the kernel reads and writes their buffers directly.
        if t.idle || t.pid == 0 || t.service || crate::udrv::granted(t.pid) { continue; }
        // Programs blocked in a call are fine: the buffers the kernel still has to fill or read stay put (see `pins`).
        // Service requests in flight (memory setup, drivers) read their buffers at once, so those are left alone.
        if s.tasks.iter().flatten().any(|o| o.group == t.group && matches!(o.state, State::Grow | State::Driver | State::Dead) && o.pid != 0) { continue; }
        let busy = (t.on != NONE && t.on != cpu) || s.tasks.iter().flatten().any(|o| o.group == t.group && o.on != NONE && o.on != cpu);
        if busy && !deferred { continue; }
        let mut pins: Vec<(u64, u64)> = Vec::new();
        for o in s.tasks.iter().flatten().filter(|o| o.group == t.group) {
            match o.state {
                State::Input => pins.push((o.req.0, o.req.1)),
                State::Call => { pins.push((o.req.0, o.req.1)); pins.push((o.req.2, o.req.3)); }
                State::MsgWait(_) => pins.push((o.req.0, o.req.1.max(1))),
                State::WaitChild(_) => pins.push((o.req.0, 8)),
                _ => {}
            }
        }
        c.push((i, sp.pages(), busy, pins));
    }
    c.sort_by(|a, b| b.1.cmp(&a.1));
    let mut got = 0;
    for pass in 0..2 {
        for (i, _, busy, pins) in c.iter().map(|x| (x.0, x.1, x.2, &x.3)) {
            if got >= want { break; }
            if let Some(sp) = s.tasks[i].as_mut().and_then(|t| t.own_mut(&mut s.spaces)) { got += if busy { sp.reclaim_limbo(want - got, pass == 1, pins) } else { sp.reclaim(want - got, pass == 1, pins) }; }
        }
        if got >= want { break; }
    }
    crate::swap::RECLAIMED.fetch_add(got, Ordering::Relaxed);
    got
}
/// Whether a memory request of task `i` may still wait for limbo pages (2 seconds from its first wait).
fn mem_may_wait(s: &mut Sched, i: usize) -> bool {
    let now = TICKS.load(Ordering::Relaxed);
    let Some(t) = s.tasks[i].as_mut() else { return false };
    if t.nowait == 0 { t.nowait = now.max(1); }
    now <= t.nowait + 200
}
fn make_room(s: &mut Sched, me: u32, extra: u64) -> Room { make_room_wait(s, me, extra, false) }
/// `make_room`, where the caller can try again shortly (`Room::Wait`): pages just taken from programs running on
/// other CPUs are still in limbo until the kernel task's next TLB shootdown, so their frames are not free yet.
fn make_room_wait(s: &mut Sched, me: u32, extra: u64, may_wait: bool) -> Room {
    if over_budget(s, extra) {
        let over = (user_in_use(s) + extra).saturating_sub(sysabi::USER_BUDGET_PAGES);
        reclaim(s, over.max(1) + 32, false);
    }
    if over_budget(s, extra) {
        // Synchronous reclaim from running programs: their pages go to limbo now (the entries are cleared
        // atomically, the frames are kept until every CPU has flushed), so nobody has to be ended for them.
        let over = (user_in_use(s) + extra).saturating_sub(sysabi::USER_BUDGET_PAGES);
        let got = reclaim(s, over.max(1) + 32, true);
        SYNC_RECLAIMED.fetch_add(got, Ordering::Relaxed);
        if over_budget(s, extra) && may_wait && (got > 0 || crate::swap::LIMBO.load(Ordering::Relaxed) > 0) { return Room::Wait; }
    }
    for _ in 0..4 {
        if !over_budget(s, extra) { return Room::Ok; }
        let Some(i) = oom_victim(s) else { return Room::Refused };
        let now = TICKS.load(Ordering::Relaxed);
        let (pid, group) = { let v = s.tasks[i].as_mut().unwrap(); v.state = State::Dead; v.code = sysabi::EXIT_OOM; v.died = now; (v.pid, v.group) };
        end_group(s, group, sysabi::EXIT_OOM);
        OOM_KILLS.fetch_add(1, Ordering::Relaxed);
        if pid == me || s.tasks.iter().flatten().any(|t| t.pid == me && t.group == group) { return Room::SelfKilled; }
    }
    if over_budget(s, extra) { Room::Refused } else { Room::Ok }
}

/// Result of trying to resolve a user page fault without killing the task.
pub enum Resolved { Handled, NotMine, Oom }

/// Demand paging and copy-on-write for the mmap area. Never allocates: frames come from a pool the kernel task keeps full.
pub fn demand_fault(f: &x86_64::structures::idt::InterruptStackFrame, addr: u64, code: x86_64::structures::idt::PageFaultErrorCode) -> Resolved {
    use x86_64::structures::idt::PageFaultErrorCode as E;
    if f.code_segment.0 & 3 != 3 { return Resolved::NotMine; }
    let (write, exec, prot) = (code.contains(E::CAUSED_BY_WRITE), code.contains(E::INSTRUCTION_FETCH), code.contains(E::PROTECTION_VIOLATION));
    if code.contains(E::MALFORMED_TABLE) { return Resolved::NotMine; }
    let cpu = smp::cpu();
    let mut lock = SCHED.lock(); let s = &mut *lock;
    let cur = s.cur[cpu];
    let (pid, uid) = { let t = s.tasks[cur].as_ref().unwrap(); (t.pid, t.uid) };
    let Some(sp) = s.tasks[cur].as_mut().unwrap().sp_mut(&mut s.spaces) else { return Resolved::NotMine };
    if !prot && uid != 0 && !exec {
        // A page about to be filled counts against the system budget first.
        if sp.is_guard(addr) { s.tasks[cur].as_mut().unwrap().guard = true; return Resolved::NotMine; }
        if over_budget(s, 1) {
            // Wait (by retrying the fault) up to 2 seconds for pages taken from running programs to be freed.
            let now = TICKS.load(Ordering::Relaxed);
            let t = s.tasks[cur].as_ref().unwrap();
            let may_wait = t.nowait == 0 || now <= t.nowait + 200;
            match make_room_wait(s, pid, 1, may_wait) {
                Room::Ok => {}
                Room::Wait => { let t = s.tasks[cur].as_mut().unwrap(); if t.nowait == 0 { t.nowait = now.max(1); } return Resolved::Handled; }
                _ => return Resolved::Oom,
            }
        }
    }
    let injected = !prot && crate::faultinj::fail_named(crate::faultinj::Point::PageIn, &s.tasks[cur].as_ref().unwrap().name);
    let Some(sp) = s.tasks[cur].as_mut().unwrap().sp_mut(&mut s.spaces) else { return Resolved::NotMine };
    match if injected { paging::Fault::NoFrame } else { sp.fault_in(addr, write, exec) } {
        paging::Fault::Mapped if prot && !write => Resolved::NotMine,
        paging::Fault::Mapped => { s.tasks[cur].as_mut().unwrap().nowait = 0; Resolved::Handled }
        paging::Fault::NoFrame => {
            let now = TICKS.load(Ordering::Relaxed);
            let t = s.tasks[cur].as_mut().unwrap();
            let r = if t.nowait == 0 { t.nowait = now.max(1); Resolved::Handled } else if now > t.nowait + 200 { Resolved::Oom } else { Resolved::Handled };
            // The pool ran dry between two desktop passes: take a few frames here, without waiting for any lock,
            // rather than leave the program stalled until the next pass.
            drop(lock);
            if matches!(r, Resolved::Handled) { paging::pool_refill_nowait(32); }
            r
        }
        paging::Fault::Wait => {
            let now = TICKS.load(Ordering::Relaxed);
            let _ = crate::swap::take_want();
            let t = s.tasks[cur].as_mut().unwrap();
            t.pagein = addr & !0xFFF;
            if pagein_wait(t, t.pagein, now) { Resolved::Handled } else { Resolved::NotMine }
        }
        paging::Fault::Guard => { s.tasks[cur].as_mut().unwrap().guard = true; Resolved::NotMine }
        paging::Fault::Segv => Resolved::NotMine,
    }
}

/// Kernel-mode landing pad for a faulting user task: ends it via the gate.
extern "sysv64" fn fault_exit() -> ! {
    loop { unsafe { core::arch::asm!("int 0x80", in("rax") SYS_END, in("rdi") -11i64 as u64) }; }
}

/// Called by the fault handlers. If the fault came from ring 3, the task is
/// marked faulted and the interrupt frame is redirected so that `iretq`
/// lands in `fault_exit`; returns false for kernel faults (which panic).
/// Fault kinds besides the CPU's vector numbers (vector 0, divide error, would read as "no fault").
/// General registers of the last user-mode fault on each CPU (rax, rbx, rcx, rdx, rsi, rdi, rbp, r8 to r15),
/// written by the fault stubs in `arch::idt` before the handler runs.
static FAULT_REGS: [[AtomicU64; 15]; MAXCPU] = [const { [const { AtomicU64::new(0) }; 15] }; MAXCPU];
/// Called by the fault stubs with the registers they pushed.
pub extern "sysv64" fn fault_snapshot(regs: *const [u64; 15]) {
    let regs = unsafe { &*regs };
    let slot = &FAULT_REGS[smp::cpu().min(MAXCPU - 1)];
    for (s, v) in slot.iter().zip(regs) { s.store(*v, Ordering::Relaxed); }
}
pub const FAULT_DIVIDE: u64 = 0x100;
pub const FAULT_CFI: u64 = 0x101;
pub fn user_fault(f: &mut x86_64::structures::idt::InterruptStackFrame, kind: u64, addr: u64) -> bool { user_fault_code(f, kind, addr, -11) }
/// Like `user_fault`, with the exit code the process is given.
pub fn user_fault_code(f: &mut x86_64::structures::idt::InterruptStackFrame, kind: u64, addr: u64, exit: i64) -> bool {
    if f.code_segment.0 & 3 != 3 { return false; }
    let cpu = smp::cpu();
    let top = {
        let mut lock = SCHED.lock(); let s = &mut *lock;
        let cur = s.cur[cpu];
        let t = s.tasks[cur].as_mut().unwrap();
        let rip = f.instruction_pointer.as_u64();
        // A control-flow integrity check (KCFI) that failed: `je +2; ud2` before the indirect call.
        let cfi = kind == 6 && t.sp(&s.spaces).is_some_and(|sp| {
            let at = |a: u64| sp.translate(a).map(|p| unsafe { *(p as *const u8) });
            at(rip.wrapping_sub(2)) == Some(0x74) && at(rip.wrapping_sub(1)) == Some(0x02) && at(rip) == Some(0x0F) && at(rip + 1) == Some(0x0B)
        });
        let (kind, exit) = if cfi { (FAULT_CFI, sysabi::EXIT_CFI) } else { (kind, exit) };
        t.fault = (kind, addr, rip);
        t.fault_ctx = (f.stack_pointer.as_u64(), f.cpu_flags.bits());
        for (r, s) in t.fault_regs.iter_mut().zip(&FAULT_REGS[cpu.min(MAXCPU - 1)]) { *r = s.load(Ordering::Relaxed); }
        t.code = exit;
        t.kstack_top
    };
    let sel = gdt::selectors();
    unsafe {
        f.as_mut().update(|v| {
            v.instruction_pointer = x86_64::VirtAddr::new(fault_exit as usize as u64);
            v.code_segment = sel.kcode;
            v.stack_segment = sel.kdata;
            v.stack_pointer = x86_64::VirtAddr::new(top - 256 - 8);
            v.cpu_flags = x86_64::registers::rflags::RFlags::from_bits_truncate(0x2);
        });
    }
    true
}

// ---------------------------------------------------------------- ELF loader
/// Fills a program's pages before it first runs. The one place that writes through `translate`: code pages are
/// never mapped writable, and the space is new, so nothing in it is shared or chosen by a running program.
fn copy_in(sp: &Space, va: u64, data: &[u8]) -> Result<(), &'static str> {
    let mut i = 0;
    while i < data.len() {
        let pos = va.checked_add(i as u64).ok_or("segment address overflow")?;
        let a = sp.translate(pos).ok_or("segment not mapped")?;
        let room = (4096 - (pos & 0xFFF)) as usize;
        let n = room.min(data.len() - i);
        unsafe { core::ptr::copy_nonoverlapping(data.as_ptr().add(i), a as *mut u8, n) };
        i += n;
    }
    Ok(())
}

#[path = "../../abi/elf.rs"]
mod elf;

impl elf::Target for Space {
    fn map(&mut self, va: u64, writable: bool, exec: bool) -> Result<(), &'static str> { self.map_user(va, writable, exec) }
    fn write(&mut self, va: u64, data: &[u8]) -> Result<(), &'static str> { copy_in(self, va, data) }
    fn writable(&mut self, va: u64, len: u64) -> bool { self.user_buffer(va, len, true) }
    fn seal(&mut self, va: u64, len: u64) { self.seal_readonly(va, len) }
}

/// Loads an ELF64 x86-64 executable (static or static-PIE). Returns the entry point.
fn load(image: &[u8], sp: &mut Space, slide: u64) -> Result<u64, &'static str> {
    elf::load(image, sp, &elf::Layout { pie_bias: LOAD_BIAS + slide, low: USER_BASE, high: DEV_BASE, max_bytes: 256 << 20 })
}

/// Creates a user process from an ELF image.
pub fn spawn(name: &str, elf: &[u8], uid: u32, user: &str) -> Result<u32, String> { spawn_as(name, elf, uid, user, false) }

/// Like `spawn`, but the process waits until `release` (so the kernel can
/// grant it a device before its first instruction).
pub fn spawn_held(name: &str, elf: &[u8], uid: u32, user: &str) -> Result<u32, String> { spawn_as(name, elf, uid, user, true) }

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
static NUDGE_PARKED: [AtomicU32; 8] = [const { AtomicU32::new(0) }; 8];
static NUDGE_ANY: AtomicBool = AtomicBool::new(false);

fn park_nudge(pid: u32) {
    if !NUDGE_PARKED.iter().any(|p| p.load(Ordering::Relaxed) == pid) {
        // When every slot is taken the wake-up is lost; the task still wakes at the end of its sleep.
        let _ = NUDGE_PARKED.iter().find(|p| p.compare_exchange(0, pid, Ordering::Relaxed, Ordering::Relaxed).is_ok());
    }
    NUDGE_ANY.store(true, Ordering::Release);
}

fn wake_sleeper(s: &mut Sched, pid: u32) {
    if let Some(t) = find(&mut s.tasks, pid) {
        match t.state {
            State::Sleeping(u) if u != u64::MAX => { t.state = State::Ready; woke(); if t.service { t.woke_tsc = rdtsc(); } }
            State::Sleeping(_) | State::Dead => {}
            _ => t.nudged = true,
        }
    }
}

/// Delivers parked wake-ups (scheduler lock held).
fn deliver_parked(s: &mut Sched) {
    if !NUDGE_ANY.swap(false, Ordering::Acquire) { return; }
    for p in &NUDGE_PARKED {
        let pid = p.swap(0, Ordering::Relaxed);
        if pid != 0 { wake_sleeper(s, pid); }
    }
}

/// `exec`: moves the held, never-run process `new` (just made from the program to run) into `caller`, which waits
/// in its setup request. The caller keeps its pid, parent, group, session, user, handles, messages, blocked
/// signals and limits (its filter and path limits can only narrow); it gets the new program's address space,
/// image, first instruction and stack, and `args`. Handled signals go back to their default. The old address
/// space and the empty shell of `new` are freed after the lock. False (and `new` ended) if the caller is gone.
fn exec_into(caller: u32, new: u32, args: Vec<u8>) -> bool {
    let (old, shell, ok) = without_interrupts(|| {
        let mut lock = SCHED.lock(); let s = &mut *lock;
        let ci = s.tasks.iter().position(|t| t.as_ref().is_some_and(|t| t.pid == new && !t.idle));
        let ti = s.tasks.iter().position(|t| t.as_ref().is_some_and(|t| t.pid == caller && !t.idle && t.state == State::Grow));
        let (Some(ci), Some(ti)) = (ci, ti) else {
            if let Some(ci) = ci { let c = s.tasks[ci].as_mut().unwrap(); c.state = State::Dead; c.code = -9; c.died = TICKS.load(Ordering::Relaxed); }
            return (None, None, false);
        };
        let mut c = s.tasks[ci].take().unwrap();
        let t = s.tasks[ti].as_mut().unwrap();
        // The saved user frame: the new program's first instruction, stack, flags and clean registers.
        unsafe { core::ptr::copy_nonoverlapping(c.rsp as *const Frame, t.rsp as *mut Frame, 1); }
        // Threads cannot share the old space here: `exec` is refused while any live.
        let old = core::mem::replace(&mut t.space, c.space.take()).and_then(|id| s.spaces.take(id));
        t.cr3 = c.cr3; t.hbase = c.hbase; t.heap = 0; t.tls = 0;
        t.name = c.name; t.image = c.image;
        // An app that replaces itself stays that app, with no more than it had; a plain program takes on the new one's.
        if !t.app { t.declared = c.declared; t.app = c.app; t.appname = c.appname; }
        t.fault = (0, 0, 0); t.fault_ctx = (0, 0); t.guard = false; t.pagein = 0; t.pwait = (0, 0, 0); t.nowait = 0;
        t.allow &= c.allow; t.strict |= c.strict;
        if t.veil.is_none() { t.veil = c.veil.take(); }
        for h in t.sig_handlers.iter_mut() { if *h > sysabi::SIG_IGN { *h = sysabi::SIG_DFL; } }
        t.sig_tramp = 0; t.in_handler = false;
        t.args = args;
        t.state = State::Ready;
        woke();
        (old, Some(c), true)
    });
    drop(old);
    drop(shell);
    ok
}

/// Gives a held process its argument and environment block (read with `args`).
pub fn set_args(pid: u32, args: &[u8]) {
    let v = args[..args.len().min(sysabi::ARGS_MAX as usize)].to_vec();
    without_interrupts(|| { if let Some(t) = find(&mut SCHED.lock().tasks, pid) { t.args = v; } })
}
pub fn release(pid: u32) {
    without_interrupts(|| { let mut lock = SCHED.lock(); let s = &mut *lock; if let Some(t) = find(&mut s.tasks, pid) { if t.state == State::Sleeping(u64::MAX) { t.state = State::Ready; woke(); } } })
}

/// A setup request from a user-mode driver: (syscall, three arguments).
pub struct DrvReq { pub pid: u32, pub op: u64, pub a: u64, pub b: u64, pub c: u64 }

/// Unix time at boot (seconds), set once by the kernel from the real-time clock.
static BOOT_UNIX: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
pub fn set_boot_unix(now: u64) { BOOT_UNIX.store(now.saturating_sub(TICKS.load(Ordering::Relaxed) / 100), Ordering::Relaxed); update_time_page(TICKS.load(Ordering::Relaxed)); }

/// Serves the setup calls that allocate (`mem_grow`, `mem_shrink`, `spawn`, `thread`, `mmap`, `munmap`,
/// `mprotect`, `shm_open`, `shm_unlink`) for the kernel task, which owns the heap, and keeps the page-fault
/// frame pool full. `spawner(name, image, uid, user)` starts a signed system program by name, or the signed program or package `image` read from a file (by `filer`, with the caller's rights), for a user; `filer` reads a file for
/// `mmap` with the caller's rights (or refuses).
/// What `serve_memory` asks of a file.
/// What the kernel task asks of a file for a program: map it, map it shared and writable (the write check too),
/// start it, or write mapped bytes back.
pub enum FileOp<'a> { Map, MapWrite, Exec, Write(&'a [u8]) }
pub fn serve_memory(spawner: &mut dyn FnMut(&str, Option<&[u8]>, u32, &str) -> Result<u32, Errno>, filer: &mut dyn FnMut(u32, &str, u32, &str, FileOp) -> Result<Vec<u8>, Errno>) {
    serve_memory_of(None, false, spawner, filer)
}

/// True once if a request or a server rang the kernel's doorbell since the last look.
pub fn take_bell() -> bool { BELL.swap(false, Ordering::AcqRel) }

/// `serve_memory` for one process only (its requests that need files or new processes are refused): for kernel
/// code that waits on a program it started, while the desktop loop is not running.
pub fn serve_memory_only(pid: u32) {
    serve_memory_of(Some(pid), false, &mut |_, _, _, _| Err(Errno::Perm), &mut |_, _, _, _, _| Err(Errno::Perm));
    flush_kick();
}

/// Every process's requests that need no file and no new process (anonymous and shared mappings, unmapping,
/// protection, heap growth, page-out, shared objects); the rest wait for `serve_memory`. For kernel code that waits
/// a long time (the desktop loop while `desktopd` draws): a program's `munmap` used to wait for the end of that
/// pass, 30 to 35 us a page for 8 MiB.
pub fn serve_memory_quick() {
    serve_memory_of(None, true, &mut |_, _, _, _| Err(Errno::Perm), &mut |_, _, _, _, _| Err(Errno::Perm));
    flush_kick();
}

fn serve_memory_of(only: Option<u32>, quick: bool, spawner: &mut dyn FnMut(&str, Option<&[u8]>, u32, &str) -> Result<u32, Errno>, filer: &mut dyn FnMut(u32, &str, u32, &str, FileOp) -> Result<Vec<u8>, Errno>) {
    struct Job { pid: u32, kind: u8, name: String, uid: u32, user: String, req: (u64, u64, u64, u64), group: u32, space: Option<SpaceId>, cr3: u64, prio: u8, nice: i8, tname: [u8; 16], data: Vec<u8> }
    paging::pool_refill();
    let mut jobs: Vec<Job> = Vec::new();
    let user_bytes = |sp: &Space, ptr: u64, len: u64| -> Vec<u8> {
        let mut v = Vec::new();
        for i in 0..len { match sp.translate(ptr + i) { Some(a) => v.push(unsafe { *(a as *const u8) }), None => break } }
        v
    };
    let mut pending: Vec<(u32, u64)> = Vec::new();
    without_interrupts(|| {
        let mut lock = SCHED.lock(); let s = &mut *lock;
        for i in 0..MAX {
            // Does the process have other live threads (which may be running on other CPUs)?
            let multi = match s.tasks[i].as_ref() {
                Some(t) if t.state == State::Grow && !t.taken && t.on == NONE => { let g = t.group; s.tasks.iter().flatten().filter(|o| o.group == g && o.state != State::Dead && !o.idle).count() > 1 }
                _ => false,
            };
            let Some(t) = s.tasks[i].as_mut() else { continue };
            if t.state != State::Grow || t.taken || t.on != NONE { continue; }
            if only.is_some_and(|p| t.group != p) { continue; }
            if quick && (matches!(t.svc, 2 | 3 | 11 | 20) || (t.svc == 4 && t.req.2 & sysabi::MAP_FILE != 0)) { continue; }
            t.taken = true;
            let (pid, uid, svc, req, req2) = (t.pid, t.uid, t.svc, t.req, t.req2);
            let pages = req.0;
            let top = USER_BASE + sysabi::HEAP_OFFSET + t.hbase;
            match svc {
                1 => {
                    let mut freed = 0;
                    if let Some(sp) = t.sp_mut(&mut s.spaces) {
                        while freed < pages && sp.unmap_user(top + (t.heap - 1 - freed) * 4096) { freed += 1; }
                    }
                    t.heap -= freed;
                    complete(t, &s.spaces, 0, 0, &[], if freed == pages { 0 } else { Errno::Fault.ret() });
                }
                11 => {
                    // msync: copy the mapping now; the file is written after the lock is dropped.
                    let entry = t.sp(&s.spaces).and_then(|sp| sp.files.iter().find(|(s, _, _)| *s == req.0).cloned());
                    match entry {
                        None => complete(t, &s.spaces, 0, 0, &[], Errno::Inval.ret()),
                        Some((start, len, path)) => {
                            let mut data = Vec::new();
                            let whole = data.try_reserve(len as usize).is_ok() && t.sp(&s.spaces).is_some_and(|sp| (0..len).all(|k| match sp.translate(start + k) { Some(a) => { data.push(unsafe { *(a as *const u8) }); true } None => false }));
                            if !whole { complete(t, &s.spaces, 0, 0, &[], Errno::Again.ret()); }
                            else { jobs.push(Job { pid, kind: 11, name: path, uid, user: text(&t.user), req, group: t.group, space: None, cr3: 0, prio: 0, nice: 0, tname: t.name, data }); }
                        }
                    }
                }
                2 | 3 | 20 => {
                    let (mut name, mut data) = (Vec::new(), Vec::new());
                    if t.svc == 2 || t.svc == 20 { if let Some(sp) = t.sp(&s.spaces) { name = user_bytes(sp, t.req.0, t.req.1); if req2.1 > 0 { data = user_bytes(sp, req2.0, req2.1); } } }
                    jobs.push(Job { pid: t.pid, kind: t.svc, name: String::from_utf8_lossy(&name).into_owned(), uid: t.uid, user: text(&t.user), req: t.req,
                        group: t.group, space: t.space, cr3: t.cr3, prio: t.prio, nice: t.nice, tname: t.name, data });
                }
                4 if req.2 & sysabi::MAP_FILE != 0 => {
                    let path = t.sp(&s.spaces).map(|sp| user_bytes(sp, req.3, req2.0)).unwrap_or_default();
                    jobs.push(Job { pid, kind: 9, name: String::from_utf8_lossy(&path).into_owned(), uid, user: text(&t.user), req, group: t.group, space: None, cr3: 0, prio: 0, nice: 0, tname: t.name, data: Vec::new() });
                }
                4 => {
                    // Anonymous pages are only counted when touched (demand paging); shared pages already exist.
                    let (len, prot, flags, obj) = req;
                    let pages = len.div_ceil(4096);
                    let huge = flags & sysabi::MAP_HUGE != 0;
                    let eager = flags & sysabi::MAP_POPULATE != 0 || huge;
                    // Global commit accounting: lazy pages count too, so many untouched mappings cannot promise far more than exists.
                    let may_wait = mem_may_wait(s, i);
                    let room = if committed(s).saturating_add(pages) > commit_limit() { Room::Refused } else if eager { make_room_wait(s, pid, pages, may_wait) } else { Room::Ok };
                    let Some(t) = s.tasks[i].as_mut() else { continue };
                    if t.state == State::Dead { continue; }
                    // Pages were taken from running programs: try again once the kernel task has freed them.
                    if room == Room::Wait { t.taken = false; continue; }
                    t.nowait = 0;
                    let ret = if room == Room::Refused { Errno::NoMem.ret() } else if room == Room::SelfKilled { continue } else {
                        let write = prot & 2 != 0;
                        let r = if huge {
                            match t.sp_mut(&mut s.spaces) { Some(sp) => sp.mmap_huge(pages / sysabi::HUGE_PAGES, write), None => Err(Errno::Fault) }
                        } else if flags & sysabi::MAP_SHM != 0 {
                            match crate::shm::attach(obj as u32, uid, pages) {
                                Ok(frames) => match t.sp_mut(&mut s.spaces) { Some(sp) => sp.mmap_region(pages, write, paging::Kind::Shm(obj as u32), flags & sysabi::MAP_PRIVATE != 0, false, frames, req2.1), None => Err(Errno::Fault) },
                                Err(e) => Err(e),
                            }
                        } else { match t.sp_mut(&mut s.spaces) { Some(sp) => sp.mmap_region(pages, write, paging::Kind::Anon, false, eager, Vec::new(), req2.1), None => Err(Errno::Fault) } };
                        match r { Ok(va) => va, Err(e) => e.ret() }
                    };
                    complete(t, &s.spaces, 0, 0, &[], ret);
                }
                10 => {
                    if let Some(sp) = t.sp_mut(&mut s.spaces) { sp.defer = multi; }
                    let r = match t.sp_mut(&mut s.spaces) { Some(sp) => if multi { sp.pageout_limbo(req.0, req.1) } else { sp.pageout(req.0, req.1, req.2 & sysabi::PAGEOUT_FORCE != 0) }, None => Err(Errno::Fault) };
                    let ret = match r { Ok(n) => n, Err(e) => e.ret() };
                    if multi { pending.push((pid, ret)); } else { complete(t, &s.spaces, 0, 0, &[], ret); }
                }
                5 | 6 => {
                    if let Some(sp) = t.sp_mut(&mut s.spaces) { sp.defer = multi; }
                    let r = match t.sp_mut(&mut s.spaces) { Some(sp) => if svc == 5 { sp.munmap(req.0, req.1) } else { sp.protect(req.0, req.1, req.2 & sysabi::PROT_WRITE != 0, req.2 & sysabi::PROT_EXEC != 0) }, None => Err(Errno::Fault) };
                    let ret = match r { Ok(()) => 0, Err(e) => e.ret() };
                    // Other threads may hold translations of the changed pages: finish after a TLB shootdown.
                    if multi { pending.push((pid, ret)); } else { complete(t, &s.spaces, 0, 0, &[], ret); }
                }
                7 | 8 => {
                    let name = t.sp(&s.spaces).map(|sp| user_bytes(sp, req.0, req.1)).unwrap_or_default();
                    let create = svc == 7 && req.3 & sysabi::SHM_CREATE != 0;
                    let room = if create { make_room(s, pid, req.2) } else { Room::Ok };
                    let Some(t) = s.tasks[i].as_mut() else { continue };
                    if t.state == State::Dead { continue; }
                    let ret = if room != Room::Ok { Errno::NoMem.ret() } else if svc == 7 {
                        match crate::shm::open(uid, &name, req.2, req.3) { Ok(id) => id as u64, Err(e) => e.ret() }
                    } else {
                        match crate::shm::unlink(uid, &name) { Ok(()) => 0, Err(e) => e.ret() }
                    };
                    complete(t, &s.spaces, 0, 0, &[], ret);
                }
                _ => {
                    // mem_grow: refuse only when no process can be ended to make room.
                    let may_wait = mem_may_wait(s, i);
                    let room = make_room_wait(s, pid, pages, may_wait);
                    let Some(t) = s.tasks[i].as_mut() else { continue };
                    if t.state == State::Dead { continue; }
                    if room == Room::Wait { t.taken = false; continue; }
                    t.nowait = 0;
                    let base = top + t.heap * 4096;
                    let mut done = 0;
                    if room == Room::Ok {
                        if let Some(sp) = t.sp_mut(&mut s.spaces) {
                            while done < pages && sp.map_user(base + done * 4096, true, false).is_ok() { done += 1; }
                        }
                    }
                    t.heap += done;
                    let ret = if done == pages { base } else { Errno::NoMem.ret() };
                    complete(t, &s.spaces, 0, 0, &[], ret);
                }
            }
        }
    });
    if !pending.is_empty() {
        // Every CPU drops its cached translations before the frames are freed and the callers go on.
        let flushed = smp::shootdown();
        without_interrupts(|| {
            let mut lock = SCHED.lock(); let s = &mut *lock;
            for (pid, ret) in pending {
                let Some(t) = find(&mut s.tasks, pid) else { continue };
                if let Some(sp) = t.sp_mut(&mut s.spaces) { if flushed { sp.flush_later(); sp.finish_limbo(); } sp.defer = false; }
                if t.state == State::Grow { complete(t, &s.spaces, 0, 0, &[], ret); }
            }
        });
    }
    for mut j in jobs {
        if j.kind == 11 {
            let ret = match filer(j.pid, &j.name, j.uid, &j.user, FileOp::Write(&j.data)) { Ok(_) => j.data.len() as u64, Err(e) => e.ret() };
            without_interrupts(|| { let mut lock = SCHED.lock(); let s = &mut *lock; if let Some(t) = find(&mut s.tasks, j.pid) { if t.state == State::Grow { complete(t, &s.spaces, 0, 0, &[], ret); } } });
            continue;
        }
        if j.kind == 9 {
            // A writable shared mapping changes the file's cached pages for everyone, so it needs the right to write.
            let shared_write = j.req.2 & sysabi::MAP_SHARED != 0 && j.req.1 & 2 != 0;
            let data = filer(j.pid, &j.name, j.uid, &j.user, if shared_write { FileOp::MapWrite } else { FileOp::Map });
            let key = aurafs::normalize("/", &j.name);
            without_interrupts(|| {
                let mut lock = SCHED.lock(); let s = &mut *lock;
                let Some(i) = s.tasks.iter().position(|t| t.as_ref().is_some_and(|t| t.pid == j.pid && !t.idle && t.state == State::Grow)) else { return };
                let (len, prot) = (j.req.0, j.req.1);
                let bytes = match data { Ok(b) if b.is_empty() => Err(Errno::Inval), Ok(b) if b.len() as u64 > sysabi::MAP_FILE_MAX_PAGES * 4096 => Err(Errno::TooBig), Ok(b) => Ok(b), Err(e) => Err(e) };
                let ret = match bytes {
                    Err(e) => e.ret(),
                    Ok(b) => {
                        let n = (b.len() as u64).min(len) as usize;
                        let pages = (n as u64).div_ceil(4096);
                        let shared = j.req.2 & sysabi::MAP_SHARED != 0;
                        // A shared copy that exists already costs nothing new.
                        let fresh = !shared || !crate::shm::file_shared(&key);
                        let need = if shared { (b.len() as u64).div_ceil(4096) } else { pages };
                        let room = if !fresh { Room::Ok } else if committed(s).saturating_add(need) > commit_limit() { Room::Refused } else { make_room(s, j.pid, need) };
                        let Some(t) = s.tasks[i].as_mut() else { return };
                        if t.state == State::Dead { return; }
                        if room != Room::Ok { Errno::NoMem.ret() } else if shared {
                            {
                                match crate::shm::attach_file(if shared_write { Some(j.uid) } else { None }, &key, &b, pages) {
                                    Err(e) => e.ret(),
                                    Ok((id, frames)) => {
                                        let got = frames.len() as u64;
                                        match t.sp_mut(&mut s.spaces).map(|sp| (sp.mmap_region(got, prot & 2 != 0, paging::Kind::Shm(id), false, false, frames, 0), sp)) {
                                            Some((Ok(va), sp)) => {
                                                if !shared_write { sp.hold_readonly(va); }
                                                let size = (b.len() as u64).min(got * 4096);
                                                if j.req.2 & sysabi::MAP_WRITEBACK != 0 && sp.files.try_reserve(1).is_ok() { sp.files.push((va, size, j.name.clone())); }
                                                va
                                            }
                                            Some((Err(e), _)) => e.ret(),
                                            None => { crate::shm::detach(id); Errno::Fault.ret() }
                                        }
                                    }
                                }
                            }
                        } else {
                            match t.sp_mut(&mut s.spaces).map(|sp| (sp.mmap_region(pages, true, paging::Kind::Anon, false, true, Vec::new(), 0), sp)) {
                                Some((Ok(va), sp)) => {
                                    // Page by page: the mapping's frames are not contiguous.
                                    for (k, chunk) in b[..n].chunks(4096).enumerate() {
                                        if let Some(a) = sp.translate_w(va + k as u64 * 4096) { unsafe { core::ptr::copy_nonoverlapping(chunk.as_ptr(), a as *mut u8, chunk.len()); } }
                                    }
                                    if prot & 2 == 0 { let _ = sp.mprotect(va, pages * 4096, false); }
                                    if j.req.2 & sysabi::MAP_WRITEBACK != 0 && sp.files.try_reserve(1).is_ok() { sp.files.push((va, n as u64, j.name.clone())); }
                                    va
                                }
                                Some((Err(e), _)) => e.ret(),
                                None => Errno::Fault.ret(),
                            }
                        }
                    }
                };
                if let Some(t) = s.tasks[i].as_mut() { if t.state == State::Grow { complete(t, &s.spaces, 0, 0, &[], ret); } }
            });
            continue;
        }
        let ret = if j.kind == 2 || j.kind == 20 {
            let path = j.req.2 & sysabi::SPAWN_PATH != 0;
            // A path is absolute and plain; the program's own name (the last part) follows the rules for names.
            let base = if path { j.name.rsplit('/').next().unwrap_or("") } else { j.name.as_str() };
            let plain = !path || (j.name.starts_with('/') && !j.name.split('/').any(|p| p == ".." || p == ".") && !j.name.contains("//"));
            let ok = plain && !base.is_empty() && base != "aush" && base != "initd" && base.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_' || (path && c == b'.'));
            // A port daemon is started by initd alone, by name, never exec'd into another process.
            let port = INIT_PORTS.contains(&base);
            if !ok { Errno::Inval.ret() } else if port && (path || j.kind == 20 || !is_init(j.pid) || !init_managed()) { Errno::Perm.ret() } else {
                let image = if path {
                    match filer(j.pid, &j.name, j.uid, &j.user, FileOp::Exec) {
                        Ok(b) if b.len() as u64 > sysabi::SPAWN_FILE_MAX => Err(Errno::TooBig),
                        Ok(b) => Ok(Some(b)),
                        Err(e) => Err(e),
                    }
                } else { Ok(None) };
                match image.and_then(|img| spawner(base, img.as_deref(), j.uid, &j.user)) {
                    // exec: the new program's address space and first instruction move into the caller.
                    Ok(pid) if j.kind == 20 => {
                        match exec_into(j.pid, pid, core::mem::take(&mut j.data)) {
                            true => { crate::serial::write_line(&format!("proc: pid {} now runs {}", j.pid, base)); continue; }
                            false => Errno::Srch.ret(),
                        }
                    }
                    Ok(pid) => {
                        without_interrupts(|| {
                            let mut lock = SCHED.lock(); let s = &mut *lock;
                            // A child joins its parent's process group and session,
                            // and keeps its system-call filter, so a restricted process cannot escape it by starting another.
                            let (pg, sd, al, st, vl) = s.tasks.iter().flatten().find(|p| p.pid == j.pid).map_or((pid, pid, sysabi::ALLOW_ALL, false, None), |p| (p.pgid, p.sid, p.allow, p.strict, p.veil.clone()));
                            // A child of an app runs on the app's behalf: the app's name and permissions, never more.
                            let app = s.tasks.iter().flatten().find(|p| p.pid == j.pid && p.app).map(|p| (p.declared, p.appname));
                            if let Some(c) = find(&mut s.tasks, pid) {
                                if let Some((declared, name)) = app { c.declared = if c.app { c.declared & declared } else { declared }; c.app = true; c.appname = name; }
                                // A service the kernel marked (a port daemon) keeps the priority it was given.
                                if !c.service { c.prio = j.prio; c.nice = j.nice; }
                                c.parent = j.pid; c.pgid = pg; c.sid = sd; c.allow = al & c.allow; c.strict = st || c.strict; if vl.is_some() { c.veil = vl; }
                                c.args = core::mem::take(&mut j.data);
                                // SPAWN_STOPPED: it waits for SIGCONT, so the parent can set its limits first.
                                if j.req.2 & sysabi::SPAWN_STOPPED != 0 { c.stopped = true; }
                            }
                        });
                        // SPAWN_HANDLE: the child's handle 0, given before its first instruction.
                        if j.req.2 & sysabi::SPAWN_HANDLE != 0 { let _ = crate::chan::give(j.group, j.req.3 as u32, pid); }
                        // The child was created held, so it starts only now, with all of the above in place.
                        release(pid);
                        pid as u64
                    }
                    Err(e) => e.ret(),
                }
            }
        } else {
            match make_thread(&j.tname, j.uid, &j.user, j.req, j.group, j.space, j.cr3, j.prio) {
                Ok(pid) => {
                    without_interrupts(|| if let Some(c) = find(&mut SCHED.lock().tasks, pid) { c.nice = j.nice; });
                    pid as u64
                }
                Err(_) => Errno::NoMem.ret() }
        };
        without_interrupts(|| { let mut lock = SCHED.lock(); let s = &mut *lock; if let Some(t) = find(&mut s.tasks, j.pid) { if t.state == State::Grow { complete(t, &s.spaces, 0, 0, &[], ret); } } });
    }
}

/// What the kernel task asks of the swap area on disk.
pub enum SwapOp<'a> { Write(u32, &'a [u8]), Read(u32), Delete(u32) }

/// Background memory work for the kernel task: reclaim above the high-water mark, write in-memory swap to
/// sealed cluster files, fetch disk pages that programs are waiting for, and delete emptied clusters.
pub fn serve_swap(swapper: &mut dyn FnMut(SwapOp) -> Result<Vec<u8>, ()>) {
    use crate::swap;
    let now = TICKS.load(Ordering::Relaxed);
    // Reclaim in the background, so programs rarely have to do it themselves.
    without_interrupts(|| { let mut lock = SCHED.lock(); let s = &mut *lock; if user_in_use(s) > HIGH_WATER { reclaim(s, 64, true); } });
    // Pages taken from running processes: wait until every CPU has dropped its translation, then free them.
    if swap::LIMBO.load(Ordering::Relaxed) > 0 {
        // If a CPU does not answer, the pages stay in limbo and the next round tries again.
        if smp::shootdown() {
            without_interrupts(|| { let mut lock = SCHED.lock(); let s = &mut *lock; for t in s.tasks.iter_mut().flatten() { if let Some(sp) = t.own_mut(&mut s.spaces) { sp.finish_limbo(); } } swap::LIMBO.store(0, Ordering::Relaxed); });
        }
    }
    // Pages programs are waiting for.
    let mut reqs: Vec<(u32, u64, u32, u16)> = Vec::new();
    without_interrupts(|| {
        let mut lock = SCHED.lock(); let s = &mut *lock;
        for t in s.tasks.iter_mut().flatten() {
            if t.pagein == 0 { continue; }
            let va = t.pagein;
            match t.sp(&s.spaces).and_then(|sp| sp.disk_slot(va)) { Some((c, i)) => reqs.push((t.pid, va, c, i)), None => t.pagein = 0 }
        }
    });
    reqs.sort_by_key(|r| r.2);
    let mut cache: Option<(u32, Option<Vec<u8>>)> = None;
    for (pid, va, c, i) in reqs {
        if cache.as_ref().map(|x| x.0) != Some(c) {
            let blob = swapper(SwapOp::Read(c)).ok();
            if blob.is_some() { swap::DISK_READS.fetch_add(1, Ordering::Relaxed); }
            cache = Some((c, blob));
        }
        let data = cache.as_ref().and_then(|(_, b)| b.as_ref()).and_then(|b| swap::decode_one(c, b, i));
        without_interrupts(|| {
            let mut lock = SCHED.lock(); let s = &mut *lock;
            let Some(t) = s.tasks.iter_mut().flatten().find(|t| t.pid == pid && !t.idle) else { return };
            let r = match (&data, t.sp_mut(&mut s.spaces)) {
                (Some(d), Some(sp)) => sp.install_page(va, c, i, d),
                (None, Some(sp)) => { sp.lose_page(va); 2 }
                _ => 2,
            };
            if r != 0 { t.pagein = 0; }
        });
    }
    // Move in-memory swap to disk.
    if swap::spill_due(now) {
        let mut batch: Vec<(u32, u64, Vec<u8>)> = Vec::new();
        without_interrupts(|| {
            let s = SCHED.lock();
            for t in s.tasks.iter().flatten() {
                if t.thread || batch.len() >= swap::CLUSTER_PAGES { continue; }
                if let Some(sp) = t.own(&s.spaces) { for (va, d) in sp.ram_entries(swap::CLUSTER_PAGES - batch.len()) { batch.push((t.pid, va, d)); } }
            }
        });
        if batch.len() >= 8 {
            let id = swap::new_cluster();
            let blob = { let refs: Vec<&[u8]> = batch.iter().map(|b| b.2.as_slice()).collect(); swap::encode(id, &refs) };
            if swapper(SwapOp::Write(id, &blob)).is_ok() {
                swap::DISK_WRITES.fetch_add(1, Ordering::Relaxed);
                without_interrupts(|| {
                    let mut lock = SCHED.lock(); let s = &mut *lock;
                    let still: Vec<bool> = batch.iter().map(|(pid, va, d)| s.tasks.iter().flatten().find(|t| t.pid == *pid && !t.idle && !t.thread).and_then(|t| t.own(&s.spaces)).is_some_and(|sp| sp.ram_matches(*va, d))).collect();
                    swap::register(id, still.iter().filter(|&&b| b).count() as u32);
                    for (k, (pid, va, _)) in batch.iter().enumerate() {
                        if !still[k] { continue; }
                        if let Some(sp) = s.tasks.iter_mut().flatten().find(|t| t.pid == *pid && !t.idle && !t.thread).and_then(|t| t.own_mut(&mut s.spaces)) { sp.mark_disk(*va, id, k as u16); }
                    }
                });
            } else { swap::disk_failed(now); }
        }
    }
    for c in swap::take_dead() { let _ = swapper(SwapOp::Delete(c)); }
}

/// Starts a thread of process `group` in that process's address space `space`.
fn make_thread(name: &[u8; 16], uid: u32, user: &str, req: (u64, u64, u64, u64), group: u32, space: Option<SpaceId>, cr3: u64, prio: u8) -> Result<u32, String> {
    let mut stack = Vec::new();
    stack.try_reserve_exact(KSTACK).map_err(|_| String::from("kernel stack allocation failed"))?;
    stack.resize(KSTACK, 0u8);
    let mut kstack = stack.into_boxed_slice();
    let top = (kstack.as_mut_ptr() as u64 + KSTACK as u64) & !0xF;
    let fp = top - core::mem::size_of::<Frame>() as u64;
    let sel = gdt::selectors();
    unsafe {
        core::ptr::write_bytes(fp as *mut u8, 0, core::mem::size_of::<Frame>());
        let f = &mut *(fp as *mut Frame);
        f.fx[0] = 0x7F; f.fx[1] = 0x03;
        f.fx[24..28].copy_from_slice(&0x1F80u32.to_le_bytes());
        f.rip = req.0;
        f.rdi = req.2;
        f.cs = sel.ucode.0 as u64;
        f.rflags = 0x202;
        f.rsp = req.1 - 8;
        f.ss = sel.udata.0 as u64;
    }
    without_interrupts(|| {
        let mut lock = SCHED.lock(); let s = &mut *lock;
        // The process may have ended, or been ended, since it asked.
        let live = s.tasks.iter().flatten().any(|l| l.pid == group && !l.thread && l.state != State::Dead && l.space == space);
        if !live || !space.is_some_and(|id| s.spaces.get(id).is_some()) { return Err(String::from("the process has ended")); }
        let slot = s.tasks.iter().position(|t| t.is_none()).ok_or_else(|| format!("process table full ({})", MAX))?;
        let pid = s.next_pid;
        s.next_pid += 1;
        let mut t = blank(pid, uid, "", user);
        t.name = *name;
        t.rsp = fp; t.cr3 = cr3; t.kstack_top = top; t.kstack = Some(kstack);
        t.group = group; t.space = space; t.thread = true; t.prio = prio;
        // The filter is the process's: set before the thread can run.
        if let Some(l) = s.tasks.iter().flatten().find(|l| l.pid == group) {
            t.allow = l.allow; t.strict = l.strict; t.veil = l.veil.clone();
            t.image = l.image;
            (t.uid, t.user, t.ruid, t.ruser, t.suid, t.suser) = (l.uid, l.user, l.ruid, l.ruser, l.suid, l.suser);
        }
        s.tasks[slot] = Some(t); woke();
        Ok(pid)
    })
}

pub fn take_driver() -> Vec<DrvReq> {
    without_interrupts(|| {
        let mut lock = SCHED.lock(); let s = &mut *lock;
        let mut v = Vec::new();
        for t in s.tasks.iter_mut().flatten() {
            if t.state != State::Driver || t.taken || t.on != NONE { continue; }
            t.taken = true;
            v.push(DrvReq { pid: t.pid, op: t.req.0, a: t.req.1, b: t.req.2, c: t.req.3 });
        }
        v
    })
}

/// Answers a driver request: `f` works on the driver's address space and
/// returns rax plus optional bytes to copy to a user buffer.
pub fn answer(pid: u32, f: impl FnOnce(&mut Space) -> (u64, Option<(u64, Vec<u8>)>)) {
    without_interrupts(|| {
        let mut lock = SCHED.lock(); let s = &mut *lock;
        let Some(t) = find(&mut s.tasks, pid) else { return };
        if t.state != State::Driver { return; }
        let Some(sp) = t.own_mut(&mut s.spaces) else { return };
        let (ret, out) = f(sp);
        match out {
            Some((ptr, data)) => complete(t, &s.spaces, ptr, data.len() as u64, &data, ret),
            None => complete(t, &s.spaces, 0, 0, &[], ret),
        }
    })
}

/// (load bias, start, end) of the executable segments of a checked ELF image, for crash reports.
fn image_span(elf: &[u8], pie_bias: u64) -> (u64, u64, u64) {
    let u16_at = |o: usize| elf.get(o..o + 2).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]) as u64);
    let u64_at = |o: usize| elf.get(o..o + 8).map_or(0, |b| u64::from_le_bytes(b.try_into().unwrap()));
    let bias = if u16_at(16) == 3 { pie_bias } else { 0 };
    let (off, size, count) = (u64_at(32) as usize, u16_at(54) as usize, u16_at(56) as usize);
    let (mut lo, mut hi) = (u64::MAX, 0);
    for i in 0..count.min(64) {
        let ph = off + i * size;
        let kind = elf.get(ph..ph + 4).map_or(0, |b| u32::from_le_bytes(b.try_into().unwrap()));
        let flags = elf.get(ph + 4..ph + 8).map_or(0, |b| u32::from_le_bytes(b.try_into().unwrap()));
        if kind != 1 || flags & 1 == 0 { continue; }
        let (va, mem) = (u64_at(ph + 16), u64_at(ph + 40));
        lo = lo.min(va); hi = hi.max(va + mem);
    }
    if hi == 0 { (bias, 0, 0) } else { (bias, bias + lo, bias + hi) }
}

/// Crash reports of processes stopped by a fault, waiting for the kernel task to write them: (name, pid, text).
static CRASHES: crate::klock::Mutex<Vec<Crash>> = crate::klock::Mutex::new(Vec::new());
/// A crash waiting to be written: the program's name, pid, the report and its core file (ELF, for gdb).
pub struct Crash { pub name: String, pub pid: u32, pub report: String, pub core: Vec<u8> }
/// Pages a core file holds at most (4 MiB): the program's code and the stack around the fault first.
const CORE_PAGES: usize = 1024;
/// Pages looked at when choosing them.
const CORE_SCAN: usize = 16384;
/// Stack words a crash report shows.
const CRASH_STACK_WORDS: u64 = 32;
/// Stack words searched for return addresses into the program.
const CRASH_SCAN_WORDS: u64 = 2048;

/// Reports waiting to be written (taken once).
pub fn take_crashes() -> Vec<Crash> { without_interrupts(|| core::mem::take(&mut *CRASHES.lock())) }

/// An ELF core file of a task stopped by a fault, in the Linux x86-64 layout: `gdb <program> <core>` shows the
/// registers, the backtrace and memory. Holds the program's code, the stack near the fault and then other pages
/// in address order, `CORE_PAGES` at most; device memory and swapped-out pages are left out.
fn core_file(t: &Task, sp: Option<&Space>) -> Vec<u8> {
    use coredump::{Regs, PF_R, PF_W, PF_X};
    let (kind, _, rip) = t.fault;
    let (rsp, flags) = t.fault_ctx;
    let (_, lo, hi) = t.image;
    let g = &t.fault_regs; // rax rbx rcx rdx rsi rdi rbp r8..r15
    let sel = gdt::selectors();
    let regs = Regs {
        rax: g[0], rbx: g[1], rcx: g[2], rdx: g[3], rsi: g[4], rdi: g[5], rbp: g[6], r8: g[7], r9: g[8], r10: g[9], r11: g[10],
        r12: g[11], r13: g[12], r14: g[13], r15: g[14], orig_rax: u64::MAX, rip, rsp, rflags: flags,
        cs: sel.ucode.0 as u64, ss: sel.udata.0 as u64, ds: sel.udata.0 as u64, es: sel.udata.0 as u64, fs_base: t.tls, ..Regs::default()
    };
    let signal = match kind { 6 | FAULT_CFI => coredump::SIGILL, FAULT_DIVIDE => coredump::SIGFPE, _ => coredump::SIGSEGV };
    let name = text(&t.name);
    let ppid = if t.parent == u32::MAX { 0 } else { t.parent };
    let proc_ = coredump::Process { pid: t.pid, ppid, uid: t.uid, signal, name: &name };
    let Some(sp) = sp else { return coredump::write(&proc_, &regs, &[]) };
    let all = sp.user_pages(CORE_SCAN);
    let near = |va: u64| (lo & !0xFFF..hi).contains(&va) || (rsp.saturating_sub(64 << 10)..rsp.saturating_add(1 << 20)).contains(&va);
    let mut keep: Vec<bool> = all.iter().map(|p| near(p.0)).collect();
    let mut n = keep.iter().filter(|&&k| k).count();
    for k in keep.iter_mut() {
        if n >= CORE_PAGES { break; }
        if !*k { *k = true; n += 1; }
    }
    if n > CORE_PAGES {
        let mut extra = n - CORE_PAGES;
        for k in keep.iter_mut().rev() {
            if extra == 0 { break; }
            if *k { *k = false; extra -= 1; }
        }
    }
    let pages = all.iter().zip(&keep).filter(|(_, &k)| k).map(|(&(va, phys, w, x), _)| {
        let mut page = [0u8; 4096];
        unsafe { core::ptr::copy_nonoverlapping(phys as *const u8, page.as_mut_ptr(), 4096) };
        (va, PF_R | if w { PF_W } else { 0 } | if x { PF_X } else { 0 }, page)
    });
    coredump::write(&proc_, &regs, &coredump::segments(pages))
}

/// A crash report for a task stopped by a fault: what happened, where in the program (as an offset into the
/// ELF file's addresses, so `addr2line` on the unstripped build finds the line), the registers the fault left,
/// the top of the stack and the words further up that point into the program's code (likely return addresses).
fn crash_report(t: &Task, sp: Option<&Space>, what: &str) -> String {
    use core::fmt::Write;
    let (kind, addr, rip) = t.fault;
    let (rsp, flags) = t.fault_ctx;
    let (bias, lo, hi) = t.image;
    let in_code = |a: u64| lo != 0 && (lo..hi).contains(&a);
    let mut r = String::new();
    let _ = writeln!(r, "AuroraOS crash report");
    let _ = writeln!(r, "program   {} (pid {}, user {} uid {})", text(&t.name), t.pid, text(&t.user), t.uid);
    let _ = writeln!(r, "fault     {} (kind {:#x}){}", what, kind, if t.guard { ", a guard page: stack or mapping overflow" } else { "" });
    let _ = writeln!(r, "at        rip {:#x}{}", rip, if in_code(rip) { format!(" = program offset {:#x}", rip - bias) } else { String::from(" (outside the program's code)") });
    let _ = writeln!(r, "touching  {:#x}", addr);
    let _ = writeln!(r, "registers rsp {:#x} rflags {:#x}", rsp, flags);
    const NAMES: [&str; 15] = ["rax", "rbx", "rcx", "rdx", "rsi", "rdi", "rbp", "r8", "r9", "r10", "r11", "r12", "r13", "r14", "r15"];
    for row in NAMES.iter().zip(t.fault_regs.iter()).collect::<Vec<_>>().chunks(5) {
        let mut l = String::from("         ");
        for (n, v) in row { let _ = write!(l, " {:<3} {:#018x}", n, v); }
        let _ = writeln!(r, "{}", l);
    }
    let _ = writeln!(r, "image     code {:#x}..{:#x}, load bias {:#x}", lo, hi, bias);
    let _ = writeln!(r, "ran       {} ms, {} ms on CPU", (TICKS.load(Ordering::Relaxed).saturating_sub(t.started)) * 10, t.ticks * 10);
    let Some(sp) = sp else { return r };
    let word = |a: u64| -> Option<u64> {
        if a & 7 != 0 || a & 0xFFF > 0xFF8 { return None; }
        sp.translate(a).map(|p| unsafe { core::ptr::read_unaligned(p as *const u64) })
    };
    let _ = writeln!(r, "stack (from rsp)");
    for i in 0..CRASH_STACK_WORDS {
        let a = rsp.wrapping_add(i * 8);
        match word(a) {
            Some(v) => { let _ = writeln!(r, "  {:#x}: {:#018x}{}", a, v, if in_code(v) { format!("  <- program offset {:#x}", v - bias) } else { String::new() }); }
            None => { let _ = writeln!(r, "  {:#x}: (not mapped)", a); break; }
        }
    }
    let _ = writeln!(r, "likely return addresses (stack words into the program's code)");
    let mut found = 0;
    for i in 0..CRASH_SCAN_WORDS {
        let a = rsp.wrapping_add(i * 8);
        let Some(v) = word(a) else { break };
        if in_code(v) { let _ = writeln!(r, "  #{:<2} program offset {:#x} (at stack {:#x})", found, v - bias, a); found += 1; if found == 24 { break; } }
    }
    if found == 0 { let _ = writeln!(r, "  none found"); }
    r
}

fn spawn_as(name: &str, elf: &[u8], uid: u32, user: &str, held: bool) -> Result<u32, String> {
    if crate::faultinj::fail(crate::faultinj::Point::Spawn) { return Err(String::from("process creation failed (injected fault)")); }
    let mut sp = Space::new().ok_or_else(|| String::from("address space allocation failed"))?;
    // Address-space layout randomisation. Each region moves by a random number of pages inside its own
    // window of the 512 GiB user half (offsets from USER_BASE), so regions never overlap:
    //   image  4 MiB + 23 bits of pages (up to 32 GiB), below the heap at 64 GiB
    //   heap   64 GiB + 22 bits (up to 16 GiB), below the mapping area at 96 GiB
    //   mmap   96 GiB + 21 bits (up to 8 GiB), leaving at least 20 GiB before its limit at 124 GiB
    //   clock  240 GiB + 24 bits (up to 64 GiB)
    //   stack  508 GiB - 24 bits (down to 444 GiB), and the first stack pointer 8 more bits into its page
    let rnd = |bits: u32| aurora_crypto::rng::u64() & ((1u64 << bits) - 1);
    let slide = rnd(ASLR_IMAGE_BITS) * 4096;
    let entry = load(elf, &mut sp, slide).map_err(String::from)?;
    let image = image_span(elf, LOAD_BIAS + slide);
    let stack_top = STACK_TOP - rnd(ASLR_STACK_BITS) * 4096;
    for i in 1..=USTACK_PAGES { sp.map_user(stack_top - i * 4096, true, false).map_err(String::from)?; }
    sp.add_guard(stack_top - (USTACK_PAGES + 1) * 4096);
    sp.mmap_base = paging::MMAP_START + rnd(ASLR_MMAP_BITS) * 4096;
    if let Some(tf) = time_frame() { sp.map_time_page(TIME_BASE + rnd(ASLR_TIME_BITS) * 4096, tf); }
    let stack_skew = rnd(8) * 16;
    let mut stack = Vec::new();
    stack.try_reserve_exact(KSTACK).map_err(|_| String::from("kernel stack allocation failed"))?;
    stack.resize(KSTACK, 0u8);
    let mut kstack = stack.into_boxed_slice();
    let top = (kstack.as_mut_ptr() as u64 + KSTACK as u64) & !0xF;
    let fp = top - core::mem::size_of::<Frame>() as u64;
    let sel = gdt::selectors();
    unsafe {
        core::ptr::write_bytes(fp as *mut u8, 0, core::mem::size_of::<Frame>());
        let f = &mut *(fp as *mut Frame);
        f.fx[0] = 0x7F; f.fx[1] = 0x03;                 // FCW 0x037F
        f.fx[24..28].copy_from_slice(&0x1F80u32.to_le_bytes()); // MXCSR
        f.rip = entry;
        f.cs = sel.ucode.0 as u64;
        f.rflags = 0x202;
        f.rsp = stack_top - stack_skew - 8;
        f.ss = sel.udata.0 as u64;
    }
    let root = sp.root;
    let hbase = (aurora_crypto::rng::u64() & ((1 << ASLR_HEAP_BITS) - 1)) * 4096;
    without_interrupts(|| {
        let mut lock = SCHED.lock(); let s = &mut *lock;
        let slot = s.tasks.iter().position(|t| t.is_none()).ok_or_else(|| format!("process table full ({})", MAX))?;
        // pid 1 is kept for the service manager's first start (the kernel may start storage drivers before it).
        let pid = if name == "initd" && uid == SERVICE_UID && !PID1_TAKEN.swap(true, Ordering::Relaxed) { 1 } else {
            let p = s.next_pid; s.next_pid += 1; p
        };
        let mut t = blank(pid, uid, name, user);
        if held { t.state = State::Sleeping(u64::MAX); }
        t.rsp = fp; t.cr3 = root; t.kstack_top = top; t.kstack = Some(kstack);
        t.space = Some(s.spaces.add(sp).ok_or_else(|| String::from("address space table full"))?);
        // The anonymous region starts at a random page offset (see the layout above).
        t.hbase = hbase;
        t.image = image;
        s.tasks[slot] = Some(t); woke();
        Ok(pid)
    })
}

fn find(tasks: &mut [Option<Task>], pid: u32) -> Option<&mut Task> { tasks.iter_mut().flatten().find(|t| t.pid == pid && !t.idle && pid != 0) }

/// Writes `data` into a blocked task's user buffer and wakes it with `ret` in rax.
fn complete(t: &mut Task, spaces: &Spaces, ptr: u64, cap: u64, data: &[u8], ret: u64) {
    // Ended while the kernel task served it (`end` from another CPU or the desktop): it stays ended.
    if t.state == State::Dead { return; }
    if let Some(sp) = t.sp(spaces) {
        for (i, &b) in data.iter().take(cap as usize).enumerate() {
            match sp.translate_w(ptr + i as u64) { Some(a) => unsafe { *(a as *mut u8) = b }, None => break }
        }
    }
    unsafe { (*(t.rsp as *mut Frame)).rax = ret; }
    t.state = State::Ready; woke();
}

/// True if `pid` is blocked in `read` waiting for a console line.
pub fn waiting_input(pid: u32) -> bool {
    without_interrupts(|| { let mut lock = SCHED.lock(); let s = &mut *lock; find(&mut s.tasks, pid).map(|t| t.state == State::Input && t.on == NONE).unwrap_or(false) })
}

/// Hands a console line to a task blocked in `read`. Returns false if it is not waiting.
pub fn deliver_line(pid: u32, line: &str) -> bool {
    without_interrupts(|| {
        let mut lock = SCHED.lock(); let s = &mut *lock;
        let Some(t) = find(&mut s.tasks, pid) else { return false };
        if t.state != State::Input || t.on != NONE { return false; }
        let (ptr, cap) = (t.req.0, t.req.1);
        let n = line.len().min(cap as usize);
        complete(t, &s.spaces, ptr, cap, &line.as_bytes()[..n], n as u64);
        true
    })
}

/// A request a user task made with `call`, copied out of its address space.
/// A request to the system service. `token` is 0 for `call` (answered into the caller's buffer) and identifies a
/// `call_async` otherwise (answered on its channel; `pid` is then the process).
#[derive(Clone)]
pub struct CallReq { pub pid: u32, pub uid: u32, pub data: Vec<u8>, pub token: u64 }

/// Synchronous calls taken by the kernel loop, and the ticks they waited from the call to being taken (total, longest).
pub static CALLS_TAKEN: AtomicU64 = AtomicU64::new(0);
pub static CALL_WAIT_TICKS: AtomicU64 = AtomicU64::new(0);
pub static CALL_WAIT_MAX: AtomicU64 = AtomicU64::new(0);
fn count_wait(now: u64, at: u64) {
    let w = now.saturating_sub(at);
    CALLS_TAKEN.fetch_add(1, Ordering::Relaxed); CALL_WAIT_TICKS.fetch_add(w, Ordering::Relaxed); CALL_WAIT_MAX.fetch_max(w, Ordering::Relaxed);
}

/// Collects the waiting `call` and `call_async` requests (each is taken once), best rank first (the IO scheduler,
/// `iosched`): class, then nice, then how long it has waited.
pub fn take_calls() -> Vec<CallReq> {
    without_interrupts(|| {
        let mut lock = SCHED.lock(); let s = &mut *lock;
        let now = TICKS.load(Ordering::Relaxed);
        let mut v: Vec<(i64, CallReq)> = Vec::new();
        for t in s.tasks.iter_mut().flatten() {
            if t.state != State::Call || t.taken || t.on != NONE { continue; }
            let mut data = Vec::new();
            let (ptr, len) = (t.req.0, t.req.1.min(8192));
            if let Some(sp) = t.sp(&s.spaces) {
                for i in 0..len { match sp.translate(ptr + i) { Some(a) => data.push(unsafe { *(a as *const u8) }), None => break } }
            }
            t.taken = true;
            count_wait(now, t.call_at);
            v.push((crate::iosched::rank(t.prio, t.nice, now.saturating_sub(t.call_at)), CallReq { pid: t.pid, uid: t.uid, data, token: 0 }));
        }
        // Asynchronous requests of processes still alive.
        let queued = core::mem::take(&mut *AIO.lock());
        let mut inflight = AIO_INFLIGHT.lock();
        for (token, tgt, data) in queued {
            if !s.tasks.iter().flatten().any(|t| t.pid == tgt.group && t.state != State::Dead) { continue; }
            v.push((crate::iosched::rank(tgt.class, tgt.nice, now.saturating_sub(tgt.at)), CallReq { pid: tgt.group, uid: tgt.uid, data, token }));
            inflight.insert(token, tgt);
        }
        crate::iosched::order(&mut v);
        v.into_iter().map(|x| x.1).collect()
    })
}

/// Collects the waiting synchronous `call` requests whose call number (first byte) `want` accepts, not those of
/// `skip`. For calls the kernel loop serves between its slow phases as well (the network's), so a program making
/// one call after another does not wait a whole pass, drawing included, for each.
pub fn take_calls_of(want: &dyn Fn(u8) -> bool, skip: u32) -> Vec<CallReq> {
    without_interrupts(|| {
        let mut lock = SCHED.lock(); let s = &mut *lock;
        let mut v = Vec::new();
        for t in s.tasks.iter_mut().flatten() {
            if t.state != State::Call || t.taken || t.on != NONE || t.pid == skip { continue; }
            let (ptr, len) = (t.req.0, t.req.1.min(8192));
            let Some(sp) = t.sp(&s.spaces) else { continue };
            let Some(first) = sp.translate(ptr).map(|a| unsafe { *(a as *const u8) }) else { continue };
            if len == 0 || !want(first) { continue; }
            let mut data = Vec::new();
            for i in 0..len { match sp.translate(ptr + i) { Some(a) => data.push(unsafe { *(a as *const u8) }), None => break } }
            t.taken = true;
            count_wait(TICKS.load(Ordering::Relaxed), t.call_at);
            v.push(CallReq { pid: t.pid, uid: t.uid, data, token: 0 });
        }
        v
    })
}

/// A request the pass had no time for: it waits for the next pass, keeping its place by age.
pub fn untake(req: CallReq) {
    IO_DEFERRED.fetch_add(1, Ordering::Relaxed);
    without_interrupts(|| {
        if req.token == 0 {
            let mut lock = SCHED.lock(); let s = &mut *lock;
            if let Some(t) = find(&mut s.tasks, req.pid) { if t.state == State::Call { t.taken = false; } }
        } else if let Some(tgt) = AIO_INFLIGHT.lock().remove(&req.token) {
            AIO.lock().push((req.token, tgt, req.data));
        }
    })
}

/// Answers a request: a `call` gets the reply in its buffer; a `call_async` gets a message on its channel.
pub fn answer_call(req: &CallReq, data: &[u8]) {
    IO_SERVED.fetch_add(1, Ordering::Relaxed);
    if req.token == 0 { return reply(req.pid, data); }
    let Some(tgt) = without_interrupts(|| AIO_INFLIGHT.lock().remove(&req.token)) else { return };
    let n = data.len().min(sysabi::AIO_REPLY_MAX);
    let mut msg = Vec::with_capacity(n + 8);
    msg.extend_from_slice(&tgt.tag.to_le_bytes());
    msg.extend_from_slice(&(data.len() as u32).to_le_bytes());
    msg.extend_from_slice(&data[..n]);
    if !deliver_async(&tgt, &msg) { without_interrupts(|| AIO_RETRY.lock().push((tgt, msg))); }
}

/// The handle group of a live process.
pub fn group_of(pid: u32) -> Option<u32> {
    without_interrupts(|| { let mut lock = SCHED.lock(); let s = &mut *lock; find(&mut s.tasks, pid).filter(|t| t.state != State::Dead).map(|t| t.group) })
}

/// Writes a kernel notice through channel end `handle` of handle group `group` (so it reaches the other end) and
/// wakes its reader. Ok(false) if the channel is full for now.
pub fn notify(group: u32, handle: u32, msg: &[u8]) -> Result<bool, Errno> {
    without_interrupts(|| {
        let mut lock = SCHED.lock(); let s = &mut *lock;
        match crate::chan::write(group, handle, msg, &[], 0) {
            Ok((c, _)) => { wake_chan(s, c); Ok(true) }
            Err(Errno::Again) => Ok(false),
            Err(e) => Err(e),
        }
    })
}

/// Writes an asynchronous answer through the caller's channel end. False if the channel is full for now (try
/// again later); a closed channel or an ended process drops the answer.
fn deliver_async(tgt: &AioTarget, msg: &[u8]) -> bool {
    without_interrupts(|| {
        let mut lock = SCHED.lock(); let s = &mut *lock;
        match crate::chan::write(tgt.group, tgt.handle, msg, &[], 0) {
            Ok((c, _)) => { wake_chan(s, c); AIO_DONE.fetch_add(1, Ordering::Relaxed); true }
            Err(Errno::Again) => false,
            Err(_) => true,
        }
    })
}

/// Delivers answers that found their channel full.
pub fn retry_async() {
    let list = without_interrupts(|| core::mem::take(&mut *AIO_RETRY.lock()));
    for (tgt, msg) in list {
        // Give up on an answer whose process has ended (its handles are closed then, so the write fails anyway).
        if !deliver_async(&tgt, &msg) { without_interrupts(|| AIO_RETRY.lock().push((tgt, msg))); }
    }
}

/// Where an asynchronous answer goes, and what the scheduler needs to rank it.
#[derive(Clone, Copy)]
struct AioTarget { group: u32, uid: u32, handle: u32, tag: u32, at: u64, class: u8, nice: i8 }
static AIO: crate::klock::Mutex<Vec<(u64, AioTarget, Vec<u8>)>> = crate::klock::Mutex::new(Vec::new());
static AIO_INFLIGHT: crate::klock::Mutex<alloc::collections::BTreeMap<u64, AioTarget>> = crate::klock::Mutex::new(alloc::collections::BTreeMap::new());
static AIO_RETRY: crate::klock::Mutex<Vec<(AioTarget, Vec<u8>)>> = crate::klock::Mutex::new(Vec::new());
static AIO_TOKEN: AtomicU64 = AtomicU64::new(1);
pub static IO_SERVED: AtomicU64 = AtomicU64::new(0);
pub static IO_DEFERRED: AtomicU64 = AtomicU64::new(0);
pub static AIO_DONE: AtomicU64 = AtomicU64::new(0);
/// Asynchronous requests of process `group` not answered yet.
fn aio_outstanding(group: u32) -> usize {
    AIO.lock().iter().filter(|x| x.1.group == group).count()
        + AIO_INFLIGHT.lock().values().filter(|x| x.group == group).count()
        + AIO_RETRY.lock().iter().filter(|x| x.0.group == group).count()
}

/// Answers a `call`: copies `data` into the reply buffer; rax = bytes copied.
pub fn reply(pid: u32, data: &[u8]) {
    without_interrupts(|| {
        let mut lock = SCHED.lock(); let s = &mut *lock;
        let Some(t) = find(&mut s.tasks, pid) else { return };
        if t.state != State::Call { return; }
        let (ptr, cap) = (t.req.2, t.req.3);
        let n = data.len().min(cap as usize);
        complete(t, &s.spaces, ptr, cap, data, n as u64);
    })
}

/// Changes the credentials of a task (after the kernel verified `become`): real, effective and saved.
pub fn set_user(pid: u32, uid: u32, user: &str) {
    without_interrupts(|| {
        let mut lock = SCHED.lock(); let s = &mut *lock;
        if let Some(t) = find(&mut s.tasks, pid) {
            if t.uid != uid { t.tail = t.head; }
            (t.uid, t.ruid, t.suid) = (uid, uid, uid);
            (t.user, t.ruser, t.suser) = (fixed(user), fixed(user), fixed(user));
        }
    })
}

/// Accounts `setuid` may switch to with admin rights: uid and name, kept up to date by the session.
static ACCOUNTS: crate::klock::Mutex<Vec<(u32, [u8; 16])>> = crate::klock::Mutex::new(Vec::new());

pub fn set_accounts(list: &[(u32, &str)]) {
    let v: Vec<(u32, [u8; 16])> = list.iter().map(|(u, n)| (*u, fixed(n))).collect();
    without_interrupts(|| *ACCOUNTS.lock() = v);
}

/// A granted elevation (`CALL_ELEVATE`): the whole process takes the admin's rights as its effective and saved
/// ids; its real id stays its user's. False if the process is gone.
pub fn elevate(pid: u32, admin_uid: u32, admin: &str) -> bool {
    without_interrupts(|| {
        let mut lock = SCHED.lock(); let s = &mut *lock;
        let Some(g) = s.tasks.iter().flatten().find(|t| t.pid == pid && t.state != State::Dead).map(|t| t.group) else { return false };
        for x in s.tasks.iter_mut().flatten() {
            if x.group == g { x.uid = admin_uid; x.suid = admin_uid; x.user = fixed(admin); x.suser = fixed(admin); }
        }
        true
    })
}

/// Real, effective and saved user ids of a process.
pub fn ids_of(pid: u32) -> Option<(u32, u32, u32)> {
    without_interrupts(|| SCHED.lock().tasks.iter().flatten().find(|t| t.pid == pid).map(|t| (t.ruid, t.uid, t.suid)))
}

/// Whether a process has given up any group of system calls (`restrict`).
pub fn filtered(pid: u32) -> bool {
    without_interrupts(|| SCHED.lock().tasks.iter().flatten().find(|t| t.pid == pid).is_some_and(|t| t.allow != sysabi::ALLOW_ALL))
}

/// Puts a sandbox on a process before it runs (start it held): the filter keeps only `allow`, and the path
/// limits replace any it has.
pub fn sandbox(pid: u32, allow: u32, veil: Option<apppkg::Veil>) {
    without_interrupts(|| {
        let mut lock = SCHED.lock(); let s = &mut *lock;
        let v = veil.map(alloc::sync::Arc::new);
        for t in s.tasks.iter_mut().flatten() { if t.pid == pid || t.group == pid { t.allow &= allow; if v.is_some() { t.veil = v.clone(); } } }
    })
}

/// The system-call groups `pid` may use (`ALLOW_*`); none for a process that is gone.
pub fn allow_of(pid: u32) -> u32 {
    without_interrupts(|| { let mut lock = SCHED.lock(); let s = &mut *lock; find(&mut s.tasks, pid).map_or(0, |t| t.allow) })
}

/// The path limits of `pid`, if it has any.
pub fn veil_of(pid: u32) -> Option<alloc::sync::Arc<apppkg::Veil>> {
    without_interrupts(|| { let mut lock = SCHED.lock(); let s = &mut *lock; find(&mut s.tasks, pid).and_then(|t| t.veil.clone()) })
}

/// Records the permissions an app package declared; call right after `spawn`.
pub fn set_declared(pid: u32, declared: u16) {
    without_interrupts(|| {
        let mut lock = SCHED.lock(); let s = &mut *lock;
        if let Some(t) = find(&mut s.tasks, pid) {
            // Started by an app: it keeps that app's identity and can only lose permissions.
            if t.app { t.declared &= declared; } else { t.declared = declared; t.app = true; t.appname = t.name; }
        }
    })
}

/// True if `pid` was started from an app package.
pub fn is_app(pid: u32) -> bool {
    without_interrupts(|| { let mut lock = SCHED.lock(); let s = &mut *lock; find(&mut s.tasks, pid).is_some_and(|t| t.app) })
}

/// The app `pid` runs on behalf of (its own program name if it is not an app) and its declared permissions.
pub fn app_of(pid: u32) -> Option<(String, u16)> {
    without_interrupts(|| { let mut lock = SCHED.lock(); let s = &mut *lock; find(&mut s.tasks, pid).map(|t| (text(if t.app { &t.appname } else { &t.name }), t.declared)) })
}

/// How much one hold of the scheduler lock copies, at most: a picture or a whole screen is copied in pieces,
/// so other CPUs are not kept from scheduling (and this one from its interrupts) for the whole copy.
const COPY_CHUNK: usize = 64 * 1024;

/// Copies `out.len()` bytes at `addr` out of process `pid`'s memory, a page at a time. False if the
/// process is gone or a page is not mapped.
pub fn peek(pid: u32, addr: u64, out: &mut [u8]) -> bool {
    let mut done = 0;
    while done < out.len() {
        let end = (done + COPY_CHUNK).min(out.len());
        let ok = without_interrupts(|| {
            let mut lock = SCHED.lock(); let s = &mut *lock;
            let Some(t) = find(&mut s.tasks, pid) else { return false };
            if t.state == State::Dead { return false; }
            let Some(sp) = t.sp(&s.spaces) else { return false };
            while done < end {
                let va = addr.wrapping_add(done as u64);
                let n = ((4096 - (va & 0xFFF)) as usize).min(end - done);
                let Some(pa) = sp.translate(va) else { return false };
                unsafe { core::ptr::copy_nonoverlapping(pa as *const u8, out[done..].as_mut_ptr(), n) };
                done += n;
            }
            true
        });
        if !ok { return false; }
    }
    true
}

/// Copies `data` into process `pid`'s memory at `addr`, a page at a time; every page must be mapped writable.
pub fn poke(pid: u32, addr: u64, data: &[u8]) -> bool {
    let mut done = 0;
    while done < data.len() {
        let end = (done + COPY_CHUNK).min(data.len());
        let ok = without_interrupts(|| {
            let mut lock = SCHED.lock(); let s = &mut *lock;
            let Some(t) = find(&mut s.tasks, pid) else { return false };
            if t.state == State::Dead { return false; }
            let Some(sp) = t.sp(&s.spaces) else { return false };
            while done < end {
                let va = addr.wrapping_add(done as u64);
                let n = ((4096 - (va & 0xFFF)) as usize).min(end - done);
                let Some(pa) = sp.translate_w(va) else { return false };
                unsafe { core::ptr::copy_nonoverlapping(data[done..].as_ptr(), pa as *mut u8, n) };
                done += n;
            }
            true
        });
        if !ok { return false; }
    }
    true
}

/// Copies `len` bytes from process `from`'s memory at `src` straight into process `to`'s at `dst` (one copy,
/// no kernel buffer). Every source page must be mapped, every destination page mapped writable.
pub fn transfer(from: u32, src: u64, to: u32, dst: u64, len: usize) -> bool {
    if from == to { return false; }
    let mut done = 0;
    while done < len {
        let end = (done + COPY_CHUNK).min(len);
        let ok = without_interrupts(|| {
            let mut lock = SCHED.lock(); let s = &mut *lock;
            while done < end {
                let (sv, dv) = (src.wrapping_add(done as u64), dst.wrapping_add(done as u64));
                let n = ((4096 - (sv & 0xFFF)) as usize).min((4096 - (dv & 0xFFF)) as usize).min(end - done);
                let Some(t) = find(&mut s.tasks, from).filter(|t| t.state != State::Dead) else { return false };
                let Some(sa) = t.sp(&s.spaces).and_then(|sp| sp.translate(sv)) else { return false };
                let Some(t) = find(&mut s.tasks, to).filter(|t| t.state != State::Dead) else { return false };
                let Some(da) = t.sp(&s.spaces).and_then(|sp| sp.translate_w(dv)) else { return false };
                unsafe { core::ptr::copy_nonoverlapping(sa as *const u8, da as *mut u8, n) };
                done += n;
            }
            true
        });
        if !ok { return false; }
    }
    COPIED.fetch_add(len as u64, Ordering::Relaxed);
    true
}
/// Bytes moved by [`transfer`] (straight process-to-process copies).
pub static COPIED: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// Takes the lines process `pid` has written so far (they do not reach the kernel log).
pub fn take_lines(pid: u32) -> Vec<String> {
    without_interrupts(|| {
        let mut lock = SCHED.lock(); let s = &mut *lock;
        let Some(t) = find(&mut s.tasks, pid) else { return Vec::new() };
        let mut buf = Vec::new();
        while t.tail != t.head { buf.push(t.out[t.tail]); t.tail = (t.tail + 1) % OUT; }
        String::from_utf8_lossy(&buf).split('\n').filter(|l| !l.is_empty()).map(String::from).collect()
    })
}

/// Sets the priority class of a process the kernel started (before it runs).
pub fn set_prio(pid: u32, prio: u64) {
    without_interrupts(|| { let mut lock = SCHED.lock(); let s = &mut *lock; if let Some(t) = find(&mut s.tasks, pid) { t.prio = prio.min(sysabi::PRIO_HIGH) as u8; } })
}

/// Keeps a process on one CPU. A process kept on CPU 0 runs only while the kernel lends it that CPU ([`lend`]).
pub fn set_pin(pid: u32, cpu: usize) {
    without_interrupts(|| { let mut lock = SCHED.lock(); let s = &mut *lock; if let Some(t) = find(&mut s.tasks, pid) { t.pin = cpu as u8; } })
}

/// Raises the pages a process the kernel started may map (before it runs).
pub fn set_map_limit(pid: u32, pages: u64) {
    without_interrupts(|| { let mut lock = SCHED.lock(); let s = &mut *lock; if let Some(t) = find(&mut s.tasks, pid) { if let Some(sp) = t.sp_mut(&mut s.spaces) { sp.map_limit = pages; } } })
}

/// The process `pid` and all its threads ended and no CPU runs any of them any more, so nothing of it
/// can touch its device again (used to release a storage driver's grant before the main loop collects it).
pub fn dead_and_off_cpu(pid: u32) -> bool {
    without_interrupts(|| {
        let s = SCHED.lock();
        let mut found = false;
        for t in s.tasks.iter().flatten().filter(|t| !t.idle && (t.pid == pid || (t.group == pid && t.thread))) {
            if t.state != State::Dead || t.on != NONE { return false; }
            found |= t.pid == pid;
        }
        found
    })
}

pub fn alive(pid: u32) -> bool {
    without_interrupts(|| { let mut lock = SCHED.lock(); let s = &mut *lock; find(&mut s.tasks, pid).map(|t| t.state != State::Dead).unwrap_or(false) })
}

/// Output lines `(pid, uid, line)` from processes, plus exit notices for finished
/// ones (which are then freed once no CPU can still be on their stack).
/// Address spaces of ended drivers, kept until their devices' in-flight DMA has surely landed: (when parked,
/// waiting for an unconfirmed IOMMU block, space).
static DMA_QUARANTINE: crate::klock::Mutex<Vec<(u64, bool, Space)>> = crate::klock::Mutex::new(Vec::new());
/// How long a stopped driver's memory waits before reuse (ticks of 10 ms).
const DMA_QUARANTINE_TICKS: u64 = 5;

/// Frees quarantined driver memory whose time is up. Runs on the kernel task, with no lock held.
fn release_quarantine(now: u64) {
    let mut q = DMA_QUARANTINE.lock();
    if q.is_empty() { return; }
    let unsure_clear = !q.iter().any(|e| e.1) || crate::udrv::retry_blocks();
    // Dropping a Space returns its frames; do it after the lock is let go.
    let mut free = Vec::new();
    let mut i = 0;
    while i < q.len() {
        if now >= q[i].0 + DMA_QUARANTINE_TICKS && (!q[i].1 || unsure_clear) { free.push(q.swap_remove(i)); } else { i += 1; }
    }
    drop(q);
    drop(free);
}

/// Driver address spaces waiting in quarantine (for reports and tests).
pub fn dma_quarantined() -> usize { DMA_QUARANTINE.lock().len() }

pub fn collect() -> Vec<(u32, u32, String)> {
    release_quarantine(TICKS.load(Ordering::Relaxed));
    let mut lines = Vec::new();
    // Each with the address space it owned (None for a thread), freed or parked after the lock is let go.
    let mut dead: Vec<(Task, Option<Space>)> = Vec::new();
    let mut ended: Vec<u32> = Vec::new();
    let now = TICKS.load(Ordering::Relaxed);
    without_interrupts(|| {
        let mut lock = SCHED.lock(); let s = &mut *lock;
        // Parents still alive (their zombie children wait to be collected) and processes that still own threads.
        let alive: Vec<u32> = s.tasks.iter().flatten().filter(|t| t.state != State::Dead && !t.idle).map(|t| t.pid).collect();
        let holders: Vec<u32> = s.tasks.iter().flatten().filter(|t| t.thread).map(|t| t.group).collect();
        // An ended process's handles close at once, so the other ends see Pipe; then its parent's `wait` may
        // return, before any SIGCHLD could end that wait with Intr.
        for t in s.tasks.iter_mut().flatten() {
            if t.state == State::Dead && !t.thread && !t.idle && !t.hclosed { t.hclosed = true; ended.push(t.group); }
        }
        for g in core::mem::take(&mut ended) { for c in crate::chan::close_all(g) { wake_chan(s, c); } }
        if s.child_wait { wake_waiters(s); }
        // Parents that asked (WNOTIFY) hear about each child that ended, once.
        let mut notices: Vec<(u32, u32)> = Vec::new();
        for t in s.tasks.iter_mut().flatten() {
            if t.state == State::Dead && !t.exit_told && !t.idle && !t.thread {
                t.exit_told = true;
                if t.parent != 0 && t.parent != u32::MAX { notices.push((t.parent, t.pid)); }
            }
        }
        for (parent, child) in notices {
            if let Some(p) = s.tasks.iter_mut().flatten().find(|p| p.pid == parent && p.state != State::Dead && !p.idle) {
                if p.notify_exit { let _ = queue_message(p, &s.spaces, 0, format!("exit {}", child).as_bytes()); }
                // SIGCHLD runs a handler if the parent set one (the default is to ignore it).
                if p.sig_handlers[sysabi::SIGCHLD as usize] > sysabi::SIG_IGN { p.sig_pending |= 1 << sysabi::SIGCHLD; interrupt_wait(p); }
            }
        }
        for i in 1..MAX {
            let Some(t) = s.tasks[i].as_mut() else { continue };
            if t.idle { continue; }
            if t.head != t.tail {
                let mut buf = Vec::new();
                while t.tail != t.head { buf.push(t.out[t.tail]); t.tail = (t.tail + 1) % OUT; }
                for l in String::from_utf8_lossy(&buf).split('\n').filter(|l| !l.is_empty()) { lines.push((t.pid, t.uid, String::from(l))); }
            }
            if t.state == State::Dead && t.died == 0 { t.died = now; }
            let held = t.parent != 0 && t.parent != u32::MAX && alive.contains(&t.parent) && now < t.died + 3000;
            let owns = !t.thread && holders.contains(&t.pid);
            if t.state == State::Dead && t.on == NONE && now >= t.died + 2 && !held && !owns {
                // Its parent may still ask for it: the task goes, but its exit record stays until it is collected.
                let record = (!t.thread && t.parent != 0 && t.parent != u32::MAX && alive.contains(&t.parent)).then(|| (t.parent, t.pid, t.code));
                let t = s.tasks[i].take().unwrap();
                let sp = if t.thread { None } else { t.space.and_then(|id| s.spaces.take(id)) };
                dead.push((t, sp));
                if let Some(r) = record { keep_exit(s, r); }
            }
        }
        for (d, _) in &dead { for u in s.tasks.iter_mut().flatten() { if u.parent == d.pid { u.parent = 0; } } }
        // A parent that ended takes its children's uncollected exit records with it.
        if !s.exits.is_empty() { for (d, _) in &dead { if !d.thread { s.exits.retain(|e| e.0 != d.pid); } } }
        // Threads waiting on a priority-inheritance lock an ended thread owned try again and take it.
        for (d, _) in &dead { pi_owner_gone(s, d.pid); }
    });
    for (t, mut space) in dead {
        if !t.thread { trace_ended(t.group); }
        // A driver's device must stop DMA before its memory goes back to the heap, and writes it had already sent
        // must have landed: its address space waits in quarantine first.
        match crate::udrv::ended(t.pid) {
            crate::udrv::DmaStop::NotDma => {}
            stop => if let Some(sp) = space.take() {
                let mut q = DMA_QUARANTINE.lock();
                q.push((now, stop == crate::udrv::DmaStop::Unsure, sp));
                if stop == crate::udrv::DmaStop::Unsure {
                    lines.push((0, 0, format!("\u{3}{} (pid {}) ended, but the IOMMU did not confirm its device is blocked: its memory is held until it is", text(&t.name), t.pid)));
                }
            },
        }
        let ms = (now - t.started) * 10;
        let name = text(&t.name);
        if let Some(why) = why_stopped(t.code, t.fault.0) {
            without_interrupts(|| { let mut r = RECENT_CRASHES.lock(); if r.len() >= 16 { r.remove(0); } r.push((t.pid, why)); });
        }
        let l = if t.code == sysabi::EXIT_OOM {
            let pages = space.as_ref().map_or(0, |sp| sp.pages());
            format!("\u{3}{} (pid {}) was ended: the system ran out of memory and this process held the most ({} pages); nothing else was affected", name, t.pid, pages)
        } else if t.fault.0 != 0 {
            let what = match t.fault.0 { 14 => "page fault", 13 => "general protection fault", 6 => "invalid opcode", FAULT_DIVIDE => "divide error", FAULT_CFI => "control-flow integrity violation (an indirect call to a function of the wrong type)", _ => "fault" };
            let queued = without_interrupts(|| CRASHES.lock().len());
            let describe = |sp: Option<&Space>| (crash_report(&t, sp, what), if queued < 8 { core_file(&t, sp) } else { Vec::new() });
            // A thread's memory is its process's, still in the table: read it with the lock held.
            let (report, core) = if t.thread { without_interrupts(|| { let s = SCHED.lock(); describe(t.sp(&s.spaces)) }) } else { describe(space.as_ref()) };
            without_interrupts(|| { let mut c = CRASHES.lock(); if c.len() < 8 { c.push(Crash { name: name.clone(), pid: t.pid, report, core }); } });
            format!("\u{3}{} (pid {}) was stopped: {} at {:#x} touching {:#x}{}; nothing else was affected", name, t.pid, what, t.fault.2, t.fault.1, if t.guard { " (a guard page: stack or mapping overflow)" } else { "" })
        } else if t.code == -9 {
            format!("\u{2}{} (pid {}) ended by request after {} ms", name, t.pid, ms)
        } else {
            format!("\u{2}{} (pid {}) exited with code {} after {} ms, {} ms on CPU {}", name, t.pid, t.code, ms, t.ticks * 10, t.last)
        };
        lines.push((t.pid, t.uid, l));
        drop(space);
        drop(t); // frees its kernel stack
    }
    lines
}

pub fn list() -> Vec<String> {
    without_interrupts(|| {
        let s = SCHED.lock();
        let now = TICKS.load(Ordering::Relaxed);
        let mut v = alloc::vec![format!("\u{5}  PID  USER      STATE     CPU  CPU ms  PAGES  NAME"),];
        for t in s.tasks.iter().flatten() {
            if t.idle { continue; }
            let st = match t.state { _ if t.stopped && t.state != State::Dead => "stopped", State::Ready if t.on != NONE => "running", State::Ready => "ready", State::Sleeping(_) => "sleeping",
                State::Input => "input", State::MsgWait(_) | State::Futex(_) | State::ChanWait(_) | State::WaitChild(_) => "waiting", State::Call => "in call", State::Driver | State::Grow => "setup", State::Dead => "ending" };
            let pages = t.own(&s.spaces).map(|p| p.pages()).unwrap_or(0);
            let cpu = if t.on != NONE { t.on } else { t.last };
            let cpu = if cpu == NONE { String::from("-") } else { format!("{}", cpu) };
            v.push(format!("  {:>3}  {:<9} {:<9} {:>3} {:>7}  {:>5}  {}{}", t.pid, text(&t.user), st, cpu, t.ticks * 10, pages, text(&t.name),
                if t.pid == 0 { "  (ring 0)" } else { "" }));
        }
        let n = smp::online();
        let loads: Vec<String> = (0..n).map(|c| {
            if c == 0 { String::from("cpu0 kernel+desktop") } else { format!("cpu{} {}% busy (last second)", c, s.load[c]) }
        }).collect();
        v.push(format!("\u{2}  {} CPU{}: {}", n, if n == 1 { "" } else { "s" }, loads.join(", ")));
        v.push(format!("\u{2}  {} context switches, 10 ms time slice, uptime {} s", s.switches, now / 100));
        let n = s.trace_at.min(SWITCH_TRACE);
        let mut last: Vec<String> = (0..n).map(|i| s.trace[(s.trace_at.wrapping_sub(n) + i) % SWITCH_TRACE])
            .filter(|e| e.2 != 0 || e.3 != 0)
            .map(|(t, c, a, b)| format!("{}:cpu{} {}->{}", t, c, a, b)).collect();
        if last.len() > 12 { last.drain(..last.len() - 12); }
        if !last.is_empty() { v.push(format!("\u{2}  last switches (tick:cpu from->to pid, 0 = idle): {}", last.join(" "))); }
        v
    })
}

/// What each process may do (roadmap 7.2 capability inspection): the system calls its filter leaves it, its
/// path limits, the permissions its app package declared, and the device a driver was granted. Grants are
/// read from the scheduler and the driver table, so the view is what the kernel enforces at this moment.
pub fn rights() -> Vec<String> {
    const NAMES: [(u32, &str); 10] = [(sysabi::ALLOW_CONSOLE, "console"), (sysabi::ALLOW_MEMORY, "memory"), (sysabi::ALLOW_FILES, "files"),
        (sysabi::ALLOW_PROC, "proc"), (sysabi::ALLOW_SIGNAL, "signal"), (sysabi::ALLOW_IPC, "ipc"), (sysabi::ALLOW_SOCKET, "socket"),
        (sysabi::ALLOW_SERVICE, "service"), (sysabi::ALLOW_DRIVER, "driver"), (sysabi::ALLOW_NET, "net")];
    let rows: Vec<(u32, String, u32, bool, Option<(usize, bool)>, Option<u16>)> = without_interrupts(|| {
        let s = SCHED.lock();
        s.tasks.iter().flatten().filter(|t| !t.idle && t.pid != 0 && t.state != State::Dead)
            .map(|t| (t.pid, text(&t.name), t.allow, t.strict, t.veil.as_ref().map(|v| (v.entries.len(), v.locked)), t.app.then_some(t.declared)))
            .collect()
    });
    let mut v = alloc::vec![format!("\u{5}  PID  NAME          CALLS                         PATHS          APP    DEVICE")];
    for (pid, name, allow, strict, veil, app) in rows {
        let calls = if allow == sysabi::ALLOW_ALL { String::from("all") } else {
            let off: Vec<&str> = NAMES.iter().filter(|(b, _)| allow & b == 0).map(|(_, n)| *n).collect();
            format!("no {}{}", off.join(","), if strict { " (kill)" } else { "" })
        };
        let paths = match veil { None => String::from("all"), Some((n, locked)) => format!("{} path(s){}", n, if locked { ", locked" } else { "" }) };
        let app = app.map(|d| format!("{:#06x}", d)).unwrap_or_else(|| String::from("-"));
        let dev = crate::udrv::grant_of(pid).unwrap_or_else(|| String::from("-"));
        v.push(format!("  {:>3}  {:<13} {:<29} {:<14} {:<6} {}", pid, name, calls, paths, app, dev));
    }
    v
}

fn task_control(t: &Task, shell: u32) -> bool {
    t.pid != 0 && !is_init(t.pid) && t.pid != shell && t.uid != crate::udrv::DRIVER_UID && !crate::udrv::granted(t.pid)
}

/// No desktop buffers, arguments, or other users' process rows cross this interface.
pub fn task_snapshot(uid: u32, admin: bool, shell: u32) -> aurora_gfx::provider::TaskSnapshot {
    use aurora_gfx::provider::{TaskRow, TaskSnapshot};
    let (worker_cpu, workers, processes) = without_interrupts(|| {
        let s = SCHED.lock();
        let (mut workers, mut sum, mut ready) = (0, 0u32, true);
        for cpu in (1..MAXCPU).filter(|&cpu| smp::ap_online(cpu)) {
            workers += 1;
            sum += u32::from(s.load[cpu]);
            ready &= s.load_ready[cpu];
        }
        let cpu = (workers != 0 && ready).then(|| (sum / workers as u32) as u8);
        let rows = s.tasks.iter().flatten()
            .filter(|t| !t.idle && t.state != State::Dead && (admin || t.pid == 0 || t.uid == uid))
            .map(|t| TaskRow {
                pid: t.pid, name: text(&t.name), owner: text(&t.user),
                state: match t.state {
                    State::Ready if t.on != NONE => "Running", State::Ready => "Ready", State::Sleeping(_) => "Sleeping",
                    State::Input => "Input", State::MsgWait(_) | State::Futex(_) | State::ChanWait(_) | State::WaitChild(_) => "Waiting", State::Call => "In call", State::Driver | State::Grow => "Setup", State::Dead => "Ending",
                },
                cpu_ms: t.ticks.saturating_mul(10), pages: t.own(&s.spaces).map(|p| p.pages() as u64).unwrap_or(0),
                can_end: task_control(t, shell),
            }).collect();
        (cpu, workers, rows)
    });
    // In the order they started (pid), whatever slots the task table reused.
    let mut processes: alloc::vec::Vec<TaskRow> = processes;
    processes.sort_by_key(|r| r.pid);
    let (used, total) = crate::heap::stats();
    TaskSnapshot { worker_cpu, workers, heap_used: used as u64, heap_total: total as u64, processes, ..TaskSnapshot::default() }
}

/// Ctrl+C in the Terminal: SIGINT to each of `pids` that still runs as `uid` (not threads, drivers or initd).
/// Returns how many were signalled.
pub fn interrupt(pids: &[u32], uid: u32) -> usize { signal_jobs(pids, uid, sysabi::SIGINT) }
/// Sends `sig` to the processes of `uid` among `pids` (the Terminal's jobs); returns how many got it.
pub fn signal_jobs(pids: &[u32], uid: u32, sig: u64) -> usize {
    without_interrupts(|| {
        let mut lock = SCHED.lock(); let s = &mut *lock;
        let mut n = 0;
        for i in 0..MAX {
            let Some(t) = s.tasks[i].as_ref() else { continue };
            if t.idle || t.pid == 0 || t.thread || t.state == State::Dead || t.uid != uid || !pids.contains(&t.pid) { continue; }
            if is_init(t.pid) || crate::udrv::granted(t.pid) || t.service { continue; }
            // Continuing reaches only stopped programs (and is counted only for them).
            if sig == sysabi::SIGCONT && !t.stopped { continue; }
            post_signal(s, i, sig);
            n += 1;
        }
        n
    })
}

/// Test images: stops (`SIGSTOP`) or continues any process, drivers included, to simulate a hung one.
#[cfg(feature = "test-serial")]
pub fn freeze(pid: u32, stop: bool) -> bool {
    without_interrupts(|| {
        let mut lock = SCHED.lock(); let s = &mut *lock;
        let Some(i) = (0..MAX).find(|&i| s.tasks[i].as_ref().is_some_and(|t| t.pid == pid && !t.idle && t.state != State::Dead)) else { return false };
        post_signal(s, i, if stop { sysabi::SIGSTOP } else { sysabi::SIGCONT });
        true
    })
}

pub fn end_from_desktop(pid: u32, uid: u32, admin: bool, shell: u32) -> Result<(), String> {
    end_checked(pid, uid, admin, Some(shell)).map(|_| ())
}

pub fn end(pid: u32, uid: u32, admin: bool) -> Result<String, String> { end_checked(pid, uid, admin, None) }

fn end_checked(pid: u32, uid: u32, admin: bool, shell: Option<u32>) -> Result<String, String> {
    if pid == 0 { return Err(String::from("the kernel cannot be ended")); }
    if is_init(pid) { return Err(format!("pid {} is initd, the service manager; it cannot be ended", pid)); }
    without_interrupts(|| {
        let mut lock = SCHED.lock(); let s = &mut *lock;
        let t = s.tasks.iter_mut().flatten().find(|t| t.pid == pid && !t.idle && t.state != State::Dead).ok_or_else(|| String::from("no such process"))?;
        if t.uid != uid && !admin {
            return Err(if shell.is_some() { String::from("Process is not visible to this account") }
                else { format!("pid {} belongs to {}; only its owner or the admin may end it", pid, text(&t.user)) });
        }
        if shell.is_some_and(|s| !task_control(t, s)) { return Err(String::from("This system process is protected")); }
        t.state = State::Dead;
        t.code = -9;
        t.died = TICKS.load(Ordering::Relaxed);
        let (g, own) = (t.group, !t.thread);
        let msg = format!("ended pid {} ({})", pid, text(&t.name));
        if own { end_group(s, g, -9); }
        Ok(msg)
    })
}

/// Ends the service manager (for a reload); only the kernel can do this.
pub fn end_init() -> bool {
    let pid = init_pid();
    if pid == 0 { return false; }
    without_interrupts(|| {
        let mut lock = SCHED.lock(); let s = &mut *lock;
        let Some(t) = s.tasks.iter_mut().flatten().find(|t| t.pid == pid && t.state != State::Dead) else { return false };
        t.state = State::Dead; t.code = -9; t.died = TICKS.load(Ordering::Relaxed);
        end_group(s, pid, -9);
        true
    })
}

/// Ends every process of `uid` (the services of a service manager that died), returns how many.
pub fn end_uid(uid: u32) -> usize {
    without_interrupts(|| {
        let mut lock = SCHED.lock(); let s = &mut *lock;
        let now = TICKS.load(Ordering::Relaxed);
        let mut groups = Vec::new();
        for t in s.tasks.iter_mut().flatten() {
            if t.uid == uid && t.pid != 0 && !t.idle && !t.thread && t.state != State::Dead {
                t.state = State::Dead; t.code = -9; t.died = now;
                groups.push(t.pid);
            }
        }
        for &g in &groups { end_group(s, g, -9); }
        groups.len()
    })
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

/// What an account's programs use now: (processes, pages mapped, CPU ms since each started).
pub fn uid_usage(uid: u32) -> (usize, usize, u64) {
    without_interrupts(|| {
        let s = SCHED.lock();
        s.tasks.iter().flatten().filter(|t| t.uid == uid && t.pid != 0 && !t.idle && t.state != State::Dead).fold((0, 0, 0), |(n, pg, ms), t| {
            let own = !t.thread;
            (n + own as usize, pg + if own { t.own(&s.spaces).map_or(0, |sp| sp.pages()) } else { 0 }, ms + t.ticks * 10)
        })
    })
}

pub fn of_uid(uid: u32) -> Vec<(u32, String)> {
    without_interrupts(|| {
        let s = SCHED.lock();
        let mut v: Vec<(u32, String)> = s.tasks.iter().flatten()
            .filter(|t| t.uid == uid && t.pid != 0 && !t.idle && !t.thread && t.state != State::Dead).map(|t| (t.pid, text(&t.name))).collect();
        v.sort();
        v
    })
}

pub fn running() -> usize { without_interrupts(|| SCHED.lock().tasks.iter().flatten().filter(|t| t.pid != 0 && !t.idle && t.state != State::Dead).count()) }

// ---------------------------------------------------------------- sleep support
pub fn parking() -> bool { PARKING.load(Ordering::SeqCst) }
pub fn parked(_cpu: usize) { PARKED.fetch_add(1, Ordering::SeqCst); }

/// Asks every AP to put its task back in the table and halt. Returns true
/// once all of them are parked.
pub fn park_aps() -> bool {
    let want = smp::online() - 1;
    PARKED.store(0, Ordering::SeqCst);
    PARKING.store(true, Ordering::SeqCst);
    let t = TICKS.load(Ordering::SeqCst);
    while PARKED.load(Ordering::SeqCst) < want && TICKS.load(Ordering::SeqCst) < t + 100 { core::hint::spin_loop(); }
    PARKED.load(Ordering::SeqCst) >= want
}

/// After wake: drop the old idle tasks (the APs restart with fresh stacks).
pub fn unpark() {
    without_interrupts(|| {
        let mut lock = SCHED.lock(); let s = &mut *lock;
        for c in 1..MAXCPU {
            let i = s.idle[c];
            if i != usize::MAX && i < MAX { s.tasks[i] = None; }
            s.idle[c] = usize::MAX;
        }
        for t in s.tasks.iter_mut().flatten() { if t.pid != 0 { t.on = NONE; } }
    });
    PARKING.store(false, Ordering::SeqCst);
}
