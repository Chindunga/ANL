# AuroraOS kernel reference (0.11.0 "Prism", unreleased ABI 1.9 work)

Microkernel-style design in Rust. C is limited to legacy drivers, firmware interfaces and HALs.

## Structures
- Scheduler: preemptive, SMP, round-robin per CPU. Tasks run in ring 3 in private address spaces; task 0 is the kernel task.
- Syscall gate: `int 0x80`, number in rax, arguments in rdi, rsi, rdx, r10. The authoritative table is `abi/syscall.rs` and is listed at runtime by the `syscalls [class]` text command.
- User-mode drivers: served through `udrv`; granted tasks cannot use the message or memory calls.
- Shell requests: `SYS_CALL` is answered by kernel task 0, which runs the session call and replies.

## ABI 1.1 additions
Calls added in 1.1 return negative errno values (Perm 1, Srch 3, Again 11, NoMem 12, Fault 14, Inval 22, NoSys 38, MsgSize 90). Older calls still return -1.

| No | Name | Purpose |
|----|------|---------|
| 0x70 | getid | pid, uid, declared identity |
| 0x71 | clock | monotonic milliseconds, or unix seconds |
| 0x72 | mem_grow | grow anonymous memory at 0x10_0000_0000 |
| 0x73 | mem_info | anonymous and total mapped pages |
| 0x74 | msg_send | send up to 120 bytes to a process of the same user (admin may send to any, and init to the services it started) |
| 0x75 | msg_recv | receive; first 4 bytes are the sender pid |

## ABI 1.2 additions (unreleased, after 0.11.0)
| No | Name | Purpose |
|----|------|---------|
| 0x75 | msg_recv | third argument is a timeout in milliseconds; 0 stays non-blocking, `MSG_FOREVER` waits without limit; a send wakes the waiter |
| 0x76 | getrandom | up to 256 bytes from the CPU hardware generator (NoSys if the CPU lacks one) |
| 0x77 | kill | end a process of the same user; the admin may end any user process; drivers and the kernel are protected |
| 0x78 | mem_shrink | release the newest anonymous pages and free their frames |

## Limits
- Memory can grow and shrink from the top of the anonymous region only; there is no arbitrary munmap or mprotect. Quota 1024 pages, at most 256 per call. A partly mapped grow leaks until the process exits.
- Messages are non-blocking, 4 deep, 120 bytes. A full queue returns EAGAIN.
- There is no futex, spawn or wait call yet. See [the gap checklist](GAPS.md).
- Syscalls other than `call` are not filtered per process, so this is not a full sandbox.
- Verified under QEMU emulation only, not on physical hardware.

## Terminal and desktop split
The terminal handles text commands. Graphical actions (open, shut, theme, away) are refused in the terminal on production images with a hint to use the desktop. Diagnostic test-serial images keep them so scripts can run.

## ABI 1.3 additions (unreleased)

| Call | No. | Meaning |
|---|---|---|
| spawn | 0x79 | start a signed built-in program by name (not aush), same uid, at most 8 children |
| wait | 0x7a | collect a child exit status, pid 0 for any, flag 1 is WNOHANG |
| thread | 0x7b | new thread in the same address space, 16-aligned stack top, at most 8 |
| futex | 0x7c | wait and wake keyed by address space and address; `FUTEX_LOCK_PI` (2) and `FUTEX_UNLOCK_PI` (3) for priority-inheritance locks (ABI 1.13) |
| setprio | 0x7d | class 0 low, 1 normal, 2 high (admin only) |
| affinity | 0x7e | CPU number or 255 for any, CPU 0 reserved for admin |
| rlimit_cpu | 0x7f | CPU seconds, can only be lowered, exit code -24 |
| set_tls | 0x90 | set the FS base |

Limits: no exec of arbitrary files, no fork, no signals, threads cannot grow or shrink memory, zombies are kept up to 3000 ticks while the parent lives.

## ABI 1.4 additions (unreleased)

| No. | Call | Arguments | Result |
| --- | --- | --- | --- |
| 0x91 | mmap | len, prot, flags, object, extra (hint must be 0) | address or errno |
| 0x92 | munmap | address, length | 0 or errno |
| 0x93 | mprotect | address, length, prot | 0 or errno; `Acces` for write on a shared file mapping opened for reading |
| 0x94 | shm_open | name, length, pages, flags | object id or errno |
| 0x95 | shm_unlink | name | 0 or errno |
| 0x96 | mem_stat | selector (0 used, 1 budget, 2 mapped, 3 regions, 4 OOM kills, 5 faults, 6 shared pages, 7 heap free) | value |

Protection is read (1) and write (2); executable mappings are always refused. Flags: shared object 1, file 2, private copy-on-write 4, populate 8. Limits: 4096 pages per process (more on most machines since ABI 1.41, see [Memory for people's programs](#memory-for-peoples-programs)), 256 regions (24 before ABI 1.41) and 24 mapped files among them, 64 pages and 16 objects of shared memory (8 per user), 1024 pages (4 MiB) for a file map (64 before ABI 1.13), 48 MiB for the programs of all people together (more since ABI 1.41). A guard page sits on each side of a mapping and below each stack. Out of memory ends the largest ordinary process with exit code -23. In processes with more than one thread, `munmap`, `mprotect` and `mem_shrink` are done once every processor has let go of the pages. A shared region can only be unmapped whole. Randomised per process: see [User program hardening](#user-program-hardening).

Additions in the same revision: `mmap` flag 16 (`MAP_HUGE`) maps whole 2 MiB pages (length a multiple of 2 MiB, 2 MiB aligned, backed at once; munmap and mprotect must cover the whole region). Call 0x97 `pageout(addr, len)` compresses the caller's idle anonymous pages into an in-memory store limited to 16 MiB and returns how many moved; pages shrinking by less than a quarter stay resident. A touched or system-call-used swapped page is unpacked on demand. `mem_stat` selectors 8 swapped pages of the caller, 9 swap bytes, 10 swap-ins, 11 caller huge pages. Munmap, mprotect and pageout work in multi-threaded processes: the kernel changes the tables, runs a TLB shootdown, then frees the frames and returns (a multi-threaded pageout also moves pages that do not compress).

Swap stage 2 (still ABI 1.4): `pageout` takes a third argument, flags; bit 0 (`PAGEOUT_FORCE`) also moves pages that do not compress. When the budget is exceeded the kernel swaps out pages of Ready or Sleeping processes whose address space is not running on another CPU, before the out-of-memory policy ends anything. In-memory swap above 1 MiB is written by the kernel task as sealed cluster files `/var/swap/c<id>` (32 pages, authenticated encryption, key kept only in memory, old files deleted at first use). A fault on a disk page leaves the program waiting up to 1500 ticks; a system call whose buffer is on disk is restarted. `mem_stat` selectors 12 pages reclaimed, 13 pages on disk, 14 disk reads, 15 disk writes.

Synchronous reclaim (ABI 1.5, `mem_stat` selector 22 `STAT_SYNC_RECLAIMED`): a request that cannot wait for the background step (a page fault, an `mmap` with `MAP_POPULATE`, `mem_grow`) first swaps out pages of quiet processes, as before. If that is not enough, it now also takes pages of processes running on other CPUs: their entries are cleared atomically and the frames go to limbo, to be compressed and freed after the kernel task's next TLB shootdown. The page budget counts them as gone at once. If the heap still lacks the frames, the request waits: a faulting program retries its fault, a request in the kernel task's queue is tried again next round. Only after 2 seconds of waiting, or if nothing could be taken and nothing is on its way to the disk, is the largest ordinary process ended. QEMU test `ONLY=sync-reclaim` (5 CPUs; `run.sh` takes `SMP`): program `synctest` pins three `synchog`s (12 MiB of incompressible data each, running flat out) to CPUs 2 to 4 and, from CPU 1, maps 16 MiB with `MAP_POPULATE`; if a program that was off its CPU gave all the pages, the round is done again (up to 5 times).

The search for pages to swap out (`Space::sweep`) goes round each program's anonymous pages like the hand of a clock: it continues where it stopped last time, gives a page that was used since the last round a second chance, and steps over 2 MiB at a time where nothing is mapped. It asks first whether the swap in memory (16 MiB, `SWAP_MAX_BYTES`) has room, because it runs with the scheduler locked: until 2026-12-25 a program that needed one page while the swap was full had every page of every program compressed in vain, and the machine stood still for up to 15 seconds in QEMU. While more than half of it is in use the kernel task writes up to 8 clusters to the disk in one pass instead of one. `cpu` shows how often pages were searched for and the longest search, and the `memory` suite checks it.

Swap partition: when another disk has a partition of type Linux swap (GPT `0657FD6D-...` or MBR 0x82) that is blank, set up by mkswap, or already marked by AuroraOS, the kernel claims it at boot (`[ ok ] swap: using partition ...`) and writes the sealed clusters there instead of to `/var/swap`. Sector 0 gets an `AURASWAP` header with a note; from sector 8 come slots of 264 sectors, each holding one cluster (length, cluster id, sealed blob). Slots are handed out from a free list and returned when a cluster is read back for good or its pages are unmapped. At most 4096 slots (128 Ki pages) are used and the disk swap limit is set to the partition's size. A partition holding anything else is left alone and logged. The contents are useless after a restart, since the key lives only in memory. QEMU test `ONLY=swap-partition` (run.sh takes the extra disk as `SWAPDISK`).

Driver call `nic` (0x88, ABI 1.4, unreleased): a network driver registers a 132 KiB DMA mailbox (32 transmit and 32 receive slots) through which the kernel's TCP/IP stack exchanges Ethernet frames; see [DRIVERS.md](DRIVERS.md). Console-read reclaim: a process blocked in a console read is reclaimable with its read buffer pinned (tested with the shell and `memprobe`/`readtest`).

TLB shootdown (ABI 1.4, unreleased): `mem_stat` selector 16 counts shootdowns. The background reclaim unmaps pages of processes running on other CPUs atomically, keeps the frames, sends interrupt 0xFD to the other CPUs and waits for every acknowledgement outside the scheduler lock, then compresses and frees the frames. A touch of such a page in between waits and retries.

Reclaim and blocked calls: a program blocked in message receive, child wait, console read or service call can lose pages to reclaim. The kernel pins the pages of buffers it still has to fill or read for the blocked call (taken from the saved request of every thread of the process) and skips processes with a memory-setup or driver request in flight.

## ABI 1.5 additions (unreleased)

Call 0x98 `svc_report(ptr, len)`: only service managers may call it. initd (the kernel's pid 1 at boot) stores up to 2048 bytes of unit table that the `services` call shows, and a person's `agentd` the table of that person's own units, which the desktop's Task Manager shows them and nobody else. Anyone else gets `Perm`, more than 2048 bytes `TooBig`.

`wait` flag 2 (`WNOTIFY`): `wait(0, 0, WNOTIFY)` returns 0 at once and from then on the kernel queues a message from pid 0, `exit <pid>`, whenever one of the caller's children ends (once per child; dropped if the queue is full). The child is still collected with `wait`. Pid 0 cannot be forged as a sender, so a process can trust such a notice.

Service manager: the kernel starts initd at boot under the system account (uid 901) as the first process; `kill`, `end` and the Task Manager refuse pid 1, `spawn("initd")` and `run initd` are refused, and the out-of-memory policy never picks it. See [Services](SERVICES.md).

### Signals, process groups and sessions

| Call | Number | Arguments | Result |
| --- | --- | --- | --- |
| `sigaction` | 0x99 | signal, handler (or `SIG_DFL` 0, `SIG_IGN` 1), trampoline | previous handler |
| `sigreturn` | 0x9a | frame address | does not return; resumes the interrupted context |
| `setpgid` | 0x9b | pid (0 = self), group (0 = pid) | 0 |
| `setsid` | 0x9c | none | new session id |
| `sigmask` | 0xae | how (`SIG_BLOCK` 0, `SIG_UNBLOCK` 1, `SIG_SETMASK` 2), signal set | previous set (ABI 1.13) |

`kill(pid, sig)` now takes a signal number (1 to 31; 0 checks permission only). With flag `KILL_GROUP` (0x100) it signals every process in group `pid`. Signals: HUP 1, INT 2, KILL 9, USR1 10, USR2 12, TERM 15, CHLD 17, CONT 18, STOP 19, TSTP 20 (the last three
from ABI 1.13); any other number is `Inval`.

- Default action ends the process with exit code `-sig`, except CHLD, which is ignored by default. KILL cannot be caught or ignored.
- Handlers are per process (shared by threads) and run on the main thread. The kernel saves the full register and FPU state (672 bytes) on the user stack below the 128-byte red zone and enters the trampoline with the signal, handler and frame address; the trampoline calls the handler and then `sigreturn`. `sigreturn` only accepts user addresses for the instruction and stack pointers, forces user segments and masks the flags and MXCSR, so a forged frame cannot raise privilege.
- A signal for a process blocked in `sleep`, `msg_recv`, `futex` or `wait` ends that call with `Intr` (errno 4) and the handler runs.
- A parent with a CHLD handler gets CHLD when a child ends, whether `collect` or its own `wait` sees the exit first.
- Children inherit their parent's group and session. `setpgid` works on the caller or its own children, within the same session; `setsid` fails for a group leader. `getid` selectors 5 and 6 return group and session.
- initd (pid 1) cannot be signalled by anyone, and neither can drivers or the kernel's servers (`fsd`, `mediad`,
  `netd`, `powerd`, `desktopd`).
- Stop and continue (ABI 1.13): STOP stops every thread of the process and cannot be caught, ignored or blocked;
  TSTP does the same by default but may be handled, ignored or blocked. A stopped thread is never picked to run
  (one running on another CPU is asked to switch at once); its blocked calls stay blocked. CONT continues it,
  even while CONT is blocked or ignored, and then runs its handler if it has one. KILL still ends a stopped
  process. `tasks` shows it as `stopped`. The parent gets CHLD for each stop and continue, and `wait` with
  `WUNTRACED` (4) or `WCONTINUED` (8) reports the latest one once: the pid plus `WAIT_STOPPED` (1 << 32) or
  `WAIT_CONTINUED` (2 << 32), with the signal as the status. The child stays to be collected when it ends.
  The userland library has `wait_changes` and `ChildEvent`.
- Masks (ABI 1.13): `sigmask` changes the process's blocked set. A blocked signal is held pending, default
  action included: a blocked TERM does not end the process until it is unblocked, and is dropped if the
  process ignores TERM meanwhile. KILL and STOP are taken out of any set.
- Job control in the Terminal: Ctrl+C sends INT to the programs started from it, Ctrl+Z sends TSTP, and `fg`
  or `bg` sends CONT to those that are stopped (they go on in the background either way: the Terminal has no
  foreground process group).

Not done yet: signals to single threads, a queue for repeated signals (pending signals of one kind merge), CHLD
on stop and continue, and `wait` for stopped children.

### Nice values and the real-time class

Call 0x9d `nice(pid, value)` sets a nice value from -20 to 19 (passed as two's complement) on a process of the same user (admin: any user process; never initd or a driver). Raising it is always allowed; lowering it needs the admin. It returns the old value plus 20, so the result is never mistaken for an error. Children and threads inherit the nice value and class. `getid` selector 7 returns the caller's CPU ticks (10 ms), selector 8 its nice value plus 20.

Within one score the scheduler runs the task with the least weighted run time: a tick's worth of running adds 1024 × 1024 / weight (the kernel counts in 2^20ths of a tick), with weights from 88761 (nice -20) through 1024 (nice 0) to 15 (nice 19). Waiting is counted per class: when a task runs, the other tasks of its class that could have run on that CPU stop waiting too. So within a class the weighted run time alone decides (nice 5 against nice 19 now gets 142 ticks against 7, close to the weights' 22 to 1), while a lower class that higher ones keep off the CPU still gains a score every 8 ticks and gets through. Until 2026-12-23 waiting was counted per task, which let any task run about one tick in nine whatever its nice value or account weight. A task back from sleep is moved up to a few ticks behind the others on that CPU, so it cannot hold the CPU while it catches up.

`setprio` class 3 (`PRIO_REALTIME`, admin only) runs before every other class, round robin among real-time tasks. Each CPU keeps a real-time credit: every tick adds 95 hundredths (`RT_SHARE`), a real-time tick costs a whole one, and the credit is capped at one tick. Once it is used up, real-time tasks only run when nothing else wants the CPU, until the others have had a whole tick. So a real-time task that never stops runs about 19 ticks, then leaves one to others, over any stretch of time. An earlier version counted 95 ticks per 100-tick window, and a burst that straddled two windows could starve everyone else for 1.5 s; the process test caught it twice.

Measured in QEMU (2 CPUs, both spinners pinned to CPU 1 for 1.5 s): nice 5 against nice 19 ran 119 and 30 ticks; a normal spinner against a real-time one ran 5 and 144 ticks.

### How CPU time is charged

On every scheduler pass the task that ran pays for the time since the CPU's last pass, measured with the TSC (`charge`). Until 2026-12-24 a task paid one tick for each timer interrupt that found it running. Such interrupts go missing: several fall together when a hypervisor runs the CPU late, and some local timers stop in deep idle states. In one CI run a guest took 1 in 50, and one program kept a CPU for 1.5 s while 31 waited. Counting time instead of interrupts also made the shares more even: 32 equal programs now do equal work within 1% (`schedbench`: fairness 997 of 1000, before 850 to 985).

A time slice still ends with the CPU's own timer interrupt. If a CPU has had no pass for 30 ms while a program waits for it, CPU 0's clock interrupt makes it take one (`late_cpus`; the `cpu` command counts these as late timers). The process suite silences the other CPU's timer (`kselftest lost-ticks`) and checks that programs there still share evenly. While it lasts, a woken task does not interrupt a busy processor either: drivers that poll wake up every tick, and one that sat on the silenced processor gave it all the passes it needed, so whether CPU 0 had to step in was a matter of luck.

**Requests between processors.** The processor that asks another for a pass (`late_cpus`, `kick_idle`) holds the scheduler's lock while it does. The other's interrupt handler took the lock only if it was free, so a prompt one found it taken and gave up, and the program there ran on. With nothing else to interrupt the processor, four equal programs got between 3 and 136 of 148 ticks, and CPU 0 asked 563 times where some 50 would do. The handlers now wait up to 100 us for the lock (`sched_soon`): the same test gives 35 to 38 ticks each. The `cpu` command counts the interrupts that waited and those that gave up.

**One processor on a kernel stack.** A processor that switches to another task finishes the handler on the stack of the task it leaves, with the scheduler's lock already released. Until 2026-12-25 another processor could pick that task meanwhile and handle its next call on the same stack, over the frames the first one still returned through. That stopped the kernel with a general protection fault now and then, mostly at the start, when CPU 0 is lent to the file servers. Each processor now notes the task it leaves, the entry stubs clear the note once they are on the new stack, and `run` waits for it (see KERNEL-INVARIANTS.md). `kselftest slow-exit` makes the way out take 3 ms, has the other processors prefer just such a task, and looks for foreign writes on the old stack: 5 in 1,811 switches before, none since. The process suite runs it.

### Idle processors

An application processor that found nothing to run in a whole tick stops its own timer (`smp::stop_timer`) and halts until another processor has work for it. Before, each one looked 100 times a second for as long as the machine ran. The timer starts again before a task runs there, as time slices end with it. Three things follow from it:

- Whoever makes a task ready already sends an idle processor a reschedule interrupt (`kick_idle`). What that misses (a request that found the scheduler's lock taken, a task that was held back for some ticks) CPU 0's clock finds at its next tick (`late_cpus`).
- The watchdog no longer takes a silent idle processor for a dead one. It reports one that was told of work and did not answer for 3 s.
- Before the machine sleeps, every processor is told to park by an interrupt, and looks for that with interrupts off before it halts.

CPU 0 keeps its clock, 100 ticks a second: the time of day, timeouts and the kernel's own loop hang on it.

`power wakes` shows how often each processor came out of its halt and each program out of a wait, over the last ten seconds ([POWER.md](POWER.md#what-wakes-an-idle-machine)).

### Timers and wake-ups

The scheduler keeps the earliest timeout of any sleeping or waiting task (`sleep`, `msg_recv`, `futex`) and scans the task table for expired timeouts only once that time has passed; a task registers its timeout when it blocks. Child waits are checked only while some task waits for a child. When a task becomes ready outside a scheduler pass (a message, a futex wake, a signal, a finished child, a completed spawn or memory request, a new thread), idle application processors that could run it get a reschedule interrupt (vector 0xFC) and switch to it at once instead of at their next 10 ms tick. CPU 0 gets one only while the kernel task dozes there and a program could use it.

Priority-inheritance locks (ABI 1.13): the futex word holds the owner's thread id, and `FUTEX_WAITERS` while
threads wait. Threads take and release it with compare-and-swap in user mode and enter the kernel only when it is
contended. A thread blocked in `FUTEX_LOCK_PI` raises its owner to at least its own class (through chains of up to
8 owners; the real-time class only reaches an owner in the same process, which already holds it), and
`FUTEX_UNLOCK_PI` hands the word straight to the waiter of the highest class, so no third thread can take it in
between. Boosts are recomputed at each lock, unlock and timer pass, so a waiter that times out or is interrupted
stops counting. If the owner ends holding the lock, its waiters return 1 and take it on the next try. `getid`
`ID_CLASS` (14) reports the class in effect; the userland library has `PiMutex`; `pitest` is the test.

Per-user CPU shares (ABI 1.13): within a class, the scheduler orders tasks by weighted run time, and a user
program's run time now grows with the number of busy programs of its account and shrinks with the account's
weight. Each account's busy programs therefore share one weight: three busy programs of one account and one of
another get about a quarter and a half of the CPU each. `cpu_shares(uid, shares)` (0xb1) reads an account's weight
(shares 0) or, as the admin, sets it (16 to 16384, default 1024; up to 16 accounts with their own weight). The
kernel's servers are left out. `sharetest` measures both on CPU 1 (QEMU: 25 and 74 ticks of 1.5 s with equal
weights; 43 and 18 with the single program's account at 128).

`mem_stat` selectors 17 to 19 count scheduler passes, timer scans and reschedule interrupts. In QEMU, ten spawns of `hello` and a half-second sleep took 702 scheduler passes, 167 timer scans and 176 reschedule interrupts.

Still a scan: picking the next task walks the task table (up to 96 entries) on every pass; there are no per-CPU run queues.

### Starting programs from files

`spawn(path, len, SPAWN_PATH)` (flag 1) starts a program from a file instead of the built-in table. The path is absolute, at most 255 bytes, with no `.` or `..` parts; its last part is the program's name and follows the name rules (letters, digits, `-`, `_`, `.`), and `aush` and `initd` are refused (`Inval`). The kernel task reads the file with the caller's user rights (`NoEnt` if missing, `Acces` if the file system denies it, `TooBig` past 4 MiB). A program started from an app package must also hold the right to read the file under its app permissions; built-in programs only need the file system's permission. The file must be a program signed by the build key under that same name, or a signed app package, which starts as that app with its declared permissions. A renamed or altered program is refused with `Acces`. The child is counted like any other (at most 8) and joins the caller's group and session.

Not done: `exec` that replaces the caller's image, arguments and environment for the new program, `fork`, and signatures by keys other than the build key.

### Executable and fixed-address mappings

`mprotect(addr, len, PROT_READ | PROT_EXEC)` (`PROT_EXEC` 4) makes pages of a private anonymous mapping executable and read-only. A page is never writable and executable at once: `PROT_WRITE | PROT_EXEC` is `Inval`, and making the pages writable again removes execute. Shared, copy-on-write, huge and guard pages cannot be made executable (`Inval`). Programs started from app packages get `Perm`; signed system programs may generate code. `mmap` itself never maps executable pages, and pages swapped out and back keep their protection.

`mmap` flag `MAP_FIXED` (32) maps anonymous or shared-memory pages at the page-aligned address given as the first argument, inside the mapping area. The range and its two guard pages must be free (`Exist` otherwise); an existing mapping is never replaced. Not with `MAP_FILE` or `MAP_HUGE`. Without `MAP_FIXED` the first argument must be 0.

Program `jittest` writes `mov eax, 42; ret`, makes the page executable and calls it (42), flips it to writable and back to change the code (7), and checks that a child running code on a writable page, or writing to an executable page, is ended with code -11.

Every application processor reads back its control registers after hardening itself, and the boot log shows SMEP, SMAP, UMIP, supervisor write protection and NX for each CPU, with a warning if one enforces less than CPU 0.

### Mapped files

A private mapping (`mmap` with `MAP_FILE`) shows the file as it was when it was mapped, whatever happens to it later.
Files under 256 KiB, files the volume can only read whole and mappings with `MAP_WRITEBACK` or `MAP_POPULATE` are read
when they are mapped, up to 4 MiB. Of any other the file system holds that version ("Files held open" in
[AURAFS.md](AURAFS.md)), and nothing is read yet (ABI 1.32, `kernel/src/filemap.rs`):

- Touching a page that is not there puts the program to sleep, like touching one on the swap disk. The kernel task reads
  the page and the three after it. A program that reads on gets twice as many each time, up to 32 (128 KiB).
- Pages the program could never write to are dropped when memory is short and read again when needed. They take no
  place in the swap and may go even when it is full. Once a mapping was writable its pages are swapped like others.
- What a program writes stays its own. The parts of a mapping left after `munmap` or `mprotect` share the held file, and
  the last to go lets go of it.
- A page that can no longer be read (the file was shredded, its account locked, its disk taken out or damaged) ends the
  program that touches it, as an access outside its memory does. A system call given such a buffer fails with `Fault`.
- The bytes are checked as they are read. Whether distant parts belong to one version is not
  ([ADR 0008](adr/0008-aurafs-held-files.md)); a program that needs to know reads the file with `read`.

`iotest` checks this, and `iotest shredded` the last case but one.

### Writing mapped files back

`mmap` flag `MAP_WRITEBACK` (64), with `MAP_FILE` and `PROT_WRITE`, binds an explicit-writeback token to the current pathname incarnation. Read and write access are checked at mapping time. The mapping is still a private copy, read when it is made, so the file only changes when the program calls `msync(addr)` (0x9e) with the mapping's start address. The kernel task then writes the mapped bytes over the start of the file, keeps anything after them, and syncs the volume. It returns the number of bytes written. `msync` follows the rules of `put`: an app or built-in program may always write in its own data folders, needs the write permission elsewhere, and the file system's own write check applies (`Acces`). Unmapping any part of the mapping ends write-back (`Inval`). Unlink, rename and mount removal invalidate the token (`NoEnt`), even when the original name is subsequently reused. An unconfirmed write or sync gives an error rather than reporting the bytes as persisted. There is no automatic write-back on unmap or exit, and two mappings of one file do not see each other's changes (no shared page cache).

Shared file mappings and the page cache: `mmap` flag `MAP_SHARED` (128), only with `MAP_FILE`, maps the file's page-cache entry instead of a private snapshot. The first mapping reads the file, with the same permission check as a private mapping, into an entry kept with the shared-memory objects and keyed by the normalised path. Later mappings of that file, by any process of any user that passes the read check, get the same frames, so writes are seen everywhere at once. A writable shared mapping also needs write access: the rules of `put` for apps, then `Vfs::check_write` (the file system's own rule, without writing). Shared and explicit-writeback mappings currently require native AuraFS (including encrypted native mounts); foreign volumes use ordinary private read mappings until alias-aware file identity is implemented.

While the entry exists, the file system uses it through the `vfs::PageCache` hook. `read_file` checks access on the volume as before, then returns the cached bytes. Every successful `write_file` (replace or append) updates the cached pages, so mappings see a `put` at once. `rename` and `remove` cut the entry off: its mappings keep their pages, nobody else sees them, and nothing is written back. A write that makes the file bigger than the entry's pages cuts it off too.

With `MAP_WRITEBACK`, `msync` writes the pages to the file at once. Otherwise, when the last mapping of an entry that was ever mapped writable goes away, the kernel task rechecks the last writable mapper's account and access, writes its pages back, then frees them only after a successful sync (`pcache: wrote N bytes back` in test builds). It does so only if some mapping wrote to the entry: as each mapping goes (`munmap`, or its process ending), the kernel reads the CPU's dirty bit in that mapping's page-table entries. An entry no mapping wrote is freed without a write (`pcache: <path> unchanged, not written back`). Mapping the file again before that happens revives the entry. Entries exist while mapped or awaiting successful writeback, including during retry: at most 16, of up to 1024 pages, counted against the memory budget. `filemap` checks all of this with a second `filemap` process, a `read` and a `put` while mapped, and the write-back on unmap.

A program's own data folders (`~/Library/Application Support/<name>` and `~/Library/Preferences/<name>`, with the folders above them) are now made, as the user, the first time one of its calls is allowed there. Before, built-in programs could not create them, so `filemap` never reached its allowed path.

### Kernel heap hardening

Every ordinary kernel heap block (alignment up to 16 bytes, which is almost all of them) carries a header with its size and a cookie (address, size and a per-boot secret from the CPU's random generator) and an 8-byte red zone after it. On free the kernel checks both and stops with a report naming a double free, a damaged header or a write past the end, instead of corrupting the heap silently. Freed memory is filled with 0xDE, so a use after free reads the pattern instead of stale data. Blocks with a larger alignment (huge pages, DMA buffers, and page frames when the frame pool is empty) pass through unguarded, because a header would cost a whole page each.

Page frames (page tables, programs' pages, shared memory) come from a frame pool over all the RAM the firmware reported free at exit from boot services, from 1 MiB up (`[ ok ] Frames: 772 MiB of free RAM ...` in the 1 GiB QEMU machine), the highest first. (Until 2026-12-29 nothing above 4 GiB was used. Devices with 32-bit addresses reach none of these frames and need none: their buffers come from the kernel's heap, which is taken below 4 GiB.) Frames are zeroed when handed out; freed frames go on a list threaded through the frames themselves. The heap is the fallback for page tables and shared memory when the pool is empty, never for a program's pages; the page-fault path, which must not wait for a lock, takes from a small store that the kernel task keeps filled. Before this, every frame came out of the 128 MiB heap, so programs and the kernel's own data competed for it. A boot self-test damages a block in each of these ways and checks that it is recognised: `[ ok ] Kernel heap: guarded headers, red zones and poisoning on`.

Blocks of up to 512 bytes (header and red zone included) come from slab caches: 11 size classes from 48 to 512 bytes, each a list of 4 KiB pages taken from the heap and cut into equal slots. A freed slot keeps its header, red zone and poison and goes to the front of its class's free list (linked through the slot's first 8 bytes), so the checks above still apply and the next allocation of that size reuses it at once. Pages stay with their class. Before, the linked-list allocator walked and split its free list on every small allocation and fragmented under spawn-heavy loads. Boot line: `[ ok ] Kernel heap: slab caches for blocks up to 512 bytes in 11 size classes`.

Not done: slab caches per object type (the classes are by size only), giving empty slab pages back, and checks of blocks that are never freed.

### KASLR

The firmware loads the kernel at nearly the same address every boot (0x3cb04000 in QEMU). So the first thing `efi_main` does, before anything keeps a pointer into the image, is move it:

1. It picks a random 4 KiB-aligned place where the whole image fits in free memory between 16 MiB and 4 GiB, using the CPU's random generator and the firmware's memory map. With 1 GiB of RAM that is about 250,000 places, roughly 18 bits.
2. It allocates that place, copies the loaded image there (statics included) and applies the image's PE base relocations (`arch::pe::relocate`, every DIR64 slot moved by the distance).
3. It calls `kernel_main` in the copy.

The page tables, W^X layout and everything after use the copy. Once the kernel's own page tables are in place, the firmware's copy is filled with 0xCC (it is mapped writable and non-executable). Until then it stays intact, because a failure before leaving boot services returns through it. The boot log names both addresses: `[ ok ] KASLR: kernel image (5784 KiB) moved from 0x3cb04000 to 0x2b689000 at boot; the firmware's copy is wiped`. Without a random generator, a relocation table or room, the kernel stays where it was loaded and says so. The `no-kaslr` feature turns the move off.

Limits: the kernel runs identity mapped, so the randomised physical address is also its virtual address, and any leak of a kernel pointer gives it away. The heap and stacks are placed by the firmware's allocator and page tables by the frame pool, not randomised. QEMU test `ONLY=kaslr` boots twice and requires two different addresses; `arch::pe` host tests cover the relocation parser.

### User program hardening

**Address-space layout randomisation.** Each region of a new process starts a random number of pages into its own window of the 512 GiB user half, so regions never overlap (the windows are checked when the kernel is compiled):

| Region | Window (from the start of the user half) | Random bits |
|---|---|---|
| Program image (code and data) | 4 MiB, up to 32 GiB further | 23 (pages) |
| Grown heap (`mem_grow`) | 64 GiB, up to 16 GiB further | 22 |
| Mapping area (`mmap`) | 96 GiB, up to 8 GiB further | 21 |
| Clock page | 240 GiB, up to 64 GiB further | 24 |
| Stack | 508 GiB, down to 64 GiB lower | 24, plus 8 bits of 16-byte steps for the first stack pointer within its page |

The QEMU `hardening` test starts 16 processes and measures 21 to 24 bits of spread for every region.

**Stack canaries.** User programs are built with `-Zstack-protector=strong`. Every function with a buffer on the stack stores a canary below its return address and checks it before returning. The canary is drawn from `getrandom` before `main` runs. A smashed stack ends the program with exit code -26 (`EXIT_STACK_SMASH`) and the message "stack smashing detected".

**Control-flow integrity (forward edges).** User programs and the `core` and `alloc` libraries are built with `-Zsanitizer=kcfi`. Every indirect call (function pointers, trait objects) first compares a hash of the call's type with the one stored before the target function. On a mismatch the program executes `ud2`; the kernel recognises the check and stops it with exit code -25 (`EXIT_CFI`), reporting "control-flow integrity violation". Code a program generates itself has no hash and is called through `call_generated`, which skips the check.

**RELRO.** After relocation, the ELF loader makes a program's `GNU_RELRO` range (the GOT and relocated pointers) read-only for good, so a write bug cannot redirect calls made through it.

**CET-ready binaries.** User programs, `core` and `alloc` are built with `-Zcf-protection=full`: functions that can be reached indirectly start with `ENDBR64`, and each binary carries the IBT and shadow-stack property notes. The kernel does not turn CET on yet (see the limits below), so `ENDBR64` runs as a no-op; once it does, the programs need no rebuild.

### Kernel hardening

The kernel is built with the same two checks (see `scripts/build-media.sh`):

- **Stack cookies.** `-Zstack-protector=strong` on the UEFI target uses the MSVC scheme: a function with a stack buffer stores `__security_cookie` XORed with its stack pointer and calls `__security_check_cookie` before returning. The cookie is drawn from RDRAND or RDSEED and the time-stamp counter in `efi_main`, before any protected function runs (`efi_main` holds no buffer; the rest of start-up is in `efi_start`). A mismatch stops the kernel with "kernel stack smashing detected".
- **KCFI.** Every indirect call in the kernel and its crates checks the target's type hash. A failed check executes `ud2`; the invalid-opcode handler recognises the sequence in kernel mode and stops the kernel with "kernel control-flow integrity violation". The `uefi` crate is vendored in `kernel/vendor/uefi` only to turn KCFI off for it: calls into firmware go through function pointers the firmware provides, which carry no hashes. The custom target lists `kcfi` in `supported-sanitizers`.

The kernel image holds about 2,700 cookie checks and 500 KCFI checks. Test images take two hidden shell commands, `kselftest stack` (overruns a stack buffer) and `kselftest cfi` (calls a function through a pointer of the wrong type); the QEMU `hardening` test runs each and expects the named panic. A panic on one processor stops all of them, with an interrupt that cannot be held off (`smp::stop_others`): before, the others went on with whatever state had been left behind. At boot the kernel logs that both checks are on and whether the CPU offers CET.

Limits:
- **No shadow stack.** Return addresses have only the canary or cookie. LLVM's software shadow call stack exists only for AArch64 and RISC-V. The hardware one, CET shadow stacks, is not in QEMU's emulation (8.2), and this build has no KVM to pass a real CPU's through, so it could not be tested and is not enabled. The kernel reports CET support at boot, and user binaries are already marked CET-ready.
- **No indirect branch tracking (IBT)**, for the same reason: `ENDBR64` is emitted but not enforced.
- **KCFI checks types, not exact targets.** Any function of the right type can still be called. This is narrowed by RELRO and read-only data: trait-object tables and the GOT cannot be overwritten, so an attacker needs a writable function pointer of the right type to begin with.
- Firmware calls through the `uefi` crate are not checked.
- The user canary is shared by all threads of a process and does not change at `spawn`; the kernel cookie is shared by all CPUs and fixed for the boot.

### Size of a program

A program's image (its segments) and its first stack may take 512 pages, 2 MiB. Programs that run under one of the system's own
accounts may take 1,024 pages: the desktop's window manager, its apps and their fonts are one program. Both numbers are in
`apppkg::size`. The build refuses to sign a system program, and the packing tools an app, that is larger
(`aurora-sign`, `aurora-dev`), so it is not found out at the start of the machine. Before, `desktopd` that had grown too large was
not started and the kernel's own desktop took its place, which looks the same; the QEMU `display` test now asks which of the two runs.

A program's own heap (`GrowHeap`, `app_heap!` in the SDK) grows in regions of one step. A block larger than a step has a region of
its own, and empty regions are given back before the heap grows, so a program that needs large blocks of ever new sizes (a picture
turned, a window made larger) does not run out of what it may map while most of them are free. A step grows to half of what the regions for small blocks
have. Once half of the heap's 96 places for regions are taken it is half of all the heap has, and large blocks share regions: a heap
of many blocks of a few megabytes does not run out of regions (a program may have 256, 24 before ABI 1.41) before the memory is used.

### Memory for people's programs

What the programs of all people may have together goes by the machine's memory (ABI 1.41, 2026-12-29). Before, it was 48 MiB on
every machine, and 16 MiB for one program.

| Free memory for frames | All programs together | One program may map |
|---|---|---|
| up to 304 MiB | 48 MiB | 16 MiB |
| 772 MiB (1 GiB in QEMU) | 516 MiB | 172 MiB |
| 3.8 GiB | 2.8 GiB | 970 MiB |
| 15.6 GiB | 11.7 GiB | 3.9 GiB |

- **How much** (`kernel/src/pressure.rs`, host-tested): all of it but a quarter, at least 256 MiB, which stays for the system's own
  programs, page tables and shared memory; one program a third of that. `mem_stat` says both (`STAT_BUDGET` and
  `STAT_MAP_LIMIT`, 40), and so does the line `Frames:` at the start. An administrator can set another amount,
  `config set program-memory <MiB>`, or `auto`. A program's own limit is set when it starts.
- **Which frames are whose** (`kernel/src/frameset.rs`, host-tested): each frame of the pool has a note of 12 bytes beside it, with
  the program it belongs to and its neighbours in that program's list. A page is found, given and taken back at the same cost however
  many there are. Before, each program had an array that was searched from the start, with room for all it had mapped set aside in the kernel's heap.
- **In slices**: `munmap`, `mprotect`, `pageout` and `MAP_POPULATE` hold the scheduler's lock, which every processor needs, for
  no more than 8 MiB of one request (`paging::SLICE`), and for no more than three slices in one pass over all requests. The rest follows in
  the next pass, which begins with whoever had to wait. The range is checked whole before the first slice, so a call that is refused did nothing. When
  there is no memory left for a mapping that is being filled, what is there is unmapped in the same way, with a TLB shootdown, as other
  threads may have found it.
- **Pieces**: `mprotect` and `munmap` in the middle of a region make two more of it. Pieces that are alike again become one, and
  a program may have 1,024 at most (guard pages included).
- **Not more than before**: huge pages come from the kernel's heap, so one program may have 16 MiB in them, and all together 48 MiB.
- **Tests**: `memlarge` (a heap of three fifths of what it may map, in blocks of ever new sizes; a mapping of 64 MiB filled, protected, cut and
  given back, with and without another thread) in the QEMU `memory` suite, on 1 GiB and on 6 GiB. Tests that use up all the memory set 48 MiB first.

### Global commit accounting

The kernel counts the pages promised to all processes: every mapping, touched or not, grown heaps and shared objects. A new mapping that would take this past the commit limit is refused with `NoMem`, so untouched mappings cannot promise far more memory than exists. Below the limit the per-user budget, reclaim and the out-of-memory policy work as before. `mem_stat` selectors 20 and 21 return the committed pages and the limit. Program `lazymap` builds a chain of processes that each map 16 MiB without touching it, and reports where the kernel refused.

The limit follows the commit policy and the swap space (ABI 1.13). `overcommit(mode, ratio)` (0xb2) reads it
(mode 255) or, as the admin, sets it: heuristic (0, the default) allows what people's programs may have (48 MiB at least) times `ratio`
percent (100 to 1000, default 300) plus the swap space; strict (1) allows the budget plus the swap space, so every
promised page can be backed by memory or disk; always (2) sets no system-wide limit (the per-process limits still
apply). The swap space is the 12 MiB of `/var/swap` clusters, or the claimed swap partition's slots. Each change is
logged; `vmpolicy` tests it. With the defaults and no swap partition the limit is 156 MiB on the smallest machine, and about 1.5 GiB with 1 GiB of memory.

## ABI 1.6 additions (unreleased)

### Channels and handles

A channel is a kernel object with two endpoints. `chan_create` (0x9f) makes one and gives the caller two handles, small numbers in the process's handle table (at most 64 per process, 256 channels in the system).

- **`chan_write` (0xa0):** queues a message of up to 4096 bytes on the other end, with up to 4 handles. The handles move out of the sender's table and into the reader's when it reads the message, so a channel end can be passed to another process (capability transfer). An end cannot be sent through itself. A direction holds at most 16 messages and 64 KiB, after which writes get `Again`.
- **`chan_read` (0xa1):** takes the next message and returns its length, with the number of handles received in the high 32 bits. A message that does not fit the buffer stays queued (`MsgSize`). An empty channel reads `Again`; once the other end is closed and nothing is left, `Pipe` (new errno 32).
- **`chan_wait` (0xa2):** watches up to 8 handles, plus `WAIT_MAILBOX` for the process's old message queue (`msg_send`/`msg_recv`). It returns the index of the first one with a message or a closed peer, or `Again` at the deadline (0 polls). A blocked waiter is made to issue the call again when something arrives on a watched channel or in its queue, keeping its original deadline, so the answer always reflects the current state. Signals end the wait with `Intr`.
- **`handle_close` (0xa3):** closes a handle. When a process ends, all its handles are closed at once and waiters on the other ends wake. A channel is freed when both ends are closed; handles still queued inside it are closed with it.
- **Unknown handles:** an unknown handle is `BadF` (new errno 9).

`spawn` flag `SPAWN_ARGS` (4, ABI 1.13) passes an argument and environment block in the fifth and sixth
arguments (at most 4 KiB, else `TooBig`): entries separated by NUL bytes, the arguments, an empty entry, then
`NAME=value` entries. The kernel copies it when the call is made and gives it to the child before its first
instruction; the child reads it with `args(buf, len)` (0xaf, always allowed), which returns the whole length.
`run <name> <words...>` in the shell passes the words as arguments and HOME, USER and PWD as the environment.
The userland library has `spawn_with_args`, `args_into` and `arg_block`; `argv` is the test program.

`exec(name, len, flags, _, args, args_len)` (0xb0, ABI 1.13) replaces the calling program. It takes the same
names, paths (`SPAWN_PATH`, read with the caller's rights) and argument blocks (`SPAWN_ARGS`) as `spawn`; the
kernel verifies and loads the new image as a held task, then moves its address space, registers and name into
the caller and drops the old space. The process keeps its pid, parent, process group, session, user, handles,
messages, blocked signals and nice value; its call filter and path limits can only narrow; handled signals return
to their default action. It returns only on failure (the same errors as `spawn`), refuses `Again` while the
process has other threads, and `Perm` for initd and the kernel's servers. `SPAWN_HANDLE` is `Inval`. The
userland library has `exec_with_args`; `argv exec` is the test.

`spawn` flag `SPAWN_HANDLE` (2) moves the handle given as the fourth argument into the child as its handle 0. Program spawns now create the child held and release it only after its parent, process group, nice value and handle are set, so a child can no longer run its first instructions before them. App packages also get their declared permissions before running now.

Channels are per process, not per user: whoever holds a handle may use it. A process gets a handle only by making a channel, receiving one in a message or being started with one, so access follows from who was given what.

Program `chantest` covers large messages, the queue and buffer limits, timeouts, bad handles, passing an end to `chankid` at spawn and another inside a message, one wait across a channel and the message queue, closing by hand and by ending, and the handle limit (QEMU `process` test).

## ABI 1.7 additions (unreleased)

### Pipes and local sockets

Pipes and local sockets use the same handles as channels. `chan_write`, `chan_read`, `chan_wait` and `handle_close` work on them, and `spawn` with `SPAWN_HANDLE` or a channel message can hand them on. On these byte streams:

- **Writes:** a `chan_write` takes as many bytes as fit, at most 4096 a call, and returns how many it took. A full stream gets `Again`. Handles cannot be sent through one (`Inval`).
- **Reads:** a `chan_read` takes the bytes waiting, up to the buffer's size, and returns how many. An empty stream reads `Again`, or `Pipe` once the writer is gone. A write with the reader gone is `Pipe`.
- **Size:** each direction holds 64 KiB.

The calls:

- **`pipe_create` (0xa4):** makes a one-way pipe and writes its read and write handles to `out`. Reading the write end or writing the read end is `BadF`. `chan_wait` on the write end reports when there is room, or when the reader is gone. A successful read wakes waiters on that channel.
- **`sock_listen` (0xa5):** makes a listener with a name of 1 to 64 bytes in a kernel namespace (`Exist` if the name is taken). The listener's user and the admin may connect; with `SOCK_PUBLIC` (1), every user may. The name goes away when the listener's handle is closed or its process ends.
- **`sock_connect` (0xa6):** makes a two-way byte stream and returns the caller's end. The other end waits on the listener: at most 8 (`Again` beyond). An unknown name is `NoEnt`, and a listener of another user without `SOCK_PUBLIC` is `Acces`. Connections still waiting when the listener closes are closed, and the connector reads `Pipe`.
- **`sock_accept` (0xa7):** takes the next connection and returns its handle. If `out` is not 0, it also writes the connector's pid and uid there, so a server knows who it talks to. It returns `Again` when nothing is waiting; `chan_wait` on the listener waits for a connection.

Limits:
- There are no socket files in the file system: names live only in the kernel.
- There is no datagram mode; for whole messages with handles, connect over a socket and pass a channel end through it.
- A writer on a full two-way connection or message channel cannot wait for room. Only the write end of a pipe reports room to `chan_wait`.
- Network sockets do not exist yet.

Program `socktest` covers partial writes and reads, the 64 KiB limit, waiting for room, closed ends, a pipe to `sockkid` started with the write end, names (taken, unknown, too long), a connection to itself both ways with the peer's pid and uid, the backlog, closing the listener, and a child connecting by name (QEMU `process` test). The `Acces` check for another user's listener is not covered by a test.

### System-call filter

`restrict(allow, flags)` (0xa8) is a per-process filter in the style of OpenBSD's `pledge`. The calls fall into groups:

| Group | Calls |
|---|---|
| `ALLOW_CONSOLE` | `say`, `read` |
| `ALLOW_MEMORY` | anonymous and shared-memory mappings, `mem_grow`, `mem_shrink`, `shm_*`, `pageout`, `set_tls` |
| `ALLOW_FILES` | `call` (files, users, packages), `mmap` with `MAP_FILE`, `msync`, `spawn` with `SPAWN_PATH` |
| `ALLOW_PROC` | `spawn`, `thread` |
| `ALLOW_SIGNAL` | `kill`, `sigaction`, `sigmask`, `setpgid`, `setsid`, `nice`, `setprio`, `affinity` |
| `ALLOW_IPC` | messages, channels, pipes, `handle_close` |
| `ALLOW_SOCKET` | `sock_listen`, `sock_connect`, `sock_accept` |
| `ALLOW_SERVICE` | `svc_report` |
| `ALLOW_DRIVER` | the driver calls |

Some calls stay allowed whatever the filter says: ending, ids, the clock, sleeping, yielding, `wait`, `futex`, `getrandom`, `sigreturn`, `rlimit_cpu`, the memory counters and `restrict` itself.

How it behaves:
- **Narrowing only:** the call keeps only the groups in `allow` that the process still has, so a group given up never comes back. It returns the set now in force.
- **Who it covers:** every thread of the process, including threads started before the call. Children started with `spawn` inherit the filter before their first instruction.
- **Refused calls:** a call outside the set returns `Perm`. With `RESTRICT_KILL`, it ends the process with exit code -31 (`EXIT_SYSCALL_DENIED`) instead, and kill mode cannot be turned off.
- **Reading it back:** `getid` selector 9 returns the set, with bit 63 set in kill mode.
- **Profiles:** `PROFILE_COMPUTE` (console and memory), `PROFILE_FILTER` (plus IPC) and `PROFILE_SERVER` (plus sockets) are ready-made sets.

The check runs first in the system-call path, before any other work. The table in `abi/syscall.rs` assigns every call a group; a host test makes sure none is missed and that the driver calls are exactly the driver group.

Limits:
- It filters by call and by the two flags that reach files. It does not filter other arguments, as a seccomp program could.
- Paths are limited separately, by `unveil` (next section).
- App manifests choose a profile with `sandbox=` (see [App packages](APP-PACKAGES.md#sandbox)).

Program `filtertest` (with `filterkid`) covers giving up groups, refused calls and flags, no way back, a thread that was already running, inheritance by a child, and kill mode (QEMU `process` test).

### Path limits

`unveil(path, len, mode)` (0xab, ABI 1.8) limits the files a process can reach, in the manner of OpenBSD's `unveil`.

- **The first path** a process names shrinks its file system to the paths it named. Before that, nothing changes.
- **Modes:** `UNVEIL_READ`, `UNVEIL_WRITE`, both, or 0 to hide a part of a folder that was opened.
- **Matching:** a path covers everything below it, and the longest path that covers a file decides.
- **Size:** up to 16 paths, absolute and plain (no `.` or `..`), of up to 255 bytes. Naming a path again changes its mode.
- **Locking:** `unveil(0, 0, 0)` locks the paths. After that, adding or changing one returns `Perm`.
- **Who it covers:** every thread of the process. Children started with `spawn` get their parent's paths before their first instruction. A child's later changes do not reach its parent.
- **Reading it back:** `getid` selector 11 (`ID_VEIL`) returns 0 with no limits. Otherwise it returns the number of paths with bit 62 set, plus bit 63 once they are locked.

Where the kernel checks them:

| Request | What it needs |
|---|---|
| a system-service request that names files | its paths, with the mode the call needs |
| `look` or `go` with no path | the current folder |
| `dup` and `unpack` | read on the source, write on the target |
| `move` | write on both |
| search, `volumes`, `disk` and `sync` | the root, since they reach the whole file system |
| `run` and `open` | the root with read and write, since the program they start would not carry the limits |
| locks and watches | read on the file |
| `mmap` with `MAP_FILE` | read, or write for a writable shared mapping |
| `msync` | write |
| `spawn` with `SPAWN_PATH` | read on the program file |

A refused mapping, spawn, lock or watch returns `Acces`. A refused service request answers with an error line saying the path is outside the program's limits. Either way the kernel log has a `[deny] pid N: …` line. The check runs before the app permission checks, so nothing outside the limits is offered in a permission prompt.

App packages can have these limits put on them by their manifest (`sandbox=app`, see [App packages](APP-PACKAGES.md#sandbox)).

Limits:
- Paths are compared as text, after the shell's own normalisation of `.`, `..` and `~`.
- Calls that reach no file (time, memory, messages) are not affected. The system-call filter covers those.
- Network sockets are not covered: there is no network socket call yet.

Programs `veiltest` and `veilkid` cover the checks in the table, a child inheriting the limits, and locking. The `sandboxapp` package shows that the app sandbox is in place at the first instruction (QEMU `sandbox` test).

### Versioning and the clock page

**Versions:** the `abi` call (0x6a) now reports the kernel's own system-call ABI, 1.7. Before this it reported a separate console number (1.4) that had fallen behind the calls the kernel actually offered.

**`abi_query(nr)` (0xa9):** returns the minor version that added call `nr`, with its filter group in bits 32 and up, or `NoSys` if this kernel has no such call. A program can test for the calls it needs instead of comparing version numbers. The runtime's `has_call` uses it, and on kernels older than 1.7 falls back to the version.

The rules for major version 1:
- Call numbers are never reused or moved. A call that goes away keeps its number and answers `NoSys`.
- Changes are additive: new calls, new flags and new `getid` or `mem_stat` selectors.
- Unknown flags are refused with `Inval`, so a program can tell whether a flag exists.
- Layouts shared with user space (signal frames, the clock page, message headers) only grow at the end. Each carries a version where it can change.
- Anything incompatible needs major version 2.

`abi/syscall.rs` holds the version of every call (`since`). Host tests make sure every call in the table has a version no newer than `ABI_MINOR`, and that no number or name appears twice.

**The clock page (vDSO-style data page):** every process gets one read-only, never-executable page at a random address. `getid` selector 10 gives its address. The kernel rewrites it on every timer tick, under a sequence lock (`abi/syscall.rs`, module `timepage`). It holds:
- a magic number and version,
- the sequence counter,
- monotonic milliseconds,
- Unix seconds,
- milliseconds per tick,
- the machine's time zone in minutes ahead of UTC (version 2, ABI 1.32). It is unknown until configd, its authority, has said it. It changes with summer time.

**The time of day** comes from the machine's clock chip, read to the second when the kernel starts. The timer carries it on from there, for the kernel (`rtc::now`) and the clock page alike. Once a minute, and at once after a sleep, `rtc::follow_chip` compares the two and sets the kernel's clock when they are 2 seconds or more apart. `timed` can set both (`timeport.rs`, `rtc::set`): it says when the machine's count of milliseconds was 0, so nothing is lost on the way from the daemon to the kernel, and the chip gets the nearest second, in UTC. Until 2026-12-25 the seconds were left out at the start, nothing was compared, and the kernel read the chip in every pass of its main loop.

Files are dated in UTC: the system volume's clock is set every second, the other volumes' once a minute. FAT keeps local time, so its times are converted with the zone's rule for that date; exFAT also keeps the distance from UTC.

The runtime's `uptime_ms` reads it without a system call. In QEMU that cost 171 cycles against 7,562 for the `up` call.

The page is one shared frame and is not owned by any address space: it is outside every region, so `munmap`, `mprotect` and reclaim leave it alone, and writing to it is a page fault.

Limits:
- The page has the tick's resolution (10 ms), the same as the system calls. There is no TSC interpolation yet.
- It is a data page, not a code library like Linux's vDSO: the reading code lives in the runtime.

### Entropy pool

The kernel keeps an entropy pool (`kernel/src/entropy.rs`) of 32 words. These stir into it without locks, so it is safe in any interrupt handler:
- the time stamp counter at every timer tick and at every keyboard and mouse interrupt,
- 64 bytes from the firmware's `EFI_RNG_PROTOCOL` at boot, when the firmware has it,
- a timing-jitter collector that times short memory walks.

**Drawing from the pool:** each draw hashes the pool, a counter and the time stamp counter with SHA-256, and folds the hash back in, so an earlier output cannot be recomputed from a later state.

**Seeding the generator:** the kernel's ChaCha20 generator (fast key erasure; it reseeds every 64 KiB or 256 calls) takes its seed and reseeds from `entropy::word`:
- **With a CPU generator (RDSEED or RDRAND):** the CPU's output XORed with a pool draw, so the pool can only add to it.
- **Without one:** the boot first collects 8,192 jitter samples, and the pool alone is the source. Before this, such a CPU stopped the boot with a panic. KASLR and the heap cookie use the same path before the generator exists.

**Who uses the generator:** `getrandom` now answers from the generator instead of handing out raw CPU words, and never returns `NoSys`. Process address randomisation (image, stack, mmap area, heap and clock page) uses the generator too. Before this it fell back to no randomisation at all without a CPU generator.

QEMU test `entropy`, on a CPU with RDRAND and RDSEED turned off:
- the boot logs the pool-only seeding (8,221 events, 8,192 jitter samples) and still moves the kernel;
- `randtest` gets distinct, balanced bytes;
- two runs get different stack, clock-page and heap addresses.

The `process` test runs `randtest` on a normal CPU.

Limits: jitter under emulation depends on the host, and there is no entropy estimate per source beyond the fixed boot count. Disk and network interrupts are not stirred in yet.

### Block cache and read-ahead

Every disk except a RAM volume has a block cache in front of it (`aurafs::cache`, host-tested on its own and under a file system):

- **Writes:** they go through to the device at once and update a cached copy, so the file system's ordering and flushes mean what they did before, and a crash loses nothing the cache held. A block nobody has read is not brought in by a write, so the journal and swap partitions do not push out what readers use.
- **Requests:** blocks beside each other are written in one request, up to 32 blocks (128 KiB) with the storage drivers. The file systems gather them: file data, the journal, the tables of FAT and exFAT, the swap area.
- **Read-ahead:** the cache follows eight readers at once. Each has a window that doubles with each miss going forward, up to 64 blocks (256 KiB), so two files read in turn both keep theirs, and small files side by side are read as one run. A read elsewhere starts a new window with one block. Blocks read ahead and evicted unused make the windows smaller for all. A run never takes more than a quarter of the cache.
- **Hints:** a file system that knows what it reads next says so (`will_read`): a file's piece, or the part of it that a program asked for. Those blocks come in one request for each run, without a window having to grow.
- **Eviction:** new blocks are in one list, and those used again in another, which may have up to three quarters of the cache. The oldest new block goes first, so a long file read through once does not push out what is in use all the time. Numbers of blocks that went lately are kept: one that comes back goes to the second list at once.
- **Size:** the capacity follows free kernel memory, an eighth of it, between 256 KiB and 32 MiB. It is checked on every read, so the cache shrinks as programs take memory.
- **Multi-block reads:** AHCI and NVMe (through their ring-3 drivers) read up to 32 blocks (128 KiB) in one command, NVMe within the controller's largest transfer, and IDE up to 16 in one PIO command.
- **After S3:** the cache is cleared when a disk restarts.

`mem_stat` selectors 23 to 28 report hits, misses, blocks read ahead, read-ahead blocks used, blocks held and device read requests. In the QEMU `process` test, the counters since boot at the time `iotest` ran were:
- 2,354 hits against 100 misses;
- 422 blocks read ahead, 201 of them used;
- 226 device requests.

A file read a second time came entirely from memory.

Selectors 37 to 39 (ABI 1.34) count write requests to all disks, the blocks in them, and flushes. `perfbase` prints them for its four copies of a file. What usual work costs is counted on the host, with limits that fail the test: `aurafs/tests/io_cost.rs` for AuraFS and `vfs/src/tests_cost.rs` for FAT, exFAT and ext4. See [PERFORMANCE.md](PERFORMANCE.md), "Requests to the disk".

Limits: IDE reads at most 16 blocks in one command, so a long read-ahead takes several.

### Asynchronous requests and the IO scheduler

**`call_async(req, len, handle, tag)` (0xaa):** hands a request for the system service (files, users, packages) to the kernel and returns at once.
- **The answer:** it arrives later as a message on the channel whose end `handle` is. The kernel writes it through that end, so the caller reads it on the other one. The message holds `tag`, the answer's full length, then up to 4,088 bytes of it, so a longer answer is cut but says how long it was.
- **Limit:** one process may have 8 requests outstanding (`Again` beyond).
- **Handles:** an unknown handle is `BadF`; a pipe, connection or listener is `Inval`.
- **Failures:** an answer whose channel is closed, or whose process ended, is dropped and frees its place. An answer whose channel is full is tried again on each pass.
- **Filter:** it belongs to the `ALLOW_FILES` group, like `call`.

**`call_cancel(handle, tag)` (0xb5, ABI 1.26):** withdraws the oldest request sent with that handle and tag.
- **0:** nothing was done for it, nothing will be, and no answer comes. This holds for a request the kernel has not taken yet and for one it holds: a lock wait or a network wait. A withdrawn lock request no longer holds up those queued behind it.
- **`Again`:** it is being carried out. That cannot be undone, and its answer comes.
- **`NoEnt`:** it was answered already, or never sent.
- A request is withdrawn or answered, never both: the kernel marks a held request as begun, under the same lock, just before it takes the file lock for it (`begin`).
- A blocked `call` cannot be withdrawn; a program that may change its mind uses `call_async`.

**The IO scheduler (`kernel/src/iosched.rs`):** the kernel task serves `call` and `call_async` requests from one queue, best rank first:
- the scheduling class counts most (real-time, high, normal, low);
- the nice value orders requests within a class;
- waiting raises a request by one class per second, so nothing is starved.

A pass stops after 20 ms; the remaining requests keep their age and wait for the next pass, so a flood of requests cannot hold up the desktop. The ordering is host-tested (`scripts/kernel-unit-tests.sh`).

`mem_stat` selectors 29 to 31 count requests served, requests deferred to the next pass and asynchronous answers delivered.

Program `aiotest` (QEMU `process` test) covers:
- eight requests in flight, with a ninth refused;
- a blocking call meanwhile;
- every tag answered once;
- a 14 KB answer cut to 4,088 bytes;
- eight requests withdrawn as they are served, each one either withdrawn or answered;
- bad handles;
- answers to a closed channel dropped.

Limits:
- No QEMU test has filled a pass, so the deferral path has run only in the host tests of its ordering.
- Requests are still served one at a time by one kernel task. The disk drivers poll for completion, so the device itself does not overlap requests.

### File locks and change watches

These are requests to the system service, sent with `call` or `call_async` like every file request: the request id (`CALL_FLOCK` 0xF0, `CALL_WATCH` 0xF1, `CALL_UNWATCH` 0xF2), then each argument after a zero byte. The status line is `ok`, or an error line that starts with the errno number. Userland wraps them as `flock`, `fs_watch` and `fs_unwatch`. Both need read access to the path; apps need what reading it needs, so a program reaches only its own data folders unless it holds file permissions.

**Locks (`kernel/src/fslock.rs`):**
- **Modes:** whole-file locks by absolute path, shared (`sh`) or exclusive (`ex`), held by a process until it unlocks (`un`) or ends. A process holds one lock per file and may convert it.
- **Waiting:** a timeout of `0` tries once (`Again` when busy); a positive one waits up to that many ms; `-1` waits as long as it takes. A waiting lock is a call that has not been answered, so the caller blocks in `call` (or gets its answer later with `call_async`). Waiters are granted in arrival order per file, so a waiting writer is not passed by later readers.
- **Mandatory for writes:** while one process holds an exclusive lock, the file service refuses to change, remove, move, share or tag the file for every other process, the user's shell included ("locked by process N").
- **Limits:** 32 locks per process, 256 in all.

**Watches:**
- **Setup:** `CALL_WATCH` path, handle, flags watches a file, a folder's entries, or with `r` everything below it, on the system disk and (since ABI 1.37) on disks under `/media`. `/media` itself tells of disks that come and go. Notices are written through channel end `handle` (so they reach its other end).
- **Notices:** `FSW_CREATE`, `MODIFY`, `REMOVE`, `MOVED_FROM`, `MOVED_TO` and `ATTRIB` (sphere, owner, access list, attributes, touch). Each is the kind (u8), three zero bytes, a cookie (u32, the same on both halves of a move), then the absolute path.
- **Visibility:** a watcher is sent only changes to nodes it may read, reached through folders it may walk, and only of disks it may use. A removal is checked against the node as it was.
- **Overflow:** when the channel is full, notices are dropped and one `FSW_OVERFLOW` is sent once there is room. The same happens if more than 4,096 changes pile up between two passes.
- **Ending:** `CALL_UNWATCH` handle [path] ends a watch. A closed channel or an ended process ends it too.
- **Limits:** 16 watches per process, 256 in all.
- **No question:** an app that may not read there yet is refused, without a prompt; it can ask again after a file was opened.
- **Gone with it:** when a disk goes, or a folder above is moved, the notice (`FSW_REMOVE`, `FSW_MOVED_FROM`) names the watched path itself.
- **Source:** AuraFS keeps a log of committed edits while any watch exists; a failed edit logs nothing. What happens on other disks is written down where every write to them passes (`vfs/src/changes.rs`), in the kernel: the file servers know nothing of it. `check repair` counts as an overflow.
- **The desktop:** it names the folder Files shows (`watch_files`) and is told once when something of it changed; it asks again when it has read the folder. Nothing polls, and a program that writes all the time has it read about twice a second at most, a large folder less often.

Program `locktest` (QEMU `process` test) covers:
- the five notice kinds and their paths, and the move cookie;
- nothing sent below a non-recursive watch, nor after the watch ends;
- `NoEnt`, `BadF` and `Acces`;
- a lock request that waits without a time limit withdrawn, and the one behind it granted;
- a second process refused at once, its write refused, its waiting lock granted after the unlock;
- a timed lock giving up after its timeout;
- shared locks together, and an exclusive lock elsewhere refusing ours;
- locks released when a process ends.

Limits:
- Locks are whole-file; there are no byte ranges.
- Changes are sent once per pass of the kernel task, not as they happen.

### Disk upkeep: checks, repair, TRIM, health, hot-swap

Shell commands (repair, trim and the encrypted-disk commands need the admin):

| Command | What it does |
|---|---|
| `check` | checks every volume |
| `check repair` | fixes what the format allows |
| `disk trim` | discards free space on drives that support it |
| `drives health` | shows each drive's SMART report |

**Checks.** Every format Aurora mounts has a read-only check:

| Format | What the check covers |
|---|---|
| AuraFS | what a repair would find, by the same code: inodes and their checksums, lists of extents, attributes, folders, what is in no folder, blocks that two files claim, the bitmap. What is in files: `check files` |
| FAT12/16/32 | cluster chains, cross-links, lost clusters, free count |
| exFAT | boot sectors and their copy, every entry, cluster chains, the bitmap against what is in use, the table of capital letters |
| ext2/3/4 | the superblock, the group list and their copies, the journal, every inode and its blocks, the maps against what is in use, folders with their index, the tree and the numbers of names; checksums. Volumes with features Aurora does not write (bigalloc, encryption, quotas and others): checksums and free counts |
| NTFS | record fixups, index entries against records, data runs inside the volume and marked in `$Bitmap`, `$MFTMirr` against `$MFT` |
| APFS | node checksums, object-map lookups, folder entries against inodes, extents inside the container |
| ISO 9660 | the volume fits the device, directory records are well formed, extents inside the volume, no folder loops |

**Repair.** `check repair` covers AuraFS (all but v4), FAT, exFAT and ext4. What was repaired is clean for a check and for a second repair; what cannot be is said as "NOT REPAIRED".
- AuraFS (`aurafs/src/repair.rs`; the rules are in [AURAFS.md](AURAFS.md#repair-and-trim)): a damaged file is set apart when the
  volume is mounted, and the rest of it can be used.
  - Of damaged files and folders the repair keeps what is surely their own. If it cannot tell whose something is, that
    goes to the administrator and is private.
  - Folders that come with the system, homes and the list of accounts get their owners back (`aush/src/mended.rs`). The
    system's own files are written anew at the next start.
  - What comes with the system (`/bin`, the packages in `/System/Library/Packages`, the apps in `/System/Applications`) is
    written only if it is new, missing or not as it was written: `/System/Library/installed` has the version and the state
    of the directory entry of each (`aush/src/installed.rs`). When a check finds damaged files the record goes, and the
    next start writes all of them. On volumes without checksums every start does.
  - The administrator gives other files back with `owner <path> <user>`. An encrypted file needs the keys of both.
  - What was done is in `/var/log/repair.log`, which only the administrator reads. `check` says to others how many problems there are, not where.
- **The list of accounts has a copy**, `/etc/aura/users.copy`, with a digest of its own; both are the system's, and only it and
  the administrator read them. At the start, a list that is lost, or that says something else than a copy from the same time, is made anew from it.
- **The system disk repairs itself at the start** when files on it are damaged, before anybody signs in. The kernel's log says
  how much was done, without names; an administrator is told by a notice after signing in. If parts of the disk's tables cannot be read, the disk
  is failing: it is repaired only if the accounts or a folder of the system would be missing, and the administrator is told
  to make a backup.
- FAT repair does what `fsck.fat -a` does:
  - chains that break, loop or run into another file are cut;
  - file sizes and chain lengths are made to agree;
  - lost clusters are freed;
  - the free count and FSInfo are rewritten.
- exFAT repair (`vfs/src/exfat/repair.rs`) keeps all that can still be reached:
  - the boot sectors come back from their copy, or the copy from them;
  - a file keeps the clusters that are surely its own, up to its size, and is shortened where they end;
  - of two files that claim a cluster, one whose entry is as it was written comes before one whose entry is damaged, and after that the one found first;
  - in a damaged entry, the kinds and the number of its parts are put back where its checksum proves them;
  - names that cannot be, or that are there twice, get another; parts that belong to nothing are removed;
  - clusters in use are marked so first, and only then are the lost ones freed; clusters marked bad stay as they are.
- ext4 repair (`vfs/src/ext/repair.rs`) follows `e2fsck`:
  - the superblock and the list of groups come back from a copy; a journal that cannot be read is made empty, after what it still held was put in its place; its inode comes back from the superblock if that is the better of the two;
  - an inode that is not what its checksum says keeps what can be told of it: its kind, its size and the blocks that are surely its own;
  - a block that two files name is copied for the second;
  - of a damaged folder what can be read is kept, and a damaged index is dropped (the folder is then read from end to end);
  - what no folder names comes to `/lost+found/#N`; a folder inside itself is taken out and comes there too;
  - the maps of blocks and inodes, all counts and the numbers of names are made to agree.

A check of an ext4 volume is a repair whose changes stay in memory, so both say the same. A volume whose superblock, group list or
journal is damaged is mounted read-only and says so; after `check repair` it can be written at once. A repair may take 30 minutes
before the kernel ends its `fsd`, any other request 5.

The other formats answer that they have a check but no repair.

**TRIM.** `disk trim` discards every free data block and the unused journal of AuraFS volumes.
- The request goes through `BlockDevice::discard` and `Sectors::discard_sectors`, which drop whole 4 KiB blocks only.
- On SATA it becomes DATA SET MANAGEMENT/TRIM, when IDENTIFY word 169 says the drive has it: 64 ranges of up to 65535 sectors per command.
- On NVMe it becomes Dataset Management with Deallocate, when ONCS bit 2 is set: up to 256 ranges per command.
- Encrypted disks are not trimmed: the pattern of discarded blocks would show which parts are in use.
- v4 volumes are not trimmed either: their snapshots may still hold blocks the bitmap shows as free.

**Health.** `drives health` reads each drive's own health report:
- **SATA:** SMART RETURN STATUS (passed, or a threshold crossed), plus READ DATA and READ THRESHOLDS for the attribute table.
- **NVMe:** the SMART / Health Information log page: critical warning, temperature, spare, life used, data read and written, power cycles, power-on hours, unsafe shutdowns, media errors.

**Hot-swap (`hotplug.rs`).** At boot the kernel lists every PCIe root or downstream port whose slot is hot-plug capable. It polls their slot status about every 250 ms.
- **Arrival:**
  1. If the slot is powered off, it is powered on first.
  2. An NVMe drive gets BAR 0 from the port's memory window.
  3. It is brought up as `nvmeNn1` and its volumes are mounted like any other disk (admin only until shared).
- **Eject (the slot's attention button):**
  1. Every volume on the drive is synced and unmounted.
  2. The slot is powered off, with the indicators off, so the drive can be pulled.
- **Surprise removal** (presence lost without an eject) drops the volumes at once; unsynced changes are lost.

Limits:
- Only NVMe drives are hot-plugged. SATA (AHCI) port hot-plug is not handled.
- A drive that was in a slot at boot cannot be ejected while running.
- A hot-plugged drive is not used as swap.
- An NVMe controller's queue memory is not returned when its drive leaves.
- Repair covers AuraFS, FAT, exFAT and ext4. ext2, ext3, NTFS and ext4 with features Aurora does not write need another system (`e2fsck`, `chkdsk`).
- The check of an ext volume keeps its maps in memory, up to 280 MiB. Above some 2 TB (4 KiB blocks) it can say "too large".
- An AuraFS volume that has lost its superblock and the copy, or its top folder, is not mounted, nor repaired. A v4 volume (snapshots) is mounted only if it is whole.
- Files on FAT, exFAT, ext and NTFS have no checksums: a disk that gives back wrong bytes is not noticed there. On AuraFS it is, in files written since volume version 5 (`disk upgrade` for a disk from before).
- Only the system disk is read through by itself (once a month, `config set file-check`); other AuraFS disks when somebody runs `check files`.
- SMART self-tests are not started, and health is not watched in the background.

Tested in QEMU:
- `storage`:
  - SMART on SATA and NVMe;
  - `disk trim` on a disk opened with `discard=unmap`: the host image shrank from 2132 to 1108 KiB;
  - a damaged FAT32 volume found by `check` and fixed by `check repair`, after which `fsck.fat` finds nothing;
  - an exFAT stick written, pulled out, damaged on the host, put in again and repaired: its files read as before, and `fsck.exfat` finds nothing;
  - the same with ext4: read-only until the repair, written after it, and `e2fsck` finds nothing.
- `mend`: damaged records of the accounts, a home, a system folder, a program and a shared file on the system disk, and one on a data disk. The machine repairs its own disk at the start, everybody signs in, only the administrator is told, `check repair` repairs the data disk. Then the list of accounts is damaged beyond repair, and its copy serves. A fourth start finds nothing.
- `sasbay`: a disk on QEMU's MegaRAID SAS controller was served at boot. Another disk was plugged in twice with `device_add scsi-hd`: devd chose `sas-disk` each time and the disk was mounted and written. It was ejected and pulled in one round, and pulled while still mounted in the other. The files were on the images afterwards, and `fsck.fat` was clean. Then a MegaRAID card was put into a PCIe hot-plug slot, with a disk added to it after
it came up (`sasb4`, mounted and written), and ejected with its disk. An AHCI card followed in the same slot
and was ejected.
- `bmc`: a BMC played by the test reported power supplies and fans over IPMI. A power supply went into the empty bay (devd gave it the `psu` role, and the server became redundant), lost and regained its input, then failed and was pulled out. A fan stopped, was pulled out and was replaced (role `fan`).
- `monitors`: a monitor was connected to virtio-gpu's second output twice (1024x768, 800x600) and disconnected each time; devd chose `mirror` and screenshots of that output showed the desktop. A 160x120 monitor was left dark, as devd chose.
- `hotswap`: an NVMe drive on a `pcie-root-port` was put in, used, ejected with `device_del` and put in again, twice. The files written before each eject were on the image, and `fsck.fat` was clean.

### Backups

`backup` keeps encrypted snapshots of the system disk on another disk, in the manner of Time Machine.

| Command | What it does |
|---|---|
| `backup` | shows the destination, the schedule, the last result and whether the key is open |
| `backup to <disk> <passphrase>` | (admin) starts backups to that disk and runs the first one |
| `backup now` | (admin) runs one now |
| `backup every <minutes>` | (admin) 5 to 10080; the default is 60 |
| `backup list` | lists snapshots, numbered from the oldest |
| `backup show [<n>] [folder]` | lists a folder as it was in a snapshot |
| `backup restore <path> [<n>] [to <new path>]` | restores a file or folder, by default next to it as `<path> (restored <time>)` |
| `backup verify` | (admin) opens every snapshot and checks every object |
| `backup off` | (admin) stops; the store on the disk is left as it is |

**The store** (`vfs/src/backup.rs`) is a folder `/Aurora Backups/<label>-<serial>` on any writable disk Aurora mounts (FAT, exFAT, ext, AuraFS).
- `key` holds a random master key, sealed with a key from the passphrase (Argon2id). The passphrase alone opens the store on another machine.
- Each file's contents are an object under `objects/xx/<id>`, sealed with XChaCha20-Poly1305. The id is a keyed SHA-256 of the contents, so equal files are stored once and the names show nothing.
- A file over 1 MiB is kept in pieces of 1 MiB, each an object, with one more object that lists them. Of a long file that changed, only the pieces that differ are stored, and no file is too long (since 2026-12-26; 32 MiB before, 24 MiB on disks of other systems).
- Each snapshot is one sealed manifest under `snapshots/`: path, owner, sphere, size, time and object id of every file and folder, and the access list, labels and tags of those that have some. Earlier versions of AuroraOS refuse a snapshot that has any of the last three or a long file.
- A run reads only files whose size, time, owner or sphere changed, plus files changed within two minutes of the last snapshot (file times move once a minute). Objects are written before the manifest, so a run cut short leaves no snapshot.
- Thinning after each run keeps every snapshot of the last day, one a day for a month, then one a week; objects no snapshot names are removed.
- `/tmp`, `/var/swap`, `/var/cache`, `/bin`, `/System`, `/lost+found` and every account's trash can are skipped.

**The key at boot.** The settings live in `/etc/aura/backup` with the master key sealed to the admin's escrow public key. The key opens when the admin signs in. After that the main loop runs a backup whenever one is due and the disk is connected, and logs a line such as `[ ok ] backup: … 2 new, 26 unchanged`.

**Beside everything else.** A backup, a restore, a check and a copy or move to another disk go on in steps of the main loop ([ADR 0011](adr/0011-long-work-in-steps.md)): the desktop and other programs are served in between. In the Terminal, Ctrl-C ends the one it waits for; an unfinished file is removed. `drop <folder> all`, which deletes a folder with everything in it, goes the same way, as does what Files does for a person (`Provider::file_do`, desktop calls 62 to 64; `aush/src/filework.rs`).

**Who sees what.** Users list and restore only their own files and public ones; the admin, anything. Restores keep owner and sphere. A file of an account that is locked cannot be read: its last backed-up version stays in the new snapshot, and a new file of a locked account waits until that account signs in.

**A full disk.** First goes what thinning would remove anyway, then the oldest snapshots, one by one, until there is room; the result says how many. The newest one always stays, and nothing goes for a backup that would not fit even then: that one fails and says so.

**When something is wrong.** A run that fails does not count as the last backup; the next is tried when it is due. After a damaged snapshot the next run goes on from the newest one that opens. A clock that was set back does not stop backups.

**Settings > Backups** does the same with the mouse or the keyboard. While backups are off, an administrator chooses a
disk there and types a passphrase: twice for a disk without backups of this computer, once for one that has them, whose
backups then go on. The first backup begins at once. Once they are on, the page shows the disk, when the last backup was
or why it failed, how often they are made (an administrator changes it: every hour, 3 or 12 hours, day or week), and the
snapshots the person may see, newest first, with three buttons:
- **Back up now** (admin).
- **Restore home folder** copies the signed-in person's home folder, as it was in the selected snapshot, into
  a new folder `Restored-<date>-<time>` inside it, then opens that folder in Files. Nothing is overwritten. From
  there the person moves back what they want with Files.
- **Turn off** (admin), with a second press. What is on the disk stays.

The page asks the session directly. `Provider::backup_state` (desktop call 81) says how they are, and tells only an
administrator which disks there are. `Provider::backup` (call 44) takes `list`, `now`, `restore`, `every`, `off` and `work`;
`now` and `restore` answer at once, and the page then asks with `work` how far it is. `Provider::backup_on` (call 82) takes
the disk and the passphrase. All of them go through the same checks and the same record in the audit log as the command
`backup`, and the log names the disk, never the passphrase. The passphrase is not kept anywhere: the fields are wiped when
the page, the window or the session is left, and the messages that carried it as soon as they are answered (see "The desktop in
ring 3").

**A whole system onto new storage.** `aurafs tm-rebuild` builds a new system volume from a snapshot on another
machine. [BOOT-RECOVERY.md](BOOT-RECOVERY.md) has the procedure.

Tested: `aush` and `vfs` host tests, and QEMU `backup`. In QEMU, a file was changed between two runs: 2 new objects and 26 unchanged. An older version was restored to a new path. `verify` found every object intact, and the raw disk image held no plaintext. After a restart the key stayed closed until `become admin`, which reopened it without the passphrase, and a restore from the second snapshot gave the newer version. Since 2026-12-26 also a file of 9 MiB there and back, and with the host tool; a label that comes back with its file, also on a rebuilt system disk; and Ctrl-C during a long copy.

## ABI 1.9 additions (unreleased)

### Credentials at runtime and the admin rights prompt

A process has three user ids, in the manner of POSIX:

- **Real id:** who started it.
- **Effective id:** whose rights every check uses (the system service, `kill`, `nice`, `setprio`, sockets, shared memory).
- **Saved id:** one it may switch back to.

All three start as the user's id. Threads share them, and children start with the parent's effective id as all three. `getid` selectors 12 and 13 return the real and saved ids; selector 1 is still the effective one.

`setuid(mode, uid)` (0xac) changes them for the whole process:

- `SETUID_EFFECTIVE` (0) switches the effective id.
- `SETUID_ALL` (1) sets all three, giving up the others for good.

Without admin rights, `uid` must be an id the process already holds. With them (effective id 0) it may be any account; the kernel learns the accounts from the session. Errors: `Perm`, or `Inval` for a bad mode or an unknown account. The call is in no filter group, so a filtered process can still give rights up.

There is no setuid bit on files: the only way to gain rights is to ask. `CALL_ELEVATE` (system-service request 0xF3, `elevate(reason)` in the userland library) asks the person at the screen for admin rights, and the caller waits in its call.

- **The dialog:** the desktop shows the program, its pid, its user and the reason (120 characters at most), over every window, and asks for the admin's PIN or password. The secret is never logged.
- **Allowed:** the process's effective and saved ids become 0 and its real id stays the user's. It can drop the rights with `setuid(SETUID_EFFECTIVE, real)` and take them back from the saved id, or give them up for good with `SETUID_ALL`. It keeps them until then, or until it ends.
- **Refused:** the call returns `Perm`. Causes:
  - the person chose Don't allow, or pressed Escape;
  - three wrong PINs (they count towards the sign-in pause like any wrong PIN);
  - nobody answered within 120 s, or the signed-in person changed;
  - a process that was refused once asks again (it is refused without a dialog until it is run again).
- **Refused at once, with no dialog:**
  - installed apps;
  - processes with a system-call filter or path limits;
  - processes of anyone but the signed-in user;
  - the shell, which uses `become admin`.
- **Busy:** `Again` while another request of the same process waits, or when four are waiting.

Every request and every answer goes to the audit log. See [the screenshot](screenshots/qemu-elevation-prompt.png).

What the rights give: the admin's identity in kernel checks and in the system service. Built-in programs are still confined by the program permission checks (their own data folder, and the calls their manifest allows), so admin rights do not open other users' files to them.

Limits:
- Admin rights are all or nothing: no capabilities or groups.
- A grant lasts until the process gives it up or ends; there is no time limit and no "remember for a while".
- The prompt is only on the desktop; with the screen locked it waits and then times out.
- The kernel's account list is refreshed by the session's housekeeping pass, so an account made a moment ago may not yet be found by `setuid`.

Tested: QEMU `elevation`. Programs `elevtest`, `elevkid` and `elevfiltkid` check:
- `setuid` without rights;
- a refusal, and a second request refused without a dialog;
- three wrong PINs;
- a grant: the ids, the system service seeing the admin, a negative nice value, dropping and regaining the rights, taking another account, giving the rights up for good;
- a filtered process refused at once.

The test also checks the audit records and that no PIN reached the log.

## The media decoder process

The Player's parsing and decoding left the kernel. `kernel/src/player.rs` starts one
`mediad` process per opened file and talks to it through a control block in `mediad`'s
memory (`abi/mediaipc.rs`); no new system call was needed.

1. The kernel starts `mediad` held, as uid 902 (`media`), with the filter
   console + memory + messages, and lets it map up to 32768 pages (the default is 4096).
2. It sends `MSG_OPEN` (file size and name). `mediad` maps its control block
   and prints `mediad: ctl 0x...`. The kernel reads that
   line (`proc::take_lines`; it does not reach the log) and checks the block's magic and
   version. While it waits for that it serves only `mediad`'s memory requests
   (`proc::serve_memory_only`), because the desktop loop that normally does is waiting.
3. `mediad` asks for parts of the file in the block (`wants`: place in the file, length up to
   256 KiB, address; up to four at a time). On each pass the desktop loop (`Decoder::serve`, for one
   tick at most) reads them from the held file, copies them in with `proc::poke` and counts them
   as answered (`got_seq`, with a bit for each that could not be read). `mediad` parses the headers and sets the
   state to opened or failed (with the reason), and goes on asking for parts while it plays.
4. During playback each pass of the desktop loop reads the block with `proc::peek`,
   copies the newest picture (size checked
   against 4096 × 4096 and 4096 × 2304 pixels) and relays log lines and level bars.
   It says once that the sound may start (`go`), when the window is on the screen. The sound itself
   goes from `mediad` to `soundd`, in memory the two share ([below](#sound-driver-in-ring-3)).
   Play/pause and jumps go the other way as numbered commands. `MSG_WAKE` wakes `mediad`
   when the kernel answered.

Everything `mediad` writes is treated as untrusted: a part of the file must be one of this
file (nothing else can be read through it), a
picture that is too large is skipped, and `peek` fails on an unmapped page instead of
faulting. If `mediad` ends, the Player stops with "the decoder stopped". Closing the
Player, or dropping the `Playback`, ends the process.

A person's picture for the wallpaper goes the same way (`kernel/src/still.rs`): `MSG_STILL` has the file's length and the size of the
screen, the file is asked for in the same way (32 MiB at most), and in the state "opened" the pixels are at `slot_addr[0]`. The kernel checks that they have the size it
asked for, copies them page by page into `desktopd` (`Cmd::Backdrop`) and ends that `mediad`. It never looks into the file.

A quick look at a picture in Files is the same with `STILL_WHOLE` (all of the picture in its own shape, not enlarged, instead of its middle over the
whole size) and `Cmd::Glance`. Here the pixels may have any size up to the one asked for, and `of_w` and `of_h` say how large the picture is in its
file. There is at most one `mediad` for the wallpaper, one for the look and one for the small pictures of Files (`Cmd::Preview`, the same as a look, with
low priority); a new request ends the one before.

## ACPI events

`kernel/src/acpi_events.rs` handles the ACPI events the kernel sees; the firmware's methods for them run in `acpid`. Readings that need AML (batteries,
thermal zones, lids) come from the ring-3 `acpid` through `kernel/src/acpisvc.rs`; see
[POWER.md](POWER.md). The kernel only copies the DSDT and SSDTs to it and keeps the lines it prints.

- **Boot.** The FADT gives the SCI interrupt, the SMI command port and its ACPI-enable
  value, PM1 and GPE0 blocks and flags. If `SCI_EN` is clear the kernel writes the
  enable value to the SMI command port and waits for it. It then clears and enables
  `PWRBTN_EN` and `SLPBTN_EN` in PM1, unless the FADT says a button is a control-method
  device (then it signals through a GPE, and acpid reports it).
  Boot line: `[ ok ] acpi: events on (SCI 9 polled, already in ACPI mode): power button; GPE0 64 bits at 0x620 (0 enabled by the firmware)`.
- **Events.** Every pass of the desktop loop reads PM1 status and the enabled GPE0
  bits. The power button calls the same orderly power off as `power off` (initd stops its
  units, dependents first, the logs and disks are synced, then S5). The sleep button is
  passed to powerd, which asks for sleep. A GPE is disabled, passed to `acpid`, which runs the firmware's method, and
  enabled again; one without a method stays disabled ([POWER.md](POWER.md)).
  The SCI is polled rather than taken as an interrupt because the kernel programs no
  I/O APIC; latency is one pass of the loop.
- **Devices.** The DSDT and every SSDT are scanned for thermal zones (`ThermalZoneOp`)
  and the hardware ids of batteries (PNP0C0A), AC adapters (ACPI0003), lids (PNP0C0D),
  fans (PNP0C0B) and power buttons (PNP0C0C). This is a byte scan, not a namespace
  walk: it reports what the firmware declares, and reading a temperature or a battery
  level would need its AML methods. `power status` shows the counts and the last
  eight events.

## Storage drivers in ring 3

The kernel no longer contains an AHCI or NVMe driver. `userland/src/bin/ahci.rs` and `nvme.rs` are signed ring-3
programs built into the kernel image (`BOOT_DRIVERS`), started once per controller (and for a hot-plugged NVMe drive) before the root volume is mounted, and confined by the
IOMMU like the other user-mode drivers. The kernel side, `kernel/src/ublk.rs`, is a `BlockDevice`
(`UserBlock`) that posts one request at a time into the driver's mailbox (`sysabi::blk`, registered with the
driver-only call `blk`, 0x89), wakes the driver early from its idle sleep (`proc::nudge`), and waits:

- Block ranges are checked by the kernel before a request is posted.
- The mailbox is touched only under the grant lock, so it cannot be freed mid-copy.
- Health text is filtered.
- A driver that crashes or is ended is brought back by the request that finds it gone (`udrv::recover_blk`):
  its grant is released once its task is off every CPU (`proc::dead_and_off_cpu`), the replacement is
  started and served, and the request is sent again. The file system never sees the restart. The wait for
  the new driver is 15 s at most, and there are three restarts at most.

### Block requests: ordering, flushes, time-outs and cancellation

The rules `ublk.rs` keeps (tested by the `flush-order` and `storage` QEMU suites):

| Rule | What happens |
|---|---|
| Ordering | One request is outstanding at a time across all user-mode disks (`IO` lock). The next is posted only after the previous one has completed, so the device sees requests in the order the file system issued them. There is no queue to reorder and no write is acknowledged before the device reports it done |
| Flush | `BlockDevice::flush` is a request of its own (`OP_FLUSH`): AHCI sends FLUSH CACHE EXT (0xEA), NVMe sends Flush (opcode 0) for the namespace. It completes only when the device says its cache is written. No FUA writes are used: durability comes from flushes |
| Barriers | AuraFS flushes after the new data and the staged journal blocks, after the journal header, after the home blocks and after clearing the header (AURAFS.md, "Copy-on-write and journal"). The `flush-order` suite traces the commands QEMU's AHCI device receives while a file is saved: every group of writes is followed by a flush, and the operation ends with one |
| Time-out | 10 s for a read or write, 30 s for a flush or TRIM (a large cache or range). TRIM of a large range is sent in pieces that each fit |
| Cancellation | A request cannot be withdrawn from a device. When one times out, the driver is ended (its DMA domain goes with it) and the request is sent again to the replacement, at most twice more; then the caller gets an I/O error. Reads and writes are idempotent, so sending one again is safe |
| Busy | A request that finds another being posted fails at once with `Busy` rather than waiting; one that finds an earlier, timed-out request still running in the driver fails with `Io` |
| Device errors | Passed to the caller as `Io` (`Unsupported` for an operation the device lacks, such as TRIM); the first 16 are logged |
| One CPU | On a machine with one CPU and interrupts off, a request fails at once: the driver could never run |

Test images can inject a device error or an unanswered request per disk (`kselftest fault blkerr|blkhang`); the
`storage` suite checks that the error reaches the caller and that the hung request ends in a driver restart and
completes.

After S3 the kernel restores DMA remapping and the application processors before it restarts any disk, because
the driver runs on them. pid 1 stays reserved for initd's first start, even though the storage driver starts first.
[DRIVERS.md](DRIVERS.md) has the mailbox layout, and [USERSPACE-MIGRATION.md](USERSPACE-MIGRATION.md) the order
of the next moves.

## Sound driver in ring 3

The HD Audio driver (`userland/src/bin/hda.rs`) is built into the kernel image like the storage drivers and
started after them, once the scan has left the first controller to it (`udrv::SND_PENDING`). Its mailbox
(`snd`, `sysabi::snd`) is a header page, a page for the positions the controller writes, and the 512 KiB PCM ring.
The kernel does not touch the ring (`usnd.rs`, `soundport.rs`; [ADR 0013](adr/0013-sound-mixed-by-a-daemon.md)):

- the ring and the positions are lent to `soundd` as a shared object made of the driver's own pages (`shm::lend`). The pages
  stay as long as somebody has them, so a driver that ends frees nothing that is still mapped;
- `soundd` asks for the card to be started or stopped (`sound`, `SOUND_CARD`), and the main loop does it, after waking
  the controller. If `soundd` ends, the card is stopped, as it would play its ring round and round;
- commands wait 1 s at most; a driver that does not answer leaves the kernel without sound;
- a restarted driver is noticed by its new pid: the card begins anew (`begun`), with a silent ring, which is lent instead of
  the old one;
- after S3 or D3hot the kernel raises the epoch and the driver sets the controller and codec up again
  (`Hw::resume_audio`, after the application processors are back).

## USB host drivers in ring 3

The xHCI, EHCI and UHCI drivers (`userland/src/bin/xhci.rs`, `ehci.rs`, `uhci.rs`) are built into the
kernel image and started after the sound driver, for the controllers the scan left to them
(`udrv::USB_PENDING`, `EHCI_PENDING`, `UHCI_PENDING`). Each driver's grant has both a `blk` mailbox (sticks) and a `usb` mailbox (`sysabi::usb`), registered in that order. The
UHCI driver reaches its registers through `pio` (`udrv::pio`, served in the system call gate): one 1-, 2- or
4-byte access to a port inside an I/O BAR (at most 256 ports) of the caller's own device; the PCI
configuration ports and every other port are refused. `uusb.rs` is the kernel
side:

- `Host::poll` takes the HID reports written since the last pass (64 fixed-size slots; when the kernel falls
  behind, the oldest are skipped) and `new_keys` turns keyboard reports into key presses. A restarted driver
  is noticed by its pid and the held-keys state starts empty;
- `describe` returns the device list text, printable ASCII only, for `usb` and `drives`;
- `sticks_changed` / `current` compare the disk table against the sticks already mounted, by table entry and
  name (`usb<slot>`). The main loop mounts new ones (`mount_user_stick`, the same `Disk`/`Raw` path as other
  disks) and unplugs the ones that left. Stick I/O goes through `ublk`, so the range checks, the time-outs
  and the in-request driver restart apply to sticks too;
- after S3 the kernel raises both epochs (`uusb::resume`) and the driver sets the controller up again.

## PS/2 driver in ring 3

`userland/src/bin/ps2.rs` serves the i8042. Its grant (`udrv::start_ps2`) is the only one without a PCI
function: bdf `PS2_BDF` (ff:ff.255), I/O "BARs" 0x60 and 0x64 of one port each, so `pio` lets it reach those
two ports and nothing else, `cfg` refuses it, and its `dma` memory is not put in an IOMMU domain (the
controller does no DMA; the memory holds only its mailbox). `udrv::ended` touches no PCI register for it.

The IRQ 1 and 12 handlers call `udrv::ps2_irq`, which wakes the driver with `proc::nudge` (a `try_lock`
of the scheduler, safe in an interrupt) and does not read the data port. The driver registers a
`sysabi::usb` mailbox (allowed without a `blk` one for this grant) of kind `KIND_PS2` and writes raw bytes
into its input ring; `ups2::poll` moves them, at most 12 per entry, into the queues of `keyboard.rs` and
`mouse.rs`, which decode them as before. After S3, `ups2::resume` raises the epoch and wakes the driver.

A driver's `say` is one kernel log line: the `say` call ends it with a newline when the driver did not.

## Device interrupts as wake-ups (`uirq.rs`)

`udrv::launch` calls `uirq::arm` after it sizes the BARs. `arm` walks the capability list and, when the
local APIC is up, programs MSI (message address `0xFEE00000 | apic_id(cpu0) << 12`, data = vector) or else
MSI-X entry 0 (all other entries masked, the table reached through `paging::map_mmio`); vectors 0x50 to 0x5F
are handed out one per driver (`VEC_PID`). Without either, a PCI line from configuration register 0x3C
(not 0, 1, 2 or 12) is used: INTx is enabled in the command register and the line unmasked on the PIC
(`pic::set_mask`). The result, an `Armed` record, lives in the grant:

- `cfg` refuses writes that overlap the MSI or MSI-X capability (`Armed::protected`);
- `map` maps a BAR in runs that skip the MSI-X table and pending-bit pages (`uirq::map_runs`);
- `dev` appends the mode and vector or line (8 bytes; a 104-byte buffer gets the old record);
- `ended` calls `disarm` (message enable off, vector freed; the line masked when its last driver is gone);
- after S3, `power.rs` calls `udrv::rearm_irqs`, which programs every running driver's interrupt again.

The handlers (generated by `vectors!` for messages and `lines!` in `idt.rs` for PIC lines 3 to 6, 9 to 11
and 13 to 15) count the interrupt and call `proc::nudge` for the owner (every owner, for a shared line), then
send EOI; a PIC line is masked first and `LINE_HELD` remembers it. `SYS_SLEEP` calls `uirq::on_sleep`, which
unmasks the held lines of the sleeping driver.

Two changes in `proc/scheduler.rs` make wake-ups reliable enough for long sleeps: a `nudge` that finds the task awake
sets `Task::nudged`, and the next `sleep` returns at once; a `nudge` from an interrupt that cannot take the
scheduler lock parks the pid (`NUDGE_PARKED`, eight slots), and the next `switch` on any CPU delivers it.

## IOMMU: DMA isolation for ring-3 drivers

`kernel/src/iommu.rs` uses an Intel VT-d remapping unit when the ACPI DMAR table has one
for segment 0.

- **Start.** A root table points every bus at a shared context table whose entries are
  pass-through (or, on a unit without pass-through, an identity domain over RAM), so
  in-kernel drivers work as before. Then the root table is set and translation turned on.
  Boot line: `[ ok ] iommu: VT-d 1.0 at 0xfed90000 on (3-level tables, 39-bit host addresses, covers 11 device(s), 0 bridge(s), kernel devices in pass-through); ...`.
- **Ring-3 drivers.** Before a driver starts, its device's context entry moves to a new
  domain with an empty second-level table. Each `dma` buffer is mapped into it before the
  driver learns its address, with I/O address = physical address, so `phys` and the
  drivers are unchanged. Display drivers also get the screen buffer, read-only. When the
  driver ends, bus mastering goes off and the context entry is cleared, so the device
  reaches nothing.
- **Faults.** The fault recording registers are read on every pass of the desktop loop:
  `[deny] iommu: blocked DMA read by 00:07.0 at 0x341c9000 (fault reason 0x6)`.
- **Invalidation** (global context cache, then global IOTLB) goes through the unit's
  queue after every change, or through registers on a unit without one. After S3 the root table is set again and translation turned back on.
- **Test.** `kselftest iommu` (test builds) asks the ring-3 HD Audio driver for the codec
  id, cuts the controller off from all memory (`iommu::hold`, which clears its context
  entry and keeps its domain), asks again and expects the blocked CORB read to be
  reported, then gives the domain back, lets the driver set the controller up again and
  checks the codec answers as before.

AMD-Vi works the same way with its own tables; see [DMA-POSTURE.md](DMA-POSTURE.md).

Interrupt messages go through the unit as well (`iommu::interrupt`): a device can raise only the vector it was given.

Limits: one VT-d remapping unit, no ATS or PASID. Device scopes are followed for one-hop paths only. In-kernel
drivers keep pass-through. The AHCI, NVMe, HD Audio and USB controllers are driven from ring 3, so they
get their own domains like the other user-mode drivers.

## Runtime power management

`kernel/src/runtime_pm.rs` uses the PCI Power Management capability (D0 and D3hot).

- At boot, a PCI function no driver claimed goes to D3hot, unless it is a bridge, a
  display or an SMBus controller. Its command register is cleared first.
- The HD Audio controller goes to D3hot after 30 s with no stream running: `[ ok ] pm: HD Audio 00:07.0 suspended (D3hot) after 30 s without sound`. Opening a
  file, sound to be played (and `kselftest iommu`) bring it back to D0, waits the 10 ms the PCI PM spec
  asks for, and sets the controller and codec up again with the same code as an S3
  resume.
- QEMU's HD Audio has no PM capability, so in QEMU it stays on (`[info] pm: HD Audio 00:07.0 has no PCI power management capability; it stays on`) and that path is untested. The boot policy is tested with an igb NIC, which has no AuroraOS driver.
- CPUs run `hlt` (C1) when idle, all but CPU 0 without a timer (see [Idle processors](#idle-processors)). Deeper C-states need the `_CST` objects in AML.

`power status` shows the idle policy, the sound card's state and count of suspends, the
suspended devices, and the IOMMU's domains.

## Sessions at the screen: signing out and fast user switching

The kernel loop owns one desktop and one shell console for the person at the screen. When a different person signs in on
the sign-in screen, the current session is parked rather than ended:

- its shell process, its programs, its desktop (windows, Terminal lines) and its file key stay as they are, and output its
  programs write goes to the parked desktop's Terminal;
- the new person gets a fresh desktop and shell, or their own parked one back; the pointer position carries over, and
  the magnifier level if it was chosen on the sign-in screen (otherwise each person has their own);
- permission prompts and admin rights requests are shown only to the session they belong to (`req.uid` must be the person
  at the screen); a background session's requests wait;
- the Player is stopped and its window closed on the session that leaves the screen;
- when memory runs short, the pages of background sessions are swapped out first, and a background program counts four
  times its size when one has to be ended (`pressure.rs`).

A shell and a desktop belong to one person for as long as they run. Nobody takes over those of the person before, whose
windows, clipboard, Terminal and waiting messages they hold.

Every shell call names a process, and is made with the rights of its account. Only the shell at the screen
(`con.shell`) also decides who and where the person at the screen is (`con.s.me`, `con.s.cwd`): `calls.rs` calls this
`front` and puts both back after every other caller, the shells of parked sessions included, which go on with a long
`sum` or `pack` in the background. Those shells cannot `become` anybody, and nobody but the person at the screen changes
the loudness or the keyboard, or records.

`become` in the Terminal makes somebody else the person of the session. What the one before left on the desktop is
cleared, and their program windows are set aside (`gfx/src/desktop/aside.rs`): not shown, not read out, without keys, and
back when that person is. The session remembers who it has been (`been`), and when it ends, their programs in it end too,
unless they have a session of their own.

At most 4 sessions run at once, and a session goes on in the background only while 40 MiB of kernel heap stay free.
Without that room a sign-in ends one: the session that has been in the background longest, or the one at the screen if
there is no other. The sign-in screen says so first ("This closes what alice has open. Enter your PIN again to go on.")
and does it when the PIN is entered again and is right. Returning to a parked session is always possible, since it swaps
one desktop for another. A session whose shell has ended is not kept.

**Signing out** (Go > Sign Out, or `leave`, alias `logout`) ends a session. If programs or the Player are open, the menu
asks first. The screen is locked and the programs hear that their windows are closed, as if the person had closed them
(Text Editor keeps a draft of what was not saved). What still runs after 3 seconds is ended, also programs that had been
given admin rights: processes are found by their real account. Then what the session was doing goes: copies and other
long calls stop as after Ctrl+C (a backup goes on, it is everybody's), an open recording is written as far as it got,
and the file key is erased, for an admin also everybody's that came with it. Until the next sign-in the machine is as it
was after the start: account `guest` (65534), a desktop of its own that has never been anybody's. A document of more
than 4 MiB that is still being sent to a printer is not printed to its end, as it is read while it prints.

A recording from the microphone ends when somebody else comes to the screen, whether its owner's session goes on or not.

`sessions` (alias `loginctl`) lists them; `sessions end <user>` (admin only, never your
own) ends that person's processes, drops their desktop and erases their file key. The serial log shows
`session: X at the screen, N session(s) in the background (K KiB heap in use)`, and `session: X signed out, their files are
locked`. Test images can refuse the room (`kselftest fault sessionroom 1 <n>`). Tested in QEMU (`ONLY=sessions`).

Limits: background file keys stay in kernel memory until the session ends; there is no per-session memory or CPU limit
beyond the existing per-process ones.

## Screen magnifier

`video::set_view` takes a zoom of 1 to 4 and the top left corner of what to show from the desktop, after each frame. When
the zoom is above 1, `present` enlarges the picture from there on (`gfx/src/enlarge.rs`, whole numbers only): each pixel mixed
from the four nearest, or repeated if the person chose sharp edges. While it shows the same part, only what changed is
enlarged again. The kernel keeps the corner within the screen, whatever the desktop says. Where that is the desktop decides (`gfx/src/desktop/zoom.rs`): `p - p/z` on each axis
around the pointer, so that the point under it stays where it is and pointer input needs no translation, or the place that
has the keyboard after a key press ([ACCESSIBILITY.md](ACCESSIBILITY.md#magnifier)). Super+= and Super+- step the level,
Super+0 resets it (USB and PS/2), and these keys work on the sign-in screen too. Tested in QEMU (`ONLY=accessibility`),
comparing screenshots pixel by pixel with the scaled frame.

## The network service (`netd`)

The TCP/IP stack runs in ring 3. `drivers/stack.rs` starts `netd` once the e1000 driver is ready, held, as
uid 903 (`net`), with the filter console + memory + messages and a limit of 8192 mapped pages, and sends
`MSG_START` with the adapter's MAC address and a random seed. `netd` maps a control block (`abi/netipc.rs`,
`Ctl`), two frame rings of 64 slots, a 16 KiB request buffer, a 1 MiB answer buffer, a 4 MiB file buffer and
a log ring, and prints `netd: ctl 0x...`. From then on the kernel reads and writes that block with
`proc::peek` and `proc::poke`, and wakes `netd` with `MSG_WAKE`.

On every pass of the desktop loop (`Net::poll`):

1. Frames from the adapter pass the firewall, then go into the receive ring while it has room (the rest wait
   in the driver's mailbox).
2. Frames `netd` queued are sent after a length check (14 to 1514 bytes).
3. Log lines (DHCP lease changes, HTTP requests) are taken, with control characters removed.
4. The address, router, DNS server and lease are copied from the block for `net` and the status bar.

`Net::serve_step` answers the HTTP server's file request: `netd` posts the path, the kernel runs the same
`http_public` as before (anonymous user, `/public` only, MAC labels honoured) and writes the status, the
content type and the body (4 MiB at most; larger files get 413).

The shell's `net dns`, `net udp`, `net get`, `net ping` and `net serve` become requests: an operation and up to
three arguments, a payload, and a sequence number that `netd` echoes with its answer. While the kernel waits it
keeps moving frames and serves only `netd`'s memory requests.

Everything `netd` writes is untrusted. Counters that run ahead of the ring, a buffer that is not mapped, or a
damaged block end the process, and so does a request it does not answer within its time limit plus 3 s. Then
`poll` starts a new `netd` (5 times at most, a second apart); it takes a new DHCP lease, and the HTTP server is
asked to listen on the same port again.

## File systems of other disks in ring 3 (`fsd`)

The FAT12/16/32, exFAT, ext2/3/4, NTFS, ISO 9660 and APFS parsers (the `vfs` crate) do not run in the kernel,
and neither does AuraFS on another disk unless that volume is encrypted (its key stays in the kernel) or it is
the root disk.
`mount_disk` opens each such volume through `ufs::open_volumes`, which starts one `fsd` per volume, held, as
uid 904 (`fs`), with the filter console + memory + messages, and sends `MSG_START`: the partition's size, the
read-only flag, the volume index (an APFS container has several) and the format. `fsd` maps a control block
(`abi/fsipc.rs`) and three buffers (128 KiB of sectors, 256 KiB for a request, 256 KiB for an answer), prints
`fsd: ctl 0x...` and mounts the volume. Its heap grows 2 MiB at a time, up to 64 MiB (`GrowHeap`), so an idle
`fsd` costs well under 2 MiB. On a large volume it may have up to 256 MiB more, for the maps of a check (`vfs::check_memory`).

`fsd` has no device. Each transfer it needs (read, write, flush or discard of up to 256 sectors) goes into the
control block; the kernel, waiting for `fsd` anyway, checks that it lies inside the partition and is not a
write to a read-only mount, carries it out on the partition and answers. The kernel-side `RemoteVolume`
implements `vfs::Volume`, so `Vfs` still does every access check and mount rule. Requests carry paths and
data; an answer longer than 256 KiB is fetched in pieces (`OP_MORE`), and data to write is sent ahead in pieces
(`OP_PUT`). That is for files up to 24 MiB. Longer ones, and all that is held open or written in parts, are never whole in
`fsd`: `OP_HOLD`, `OP_PART` and `OP_RELEASE` read, `OP_BEGIN`, `OP_FILL`, `OP_FINISH` and `OP_ABANDON` write
([ADR 0010](adr/0010-foreign-files-in-parts.md)). What an `fsd` held or was given goes with it when it ends: a program that
has such a file open is told that it can no longer be used. `disk trim` on an AuraFS volume
sends `OP_TRIM`: `fsd` finds the free extents and asks for discards, which the kernel checks against the
partition like any other transfer (a discard is not limited to 256 sectors).

Everything `fsd` writes is untrusted: entry names lose control characters and slashes, text lines are cut, and
a damaged control block, an unmapped buffer or 15 s without progress ends it. The call fails with a device
error; the next call starts a new `fsd` (3 times at most). Ending a volume's `fsd` from the shell does the same.

## The desktop in ring 3 (`desktopd`)

The window manager, the built-in apps (Files, Terminal, Settings, Notes, Task Manager, Software, the Player's
window and the rest), the sign-in screen and all their drawing run in `desktopd`, not in the kernel. The kernel
starts one per desktop (`kernel/src/udesk.rs`), held, as uid 906 (`desktop`, owns no files), with the filter
console + memory + messages, a map limit of 128 MiB and the high scheduling class, and sends `MSG_HELLO`.
`desktopd` maps a control block (`abi/deskipc.rs`) and four buffers (commands, calls, answers, results), prints
`desktopd: ctl 0x...` and waits.

Everything goes through `gfx`: `gfx/src/remote.rs` defines the commands (input events, timer steps, Terminal
lines, shell effects, lock, resume, a Player step and so on) and the outcome of each (what to redraw, pointer,
magnifier, lock state, trace lines, Player requests); `gfx/src/wire.rs` encodes every `Provider` call the
desktop makes into a request the kernel answers with its own `Provider`, so the checks are the same as for the
kernel's desktop. The calls that carry secrets (sign-in, enrolment, PIN changes, unlocking, backups) go by name
only and are kept out of history and echo as before. A PIN or passphrase in such a call is a `wire::Secret` on both
sides, which wipes its memory when it goes, and the request, the shared buffer it crosses in and the kernel's copy are
overwritten as soon as the call is answered. While `desktopd` works on a command the kernel serves its
calls; when it is done the kernel copies the damaged rectangles of its picture (`proc::peek`) into its own copy
and presents only those (see [Graphics pipeline](GRAPHICS.md) for how damage is tracked and checked). A Player picture goes the other way, into a buffer `desktopd` grows on request.

What `desktopd` sends is untrusted: lengths are capped, the picture size cannot pass 7680 on a side, and a
damaged control block or 15 s without progress ends it. The kernel then starts another one with the screen
locked (`desktop restarted`); after 3 restarts, or if it cannot start at all, the desktop runs in the kernel as
before. Its lines go to the kernel log. System servers (`mark_service`) are not counted in the user memory
budget, are never swapped and are never chosen by the out-of-memory policy: the kernel reads and writes their
buffers directly, and each has its own map limit.

## Scheduling servers

The kernel marks each server it starts (`proc::mark_service`: the ring-3 drivers, `netd`, `fsd`, the media
decoder, `powerd`). A server runs in the high class at least. When a message or a nudge makes one ready,
`kick_idle` looks at the busy application processors as well as the idle ones: if the server outranks what a
CPU runs by a whole class, that CPU gets a reschedule interrupt with a per-CPU request flag and switches at
once. Without the flag a reschedule interrupt leaves a busy CPU alone, so ordinary wake-ups do not cut time
slices short. Waiting tasks age once per tick, not once per scheduler pass, so these extra passes do not wash
out nice shares.

The other direction: kernel code that waits on a server (`netd` requests, `fsd` transfers, the media decoder)
sleeps in `proc::doze`, a `hlt` that a server ends by ringing the doorbell, `msg_send` to pid 0. Only marked
servers may ring it (others get `Perm`); a ring sends CPU 0 a reschedule interrupt. So an answer is picked up
when it is written, not at the next 10 ms tick.

`desktopd` is also marked interactive (`proc::mark_interactive`). It scores half a class above its class, so a
busy server of the same class (a decoder) does not take turns with it, and when it wakes it preempts such a
server on a busy CPU. While the kernel dozes waiting for it, CPU 0 is lent to it (`proc::lend`): user programs
otherwise never run on CPU 0 when there are application processors, and CPU 0 would only sit in `hlt`. The
lend covers the `hlt` alone, never the kernel's own work on a call, so it cannot be preempted holding a lock.
More generally, whenever the kernel task dozes on CPU 0 (`KDOZE`), any ready program may run there, and the
kernel task scores lowest. The PIT tick (`kernel_wants_cpu0`), a doorbell ring and a kernel wake clear the flag and
switch CPU 0 back to the kernel task at once, so the kernel loses at most the time to the next interrupt. `cpu`
shows the milliseconds CPU 0 spent running programs (`CPU0_LENT_TICKS`). When a program becomes ready on another CPU and no idle
application processor can take it, a dozing CPU 0 gets a reschedule interrupt at once (`kick_idle`).
`desktopd` and the decoders are built with SSE2 (`userland/x86_64-aurora-user-sse.json`); the kernel and all other programs
do without. What draws many pixels in a row uses it by hand (`gfx/src/rows.rs`, see GRAPHICS.md, "What a frame costs").

The time from wake-up to running is measured for servers (TSC, calibrated against the timer): `mem_stat` 32 to
34 give the count, average and worst in microseconds, 35 the busy CPUs preempted, 36 the doorbell rings.
`drivers` prints them; `net` adds the time `netd` takes for requests it answers without the network.

## The power port and `powerd`

The sleep and wake policy runs in `powerd`, see [POWER.md](POWER.md). The kernel side is `pwrport.rs`. The
`power` system call runs with the scheduler locked, so it only queues requests and reads answers in a shared
table; the main loop moves them to and from `powerd` each pass, together with input activity (at most once a
second), the local minute and the daily schedule. Every answer from `powerd` is checked: an ack token that is not
the current one is ignored, a notice goes only to a process that used the port, an answer only to the process
that asked, and broken ring counters or an unmapped buffer end `powerd` (a sleep it was holding goes ahead).
Settings (`POWER_SET`) are checked against the table in `abi/poweripc.rs` and stored by the kernel.

## Byte-stream files and archives out of the kernel (ABI 1.11)

Programs could reach files only through calls that return text lines, so the kernel itself had to understand
every format a command worked on: `pack`, `unpack` and `sum` read, inflated and digested files inside the system
service. ABI 1.11 adds four system-service requests that move raw bytes and nothing else:

| Request | Arguments | Answer |
|---|---|---|
| `CALL_OPEN` (0xF4) | path, `r`, `w` or `a` | `ok <file> <size>` |
| `CALL_FREAD` (0xF5) | file, offset, length | `ok <n>`, a newline, then `n` raw bytes (at most 48 KiB) |
| `CALL_FWRITE` (0xF6) | file, then raw bytes to the end of the request (at most 16 KiB) | `ok <total>` |
| `CALL_CLOSE` (0xF7) | file, [`drop`] | `ok` |

A file opened for reading stays what it was at that moment. A file of 256 KiB or more is held open and read
in the parts asked for ("Files held open" in [AURAFS.md](AURAFS.md)), also on other systems' disks; others are read whole at open. A write shows at
close, all of it at once, so a reader never sees half a file and a failed or dropped write leaves the file as it was.
Until then a short one waits in memory; one that gets longer than 1 MiB (8 MiB on a compressed AuraFS volume) goes to
the disk as it comes ("Files written in parts"). Opening is checked as `read` (mode `r`)
or `put` (`w`, `a`): sphere and access lists, path limits, app permissions and prompts, System Integrity and other
processes' exclusive locks; the store at close checks access, labels and locks again. A process holds at most 8
open files. Those kept in memory are at most 32 MiB each and 48 MiB for everyone; those held, or written in parts, take
none and may be longer. Files a process leaves open are dropped when it ends. The code is `aush/src/files.rs` (host-tested) with the glue in `serve` in `calls.rs`.

Labels follow the data. Each process has a read level, the highest label of what it has read, and it may
not store into a file of a lower level for the rest of its life. Where `dup`, `move` and `unpack` checked one
call, this holds across a whole program, whichever way it reads and writes (since 2026-12-26; only open files counted
before, one thread at a time):
- **Reading:** an open file, a mapped one, or the calls `read`, `sum` and `tag`.
- **Writing:** a file opened for writing (asked again when it is closed), `msync`, a shared mapping, the calls `put`, `add`
  and `tag`, or the app's own log (`applog`).
- A program that has a file mapped to write to it is not given anything of a higher level until it ends, as what it
  writes there shows at once.
- What a person types in the Terminal with `put`, `add` or `tag` does not count as what the shell has read, and each
  command of the shell counts by itself: what it showed is on the screen and no longer in its hands.
- What `backup restore` brings back keeps the level it had in the backup, or has now if that is higher, wherever it is put.
  A file or folder gets back the label it had, and one that had its level from a folder above it gets a label of its own
  if the new place has a lower one. (Backups from before 2026-12-26 hold no labels; the levels of now count.) Nobody gets
  back or sees in `backup show` what is above their clearance.
- A folder that is copied, or moved to another disk, is checked file by file: one with a label that the new place would
  not keep stops it.

What one program hands to another (arguments, messages, the clipboard, shared memory) or sends over the network is not
followed.

`pack`, `unpack` and `sum` now run in the Aura Shell program in ring 3 (`userland/src/bin/aush.rs`), streamed in
chunks with `miniz_oxide` and `sha2`. The kernel is built without them (`aush` feature `formats` off), so a
crafted archive reaches only the shell process. Programs other than the shell get "runs in the Aura Shell
program" for those three calls.

`read` works in the program too (since 2026-12-26): it shows up to 1 MiB of text or 50,000 lines and
says how much of the file that is (`Shown` in `aush/src/view.rs`). An answer of the kernel is at most 64 KiB, and a longer
file used to end there without a word. The call `read` answers other programs with up to 60 KiB and the same note.

### Listings as data (ABI 1.12)

`look`, `info` and `tree` were laid out as text inside the kernel. ABI 1.12 adds two requests that answer with
data instead, and the shell program does the layout:

| Request | Arguments | Answer |
|---|---|---|
| `CALL_LIST` (0xF8) | path | `ok <n>`, a newline, then one record per entry: kind (`d`, `a`, `f`), sphere, owner, size, name, tab-separated |
| `CALL_STAT` (0xF9) | path | `ok`, a newline, then `key<TAB>value` lines: kind, sphere, owner, uid, size, blocks, extents, inode, modified, tags, and `allowed<TAB>name<TAB>r\|rw` per extra grant |

A listing is checked as `look` and a stat as `info`: access lists, mandatory labels (a folder above the caller's
clearance answers `Acces` with the reason), path limits, and app permissions and prompts. The record format is
`aush/src/view.rs`, which both the kernel and the shell program build, together with the layout code, so the two
ends cannot drift apart; it has its own host tests. `tree` now walks in the shell program, one listing per folder,
depth first, up to 200 rows and 32 levels; a folder it may not list is shown as a leaf. `syscalls` is printed from
the ABI table the shell program carries. The kernel's `Session::call` answers these four calls from other
programs with "is done by the Aura Shell program; programs use CALL_LIST and CALL_STAT". A listing answer is
limited by the caller's reply buffer (the shell's holds 64 KiB, about a thousand entries); records cut off at the
end are dropped whole.

## WireGuard VPN

`netd` runs one WireGuard tunnel to one peer (`wgproto` crate: Noise_IKpsk2 with X25519, ChaCha20-Poly1305 and
BLAKE2s; host tests run it against boringtun). Either side may start a handshake, and cookie replies of a peer under
load are used. The tunnel has a smoltcp interface and sockets of its own inside `netd`; its datagrams go over a UDP
socket on the network. The configuration is a wg-quick style file, `/Library/VPN/wg0.conf`, in a private folder of
the admin's (other users get "access denied by sphere"):

```
[Interface]
PrivateKey = <base64>
Address = 10.9.0.2/24, fd09::2/64
DNS = 10.9.0.1               # optional: names are looked up there while the tunnel is up
MTU = 1400                   # optional: 1280 to 1420
ListenPort = 51820           # optional: the peer can reach this machine first; opens the port in the firewall
[Peer]
PublicKey = <base64>
Endpoint = vpn.example.com:51820
AllowedIPs = 10.9.0.0/24, 198.51.100.0/24, fd09::/64
PresharedKey = <base64>      # optional
PersistentKeepalive = 25     # optional
```

Keys the file does not support (a second `[Peer]`, `Table`, `PostUp` and the like) are refused, so nothing is silently
ignored. Errors name the line and the key, never a value. A shell line that carries `PrivateKey` or `PresharedKey`
is traced as `[arguments hidden]`, like a PIN. While it is typed, the Terminal shows dots for it (`aush::secret_at` says from where on).

| Command | Effect |
|---|---|
| `net vpn` or `net vpn status` | Addresses, peer, session age, packets sent, received and refused, handshakes, the networks behind the tunnel and its resolvers |
| `net vpn up` | (admin) reads the file, brings the tunnel up and starts the handshake |
| `net vpn down` | (admin) ends the tunnel |
| `net vpn auto on` or `off` | (admin) whether the tunnel that is up now comes up at every start |
| `net vpn ping <address>` | An ICMP echo through the tunnel, IPv4 or IPv6 |

What goes through the tunnel (`wgproto::through`): every connection of a program, `net ping`, name look-ups and the
stack's own clients, when `AllowedIPs` has the destination. The longest prefix wins between those networks and the
private networks the machine is on itself, so with `0.0.0.0/0` the printer beside it is still reached directly;
link-local and multicast addresses never go into the tunnel. An allowed destination of a family the tunnel has no
address for is refused, not sent past it. While the tunnel is up and the file has `DNS`, only those servers are asked
(the resolver the admin names with `net dns server` wins). Programs that listen, and `net serve`, are reached through
the tunnel too. Connections already open past the tunnel to networks it carries end when it comes up, and connections
through it end when it goes down. There is no switch that keeps traffic off the network while the tunnel is down.

The kernel's firewall judges the packets inside the tunnel as well as the datagrams that carry them: `netd` hands
each one over (`SLOT_TUN_IN`, `SLOT_TUN_OUT` in `abi/netipc.rs`) and sends or takes only what comes back. Rules,
policies and connection tracking are the same as for the network.

The kernel keeps the configuration while the tunnel is up and gives it to each new `netd` before anything else, so a
restart of `netd` sends nothing past the tunnel. `net vpn auto on` stores a copy in `/etc/aura/vpn`, a private system
file: the admin's own is sealed until the admin signs in. A peer given by name is looked up at the network's own
resolvers, and again when a handshake is given up.

Packets leave the tunnel only to `AllowedIPs` and enter it only from there. Datagrams from anywhere but the endpoint
are refused. Sessions are renewed after 2 minutes and expire after 3; a handshake is retried every 5 s for 90 s, and
started anew when the peer has been silent for 15 s after a packet. The QEMU `vpn` test runs `tools/wgpeer`
(boringtun, with smoltcp for the services inside the tunnel) on the host. Not supported: several peers, roaming (a
peer whose address changes without a name), routing between interfaces, proxies and network namespaces.

## Firewall and DNS cache

Frames from the network card pass an IPv4 filter before they reach the stack, and frames `netd` sends pass it
before they reach the card (`netproto::filter`, tested on the host, used from `drivers/stack.rs` on both sides of
`netd`). Only the admin can change it; other users get "only the admin can change the firewall" (`status` and
`conns` are open to everyone).

| Command | Effect |
|---|---|
| `net firewall` or `net firewall status` | Policies, listening services, rules in order, tracked connections, frames passed and dropped each way |
| `net firewall conns` | The tracked connections (40 at most shown): protocol, ports, direction, stage, frames, time left |
| `net firewall allow\|deny [in\|out] tcp\|udp\|icmp\|any [port] [from\|to address[/len]]` | Adds a rule in front of the others, replacing one with the same match (32 at most) |
| `net firewall policy in\|out allow\|deny` | What happens to frames no rule and no tracked connection decides (default: in deny, out allow) |
| `net firewall reset` | Removes every rule and returns the policies to their defaults |

A frame is judged in this order. ARP, IPv6 neighbour discovery and multicast listener messages, and frames that
are neither IPv4 nor IPv6 pass. IPv6 frames are judged like IPv4 ones (extension headers skipped, ICMPv6 echo
and errors handled like ICMP's; `::/0` is every IPv6 address and no IPv4 one). Then the rules of the frame's direction (a rule
is inbound unless it says `out`): the first that matches decides. A rule with a port matches that destination port
(the first fragment carries it); a rule without a port does not cover TCP or UDP frames of a tracked connection,
so `deny tcp` stops new connections from outside without cutting the replies to the system's own; ICMP rules cover
every ICMP frame. With no rule matching, frames of a tracked connection pass, and so do ICMP errors about one and
later fragments from a host with one. Then inbound frames to a port a service of the system listens on (the HTTP
server, `net serve`, and programs' listening sockets, ABI 1.17) pass, and the policy decides the rest. `from` (inbound) and `to` (outbound) limit a rule to
frames from or to one network (a bare address is /32). Dropped frames are counted and reported as
`[deny] firewall: dropped ...` (inbound) or `blocked ...` (outbound) in the kernel log, one line a second at most,
with the number since the last line.

Connections are tracked from their first frame that passes: any outbound frame but an RST (so connections open
before a restart are picked up), an inbound TCP SYN, UDP datagram or ICMP echo request. A DHCP request to the
broadcast address is answered by whoever replies. Entries end after a time without frames: TCP 30 s until
answered, then 30 minutes, 10 s after a FIN or RST; UDP 60 s, 180 s once answered; ICMP echo 30 s. At most 2048
are kept; the one nearest its end makes room. Tracking is forgotten across a sleep; rules and policies are kept.

Test builds add `net junk <count> [raw]` (admin): damaged frames queued as if received, through the firewall or
(`raw`) straight to netd, for the malformed-frame check in the QEMU `firewall` suite.

Every change is saved to `/System/Library/firewall.conf` (the two policies, then one rule a line in the words
above, oldest first) and loaded when the network starts (`firewall: N rule(s) loaded`). A file without policy
lines gets the defaults.

`net dns <name>` answers from a cache in `netd` when it can. netd asks the DHCP server's resolver itself over UDP
(`netproto::dns`: a random message id, two tries of 2.5 s, CNAME chains and name compression followed, every read
bounds-checked) and keeps a found address for its records' TTL (the smallest along the chain, at most a day; a TTL of 0
is used once and not kept). A name that does not exist is kept for the negative TTL from the zone's SOA (RFC 2308, at
most an hour), or 10 seconds when the server sends none. 32 names at most (the oldest goes). `net dns cache` lists the entries with their age and
`net dns flush` empties it. AAAA records are asked for and cached apart from A records; `net dns <name>` shows
both. `net dns server <address>[:port]` (admin; `[address]:port` for IPv6) names the resolver in place of DHCP's
those IPv6 routers advertise (RFC 8106) and those a DHCPv6 server names until restart; `auto` goes
back.

Two more resolver rules (since 2026-12-22):
- **Cut answers.** An answer with the TC bit set is asked again over TCP, on the same server and port: a 2-byte
  length, then the message (RFC 7766). netd logs `dns: the answer for NAME was cut over UDP; asked again over
  TCP`. Every try, over UDP and TCP, shares one budget of 5 s.
- **Stale answers.** A found name stays in the cache for a day after its TTL ends, but is used only when no server
  answers. It is then kept for 30 s more, so the next lookups do not wait again, and netd logs
  `dns: no answer for NAME; using its answer that expired N s ago (RFC 8767)`. Using a stale answer does not
  lengthen its day. Missing names are never used stale.

### DHCPv6

netd asks for what the routers' advertisements say a DHCPv6 server gives out: an address and DNS servers (M flag), or DNS
servers only (O flag). It goes on doing so until the link changes.

- The client names itself by the adapter's MAC (DUID-LL), asks from its link-local address, and backs off to an hour
  on a link where nobody answers.
- The address is used after the check that no other machine has it. If one does, the server is told (Decline) and
  another is asked for 10 s later. Its network is /64 if a router said that prefix is on the link, else /128, so
  neighbours are reached through the router.
- When init stops netd (power off, restart, `services stop netd`), and before a Wi-Fi network is left on request, netd
  gives the address back: it stops using it and sends one Release. It does not wait for the answer. After a crash or a
  power cut the server's lifetime ends the lease.
- The interface holds eight addresses. With a DHCPv6 address and two SLAAC networks, the oldest temporary address goes.
- New connections prefer a temporary SLAAC address where there is one.
- Anyone on the link can answer, as with DHCPv4 and router advertisements. A server cannot have the client ask again
  sooner than every 10 s, and link-local, group and IPv4-like addresses are not taken.

### Interface configuration and diagnostics

`net` shows eth0: link, MAC, IPv4 address and where it came from, router, resolver, IPv6, HTTP server, packet
counts and netd.

- `net static <a.b.c.d/len> [router a.b.c.d] [dns a.b.c.d]` (admin) sets a static IPv4 address in place of
  DHCP's lease.
  - The prefix length must be 1 to 30, and the router must be on the address's own network and not the address
    itself.
  - netd removes its DHCP client and logs `ifconfig: eth0 static ...`.
  - The configuration is saved to `/System/Library/network.conf` and applied when the network starts
    (`net: eth0 static ... (from /System/Library/network.conf)`). It is applied again if netd is restarted.
- `net dhcp` (admin) starts the DHCP client again and saves `dhcp`.
- `net diag` checks each layer in turn and names the first that fails:
  - the link;
  - netd;
  - an address;
  - the router (three pings);
  - the resolver. A lookup of `aurora-diag.invalid` counts as working if any answer comes back, "not found"
    included, since `.invalid` names never exist (RFC 6761).

  It also prints the firewall policy and counts, and the packet counts.

Two diagnostics help with the link itself:
- `net udp <host> <port> fill:N` sends a datagram of N pattern bytes (up to 8000) to try IPv4 fragments: netd
  fragments and reassembles datagrams up to 8 KiB.
- `net get` prints the body's SHA-256, to compare a download with the server's copy. It allows 10 s to connect
  and 10 s for the answer.

Test builds add `net impair <percent>` (admin), which drops that share of frames each way, spread evenly. TCP in
netd uses Reno congestion control.

The QEMU `firewall` suite checks all of this:
- `net diag` names the router step while a saved rule blocks ICMP, and passes once the rule is gone;
- bad static addresses are refused, and non-admins are refused;
- a static address works and is kept across a restart, and `net dhcp` gets the lease back.

## When the kernel stops

A fault in the kernel, a failed check or a damaged heap ends in a panic. From there on the kernel's data may be half
changed, so nothing goes on to write files from it. What happens then (`kernel/src/stop.rs`):

1. The panicking processor halts the others (`smp::stop_others`) and writes the reason and the context to COM1.
2. It writes a report into memory: the reason, the version, the return addresses on its stack as offsets into the
   kernel image, and the end of the kernel log (about 15 KiB in all). Three copies stand at fixed places (48, 192 and
   768 MiB) that the kernel takes from the firmware at each start. A checksum tells a whole record from whatever else
   memory holds.
3. The screen says that the computer had to stop, in the system's language, with the reason below for whoever takes a
   picture. The words are drawn in advance, when all is well, because a panic cannot allocate.
4. After 30 seconds the computer starts again: through the reset register the ACPI tables name, the chipset's (port
   CF9), the keyboard controller, or a fault no table handles, whichever works first. Restarts that a person asks for
   go the same way.

If the report itself goes wrong, the next step is taken, so a damaged log or stack does not keep the screen or the
restart from happening. After the third stop in a row, each less than ten minutes after its start, the computer stays
stopped and the screen says to hold the power button.

The next start logs that the last run ended this way (`[warn] stop: ...`), writes the report to
`/var/log/crash/NNNN-kernel.txt` once the root volume is mounted, and tells the first person who signs in. The copies
in memory are wiped as soon as they are read. `python3 scripts/symbolize.py <report>` names the functions of the
stack, from the `aurora.efi` and `aurora.pdb` of the same build.

An update that stops its kernel is undone by this: a new version starts once as a trial, and the restart finds no
proof of its health, so the selector goes back to the version before ([Boot recovery](BOOT-RECOVERY.md)).

Limits:

- The report survives only if the firmware leaves memory as it is over a restart. QEMU does. Most PCs are expected to,
  but none has been tried, and one that loses it also cannot count how often it stopped in a row.
- With a virtio GPU nothing can be shown: only its driver, a program, can send it a picture. The computer starts again
  after 5 seconds there.
- A processor that hangs without a fault is reported by the watchdog but does not restart the computer.
- Every account can read the report, like the kernel log whose end it holds.

## Crash reports

When the kernel stops a program for a fault (page fault, protection fault, invalid instruction, divide error or a
failed control-flow check) it writes a report to `/var/log/crash/NNNN-program-pid.txt` (the
numbers run in order and the newest 24 files, reports and core files, are kept) and logs
`[warn] crash: NAME (pid N) stopped by a fault; report in PATH`. A report holds:

- the program, pid and account, the kind of fault and the address it touched (and whether it was a guard page);
- the instruction pointer, and when it lies in the program's code, its **program offset**: the address minus the
  load bias, which is the address the ELF file itself uses. `addr2line -e <unstripped build> <offset>` finds the
  source line even though every run loads the program at a random address;
- the user stack pointer and flags at the fault, the 15 general registers (copied by stubs in front of the page, protection, invalid-opcode and divide fault handlers when the fault came from ring 3), the program's code range and load bias, run and CPU time;
- the 32 stack words from the stack pointer, each marked when it points into the program's code;
- up to 24 *likely return addresses*: the words of the next 16 KiB of stack that point into the program's code.
  Programs are built without frame pointers, so this is a scan, not an exact unwind: an old return address
  left in a stack slot also shows up.

Beside the report goes a **core file**, `NNNN-program-pid.core`, and the report names it. It is an ELF `ET_CORE`
file in the Linux x86-64 layout, written by the `coredump` crate (host tests check it with `readelf`):

- an `NT_PRSTATUS` note with the registers in `user_regs_struct` order and the signal Linux would have sent
  (SIGSEGV, SIGILL for invalid opcodes and failed control-flow checks, SIGFPE for divide errors);
- an `NT_PRPSINFO` note with the name, pid and parent;
- one `PT_LOAD` segment per run of present user pages with the same permissions.

Both files hold what the program had in memory, so they are private to the account it ran as and encrypted with its
key; administrators can read those of system services. If the account has signed out meanwhile, its key is gone: the
report then ends before the registers, and there is no core file. Until 2026-12-25 every account could read all of
them. Files from before then are made readable for administrators only at the first start.

It holds at most 1024 pages (4 MiB): the program's code and the stack from 64 KiB below the stack pointer to 1 MiB
above it come first, then other pages in address order. Swapped-out pages are left out, and so is device memory
(uncached or outside RAM), because reading it could disturb the device. `gdb <unstripped program> <core>` gives
the backtrace. Because addresses are randomised, tell gdb the load bias from the report
(`add-symbol-file` with `-o <bias>`). **System-call tracing** (ABI 1.14, `trace`): a process may trace another of the same user (the admin: any
user process; initd, drivers and system servers never). Every call the traced process's threads make is recorded in a
kernel ring of 256 records (thread, call number, first three arguments, result, uptime). A call that blocks or ends
the thread is recorded as `blocked`, because its result comes later. When the ring is full the oldest records go,
and the next read starts with a count of the lost ones. The tracer reads records with `TRACE_READ`; once the traced
process has ended and its last record is read, the call answers `Srch`. A trace ends with its tracer, and at most 4
run at once. Untraced calls pay one atomic load. The `trace` program prints the records the way `strace` does:
`trace <pid>`, `trace run <program> [args]`. There is no debugger yet (breakpoints, single-step, reading another
process's memory). With `TEST_SERIAL` the
report is also written to the serial port as `crash| ` lines.

## System-call reference and conformance

[System calls](SYSCALLS.md) is generated from `abi/syscall.rs` (`cargo run -p aurora-abidoc > docs/SYSCALLS.md`);
`cargo test -p aurora-abidoc` fails when it is out of date, when a `SYS_` constant is missing from the table or
the other way round, or when names, descriptions or driver markings are inconsistent. The `abiconf` program checks
a running kernel against the table it was built with: `abi_query` must report every call with the same version and
filter group, every other number below 0x100 must be refused (`abi_query` answers `NoSys`, the call itself the
historic `u64::MAX`), and documented errors must come back (`getrandom` of 0 bytes and into an unmapped page,
`kill` of a missing process and with an unknown signal, `msg_send` of 0 and too many bytes, `handle_close` of an
unused handle, `setuid` with an unknown mode and to an id the caller does not hold, a driver call from a process without a device).
