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

mod futex;
use futex::*;
mod memory;
pub use memory::*;
mod scheduler;
pub use scheduler::*;
mod signal;
pub use signal::*;
mod syscall;
use syscall::*;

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
const USTACK_PAGES: u64 = apppkg::size::STACK_PAGES as u64;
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
/// How long (ticks) an unfinished line waits for its end before it is shown as it is, a question for example.
const UNFINISHED: u64 = 10;
const REQUEST_MAX: u64 = sysabi::CALL_REQUEST_MAX as u64;
const REPLY_MAX: u64 = 64 * 1024;

/// Register image saved by the assembly entry stubs (lowest address first).
#[repr(C)]
pub struct Frame {
    fx: [u8; 512],
    r15: u64, r14: u64, r13: u64, r12: u64, r11: u64, r10: u64, r9: u64, r8: u64,
    rbp: u64, rdi: u64, rsi: u64, rdx: u64, rcx: u64, rbx: u64, rax: u64,
    rip: u64, cs: u64, rflags: u64, rsp: u64, ss: u64,
}

// SAFETY: `repr(C)`, only integers, and no padding (512 + 20 * 8 = `SIGFRAME_BYTES`, asserted below).
unsafe impl Plain for Frame {}

/// `Paging`: waits (at most until the tick given) for the kernel task to bring a page in or free frames, then tries
/// the same access or system call again. It is no wait of the program's own: signals do not cut it short.
#[derive(Clone, Copy, PartialEq, Eq)]
enum State { Ready, Paging(u64), Sleeping(u64), MsgWait(u64), Futex(u64), ChanWait(u64), WaitChild(u32), Input, Call, Driver, Grow, Dead }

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
    /// Where the output ended when it was last looked at, and since when it ends there.
    ended: (usize, u64),
    /// CPU time in whole ticks, and what is left over in parts of one (`scheduler::TICK`).
    ticks: u64, part: u64, started: u64, code: i64, fault: (u64, u64, u64),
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
    /// A person's service manager, which initd started (`agents::start`).
    agent: bool,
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
    /// A kernel port reads its lines (`take_lines`): `collect` leaves them alone while it runs.
    port: bool,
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
    /// The hosts it may connect to, from the manifest of the app it is or runs for; every list must admit one. None: any.
    reach: Vec<Reach>,
    /// When the pending `call` was made (ticks), for the IO scheduler.
    call_at: u64,
    /// Bytes a process moved with its data calls (`Io`); on the group leader.
    io: [u64; 4],
    surfaces: aurora_gfx::provider::SurfaceUsage,
    /// How often it was woken from a wait: in the ten seconds that are being counted, and in those before.
    wakes: (u32, u32),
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
    /// Real-time credit per CPU in hundredths of a part of a tick (`TICK`): each part adds `RT_SHARE`, a real-time one
    /// costs 100, capped at a tick's worth and floored at 0. Real-time tasks run first until it is spent, and again
    /// once a tick's share is back (`rt_spent`), so over any stretch
    /// they get at most about 95% of the CPU (19 ticks in 20), wherever a second starts.
    rt_credit: [i64; MAXCPU], rt_spent: [bool; MAXCPU], vclock: [u64; MAXCPU],
    /// The tick in which each CPU last aged its waiting tasks (once per tick, however often it switches).
    aged: [u64; MAXCPU],
    /// When each CPU's running task was last charged (`charge`), its last scheduling pass: the tick, and the TSC.
    charged: [u64; MAXCPU], charged_tsc: [u64; MAXCPU],
    /// For the account each CPU ran last: the tick it was counted in, its uid, its busy programs and its weight.
    share_now: [(u64, u32, u64, u64); MAXCPU],
    /// Earliest timeout of a sleeping or waiting task (the per-tick scan only runs once it has passed), and
    /// whether some task waits for a child.
    next_wake: u64, child_wait: bool,
    /// Accounts with a CPU weight other than the default (`cpu_shares`): (uid, weight), uid `u32::MAX` unused.
    shares: [(u32, u32); 16],
    /// Accounts whose session is parked in the background (fast user switching): their programs get
    /// 1/`PARKED_SHARE_DIV` of their CPU weight. `u32::MAX`: unused.
    parked: [u32; 4],
    /// Wake-ups (`power wakes`): the tick the count began, how many ticks the one shown took, and for each processor its
    /// count so far and what is shown.
    wakes_from: u64, wakes_over: u64, awake: [(u64, u64); MAXCPU],
    /// Children that ended and were cleared away before their parent collected them: (parent, pid, code). A
    /// `wait` still finds them, as long as the parent lives.
    exits: Vec<(u32, u32, i64)>,
}
static SCHED: crate::klock::Mutex<Sched> = crate::klock::sched(Sched {
    tasks: [const { None }; MAX], spaces: Spaces::new(), cur: [0; MAXCPU], idle: [usize::MAX; MAXCPU],
    next_pid: 2, switches: 0, trace: [(0, 0, 0, 0); SWITCH_TRACE], trace_at: 0, busy: [0; MAXCPU], quiet: [0; MAXCPU], load: [0; MAXCPU], load_ready: [false; MAXCPU],
    rt_credit: [RT_FULL; MAXCPU], rt_spent: [false; MAXCPU], vclock: [0; MAXCPU], aged: [u64::MAX; MAXCPU], charged: [0; MAXCPU], charged_tsc: [0; MAXCPU], share_now: [(u64::MAX, 0, 1, 1); MAXCPU],
    next_wake: 0, child_wait: false,
    shares: [(u32::MAX, 0); 16],
    parked: [u32::MAX; 4], wakes_from: 0, wakes_over: 0, awake: [(0, 0); MAXCPU],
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
/// Whether a program of this name runs, whoever started it.
pub fn runs(name: &str) -> bool { without_interrupts(|| SCHED.lock().tasks.iter().flatten().any(|t| t.pid != 0 && !t.idle && t.state != State::Dead && name_is(&t.name, name))) }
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

/// A daemon with a kernel port (`INIT_PORTS`): a service whose lines wait for the port's next pass. Without this a line
/// written between that pass and `collect` went to the log as any program's, and the port never saw it.
pub fn mark_port(pid: u32) {
    mark_service(pid);
    without_interrupts(|| { let mut lock = SCHED.lock(); let s = &mut *lock; if let Some(t) = find(&mut s.tasks, pid) { t.port = true; } })
}
/// Accounts of the system's own programs: what they write is for the log, not for whoever is at the screen.
pub fn system_account(uid: u32) -> bool { (crate::udrv::DRIVER_UID..crate::chan::FIRST_USER_UID).contains(&uid) }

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
pub const INIT_PORTS: &[&str] = &["powerd", "netd", "acpid", "soundd", "speechd", "printd", "timed", "updaterd"];
/// Whether initd supervises the port daemons in this image (false where no initd runs: then the kernel starts
/// them itself, as before).
static INIT_MANAGED: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
pub fn set_init_managed(on: bool) { INIT_MANAGED.store(on, Ordering::Relaxed); }
pub fn init_managed() -> bool { INIT_MANAGED.load(Ordering::Relaxed) }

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
    /// The lines it has written and nobody has taken (`outring`).
    fn take_out(&mut self, now: u64) -> Vec<String> {
        if self.head == self.tail { return Vec::new(); }
        if self.ended.0 != self.head { self.ended = (self.head, now); }
        let mut buf: Vec<u8> = (0..(self.head + OUT - self.tail) % OUT).map(|i| self.out[(self.tail + i) % OUT]).collect();
        let n = crate::outring::ready(&buf, buf.len() == OUT - 1, self.state == State::Dead || now >= self.ended.1 + UNFINISHED);
        self.tail = (self.tail + n) % OUT;
        buf.truncate(n);
        String::from_utf8_lossy(&buf).split('\n').filter(|l| !l.is_empty()).map(String::from).collect()
    }
    /// The registers saved when the task last stopped running. Only for a task that is on no CPU (blocked, or not
    /// started yet): a running one has no saved frame, and `rsp` is where an older one was.
    fn frame(&mut self) -> &mut Frame {
        // SAFETY: `rsp` of a task that is not running points at the frame its kernel stack was left with (`switch`,
        // `make`). The stack belongs to the task, and the scheduler lock, which every caller holds, keeps the task
        // from running while it is borrowed.
        unsafe { &mut *(self.rsp as *mut Frame) }
    }
    /// What the system call it is blocked in returns.
    fn set_return(&mut self, v: u64) { self.frame().rax = v; }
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
        kstack: None, space: None, thread: false, out: [0; OUT], head: 0, tail: 0, ended: (0, 0), ticks: 0, part: 0, io: [0; 4], surfaces: Default::default(), wakes: (0, 0), started: TICKS.load(Ordering::Relaxed), code: 0,
        fault: (0, 0, 0), fault_ctx: (0, 0), fault_regs: [0; 15], image: (0, 0, 0), on: NONE, pin: NONE, last: NONE, idle: false, req: (0, 0, 0, 0), taken: false, died: 0, declared: 0,
        nice: 0, vrun: 0, boost: 0, app: false, appname: [0; 16], agent: false,
        parent: 0, group: pid, prio: 1, wait: 0, cpu_limit: 0, tls: 0, svc: 0, hbase: 0, mem_limit: 0, req2: (0, 0), nowait: 0, guard: false, pagein: 0, pwait: (0, 0, 0),
        heap: 0, mbox: [[0; sysabi::MSG_MAX + 4]; sysabi::MSG_DEPTH], mlen: [0; sysabi::MSG_DEPTH], mhead: 0, mcount: 0,
        notify_exit: false, exit_told: false, stop_note: 0, nudged: false, service: false, woke_tsc: 0, port: false, interactive: false,
        sig_pending: 0, sig_handlers: [0; 32], sig_tramp: 0, in_handler: false, pgid: pid, sid: pid,
        sig_mask: 0, stopped: false, args: Vec::new(),
        cwait: [0; sysabi::WAIT_MAX], cmail: false, cuntil: 0, hclosed: false, allow: sysabi::ALLOW_ALL, strict: false, veil: None, reach: Vec::new(), call_at: 0 }
}

// ---------------------------------------------------------------- entry stubs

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
        dst.set_return(r);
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
    let f = t.frame();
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

/// Handle transfer can make several endpoints unreachable, including ones other tasks wait on.
fn wake_chan_waiters(s: &mut Sched) {
    for t in s.tasks.iter_mut().flatten() { if matches!(t.state, State::ChanWait(_)) { restart_wait(t); } }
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
/// What the service manager keeps here for the one that comes after it (`svc_report` kind `SVC_KEEP`).
static SVC_KEEP: crate::klock::Mutex<([u8; sysabi::SVC_KEEP_MAX], usize)> = crate::klock::Mutex::new(([0; sysabi::SVC_KEEP_MAX], 0));
/// The block of `services status <unit>`: the lines of that unit's details, or None if initd did not publish it.
pub fn service_detail(unit: &str) -> Option<Vec<String>> {
    detail_block(&without_interrupts(|| { let r = SVC_DETAIL.lock(); String::from_utf8_lossy(&r.0[..r.1]).into_owned() }), unit)
}

/// What the people's service managers published, one for each session there can be: whose it is (its pid), the unit
/// table and the details. Fixed memory, as the system call that fills it may not use the heap.
struct AgentReport { pid: u32, table: ([u8; sysabi::SVC_REPORT_MAX], usize), detail: ([u8; sysabi::SVC_DETAIL_MAX], usize) }
static AGENT_REPORTS: crate::klock::Mutex<[AgentReport; crate::console::MAX_SESSIONS]> =
    crate::klock::Mutex::new([const { AgentReport { pid: 0, table: ([0; sysabi::SVC_REPORT_MAX], 0), detail: ([0; sysabi::SVC_DETAIL_MAX], 0) } }; crate::console::MAX_SESSIONS]);
/// The unit table of the service manager `agent`, empty until it said something.
pub fn agent_report(agent: u32) -> String {
    without_interrupts(|| AGENT_REPORTS.lock().iter().find(|r| r.pid == agent && agent != 0).map(|r| String::from_utf8_lossy(&r.table.0[..r.table.1]).into_owned())).unwrap_or_default()
}
/// The details of its unit `unit`.
pub fn agent_detail(agent: u32, unit: &str) -> Option<Vec<String>> {
    let text = without_interrupts(|| AGENT_REPORTS.lock().iter().find(|r| r.pid == agent && agent != 0).map(|r| String::from_utf8_lossy(&r.detail.0[..r.detail.1]).into_owned()))?;
    detail_block(&text, unit)
}

fn detail_block(text: &str, unit: &str) -> Option<Vec<String>> {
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
    if !sp.write_all(ptr, &t.mbox[slot][..n]) { return Errno::Fault.ret(); }
    t.mhead = ((slot + 1) % sysabi::MSG_DEPTH) as u8;
    t.mcount -= 1;
    n as u64
}

// ---------------------------------------------------------------- memory budget and out-of-memory policy

/// Types that any bytes are a valid value of: only integers, floats and arrays of them, no padding that matters.
/// Control blocks a daemon keeps in its own memory are read as copies of these.
/// # Safety
/// Implement it only for a `repr(C)` type like that, with nothing to drop.
pub unsafe trait Plain: Sized {}

/// A value from bytes of its size (shorter input reads as zero at the end, longer input is cut).
pub fn plain<T: Plain>(raw: &[u8]) -> T {
    let mut v = core::mem::MaybeUninit::<T>::zeroed();
    let n = raw.len().min(core::mem::size_of::<T>());
    // SAFETY: at most the value's own size is written, and any bytes, zeros included, are a valid `Plain` value.
    unsafe { core::ptr::copy_nonoverlapping(raw.as_ptr(), v.as_mut_ptr() as *mut u8, n); v.assume_init() }
}

/// A copy of the control block at `at` in process `pid`; None if that memory is not all there.
pub fn peek_plain<T: Plain>(pid: u32, at: u64) -> Option<T> {
    let mut raw = alloc::vec![0u8; core::mem::size_of::<T>()];
    peek(pid, at, &mut raw).then(|| plain(&raw))
}

/// Kernel-mode landing pad for a faulting user task: ends it via the gate.
extern "sysv64" fn fault_exit() -> ! {
    // SAFETY: the system-call gate, asked to end this task; it does not come back here.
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
    // SAFETY: the stub passes the address of the fifteen registers it has just pushed on this stack.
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
        // (One that was ended meanwhile only leaves: the pages it touched may be gone since, which is no fault of its program.)
        let ended = t.state == State::Dead;
        let rip = f.instruction_pointer.as_u64();
        // A control-flow integrity check (KCFI) that failed: `je +2; ud2` before the indirect call.
        let cfi = kind == 6 && t.sp(&s.spaces).is_some_and(|sp| {
            let at = |a: u64| { let mut b = [0u8; 1]; sp.read_all(a, &mut b).then_some(b[0]) };
            at(rip.wrapping_sub(2)) == Some(0x74) && at(rip.wrapping_sub(1)) == Some(0x02) && at(rip) == Some(0x0F) && at(rip + 1) == Some(0x0B)
        });
        let (kind, exit) = if cfi { (FAULT_CFI, sysabi::EXIT_CFI) } else { (kind, exit) };
        if !ended {
            t.fault = (kind, addr, rip);
            t.fault_ctx = (f.stack_pointer.as_u64(), f.cpu_flags.bits());
            for (r, s) in t.fault_regs.iter_mut().zip(&FAULT_REGS[cpu.min(MAXCPU - 1)]) { *r = s.load(Ordering::Relaxed); }
            t.code = exit;
        }
        t.kstack_top
    };
    let sel = gdt::selectors();
    // SAFETY: only a frame from ring 3 gets here; `iretq` then goes to a kernel function on this task's own, empty stack.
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

#[path = "../../abi/elf.rs"]
mod elf;

impl elf::Target for Space {
    fn map(&mut self, va: u64, writable: bool, exec: bool) -> Result<(), &'static str> { self.map_user(va, writable, exec) }
    fn write(&mut self, va: u64, data: &[u8]) -> Result<(), &'static str> { self.load(va, data) }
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

/// Whether another thread of process `group` than `pid` may be using its address space: one that lives, or one that was ended
/// while it ran on another processor and has not left it yet. Memory given back meanwhile goes after a shootdown.
fn space_has_peer(s: &Sched, group: u32, pid: u32) -> bool {
    s.tasks.iter().flatten().any(|t| t.group == group && t.pid != pid && !t.idle && (t.state != State::Dead || t.on != NONE))
}

/// `exec`: moves the held, never-run process `new` (just made from the program to run) into `caller`, which waits
/// in its setup request. The caller keeps its pid, parent, group, session, user, handles, messages, blocked
/// signals and limits (its filter and path limits can only narrow); it gets the new program's address space,
/// image, first instruction and stack, and `args`. Handled signals go back to their default. The old address
/// space and the empty shell of `new` are freed after the lock. An error ends the held replacement.
fn exec_into(caller: u32, new: u32, args: Vec<u8>) -> Result<(), Errno> {
    let (old, shell, ok) = without_interrupts(|| {
        let mut lock = SCHED.lock(); let s = &mut *lock;
        let ci = s.tasks.iter().position(|t| t.as_ref().is_some_and(|t| t.pid == new && !t.idle));
        let ti = s.tasks.iter().position(|t| t.as_ref().is_some_and(|t| t.pid == caller && !t.idle && t.state == State::Grow));
        let (Some(ci), Some(ti)) = (ci, ti) else {
            if let Some(ci) = ci { let c = s.tasks[ci].as_mut().unwrap(); c.state = State::Dead; c.code = -9; c.died = TICKS.load(Ordering::Relaxed); }
            return (None, None, Err(Errno::Srch));
        };
        // Recheck at the commit point: not even a Dead thread may still hold the old CR3.
        let t = s.tasks[ti].as_ref().unwrap();
        if t.on != NONE || space_has_peer(s, t.group, t.pid) {
            let c = s.tasks[ci].as_mut().unwrap();
            c.state = State::Dead; c.code = -9; c.died = TICKS.load(Ordering::Relaxed);
            return (None, None, Err(Errno::Again));
        }
        let mut c = s.tasks[ci].take().unwrap();
        let t = s.tasks[ti].as_mut().unwrap();
        // The saved user frame: the new program's first instruction, stack, flags and clean registers.
        // SAFETY: neither task runs (one never started, the other is stopped in `Grow`), so each `rsp` is a whole frame on its own kernel stack, and the lock is held.
        unsafe { core::ptr::copy_nonoverlapping(c.rsp as *const Frame, t.rsp as *mut Frame, 1); }
        // The scheduler lock and the recheck above exclude all CPUs from the old space.
        let old = core::mem::replace(&mut t.space, c.space.take()).and_then(|id| s.spaces.take(id));
        t.cr3 = c.cr3; t.hbase = c.hbase; t.heap = 0; t.tls = 0;
        t.name = c.name; t.image = c.image;
        // An app that replaces itself stays that app, with no more than it had; a plain program takes on the new one's.
        if !t.app { t.declared = c.declared; t.app = c.app; t.appname = c.appname; }
        t.fault = (0, 0, 0); t.fault_ctx = (0, 0); t.guard = false; t.pagein = 0; t.pwait = (0, 0, 0); t.nowait = 0;
        t.allow &= c.allow; t.strict |= c.strict;
        if t.veil.is_none() { t.veil = c.veil.take(); }
        add_reach(&mut t.reach, core::mem::take(&mut c.reach));
        for h in t.sig_handlers.iter_mut() { if *h > sysabi::SIG_IGN { *h = sysabi::SIG_DFL; } }
        t.sig_tramp = 0; t.in_handler = false;
        t.args = args;
        t.state = State::Ready;
        woke();
        (old, Some(c), Ok(()))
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

/// The time (milliseconds since 1970) at which `TICKS` was 0; 0 before the clock was read. It comes from the clock chip and is set
/// again when the two differ (`rtc::follow_chip`) or when `timed` knows better (`rtc::set`).
static BOOT_MS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
/// It is `now` seconds since 1970.
pub fn set_boot_unix(now: u64) { set_boot_ms((now * 1000).saturating_sub(TICKS.load(Ordering::Relaxed) * 10)); }
/// Answers what it was before.
pub fn set_boot_ms(start: u64) -> u64 {
    let was = BOOT_MS.swap(start, Ordering::Relaxed);
    update_time_page(TICKS.load(Ordering::Relaxed));
    was
}
/// The time at `ticks`, in seconds since 1970; 0 before the clock was read.
fn unix_at(ticks: u64) -> u64 { match BOOT_MS.load(Ordering::Relaxed) { 0 => 0, b => (b + ticks * 10) / 1000 } }

/// Unix time now; 0 before the clock was read.
pub fn unix_now() -> u64 { unix_at(TICKS.load(Ordering::Relaxed)) }

/// A kernel stack for a new task, with the frame at its top that starts the task in ring 3 at `rip` (stack `rsp`,
/// first argument `rdi`, every other register zero). Returns (stack, top, address of the frame).
fn user_kstack(rip: u64, rsp: u64, rdi: u64) -> Result<(Box<[u8]>, u64, u64), String> {
    let mut stack = Vec::new();
    stack.try_reserve_exact(KSTACK).map_err(|_| String::from("kernel stack allocation failed"))?;
    stack.resize(KSTACK, 0u8);
    let mut kstack = stack.into_boxed_slice();
    let top = (kstack.as_mut_ptr() as u64 + KSTACK as u64) & !0xF;
    let fp = top - core::mem::size_of::<Frame>() as u64;
    let sel = gdt::selectors();
    let mut fx = [0u8; 512];
    fx[0] = 0x7F; fx[1] = 0x03; // FCW 0x037F
    fx[24..28].copy_from_slice(&0x1F80u32.to_le_bytes()); // MXCSR
    let f = Frame {
        fx, r15: 0, r14: 0, r13: 0, r12: 0, r11: 0, r10: 0, r9: 0, r8: 0,
        rbp: 0, rdi, rsi: 0, rdx: 0, rcx: 0, rbx: 0, rax: 0,
        rip, cs: sel.ucode.0 as u64, rflags: 0x202, rsp, ss: sel.udata.0 as u64,
    };
    const { assert!(core::mem::size_of::<Frame>() % 16 == 0 && KSTACK > 2 * core::mem::size_of::<Frame>()) };
    // SAFETY: `fp` lies inside `kstack` (the assertion) at a multiple of 16, and nothing else knows the stack yet.
    unsafe { core::ptr::write(fp as *mut Frame, f) };
    Ok((kstack, top, fp))
}

/// Starts a thread of process `group` in that process's address space `space`.
fn make_thread(requester: u32, name: &[u8; 16], uid: u32, user: &str, req: (u64, u64, u64, u64), group: u32, space: Option<SpaceId>, cr3: u64, prio: u8) -> Result<u32, String> {
    let (kstack, top, fp) = user_kstack(req.0, req.1 - 8, req.2)?;
    without_interrupts(|| {
        let mut lock = SCHED.lock(); let s = &mut *lock;
        // The process may have ended, or been ended, since it asked.
        let live = s.tasks.iter().flatten().any(|l| l.pid == group && !l.thread && l.state != State::Dead && l.space == space);
        let waiting = s.tasks.iter().flatten().any(|t| t.pid == requester && t.group == group && t.space == space && t.state == State::Grow && t.svc == 3 && t.taken && t.on == NONE);
        if !live || !waiting || !space.is_some_and(|id| s.spaces.get(id).is_some()) { return Err(String::from("the thread request is no longer live")); }
        let slot = s.tasks.iter().position(|t| t.is_none()).ok_or_else(|| format!("process table full ({})", MAX))?;
        let pid = s.next_pid;
        s.next_pid += 1;
        let mut t = blank(pid, uid, "", user);
        t.name = *name;
        t.rsp = fp; t.cr3 = cr3; t.kstack_top = top; t.kstack = Some(kstack);
        t.group = group; t.space = space; t.thread = true; t.prio = prio;
        // The filter is the process's: set before the thread can run.
        if let Some(l) = s.tasks.iter().flatten().find(|l| l.pid == group) {
            t.allow = l.allow; t.strict = l.strict; t.veil = l.veil.clone(); t.reach = l.reach.clone();
            // A thread asks the system service as its process does: the same app, the same permissions.
            (t.declared, t.app, t.appname) = (l.declared, l.app, l.appname);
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
/// A crash waiting to be written: the program's name, pid and account, the report and its core file (ELF, for gdb). The first
/// `plain` bytes of the report hold nothing of what the program had in its registers and memory.
pub struct Crash { pub name: String, pub pid: u32, pub uid: u32, pub report: String, pub plain: usize, pub core: Vec<u8> }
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
        paging::read_frame(phys, 0, &mut page);
        (va, PF_R | if w { PF_W } else { 0 } | if x { PF_X } else { 0 }, page)
    });
    coredump::write(&proc_, &regs, &coredump::segments(pages))
}

/// A crash report for a task stopped by a fault: what happened, where in the program (as an offset into the
/// ELF file's addresses, so `addr2line` on the unstripped build finds the line), the registers the fault left,
/// the top of the stack and the words further up that point into the program's code (likely return addresses). With the
/// length of what stands before the registers.
fn crash_report(t: &Task, sp: Option<&Space>, what: &str) -> (String, usize) {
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
    let plain = r.len();
    let _ = writeln!(r, "registers rsp {:#x} rflags {:#x}", rsp, flags);
    const NAMES: [&str; 15] = ["rax", "rbx", "rcx", "rdx", "rsi", "rdi", "rbp", "r8", "r9", "r10", "r11", "r12", "r13", "r14", "r15"];
    for row in NAMES.iter().zip(t.fault_regs.iter()).collect::<Vec<_>>().chunks(5) {
        let mut l = String::from("         ");
        for (n, v) in row { let _ = write!(l, " {:<3} {:#018x}", n, v); }
        let _ = writeln!(r, "{}", l);
    }
    let _ = writeln!(r, "image     code {:#x}..{:#x}, load bias {:#x}", lo, hi, bias);
    let _ = writeln!(r, "ran       {} ms, {} ms on CPU", (TICKS.load(Ordering::Relaxed).saturating_sub(t.started)) * 10, t.ticks * 10);
    let Some(sp) = sp else { return (r, plain) };
    let word = |a: u64| -> Option<u64> {
        if a & 7 != 0 || a & 0xFFF > 0xFF8 { return None; }
        let mut b = [0u8; 8];
        sp.read_all(a, &mut b).then(|| u64::from_le_bytes(b))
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
    (r, plain)
}

fn spawn_as(name: &str, elf: &[u8], uid: u32, user: &str, held: bool) -> Result<u32, String> {
    if crate::faultinj::fail_for(crate::faultinj::Point::Spawn, name.as_bytes()) { return Err(String::from("process creation failed (injected fault)")); }
    let mut sp = Space::new().ok_or_else(|| String::from("address space allocation failed"))?;
    if uid != aurafs::ADMIN_UID && uid < crate::chan::FIRST_USER_UID { sp.image_limit = apppkg::size::SYSTEM_PAGES; }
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
    let (kstack, top, fp) = user_kstack(entry, stack_top - stack_skew - 8, 0)?;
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
    if let Some(sp) = t.sp(spaces) { sp.write(ptr, &data[..data.len().min(cap as usize)]); }
    t.set_return(ret);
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
            // Whole: `SYS_CALL` refused what is longer than `REQUEST_MAX`. Cut short here, a write would lose its end.
            let (ptr, len) = (t.req.0, t.req.1);
            let data = t.sp(&s.spaces).and_then(|sp| sp.read_vec(ptr, len as usize)).unwrap_or_default();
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
            inflight.insert(token, InFlight { tgt, waits: false });
        }
        crate::iosched::order(&mut v);
        v.into_iter().map(|x| x.1).collect()
    })
}

/// Collects the waiting synchronous `call` requests whose call number (first byte) `want` accepts, not those of
/// `skip`. For calls the kernel loop serves between its slow phases as well (the network's), so a program making
/// one call after another does not wait a whole pass, drawing included, for each.
pub fn take_calls_of(want: &dyn Fn(u8) -> bool, skip: u32, max: usize) -> Vec<CallReq> {
    without_interrupts(|| {
        let mut lock = SCHED.lock(); let s = &mut *lock;
        let mut v = Vec::new();
        for t in s.tasks.iter_mut().flatten() {
            if v.len() >= max { break; }
            if t.state != State::Call || t.taken || t.on != NONE || t.pid == skip { continue; }
            // Whole: `SYS_CALL` refused what is longer than `REQUEST_MAX`. Cut short here, a write would lose its end.
            let (ptr, len) = (t.req.0, t.req.1);
            let Some(sp) = t.sp(&s.spaces) else { continue };
            // Copied before it is looked at: the program's other threads may change the bytes in between.
            let data = sp.read_vec(ptr, len as usize).unwrap_or_default();
            if !data.first().is_some_and(|&first| want(first)) { continue; }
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
        } else {
            // Both locks, in this order, so that `cancel_async` never finds the request in neither list.
            let mut inflight = AIO_INFLIGHT.lock();
            if let Some(f) = inflight.remove(&req.token) { AIO.lock().push((req.token, f.tgt, req.data)); }
        }
    })
}

/// Answers a request: a `call` gets the reply in its buffer; a `call_async` gets a message on its channel.
pub fn answer_call(req: &CallReq, data: &[u8]) {
    IO_SERVED.fetch_add(1, Ordering::Relaxed);
    if req.token == 0 { return reply(req.pid, data); }
    let Some(InFlight { tgt, .. }) = without_interrupts(|| AIO_INFLIGHT.lock().remove(&req.token)) else { return };
    let n = data.len().min(sysabi::AIO_REPLY_MAX);
    let mut msg = Vec::with_capacity(n + 8);
    msg.extend_from_slice(&tgt.tag.to_le_bytes());
    msg.extend_from_slice(&(data.len() as u32).to_le_bytes());
    msg.extend_from_slice(&data[..n]);
    if !deliver_async(&tgt, &msg) { without_interrupts(|| AIO_RETRY.lock().push((tgt, msg))); }
}

/// How many bytes of an answer the caller has room for. A call that takes something away (what a connection received)
/// must not take more than this: `answer_call` cuts off the rest.
pub fn answer_room(req: &CallReq) -> usize {
    if req.token != 0 { return sysabi::AIO_REPLY_MAX; }
    without_interrupts(|| {
        let mut lock = SCHED.lock();
        find(&mut lock.tasks, req.pid).filter(|t| t.state == State::Call).map_or(0, |t| t.req.3 as usize)
    })
}

/// What a process moved with its data calls: open files (`CALL_FREAD`, `CALL_FWRITE`) and network connections.
#[derive(Clone, Copy)]
pub enum Io { FileRead = 0, FileWrite = 1, NetIn = 2, NetOut = 3 }
/// Counts `n` bytes for the process `pid` belongs to.
pub fn add_io(pid: u32, kind: Io, n: usize) {
    if n == 0 { return; }
    without_interrupts(|| {
        let mut lock = SCHED.lock();
        let s = &mut *lock;
        let Some(group) = find(&mut s.tasks, pid).map(|t| t.group) else { return };
        if let Some(t) = find(&mut s.tasks, group) { let c = &mut t.io[kind as usize]; *c = c.saturating_add(n as u64); }
    });
}
/// The surface records its process leader at creation, so cleanup after
/// a worker exits can still uncharge the surviving process.
pub fn surface_usage(group: u32, update: impl FnOnce(&mut aurora_gfx::provider::SurfaceUsage)) {
    without_interrupts(|| {
        let mut lock = SCHED.lock();
        if let Some(t) = find(&mut lock.tasks, group) { update(&mut t.surfaces); }
    });
}

/// `tasks io`: who moved how much, the most first; a person sees their own processes, the admin every one.
pub fn io_list(uid: u32, admin: bool) -> Vec<String> {
    let mut rows: Vec<(u32, [u8; 16], [u8; 16], [u64; 4])> = without_interrupts(|| {
        let s = SCHED.lock();
        s.tasks.iter().flatten().filter(|t| !t.idle && !t.thread && t.state != State::Dead && (admin || t.uid == uid) && t.io != [0; 4])
            .map(|t| (t.pid, t.user, t.name, t.io)).collect()
    });
    rows.sort_by_key(|r| core::cmp::Reverse(r.3.iter().fold(0u64, |a, b| a.saturating_add(*b))));
    let mut v = alloc::vec![String::from("\u{5}  PID  USER       FILE READ  FILE WRITE  NET IN     NET OUT    NAME")];
    if rows.is_empty() { v.push(String::from("\u{2}  no process moved bytes through an open file or a connection")); }
    let h = |n: u64| aush::human(n);
    for (pid, user, name, io) in rows {
        v.push(format!("  {:>3}  {:<9}  {:<9}  {:<10}  {:<9}  {:<9}  {}", pid, text(&user), h(io[0]), h(io[1]), h(io[2]), h(io[3]), text(&name)));
    }
    v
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
/// A request the system service has taken. `waits`: nothing has been done for it yet; it waits for a lock or a
/// connection and may be withdrawn.
struct InFlight { tgt: AioTarget, waits: bool }
static AIO_INFLIGHT: crate::klock::Mutex<alloc::collections::BTreeMap<u64, InFlight>> = crate::klock::Mutex::new(alloc::collections::BTreeMap::new());
static AIO_RETRY: crate::klock::Mutex<Vec<(AioTarget, Vec<u8>)>> = crate::klock::Mutex::new(Vec::new());
static AIO_TOKEN: AtomicU64 = AtomicU64::new(1);
pub static IO_SERVED: AtomicU64 = AtomicU64::new(0);
pub static IO_DEFERRED: AtomicU64 = AtomicU64::new(0);
pub static AIO_DONE: AtomicU64 = AtomicU64::new(0);
/// The service holds this request until something happens, and has done nothing for it so far: it may be withdrawn.
pub fn now_waits(req: &CallReq) {
    without_interrupts(|| if let Some(f) = AIO_INFLIGHT.lock().get_mut(&req.token) { f.waits = true; });
}
/// Whether a held request is still wanted (a `call` always is, while its process lives).
pub fn still_wanted(req: &CallReq) -> bool { req.token == 0 || without_interrupts(|| AIO_INFLIGHT.lock().contains_key(&req.token)) }
/// Begins to carry out a held request: from here on it cannot be withdrawn. False if it was.
pub fn begin(req: &CallReq) -> bool {
    req.token == 0 || without_interrupts(|| AIO_INFLIGHT.lock().get_mut(&req.token).map(|f| f.waits = false).is_some())
}
/// Withdraws the oldest request of `group` sent with this handle and tag (`call_cancel`). Ok(true) if the service
/// was holding it. Called with the scheduler lock held, under which requests move from one list to the other.
fn cancel_async(group: u32, handle: u32, tag: u32) -> Result<bool, Errno> {
    let mine = |t: &AioTarget| t.group == group && t.handle == handle && t.tag == tag;
    let mut inflight = AIO_INFLIGHT.lock();
    // Tokens count up, so the first match is the oldest; a request put back has an older one than its followers.
    let held = inflight.iter().find(|(_, f)| mine(&f.tgt)).map(|(k, f)| (*k, f.waits));
    let mut queue = AIO.lock();
    let queued = queue.iter().enumerate().filter(|(_, q)| mine(&q.1)).min_by_key(|(_, q)| q.0).map(|(i, q)| (i, q.0));
    match (held, queued) {
        (Some((k, waits)), q) if q.is_none_or(|q| k < q.1) => {
            if !waits { return Err(Errno::Again); }
            inflight.remove(&k);
            Ok(true)
        }
        (_, Some((i, _))) => { queue.remove(i); Ok(false) }
        _ => Err(Errno::NoEnt),
    }
}

/// Asynchronous requests of process `group` not answered yet.
fn aio_outstanding(group: u32) -> usize {
    // One after the other, each let go before the next: in one expression the first stayed locked to its end, while `untake`
    // on another processor held the second and waited for the first.
    let queued = AIO.lock().iter().filter(|x| x.1.group == group).count();
    let inflight = AIO_INFLIGHT.lock().values().filter(|x| x.tgt.group == group).count();
    let retry = AIO_RETRY.lock().iter().filter(|x| x.0.group == group).count();
    queued + inflight + retry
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

/// A manifest's `hosts` list, shared by every process that runs for the app.
pub type Reach = alloc::sync::Arc<Vec<apppkg::reach::Dest>>;

/// Joins the limits of a program and of the app it runs for: each list once, however often one starts the other.
fn add_reach(to: &mut Vec<Reach>, from: Vec<Reach>) { for r in from { if !to.contains(&r) { to.push(r); } } }

/// Adds the hosts an app's manifest limits it to; call before its first instruction.
pub fn set_reach(pid: u32, hosts: Vec<apppkg::reach::Dest>) {
    let r = Reach::new(hosts);
    without_interrupts(|| { let mut lock = SCHED.lock(); let s = &mut *lock; if let Some(t) = find(&mut s.tasks, pid) { t.reach.push(r); } })
}
/// The lists of hosts `pid` is limited to (none: no limit).
pub fn reach_of(pid: u32) -> Vec<Reach> {
    without_interrupts(|| { let mut lock = SCHED.lock(); let s = &mut *lock; find(&mut s.tasks, pid).map_or(Vec::new(), |t| t.reach.clone()) })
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

/// The app package process `pid` runs, if it is one that person `uid` started.
pub fn package_of(pid: u32, uid: u32) -> Option<String> {
    without_interrupts(|| { let mut lock = SCHED.lock(); let s = &mut *lock; find(&mut s.tasks, pid).filter(|t| t.app && t.uid == uid).map(|t| text(&t.appname)) })
}

/// Takes the lines process `pid` has written so far (they do not reach the kernel log).
pub fn take_lines(pid: u32) -> Vec<String> {
    without_interrupts(|| {
        let mut lock = SCHED.lock(); let s = &mut *lock;
        let Some(t) = find(&mut s.tasks, pid) else { return Vec::new() };
        t.take_out(TICKS.load(Ordering::Relaxed))
    })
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

/// A process ended since `settle_exits` last looked.
static EXITED: AtomicBool = AtomicBool::new(false);
/// Tells the kernel task that a process ended, so that its parent and the other ends of its pipes hear at once.
fn note_exit() { EXITED.store(true, Ordering::Release); ask_kernel(); }

/// What others wait for when a process ends, apart from clearing it away (`collect`). Also called while the desktop
/// draws: a `wait` used to take as long as the redraw that the child's last line had caused (80 to 250 ms).
pub fn settle_exits() {
    if !EXITED.swap(false, Ordering::AcqRel) { return; }
    without_interrupts(|| { let mut lock = SCHED.lock(); settle(&mut lock); });
    flush_kick();
}

/// Closes the handles of ended processes and tells their parents.
fn settle(s: &mut Sched) {
    let mut ended: Vec<u32> = Vec::new();
    // An ended process's handles close at once, so the other ends see Pipe; then its parent's `wait` may
    // return, before any SIGCHLD could end that wait with Intr.
    for t in s.tasks.iter_mut().flatten() {
        if t.state == State::Dead && !t.thread && !t.idle && !t.hclosed { t.hclosed = true; ended.push(t.group); }
    }
    for g in ended { for c in crate::chan::close_all(g) { wake_chan(s, c); } }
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
}

pub fn collect() -> Vec<(u32, u32, String)> {
    release_quarantine(TICKS.load(Ordering::Relaxed));
    let mut lines = Vec::new();
    // Each with the address space it owned (None for a thread), freed or parked after the lock is let go.
    let mut dead: Vec<(Task, Option<Space>)> = Vec::new();
    let now = TICKS.load(Ordering::Relaxed);
    without_interrupts(|| {
        let mut lock = SCHED.lock(); let s = &mut *lock;
        // Parents still alive (their zombie children wait to be collected) and processes that still own threads.
        let alive: Vec<u32> = s.tasks.iter().flatten().filter(|t| t.state != State::Dead && !t.idle).map(|t| t.pid).collect();
        let holders: Vec<u32> = s.tasks.iter().flatten().filter(|t| t.thread).map(|t| t.group).collect();
        settle(s);
        for i in 1..MAX {
            let Some(t) = s.tasks[i].as_mut() else { continue };
            if t.idle { continue; }
            if t.head != t.tail && !(t.port && t.state != State::Dead) {
                for l in t.take_out(now) { lines.push((t.pid, t.uid, l)); }
            }
            if t.state == State::Dead && t.died == 0 { t.died = now; }
            let held = t.parent != 0 && t.parent != u32::MAX && alive.contains(&t.parent) && now < t.died + 3000;
            let owns = !t.thread && holders.contains(&t.pid);
            if t.state == State::Dead && t.on == NONE && now >= t.died + 2 && !held && !owns && !stack_in_use(i, usize::MAX) {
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
                    lines.push((0, 0, format!("\u{3}{} (pid {}) ended, but it is not confirmed that its device stopped writing to memory: that memory is held, and no other driver starts for it, until it is", text(&t.name), t.pid)));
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
            let ((report, plain), core) = if t.thread { without_interrupts(|| { let s = SCHED.lock(); describe(t.sp(&s.spaces)) }) } else { describe(space.as_ref()) };
            without_interrupts(|| { let mut c = CRASHES.lock(); if c.len() < 8 { c.push(Crash { name: name.clone(), pid: t.pid, uid: t.uid, report, plain, core }); } });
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
            let st = match t.state { _ if t.stopped && t.state != State::Dead => "stopped", State::Ready if t.on != NONE => "running", State::Ready => "ready", State::Paging(_) => "paging", State::Sleeping(_) => "sleeping",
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
                    State::Input => "Input", State::Paging(_) | State::MsgWait(_) | State::Futex(_) | State::ChanWait(_) | State::WaitChild(_) => "Waiting", State::Call => "In call", State::Driver | State::Grow => "Setup", State::Dead => "Ending",
                },
                cpu_ms: t.ticks.saturating_mul(10), pages: t.own(&s.spaces).map(|p| p.pages() as u64).unwrap_or(0),
                surfaces: t.surfaces,
                files: t.io[0].saturating_add(t.io[1]), net: t.io[2].saturating_add(t.io[3]),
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
/// (By the real account: a program somebody gave admin rights is still theirs, and not the admin's.)
pub fn end_uid(uid: u32) -> usize { end_where(&|t| t.ruid == uid) }
/// Ends the processes `parent` started.
pub fn end_children(parent: u32) -> usize { if parent == 0 { 0 } else { end_where(&|t| t.parent == parent) } }
fn end_where(which: &dyn Fn(&Task) -> bool) -> usize {
    without_interrupts(|| {
        let mut lock = SCHED.lock(); let s = &mut *lock;
        let now = TICKS.load(Ordering::Relaxed);
        let mut groups = Vec::new();
        for t in s.tasks.iter_mut().flatten() {
            if which(t) && t.pid != 0 && !t.idle && !t.thread && t.state != State::Dead {
                t.state = State::Dead; t.code = -9; t.died = now;
                groups.push(t.pid);
            }
        }
        for &g in &groups { end_group(s, g, -9); }
        groups.len()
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

