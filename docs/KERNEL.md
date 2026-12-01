# AuroraOS kernel reference (0.11.0 "Prism", ABI 1.3 work in progress)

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
| 0x74 | msg_send | send up to 120 bytes to a process of the same user (admin may send to any) |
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
| futex | 0x7c | wait and wake keyed by address space and address |
| setprio | 0x7d | class 0 low, 1 normal, 2 high (admin only) |
| affinity | 0x7e | CPU number or 255 for any, CPU 0 reserved for admin |
| rlimit_cpu | 0x7f | CPU seconds, can only be lowered, exit code -24 |
| set_tls | 0x90 | set the FS base |

Limits: no exec of arbitrary files, no fork, no signals, threads cannot grow or shrink memory, zombies are kept up to 3000 ticks while the parent lives.
