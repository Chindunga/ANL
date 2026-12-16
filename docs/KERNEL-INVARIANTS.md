# Kernel invariants: locks, interrupts, memory

Roadmap Phase 1 / Sprint 2, "memory-management and SMP audit". This page
records the rules the kernel relies on but the compiler does not check. Each
rule names how it was verified. A change that breaks one of these rules is an
S1 bug (see [RISKS.md](RISKS.md)).

Audit started 2026-12-16. It covers `proc.rs`, `smp.rs`, `paging.rs`,
`heap.rs`, `udrv.rs`, `uirq.rs`, `arch/idt.rs` and `arch/pic.rs`. Not yet
audited: `chan.rs`, `shm.rs`, `swap.rs` internals, `video.rs`, the service
ports.

## 1. Locks

The kernel has 44 `spin::Mutex` statics. None of them is re-entrant, and none
disables interrupts by itself.

### Lock order

Take locks only in this order (left before right). A lock not listed is a
leaf: hold no other lock while it is held.

```
LIST (udrv, kernel task only)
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
  `is_driver` is called only from the main loop (`main.rs`).
  **Do not take `LIST` from the syscall gate or an interrupt.**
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

### Lending CPU 0

`doze()` lets user programs run on CPU 0 while the kernel task waits. A
program on CPU 0 may then take any lock, with interrupts off, in its system
calls. So **the kernel task must hold no spin lock when it calls `doze()` or
`lend()`**, or CPU 0 deadlocks: the program spins and the kernel task cannot
run to release the lock. Verified 2026-12-16 by a scan of every `doze`/`lend`
call site for live guard bindings: none found. This is a heuristic scan; a
debug assertion (a per-CPU count of held locks) would make it checked.

## 2. User memory

- The kernel never dereferences a user virtual address. `copy_in`,
  `copy_out` and `user_bytes` translate each address through the process's
  page tables and access the physical frame (identity mapped). A missing page
  makes the call fail with `Fault`; it never page-faults in ring 0.
- `Space::user_buffer` fills untouched mmap pages and brings swapped pages
  back before a call uses a buffer. It needs SCHED held. Every caller is in the
  syscall gate.
- Byte-at-a-time translation in `copy_in`/`copy_out` is correct but slow.
  Translating per page is a safe optimisation.

## 3. Address-space aliasing

`Task::sp()` and `sp_mut()` turn the task's `Space` (or a thread's shared
`Space` pointer) into `&'static` references through raw pointers.
`Space::user_buffer` casts `&self` to `&mut`. Rust's borrow checker therefore
does **not** protect a `Space`. The protection is:

- **Invariant S-1:** a `Space` is read or written only with SCHED held,
  except the kernel task's limbo and deferred-free paths, which run after a
  TLB shootdown and also take SCHED.

This pattern is undefined behaviour in Rust's model. Today it relies on the
compiler not reordering across the lock. Removing it means giving `Space` an
owning handle that is borrowed only from the SCHED guard. That is a refactor
of about 60 call sites, tracked as risk R-16.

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
- Callers: only the kernel task (`serve_memory_of`, `serve_swap`). Two
  shootdowns never overlap. The generation scheme would stay correct if they
  did.

## 5. Driver memory after the driver ends

- **Invariant D-1:** a driver's DMA buffers (held in its `Space`) are not
  reused until (a) bus mastering is off, (b) the IOMMU has confirmed the
  device is blocked, when there is one, and (c) 50 ms have passed for writes
  already posted. `proc::collect` parks the space in `DMA_QUARANTINE`.
  `release_quarantine` frees it on the kernel task. See
  [DMA-POSTURE.md](DMA-POSTURE.md). Added 2026-12-16; before that, the space
  was freed right after bus mastering was cleared.

## 6. Open items

| Item | Status |
|---|---|
| Debug-build lock-held counter to check §1 "lending CPU 0" at run time | Not started |
| Audit `chan.rs`, `shm.rs`, `swap.rs`, `video.rs`, service ports | Not started |
| Concurrency stress test: many threads of one process mapping, unmapping and paging out on all CPUs | Not started |
| Replace raw-pointer `Space` access (S-1) | Not started (R-16) |
