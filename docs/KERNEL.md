# AuroraOS kernel reference (0.11.0 "Prism")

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

## Limits
- mem_grow only grows (no munmap). Quota 1024 pages, at most 256 per call. A partly mapped grow leaks until the process exits.
- Messages are non-blocking, 4 deep, 120 bytes. A full queue returns EAGAIN.
- There is no blocking receive, futex, spawn or wait call yet.
- Syscalls other than `call` are not filtered per process, so this is not a full sandbox.
- Verified under QEMU emulation only, not on physical hardware.

## Terminal and desktop split
The terminal handles text commands. Graphical actions (open, shut, theme, away) are refused in the terminal on production images with a hint to use the desktop. Diagnostic test-serial images keep them so scripts can run.
