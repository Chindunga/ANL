# Kernel invariants: locks, interrupts, memory

Roadmap Phase 1 / Sprint 2, "memory-management and SMP audit". This page
records the rules the kernel relies on but the compiler does not check. Each
rule names how it was verified. A change that breaks one of these rules is an
S1 bug (see [RISKS.md](RISKS.md)).

Audit started 2026-12-16. It covers `proc.rs` (since split into
`proc/`), `smp.rs`, `paging.rs`,
`heap.rs`, `udrv.rs`, `uirq.rs`, `arch/idt.rs` and `arch/pic.rs`. Not yet
audited: `chan.rs`, `video.rs`, the service ports, and the remaining internals
of `shm.rs` and `swap.rs` beyond the Phase 2 changes below.

## 1. Locks

The kernel has about 80 `spin::Mutex` statics. None of them is re-entrant, and none
disables interrupts by itself.

### Lock order

Take locks only in this order (left before right). A lock not listed is a
leaf: hold no other lock while it is held, except for the few pairs below.

```
LIST (udrv), PORT (pwrport), IO (ublk), layer STATE (video)   kernel task only
  └─ SCHED (proc)
       ├─ GRANTS (udrv)
       ├─ FRAMES / POOL / RAM (paging)
       ├─ swap STATE
       └─ heap INNER, SLABS          (any allocation)
PICS (pic) – leaf, interrupts off
```

- **SCHED → GRANTS.** The syscall gate checks grants with SCHED held
  (`udrv::granted`). Code that holds `GRANTS` must not call into `proc`.
  Verified by reading `udrv.rs`: every `GRANTS.lock()` is a short closure
  with no `proc::` call.
- **LIST → SCHED.** `Drivers::stop`, `watch` (via `revive`) and `report`
  call `proc::alive`, `proc::end` and `proc::wake_latency` with `LIST` held.
  This is safe only because `LIST` is used solely by the kernel task and never
  under SCHED. Verified: all 12 `LIST.lock()` sites are kernel-task paths, and
  `is_driver` is called only from the kernel task (`passes.rs`).
  **Do not take `LIST` from the syscall gate or an interrupt.**
- **pwrport PORT → SCHED.** Power decisions call `proc` with the port held.
  Only the kernel task takes it; the syscall gate's side is `SHARED`, a leaf.
  (The `PORT`s of `soundport` and `gpuport` are leaves like any other. System calls take it with SCHED held, so everybody takes it with
  interrupts off, through `with`; whoever has to be woken is returned and woken after it.)
- **ublk IO → SCHED.** A gate, not a data lock: one disk request at a time,
  held while the driver works. It is only ever tried, so nobody spins on it.
- **video layer STATE → SCHED.** Held while the window's pixels are copied out
  of `desktopd`. Only the kernel task's frame path takes it.
- **Every other lock is a leaf, and SCHED is never waited for under one.**
  Copy what is needed, let go, call `proc`, take the lock again, and check
  that the same process is still there (pid and takeover count) before storing
  a result. Fixed 2026-12-24: `speechport`, `printport`, `acpisvc`, the
  service-log relay, drop grants (`surface.rs`), the parked-session list
  and the interrupt-storm list (`udrv.rs`) called `proc` with their own lock
  held.
- **Checked at run time** in test images since 2026-12-24: the locks above are
  made with `klock::outer`, SCHED with `klock::sched`, all others with
  `Mutex::new`. Waiting for SCHED with a leaf held logs `lockcheck:` with both
  places, once per pair, and `cpu` counts it ("scheduler lock taken under a
  leaf lock N"). Every QEMU suite in `qemu-test.py` fails on such a line. The
  check sees only paths a test runs.
- **Circles are found without the deadlock** in test images since 2026-12-26:
  each pair of locks of which the second was waited for while the first was
  held is remembered. When a new pair closes a circle, of two locks or more,
  `lockcheck: circle:` names the places. Both orders need only have been taken
  at some time, not at the same moment.
- **Checked in the source** by `scripts/lock-check.py` (CI, "Host tests"): it
  lists every call to a function that takes SCHED made while a leaf's guard
  lives and, since 2026-12-26, every other lock waited for there that is not
  one of the pairs below, and every circle. It reads text, so it does not
  follow method calls or function pointers; the two checks cover each other's
  gaps.

#### Locks that may be waited for under a leaf

None of them leads back to where it began. The list is `UNDER` in
`lock-check.py`; add to both, with the reason.

| Held | Then | Why |
|---|---|---|
| GRANTS (udrv) | CFG (pci) | A driver writes a register of its device only while it has its grant. Without that it could turn bus mastering on again right after `ended` turned it off |
| AIO_INFLIGHT (proc) | AIO | A request moves back to the queue, and `call_cancel` must find it in one of the two |
| OBJECTS (shm) | PENDING | A file's pages move between the two lists |
| STATE (runtime_pm) | CFG (pci), TABLE (devlife) | A device's power state, and what is known of it |
| LOG | LOG_AT | The lines and their times, line for line |
| HELD, COMPOSER (keyboard) | COMPOSER, PENDING | A report's keys are composed one by one |
| SVC (acpisvc) | SEEN (acpi_events) | An event is noted while what `acpid` said is taken over |

CFG is the innermost of all: nothing is called under it.

**Fixed 2026-12-26:**

- `aio_outstanding` counted three lists in one expression, so it kept AIO
  locked while it waited for AIO_INFLIGHT. `untake` takes them the other way
  round. A program that made an asynchronous call at the moment the main loop
  put another one back could stop the whole machine. A guard made inside an
  expression lives to the end of the statement: count into a variable first.
- `retry_blocks` waited for the IOMMU with its list locked, and
  `release_quarantine` with the quarantine locked. `police_irqs` wrote to devices
  and to the log with the storm list locked. `pm_call` looked at GRANTS under
  PM. None of these had a circle, and each could have got one with the next
  change.
- **Everything → heap.** Any code may allocate with any lock held. So the
  heap code must take no other lock and never call out. Verified: `heap.rs`
  calls nothing outside itself.

### Interrupt context

An interrupt handler may take a lock only with `try_lock`, or a lock that
everyone else takes with interrupts off.

| Handler | Locks | Rule kept by |
|---|---|---|
| keyboard, mouse, PIC lines | `PICS` (eoi), `SCHED.try_lock` (nudge) | `set_mask` callers use `without_interrupts`; `nudge` parks the wake-up when SCHED is busy |
| MSI vectors (`uirq::vector`) | atomics, `SCHED.try_lock` | — |
| flush IPI | none | — |
| reschedule IPI | `SCHED.try_lock` | — |
| timer tick | SCHED (with interrupts off, in the switch path) | the kernel task never holds SCHED with interrupts on |
| page fault from ring 3 | SCHED, paging, heap | ring-3 code holds no kernel lock |
| page fault from ring 0 | none (`NotMine` → panic) | the kernel never touches user virtual addresses (see §2) |

The tick may stop the kernel task anywhere, also inside the heap's or the frame pool's lock. What runs in it must
therefore not allocate, free, or touch a program's memory (which may need a frame): it would wait for that lock
for ever, with interrupts off, and the machine hangs. `switch` keeps the rule with `kernel_at_work`.

**Violation found and fixed (2026-12-24):** two places broke it. `pi_boost` collected the waiters of
priority-inheritance locks in a `Vec`, and `wake_waiters` wrote a child's exit status to its parent's memory. CI
hung in `pitest` that way. `pi_boost` now uses no heap, and child waits are left to the next pass when the kernel
task was stopped at work. Test images count heap use in such a tick (`heap::watch`); `cpu` shows it, and the
process and main suites fail when it is not 0.

### Lending CPU 0

`doze()` lets user programs run on CPU 0 while the kernel task waits. A
program on CPU 0 may then take any lock, with interrupts off, in its system
calls. So **the kernel task must hold no spin lock when it calls `doze()` or
`lend()`**, or CPU 0 deadlocks: the program spins and the kernel task cannot
run to release the lock. Verified 2026-12-16 by a scan of every `doze`/`lend`
call site for live guard bindings: none found. Since 2026-12-16 test images
(`test-serial`) also check it at run time: `klock::Mutex` counts the spin
locks each CPU holds, and `doze`/`lend` log `lockcheck:` and count a
violation if CPU 0 holds any. `cpu` shows the count ("CPU 0 lent with a spin
lock held N"); the main QEMU run fails if N ≠ 0. Production builds use
`spin::Mutex` directly, with no count.

**Violation found and fixed (2026-12-16):** `pwrport` started `powerd`, at
boot and on restart, inside `Port::start` while its caller held the `PORT`
lock. The start loop dozes until `powerd` names its control block. The
earlier scan missed this because the guard was bound in the caller. The wait
now runs in `launch()` with no lock held. `adopt()` takes the lock only to
record the new process.

## 2. User memory

- The kernel never dereferences a user virtual address. All access goes
  through a few methods of `Space` (`paging.rs`): `read`, `read_all`,
  `read_vec`, `write`, `write_all`, `word` (a futex word, as an atomic),
  `mailbox` and `load` (the ELF loader). They translate page by page through
  the process's page tables and copy to or from the frame (identity mapped). A
  missing page makes the call fail with `Fault`; it never page-faults in ring
  0. Since 2026-12-24 `translate` and `translate_w` are private to `paging.rs`,
  so no other file can turn a user address into a kernel pointer.
- What is read is a **copy**, and checks are made on the copy: another thread
  may change the original at any time. Only `word` gives a reference, to an
  `AtomicU32`.
- `Space::user_buffer` fills untouched mmap pages and brings swapped pages
  back before a call uses a buffer. It needs SCHED held. Every caller is in the
  syscall gate.
- `user_buffer` looks up swapped pages from the list of them, so its cost is
  bounded by what the process has swapped out and not by the length a program
  names (before 2026-12-24 a huge length was walked page by page with SCHED
  held).

- **Invariant U-1:** the kernel writes to user memory only where the program
  itself may write. Every write goes through `user_buffer(.., true)` and then
  `translate_w`, which needs the writable bit at every level; `translate`
  checks only that the page is present and the program's. The one exception is
  the ELF loader's `load`, which fills a new space before it first runs.
- **Fixed 2026-12-24 (futexes):** `FUTEX_LOCK_PI` and `FUTEX_UNLOCK_PI` used
  `translate` and then wrote the lock word. A program could so change its
  read-only pages, the clock page every process shares, and a shared object it
  had mapped read-only or copy-on-write. `futex_word` now does both steps.
- **Fixed 2026-12-24 (`mprotect`):** a `MAP_SHARED` file mapping opened for
  reading could be made writable with `mprotect`, and then written: the pages
  are the page cache every process sees. Such a region is now marked
  (`Vma.readonly`) and `mprotect` answers `Acces`.
- Sweep of 2026-12-24: every other system call that writes a result already
  used the writable check. The driver mailboxes, whose pages must also be the
  driver's own DMA memory, now use `translate_w` too. Verified by `uaccess`
  (every such call given a read-only page) and `filemap`, in the `uaccess`
  and process suites; both failed on the old kernel.

### One processor on a kernel stack

A task's kernel stack is in use from the moment its frame is saved until the
entry stub has left it, which is after SCHED was released. `LEAVING` holds, for
each processor, the task it has just switched from; the stub clears it (`WayOut`)
when `rsp` is on the next task's stack.

- `run` waits until no other processor is still on the stack of the task it
  picked. It waits with SCHED held, so **what follows a switch in an entry
  handler must not wait for a lock**, and above all not allocate: the processor
  that waits may have interrupted the holder. The two places that work there
  (system-call and IPC tracing) write into memory they already have.
- The collector frees a task only when no processor is on its stack.

Broken until 2026-12-25; see KERNEL.md, "Timers and wake-ups", for how it showed
and how it is tested.

### A page that is not there yet

A task that touches a page swapped out to disk, or that finds no free frame,
is put to sleep (`State::Paging`) and tries the same access again when the
kernel task has brought pages in, or at the latest at the tick it gave. The
page-fault handler does this with `int 0x81`, a gate only ring 0 may raise: it
saves a second frame on the task's own kernel stack, and the handler returns
through it. So **the fault handler must hold no lock when it calls
`page_wait`**. Signals do not cut this wait short, since it is no wait of the
program's own. Before 2026-12-24 the handler returned at once and the program
faulted in a loop until the page came (risk R-18).

### Unsafe code

Since 2026-12-24 every `unsafe` block in the kernel carries a `// SAFETY:`
comment that says why it is sound, and the kernel does not compile under
clippy without one (`#![deny(clippy::undocumented_unsafe_blocks)]`; CI, "Host
tests"). The review went through every block: 266 before, 113 after, because
shared helpers took over the repeated ones, so that each kind of raw access is
argued once:

| Helper | For | Contract |
|---|---|---|
| `arch::cpu` | time stamp counter, control and model-specific registers, port I/O | Ports come from constants, the firmware's tables or a driver's checked BARs. Writing a register is `unsafe` |
| `drivers::mmio` | device registers, driver mailboxes, IOMMU tables | Volatile; a value read is a copy. Mailboxes only under the grant lock (§4) |
| `paging::alloc_block`, `free_block` | page frames, huge pages, DMA buffers, IOMMU tables | The address leaves the one list that owned it before it is freed |
| `paging::read_frame`, `write_frame` | frames a program may also have mapped | Copies inside one frame, never a reference |
| `proc::Plain`, `peek_plain` | control blocks in a daemon's memory | Implemented only for `repr(C)` types of integers, floats and arrays |
| `Framebuffer::row`, `video::pixel_bytes` | pixels | Bounds checked |

Found and changed on the way: boot-time timing samples used a `static mut`
buffer (now on the stack), and shared-memory pages and network frames were
read through slices while a program or a driver could write them (now copies).

## 3. Address-space ownership

- **Invariant S-1:** a `Space` is read or written only with SCHED held. Since
  2026-12-24 the compiler checks this. Every process's `Space` lives in a table
  inside the scheduler's state (`Sched.spaces`), and a task holds a `SpaceId`:
  a slot number and a generation. `Task::sp` and `sp_mut` borrow the table, so
  a reference cannot outlive the SCHED guard, and two mutable references to one
  space cannot exist at once. Before, they made `&'static` references out of
  raw pointers (risk R-16).
- A process owns its space. Its threads hold the same `SpaceId` and are marked
  `thread`; sums over all tasks use `Task::own`, which skips them.
- A name is dead once its space is gone (the process was collected, or `exec`
  replaced the space): lookups give None, even after the slot is used again.
- A space leaves the table only by value (`Spaces::take`), in `collect` and
  `exec_into`, and is freed or put in DMA quarantine after SCHED is let go.
- **Fixed on the way:** the crash report of a thread read its process's space
  after SCHED was let go, and a thread could be started in a process that had
  been ended since it asked.
- **Invariant S-2:** a frame of the pool is in the set of one space at most
  (`Space.pages`, `kernel/src/frameset.rs`). The set is a list through the notes
  beside the frames, changed only through the space, so with SCHED held or by
  whoever took the space out of the table. Putting in a frame that is in a set,
  or that is not one of the pool, stops the kernel: such a frame would be given
  back twice.
- **Invariant S-3:** SCHED is held for no more than `paging::SLICE` pages of one
  request. Between two slices of one the task stays in `Grow` with what is left
  in `req`; its program's other threads may run and change the same range, so
  every slice checks it again.
- Physical memory reached through a translated address is still raw memory:
  the borrow covers the page tables and the books, not the bytes, which user
  threads on other CPUs may change at any time.

### Cancellable CPU parking for S3

The BSP's park request and the set of acknowledging application CPUs share a
single atomic word. An AP acknowledges only while on its idle stack with
interrupts disabled. A busy AP can return to idle on the parking IPI even
if its local timer has stopped. Only the exact online CPU mask can commit
the park; duplicate acknowledgements never count as another CPU.

Before commit, parked APs wait for a decision and can resume their original
idle contexts if the deadline expires. The kernel cancels the request,
resumes suspended drivers, and returns to Running without writing the ACPI
sleep controls or resetting any scheduler slot. After commit, APs halt until
INIT-SIPI (the existing S3 wake/refusal path). A reset-generation token prevents a delayed old AP from returning to its retired idle context even if it missed the committed state. The test-only `sleeppark`
point withholds commit and exercises the rollback; the subsequent five-CPU
W^X test requires global TLB acknowledgement from the resumed processors.

### Mapped-file cache ownership and durability

The VFS invalidates the entire mount subtree on physical removal, and again
before reusing a mount point. An orderly eject or encrypted-volume relock
refuses while an active or pending file-cache entry exists and propagates sync
failure instead of discarding the mount. Physical hotplug cannot necessarily
wait for mappings; it reports cached or unsynced mounts and cuts their entries
so no old pages can become the contents of a newly mounted volume.

The last dirty shared mapping transfers its frames to PENDING. Its entry
continues to count against the page-cache limit. Only the kernel task snapshots
the pending bytes, rechecks the writer's account and current access, writes the
file, and confirms the sync before releasing the entry. Transient storage
failures leave it available for retry after one second; access revocation or
file removal invalidates it rather than recreating a file. S3 preflight tries
pending writebacks before the disk barrier, and explicit msync reports a
failed sync. Orderly shutdown makes a final attempt and logs unresolved errors.
Explicit writeback mappings also hold a live VFS pathname-incarnation token.
Removal, rename and mount replacement invalidate it even if a later file has
the same name or reuses an inode. The syscall and the BSP both check the token,
and shared writebacks also check that the original cache entry was not cut.
Native AuraFS mappings retain the existing semantics. Foreign volumes remain
available for private file mappings, but shared and explicit-writeback modes
fail closed until alias-aware stable identities exist.

The cachewrite fault point exercises a deferred writeback failure through the
same recovery path. The SMP memory QEMU suite requires both the failed attempt
and a later successful sync.

## 4. TLB shootdown

Frames that leave a running address space wait in limbo until a shootdown
confirms every other CPU has flushed.

- `smp::shootdown` raises a generation number and sends the flush IPI. Each
  CPU records the generation it read *before* flushing. The caller waits until
  every online CPU's recorded generation is at least its own.
- **Fixed 2026-12-16:** the shootdown counted acknowledgements globally. A
  late answer to a shootdown that had timed out was counted for the next one.
  That one could then report success, and free limbo frames, before a CPU had
  flushed. That CPU could then use a stale translation into a reused frame.
  `cpu` now reports `TLB shootdowns N (M unanswered)`. The main QEMU run fails
  if M ≠ 0.
- **Fixed 2026-12-16 (shared memory):** `munmap` of a shared-object region
  of a multi-threaded process dropped the object reference at once. If that
  was the last reference to an unlinked object, its frames were freed before
  the shootdown, while another CPU could still write through its cached
  translation. The reference is now dropped in `flush_later`, after the
  shootdown, like private frames (`Space.later_shm`). If the shootdown is not
  answered, the reference is kept until the process ends, so the frames leak
  rather than being reused.
- **Fixed 2026-12-29 (heap pages, threads that were ended):** `mem_shrink` gave
  its frames back at once, also in a process with other threads. And a thread
  that was ended (`kill` of its number) while it ran on another CPU no longer
  counted, though it goes on until that CPU's next interrupt: `munmap`,
  `mprotect` and `exec` then thought the caller was alone. Either way a program
  could write to a frame that was free or somebody else's already. Now
  `mem_shrink` goes the way of `munmap`, and `threads_in` counts who may still
  use the space: threads that live, and those that are ended but still on a
  CPU. Test: `threadmem gone` in the `memory` suite; before, it stopped the
  kernel.
- **Invariant S-4:** a frame leaves a space without a shootdown only while
  `threads_in` of its process is 1 (the caller, which is not running or runs
  here), or once the whole process is dead and off every CPU.
- Callers: only the kernel task (`serve_memory_of`, `serve_swap`). Two
  shootdowns never overlap. The hardware acknowledgement generation scheme would stay correct if they did.
- **GPT hardening (2026-12-27):** an application CPU can reclaim pages during a
  shootdown while the kernel task has dropped SCHED. Each limbo slot now carries
  the retirement epoch assigned under SCHED; the kernel closes that epoch under
  SCHED before issuing the IPI. Acknowledgements release only slots retired in
  that or an older epoch. A timeout releases none; a later confirmed flush may
  release them. The limbo counter follows frame ownership rather than being reset
  after a flush. Host tests cover the epoch boundary and retry.
- Heap shrink now defers owned frames when a peer can still use the address
  space, then requests a shootdown. A peer marked Dead but still on a CPU counts
  as such a user for unmap, protect, page-out and heap shrink. The same predicate
  gates exec both at request and at commit; a queued thread creation also checks
  that its requesting task still owns the live request. The old CR3 cannot be
  discarded merely because a thread was marked dead.
- **GPT hardening (2026-12-27):** shared-space `mprotect` first intersects
  existing permissions with the requested permissions; it preserves existing
  same-mode rights but grants no new PTE permissions. It waits for a confirmed
  global flush before granting new rights, then flushes once more before the
  caller can observe success. This closes the cross-CPU W^X transition window.
  The kernel serializes pending requests for the same group during this protocol.
  A timeout returns `Again`: on the first flush the mapping stays at the
  entitlement intersection; on the second flush the new permissions are
  published but a CPU may retain a restrictive translation. Callers must retry
  and synchronize other threads before accessing code or data whose rights
  change. The SMP test exercises a worker writing and executing the same page
  through repeated W-to-X and X-to-W transitions.
  In test images `protectrevoke` and `protectpublish` simulate a withheld
  acknowledgement for a named caller after actual IPIs complete. The former
  must withhold new execute permission (a child faults if it tries to execute);
  both must return `Again` and permit a correctly synchronized retry. This tests
  failure policy, not the timing or failure of physical interrupt delivery.
- A failed disk or mapped-file page read invalidates only the slot/file mapping
  identified by the original request, not a replacement at the same virtual address.
- The `smp-memory` QEMU suite (five CPUs, overflow-check kernel) runs `memtest`,
  `shmtest`, `threadmem` and the existing synchronous reclaim stress suite.
  It checks heap-shrink shootdowns, the region limit, failed unmap state, object
  quotas and preservation of data under concurrent memory pressure. This does not
  prove correctness on physical CPUs or cover every possible interleaving.

### Region and shared-object bounds

Shared and huge mappings must still be unmapped/protected whole; the range check
prevents reference-count splits. Anonymous VMA splits are planned and bounded by
`MMAP_MAX_REGIONS` before page entries or shared references are changed. If a
split would exceed the limit, it returns NoMem without changing the old mapping.
Shared-object open validates the page count before entering the memory
reclaimer; unlinked objects with live mappings remain charged to the owner's
eight-object quota. These are exercised by the focused QEMU memory gate.

## 5. Driver memory after the driver ends

- **Invariant D-1:** a driver's DMA buffers (held in its `Space`) are not
  reused until (a) the IOMMU has confirmed the device is blocked or, without
  one before the device, bus mastering is off and was read back as off, and
  (b) 50 ms have passed for writes already posted. `proc::collect` parks the
  space in `DMA_QUARANTINE`. `release_quarantine` frees it on the kernel task.
  See [DMA-POSTURE.md](DMA-POSTURE.md). Added 2026-12-16; before that, the
  space was freed right after bus mastering was cleared.
- While (a) is not confirmed, the device is in `UNSURE`. No other driver starts
  for it (`settled`), and `retry_blocks` tries again. It goes through a copy of
  the list, and the list keeps an entry until its device is confirmed: whoever
  finds the list empty may free memory.
- **Fixed 2026-12-26:** a disk driver that hung is ended inside the disk request
  (`recover_blk`), which stopped its device but told nobody how that went.
  When `proc::collect` found the task, its grant was gone, so its memory was
  freed at once, without the wait and also when the IOMMU had not confirmed.
  The result is now kept for it (`ENDED_EARLY`).

## 6. Resources with an owner

Since 2026-12-24 kernel memory handed out by address, IOMMU domains and device
interrupts are values that give the resource back when they are dropped. An
early return cannot leak one, and nothing can give one back twice.

| Handle | Resource | Held by | When it may be dropped |
|---|---|---|---|
| `owned::Frame` | A 4 KiB frame | `Space` (pages, tables, root), a shared object, a limbo swap slot, the page-fault pool | No CPU maps it: after the shootdown (`Space.later`, `finish_limbo`), or when the whole space is gone |
| `owned::Block` | Contiguous bytes: a huge page, a DMA buffer, an IOMMU table | `Space` (`huge`, `dma`, `later_blocks`), `iommu::Tables` | As above. For DMA also D-1 (§5) |
| `iommu::Domain` | A domain id and its tables | The unit's list | Only in `block`, after the unit confirmed the invalidation. If the unit is lost, its domains are kept for good on purpose |
| `uirq::Irq` | An MSI or MSI-X vector, or an INTx line | The driver's `Grant` | When the grant ends; the device's messages are stopped first |
| `proc::SpaceId`, `swap::Slot`, `player::Playback` | An address space's name, a swapped page, a clip's process | See §3, `swap.rs`, `player.rs` | |

- `keep` gives a handle up on purpose. It is used for the kernel's own page
  tables, the clock page and the IOMMU's root and context tables.
- `free_frame` and `free_block` are called by the two `Drop`s only.
- **Fixed on the way:** if the IOMMU did not confirm a driver's *new* domain,
  nothing took that domain down later, and every later driver start on the
  device was refused. `launch` now tries again first (`retry_blocks`).
- **Fixed on the way:** if a limbo page could be neither swapped nor mapped
  again, its frame was lost.
- Not handles yet: references to shared objects (counted per region in
  `Space.vmas`), channel ends (by pid and handle number in `chan.rs`), and
  file locks. They are given back in one place each, when a process is
  collected.

## 7. Open items

| Item | Status |
|---|---|
| Debug-build lock-held counter to check §1 "lending CPU 0" at run time | Done in test images (`klock.rs`) |
| Audit `chan.rs`, `shm.rs`, `swap.rs`, `video.rs`, service ports | Done, see §8 |
| Concurrency stress test: many threads of one process mapping, unmapping and paging out on all CPUs | `threadmem`: 3 workers mapping, filling, checking and unmapping while the main thread pages out (memory suite) |
| Replace raw-pointer `Space` access (S-1) | Done 2026-12-24, see §3 (R-16) |

## 8. Object audit (2026-12-16)

| File | Result |
|---|---|
| `shm.rs` | One fix: a shared object's last reference was dropped before the TLB shootdown on `munmap` (§4). Names are scoped by uid; the admin may open any by name. Frames are zeroed when allocated. |
| `chan.rs` | Two fixes. (1) An endpoint sent through its own channel, or a ring of channels each carrying the next one's end, stayed open after its handles were closed. Nothing could read it again, and it counted against the system-wide limit of 256 channels, so one process could use up IPC for everyone. `collect_unreachable` now closes ends that no handle table can reach. It runs when a process ends and before a new channel is refused at the limit. Test: `chantest` makes 300 such channels. (2) `close_end` recursed once per channel queued in the next. A chain of 256 nested the same depth on the kernel stack. It now uses a work list. |
| `swap.rs` | No defect. Each cluster is sealed with a per-boot key and a random nonce; its id, never reused in a boot, is the associated data, so one cluster cannot stand in for another. Limbo frames are freed only by `flush_later` or when the space ends. |
| `video.rs` | No defect. Rectangles are clamped to both the canvas and the framebuffer; any magnifier factor ≥ 1 stays in bounds. |
| `ufs.rs` (fsd port) | One fix: while waiting for an answer the kernel task serves `fsd`'s sector transfers, and each transfer reset the stall timer. A parser looping on a crafted foreign volume could hold the kernel task forever. One request may now move at most 4× the partition plus 32 MiB, within 5 minutes; past that `fsd` is ended (and restarted on the next request). Lengths read from `fsd` are capped (`RESP_MAX`, `FILE_MAX`); transfers are checked against the partition and `IO_MAX`. |
| `udesk.rs` (desktop port) | No defect. Rectangles from `desktopd` are clamped to the picture and empty ones skipped before copying; presentation clamps again. Picture size is capped by `SCREEN_MAX_SIDE`. |
| `ublk.rs` (block port) | No defect. Requests are range-checked; waits have timeouts and notice a driver that ended. The `IO` lock is held while spinning on the driver, but nothing under it dozes. |
| `pwrport.rs` (powerd port) | One fix (§1: start without the lock). The control block is accepted only with the right magic and version. |
| `usnd.rs`, `uchr.rs`, `player.rs` | No defect. Ring positions from the drivers and `mediad` are taken modulo the ring size; a producer more than one ring ahead is resynchronised; driver log text is reduced to printable ASCII before it is cut, so a cut cannot split a character; Player pictures are capped (`PICTURE_MAX_SIDE`, `PICTURE_MAX_PIXELS`) before the copy; the sound does not go through the kernel. `soundport.rs`: a stream is an object of the kernel's making and of a fixed size; `soundd` may ask only for start and stop, and a request about the time before the card began anew is dropped. |

Per-user quota (added 2026-12-16): a channel counts against the user who made
it (for a socket connection, the connector). An account (uid ≥ 1000) may hold
at most `USER_CHANNELS` = 128, half the system-wide limit; the admin and the
system services are held only by that limit. The `chantest` quota regression now spawns four workers under one ordinary UID; they hold up to 128 channels together, the parent (whose own handle table is empty) cannot create another, and freeing a worker restores capacity. This exercises account-wide accounting rather than only the per-process handle limit. Runtime evidence is tracked in GPT-PARALLEL.md.

## 9. Crash records

Since 2026-12-16 a kernel panic prints, after the message and source location, one context line: the CPU and
how many are online, uptime, the kernel image address (KASLR moves it each boot), the task running on that CPU
(read with `try_lock`, so a panic under the scheduler lock reports "unknown" instead of hanging) and, in test
images, the spin locks held on that CPU. Example from the `hardening` suite:
`panic context: cpu 0 of 2, uptime 21590 ms, kernel image at 0x1c2ac000, running pid 0 (kernel), 0 spin lock(s) held`.
Since 2026-12-24 the other CPUs are halted, and since 2026-12-25 the report also holds the stack and the end of the
log, is kept over the restart, and the computer starts again by itself (KERNEL.md, "When the kernel stops").

What runs in a panic (`log.rs`, `stop.rs`, `stoprec.rs`, `arch::cpu::restart`):

- does not allocate, and takes a lock only with `try_lock`: the heap or the lock's owner may be what is broken;
- does not count on any step to succeed. The steps are numbered; a second panic goes on with the next one;
- writes only to the pages `stop::reserve` took, to the framebuffer, to COM1 and to the reset ports.

## 10. Watchdog

`watchdog.rs`, checked on every CPU 0 timer tick from the start of the kernel loop:

| Condition | Threshold | Report |
|---|---|---|
| Kernel task busy: no loop pass and no doze | 5 s | `[warn] watchdog: kernel task busy N ms without a pause in <phase>, at <rip> (image <base> + <offset>)` |
| Kernel loop waiting: no pass although it dozes | 30 s | `[warn] watchdog: kernel loop waiting N ms in <phase>` |
| Application CPU without a timer tick | 3 s | `[warn] watchdog: cpu C has had no timer tick for N ms` |

The report runs in the interrupt: no allocation, no locks, written straight to the UART. The end of a
kernel-task stall is logged (serial and the kernel log) at the next loop pass; the end of a CPU stall at
the next tick that sees it. The loop phase names one of 13 steps of the main loop. The image offset can be
looked up in the kernel ELF's symbol table. CPUs being parked for sleep are not checked.
The watchdog only reports: there is nothing above a stuck kernel task to restart it. Counts are shown by
the `cpu` command. Tested by `kselftest hang` and `kselftest wedge-cpu` (test images, hardening suite).

## 11. Interrupt storms

A ring-3 driver's device interrupts through one MSI or MSI-X vector, delivered to CPU 0 (`uirq.rs`). The
handler counts messages per vector per 10 ms tick. At 1000 it flags a storm, and the kernel loop
(`udrv::police_irqs`, driver-requests phase; what to do is decided in `irqstorm.rs`, which has host tests) stops the device's messages: it clears the MSI enable bit or
sets the MSI-X function mask, for 100 ms. Five storms within 10 s leave them off until the driver
restarts. Ring-3 drivers also wake on a timer, so a held device is served more slowly, not dropped. Legacy
INTx lines need none of this: the handler masks the line until a driver on it sleeps.
A resume from S3 sets the messages up again (`rearm_irqs`), which switches them on; a held device's are
switched off again right after, so a hold outlasts sleep (checked by the hardening suite).

## 12. Fault injection

`faultinj.rs`, test images only: production builds compile every check to `false`. Command:
`kselftest fault <point> <every> <count> [program]` fails every `every`-th call at a point, `count` times;
`fault off` stops all points and `fault status` shows the counts and the frames in use.

| Point | Fails | Error path exercised |
|---|---|---|
| `frame` | every fallible frame allocation (`paging::try_frame`, `frame_nowait`): program loading, page tables, mmap, shared memory, swap-in | `run` reports the allocation failure; mmap and shm return `NoMem` |
| `chan` | channel and pipe creation | `NoMem` to the caller |
| `spawn` | process creation | `run` reports the failure |
| `pagein` | a user page fault, as if the frame pool were empty (optionally for one program) | retry; after 2 s the program is ended as out of memory |
| `dmastop` | the confirmation that an ended driver's device was stopped | its memory stays in quarantine and no driver starts for the device; `retry_blocks` tries again |

Page-table frames the kernel needs for itself (`paging::frame`) are not injected: a failure there is a panic
by design. The `faults` QEMU suite (`ONLY=faults`) checks that each point fails cleanly. It also checks that
the machine works normally afterwards and that frame use returns to its value before the faults.

Driver-facing: `kselftest freeze <pid>` / `thaw <pid>` stop and continue any process. The faults suite
freezes the root disk's AHCI driver. The block layer (`ublk.rs`) gives up on a request after 10 s (30 s for
flush and trim), ends the driver and resends the request to its replacement. The watchdog reports the
stall meanwhile, because the kernel task waits for its disk by spinning.


## Driver-boundary and broker recovery (GPT Phase 3)

- Synthetic legacy device addresses are never valid PCI BDFs. The PCI accessors
  reject out-of-range device/function numbers as a second boundary, and legacy
  port drivers may allocate local mailbox memory without a fictitious IOMMU domain.
  PCI configuration ports cannot be exposed through a firmware I/O BAR.
- The PCI header belongs to the kernel apart from its command register. An MSI-X
  table and pending-bit array are validated and excluded from user mappings
  whether the selected interrupt is MSI-X, MSI, INTx or polled. A malformed
  aperture prevents user BAR mapping. Resume must not program a relocated
  MSI-X table in a BAR already mapped to the driver.
- Only page-aligned, page-sized memory BARs within the driver's bounded mapping
  aperture are exposed as they are. Rounding a sub-page BAR can grant registers
  owned by a different device, so one is mapped with its page only when that page
  holds nothing else: no BAR or enabled ROM of any other function, no MSI-X table
  of the device itself, no chipset registers (`driver_guard::small_bar`). Common
  devices need this: Intel's SATA (2 KiB) and EHCI (1 KiB) controllers, network
  cards with 256 bytes. Otherwise the BAR is refused with a warning.
- Startup readiness requires the driver's actual mailbox magic and ready bit (both
  mailboxes for USB), or the display owner. Known protocols have a 30 s watchdog
  during assignment. The existing restart policy still applies; synchronous USB
  storage restart uses the kernel's budget like other storage controllers.
- Storage and audio command waits, storage recovery, and legacy serial mode
  changes also use elapsed calibrated TSC time and a finite uncalibrated poll
  budget. End a timed-out task outside GRANTS, never by clearing its request slot
  while it can still execute. A replacement's acknowledgment is not the original
  task's acknowledgment.
- Check a mounted disk's table entry, port, block count, sector size and serial
  before posting I/O or accepting a resume. This is a fail-closed mismatch
  check, not authentication: a driver can lie, and serial-less identical media
  or concurrent table changes are not fully distinguished by this ABI.
- The driver-recovery QEMU gate injects a real audio-command timeout, holds a
  replacement through its startup deadline, checks legacy serial with VT-d
  enabled, and checks storage recovery and data preservation. Host predicates
  test BDF, BAR, MSI-X, disk identity and deadline bounds.

## IPC and process creation (GPT Phase 4)

- A capability-bearing receive reserves all table slots and its return vector
  before dequeuing or refunding the message. On allocation failure the message
  remains readable, with every endpoint intact. A failed user copy-out closes
  any newly installed handles rather than leaving hidden capabilities.
- Stream writes of zero bytes do not allocate or charge a payer record.
  Capability transfers and the last close of a potential capability cycle
  collect newly unreachable ends. A transfer wakes channel waiters so a
  sibling that waited on a now-moved handle can see BadF instead of hanging.
- A delayed spawn request carries the exact channel ID, endpoint side and
  handle slot that it requested. At commit time the still-held child receives
  that endpoint only if the handle still refers to it. The scheduler lock
  serializes the check, transfer, inherited policy and the transition to ready.
  A missing/cancelled requester cannot cause spawning with fallback unrestricted
  privileges. On a failed commit the held child is discarded. initd may still
  adopt a live, already-running port daemon without changing its scheduler state.
- Host tests check ticket identity; `chantest` exercises a full receiver table,
  retry with intact capabilities and moving a handle while a peer thread waits.
  The tests do not exhaust all possible scheduler interleavings.

### Daemon-published IPC buffers
Kernel brokers must use `proc::peek_at`/`poke_at` for daemon-published bases
plus offsets. These check both the base and complete span against the private
user address window before computing the effective address; individual pages
are then checked under the scheduler lock. The bulk `peek`, `poke` and
`transfer` helpers also reject an out-of-window whole span up front. This
does not make a malicious daemon trustworthy: protocol length, content,
sequence and authorization checks remain the broker's responsibility.
