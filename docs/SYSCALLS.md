# System calls (ABI 1.46)

Generated from `abi/syscall.rs` by `tools/abidoc` (`cargo run -p aurora-abidoc > docs/SYSCALLS.md`); do not edit by hand.
`cargo test -p aurora-abidoc` fails when this file is out of date.

Calling convention: `int 0x80`, number in rax, arguments in rdi, rsi, rdx,
r10, result in rax. Older calls (0x42..0x6a and the 0x80 driver range)
keep their historic `u64::MAX` failure value. Calls added in ABI 1.1 return
a negative errno (two's complement) on failure: see `is_error`.

## Calls

| Number | Name | Arguments | Subsystem | Who | Filter group | What it does |
|---|---|---|---|---|---|---|
| `0x42` | `up` | none | time | any process | always allowed | milliseconds since boot |
| `0x49` | `say` | `ptr, len` | console | any process | `console` | write text to the process console |
| `0x62` | `end` | `code` | process | any process | always allowed | end the process |
| `0x64` | `pid` | none | process | any process | always allowed | process id |
| `0x65` | `yield` | none | process | any process | always allowed | give up the rest of the time slice |
| `0x66` | `sleep` | `ms` | time | any process | always allowed | sleep for at least ms milliseconds |
| `0x67` | `read` | `buf, cap` | console | any process | `console` | read one console line |
| `0x68` | `call` | `req, len, reply, cap` | service | any process | `files` | ask the system service (files, users, packages) |
| `0x69` | `cpu` | none | process | any process | always allowed | CPU the caller is running on |
| `0x6a` | `abi` | none | process | any process | always allowed | kernel ABI version, major in the high 32 bits (see ABI_MINOR) |
| `0x70` | `getid` | `which` | process | any process | always allowed | 0 pid, 1 uid, 2 declared permission bits, 3 parent, 4 thread group, 5 process group, 6 session, 7 CPU ticks, 8 nice plus 20, 9 system-call filter, 10 clock page address |
| `0x71` | `clock` | `which` | time | any process | always allowed | 0 monotonic ms, 1 Unix seconds |
| `0x72` | `mem_grow` | `pages` | memory | any process | `memory` | map zeroed anonymous pages; returns their address |
| `0x73` | `mem_info` | none | memory | any process | always allowed | pages mapped to the caller, and the anonymous quota |
| `0x74` | `msg_send` | `pid, ptr, len` | ipc | any process | `ipc` | queue a message for a process of the same user (or from the admin, or from init for a service it started); pid 0 rings the kernel's doorbell, for servers the kernel started only (no data, ABI 1.9) |
| `0x75` | `msg_recv` | `buf, cap` | ipc | any process | `ipc` | take the oldest message; sender pid first (4 bytes); timeout ms in the third argument blocks (ABI 1.2) |
| `0x76` | `getrandom` | `buf, len` | process | any process | always allowed | fill a buffer (up to 256 bytes) from the kernel's ChaCha20 generator, seeded from the CPU generator mixed with the entropy pool, or the pool alone (ABI 1.2; never NoSys since 1.7) |
| `0x77` | `kill` | `pid, sig` | process | any process | `signal` | send a signal (0 or 9 ends it; 19 stops it, 18 continues it; 1, 2, 10, 12, 15, 17, 20 run its handler or default action) to a process of the same user (admin: any user process); KILL_GROUP: pid is a process group; drivers, the kernel and initd are protected |
| `0x78` | `mem_shrink` | `pages` | memory | any process | `memory` | release the newest anonymous pages (ABI 1.2) |
| `0x79` | `spawn` | `name, len, flags, handle` | process | any process | `proc` | start a signed system program as a child of the caller (same user, at most 8 children); with SPAWN_PATH, a signed program or package file by absolute path, read with the caller's access (ABI 1.5); with SPAWN_HANDLE the handle in the fourth argument moves to the child as its handle 0 (ABI 1.6); with SPAWN_ARGS the fifth and sixth arguments are its argument and environment block (ABI 1.13); returns its pid |
| `0x7a` | `wait` | `pid, status, flags` | process | any process | always allowed | collect a finished child (pid 0 = any); 64-bit exit code written to status; WNOHANG avoids blocking; WNOTIFY asks for an `exit <pid>` message from pid 0 whenever a child ends (ABI 1.5); WUNTRACED and WCONTINUED also report a child that stopped or continued, as pid + WAIT_STOPPED or WAIT_CONTINUED with the signal as status (ABI 1.13) |
| `0x7b` | `thread` | `entry, stack_top, arg` | process | any process | `proc` | start a thread in the caller's address space (at most 8); returns its id |
| `0x7c` | `futex` | `addr, op, value, timeout_ms` | process | any process | always allowed | 0 wait while *addr == value, 1 wake up to value waiters, 2 lock and 3 unlock a priority-inheritance lock (ABI 1.13); threads of one process only |
| `0x7d` | `setprio` | `pid, class` | process | any process | `signal` | 0 low, 1 normal, 2 high (admin only), 3 real-time (admin only, 95% of each CPU at most); returns the previous class |
| `0x7e` | `affinity` | `pid, cpu` | process | any process | `signal` | pin a process to one CPU, or 255 for any; CPU 0 is admin only |
| `0x7f` | `rlimit_cpu` | `seconds` | process | any process | always allowed | stop the caller after that much more CPU time; a limit can only be lowered |
| `0x80` | `dev` | `buf, cap` | driver | a ring-3 driver | `driver` | granted device ids, BARs and how its interrupt is wired |
| `0x81` | `cfg` | `offset, value` | driver | a ring-3 driver | `driver` | PCI config register |
| `0x82` | `map` | `bar` | driver | a ring-3 driver | `driver` | map a memory BAR |
| `0x83` | `dma` | `pages` | driver | a ring-3 driver | `driver` | contiguous DMA memory |
| `0x84` | `phys` | `address` | driver | a ring-3 driver | `driver` | physical address of DMA or screen memory |
| `0x85` | `screen` | `op, buf` | driver | a ring-3 driver | `driver` | screen buffer handoff to a display driver |
| `0x86` | `probe_read` | `offset` | driver | a ring-3 driver | `driver` | diagnostic GPU register read (probe image only) |
| `0x87` | `vcs_probe` | none | driver | a ring-3 driver | `driver` | diagnostic video-engine probe (probe image only) |
| `0x88` | `nic` | `op, address` | driver | a ring-3 driver | `driver` | register the DMA mailbox of a network driver (op 0) |
| `0x89` | `blk` | `op, address` | driver | a ring-3 driver | `driver` | register the DMA mailbox of a storage driver (op 0; ABI 1.9) |
| `0x8a` | `snd` | `op, address` | driver | a ring-3 driver | `driver` | register the DMA mailbox of a sound driver (op 0; ABI 1.9) |
| `0x8b` | `usb` | `op, address` | driver | a ring-3 driver | `driver` | register a driver mailbox: USB host input and device list (op 0; ABI 1.9), character device (op 1), BMC sensors (op 2; ABI 1.25) |
| `0x8c` | `pio` | `port, op, value` | driver | a ring-3 driver | `driver` | read or write one I/O port of the caller's own device (an I/O BAR; ABI 1.9) |
| `0x8d` | `drv_pm` | `op, seq, ok` | driver | a ring-3 driver | `driver` | the driver power contract: 0 take it, 2 poll for a suspend or resume request ((step << 32) \| seq, or 0), 1 answer request seq with ok 1 or 0 (ABI 1.20) |
| `0x90` | `set_tls` | `base` | memory | any process | `memory` | set the thread-local base (FS) for the calling thread |
| `0x91` | `mmap` | `addr, len, prot, flags, object, len2` | memory | any process | `memory` | map anonymous (demand-zero), shared-memory (MAP_SHM, id; MAP_PRIVATE = copy-on-write) or file (MAP_FILE, path, path length; private, as the file was at map time, or with MAP_SHARED its page-cache entry, ABI 1.5) pages with a guard page each side; MAP_FIXED maps anonymous or shared pages at addr if it is free (ABI 1.5); returns the address (ABI 1.4) |
| `0x92` | `munmap` | `addr, len` | memory | any process | `memory` | unmap pages of mmap regions (a shared region only whole); only while the process has no other threads |
| `0x93` | `mprotect` | `addr, len, prot` | memory | any process | `memory` | change read/write protection of mmap pages; PROT_EXEC makes private anonymous pages executable and read-only, never writable and executable at once, not for apps (ABI 1.5) |
| `0x94` | `shm_open` | `name, len, pages, flags` | memory | any process | `memory` | create (SHM_CREATE, SHM_EXCL) or open a named shared object of the caller's user; returns its id |
| `0x95` | `shm_unlink` | `name, len` | memory | any process | `memory` | remove a shared object's name; its pages are freed when the last mapping goes |
| `0x96` | `mem_stat` | `which` | memory | any process | always allowed | 0 user pages in use, 1 system budget, 2 caller mapped pages, 3 caller regions, 4 out-of-memory kills, 5 demand faults, 6 shared pages, 7 free kernel heap in pages, 8 caller pages in swap, 9 swap bytes, 10 swap-ins, 11 caller huge pages, 12 pages reclaimed under pressure, 13 pages on disk, 14 disk reads, 15 disk writes, 16 TLB shootdowns, 23-28 block cache hits, misses, blocks read ahead, read-ahead used, blocks held, device read requests, 29-31 service requests served, deferred to the next pass, asynchronous answers delivered, 32-34 server wake-ups measured, average and worst wake-to-run latency in microseconds, 35 busy CPUs preempted for a woken server, 36 kernel doorbell rings, 37-39 write requests to all disks, blocks written, flushes, 40 pages the caller may map in all |
| `0x97` | `pageout` | `addr, len, flags` | memory | any process | `memory` | compress idle anonymous pages of the caller into the in-memory swap, returns pages moved |
| `0x98` | `svc_report` | `ptr, len, kind` | service | any process | `service` | service managers only: publish the unit table that `services` shows (kind 0, at most 2048 bytes, ABI 1.5) or the per-unit details of `services status` (kind 1, at most 16384 bytes, ABI 1.19); initd alone: keep bytes for the service manager that comes after it (kind 2, at most 32768 bytes) and read them back (kind 3; both ABI 1.27) |
| `0x99` | `sigaction` | `sig, handler, trampoline` | process | any process | `signal` | set a signal handler (0 default, 1 ignore); the kernel enters trampoline(sig, handler, frame) on the caller's stack; returns the old handler (ABI 1.5) |
| `0x9a` | `sigreturn` | `frame` | process | any process | always allowed | end a signal handler and resume where the signal arrived; a call it interrupted returns Intr (ABI 1.5) |
| `0x9b` | `setpgid` | `pid, pgid` | process | any process | `signal` | move the caller or one of its children into a process group of the same session (ABI 1.5) |
| `0x9c` | `setsid` | none | process | any process | `signal` | start a new session and process group led by the caller (not already a group leader) (ABI 1.5) |
| `0x9d` | `nice` | `pid, value` | process | any process | `signal` | set the nice value (-20 to 19) of a process of the same user; lowering it needs the admin; children inherit it; returns the old value plus 20 (ABI 1.5) |
| `0x9e` | `msync` | `addr` | memory | any process | `files` | write a file mapping made with MAP_WRITEBACK back to the same live pathname incarnation, with the caller's write rights; the file keeps its length (ABI 1.5) |
| `0x9f` | `chan_create` | `out` | ipc | any process | `ipc` | make a channel; writes its two endpoint handles (u32 each) to out (ABI 1.6) |
| `0xa0` | `chan_write` | `handle, buf, len, handles, count` | ipc | any process | `ipc` | queue a message of up to 4096 bytes and up to 4 handles, which move to the reader; Again when 16 are queued, Pipe when the other end is closed (ABI 1.6) |
| `0xa1` | `chan_read` | `handle, buf, cap, handles, hcap` | ipc | any process | `ipc` | take the next message: returns its length, with the number of handles received in the high 32 bits; Again when empty, Pipe when empty and the other end is closed (ABI 1.6) |
| `0xa2` | `chan_wait` | `handles, count, ms` | ipc | any process | `ipc` | wait until one of up to 8 handles (or WAIT_MAILBOX, the message queue) has a message or a closed peer; returns its index; Again after ms (0 polls, MSG_FOREVER waits) (ABI 1.6) |
| `0xa3` | `handle_close` | `handle` | ipc | any process | `ipc` | close a handle; the other end sees Pipe once it has read what is left (ABI 1.6) |
| `0xa4` | `pipe_create` | `out` | ipc | any process | `ipc` | make a pipe, a one-way byte stream of up to 64 KiB; writes its read and write handles (u32 each) to out; chan_write and chan_read move bytes on it, chan_wait waits for bytes or for room (ABI 1.7) |
| `0xa5` | `sock_listen` | `name, len, flags` | ipc | any process | `socket` | make a local socket listener named by up to 64 bytes; SOCK_PUBLIC lets every user connect, else the caller's user and the admin; Exist if the name is taken; the name goes when the handle closes; returns its handle (ABI 1.7) |
| `0xa6` | `sock_connect` | `name, len` | ipc | any process | `socket` | connect to a local socket listener: returns the handle of a two-way byte stream whose other end waits for sock_accept; NoEnt, Acces, or Again when 8 are waiting (ABI 1.7) |
| `0xa7` | `sock_accept` | `listener, out` | ipc | any process | `socket` | take the next connection: returns its handle and writes the connector's pid and uid (u32 each) to out unless it is 0; Again when none; chan_wait on a listener waits for one (ABI 1.7) |
| `0xa8` | `restrict` | `allow, flags` | process | any process | always allowed | system-call filter: keep only the groups of calls in allow (ALLOW_* bits; the set only shrinks, threads share it, children inherit it); others return Perm, or with RESTRICT_KILL end the process with code -31; returns the set in force (ABI 1.7) |
| `0xa9` | `abi_query` | `nr` | process | any process | always allowed | the minor ABI version that added call nr, with its filter group in bits 32 and up; NoSys if there is no such call (ABI 1.7) |
| `0xaa` | `call_async` | `req, len, handle, tag` | service | any process | `files` | hand a request to the system service and go on; the answer comes as a message on the channel of handle: tag, full length, then up to 4088 bytes; at most 8 outstanding (ABI 1.7) |
| `0xab` | `unveil` | `path, len, mode` | process | any process | always allowed | path limits: once a process names a path, files outside the paths it named cannot be reached (UNVEIL_READ, UNVEIL_WRITE, 0 hides; the longest match decides; up to 16); unveil(0, 0, 0) locks them; threads share them, children inherit them (ABI 1.8) |
| `0xac` | `setuid` | `mode, uid` | process | any process | always allowed | change user ids: SETUID_EFFECTIVE switches the effective id, SETUID_ALL sets real, effective and saved ids (gives up the rest); without admin rights only to an id already held; threads share them, children inherit them (ABI 1.9) |
| `0xad` | `power` | `op, a, b, name` | service | any process | `ipc` | ask the power daemon: hold or release a sleep assertion, register for sleep and wake notices and acknowledge them, change a setting or sleep now (admin), collect an answer by its ticket, read the power status (ABI 1.10) |
| `0xae` | `sigmask` | `how, mask` | process | any process | `signal` | block, unblock or set the process's blocked signals and return the old set; blocked signals stay pending, default action included; KILL and STOP cannot be blocked (ABI 1.13) |
| `0xaf` | `args` | `buf, len` | process | any process | always allowed | copy the caller's argument and environment block (NUL-separated arguments, an empty entry, then NAME=value entries) into buf; returns its whole length (ABI 1.13) |
| `0xb0` | `exec` | `name, len, flags, _, args, args_len` | process | any process | `proc` | replace the calling program with a signed system program, or with SPAWN_PATH a signed program or package file read with the caller's rights; keeps pid, parent, group, session, handles, filter and path limits; SPAWN_ARGS as for spawn; only from a single-threaded process (ABI 1.13) |
| `0xb1` | `cpu_shares` | `uid, shares` | process | any process | `signal` | read (shares 0) or, as the admin, set an account's CPU weight (16..=16384, default 1024), which its busy programs share; returns the previous weight (ABI 1.13) |
| `0xb2` | `overcommit` | `mode, ratio` | memory | any process | `memory` | read (mode 255) or, as the admin, set the commit policy: 0 heuristic (budget x ratio% + swap, default 300), 1 strict (budget + swap), 2 no system-wide limit; returns the previous mode \| ratio << 8 (ABI 1.13) |
| `0xb3` | `trace` | `op, pid, buf, cap` | process | any process | `signal` | trace the system calls of a process of the same user (admin: any user process): 1 start, 2 stop, 3 read the recorded calls as 48-byte records (tid, nr, three arguments, result, ms; result u64::MAX: it blocked); Srch once it ended and all were read (ABI 1.14) |
| `0xb4` | `limit` | `pid, kind, value` | process | any process | always allowed | lower a resource limit of the caller (pid 0) or of an own child: 1 CPU seconds from now, 2 memory pages (heap and mappings), 3 system-call groups kept; limits only go down; returns the limit in force (ABI 1.19) |
| `0xb5` | `call_cancel` | `handle, tag` | service | any process | `files` | withdraw a call_async request that has not begun or that waits for a lock or a connection: no answer comes; Again if it is being carried out, NoEnt if it was answered or never sent (ABI 1.26) |
| `0xb6` | `sound` | `op, a, b, c` | service | any process | `ipc` | make a stream of sound, end it, or say there is something new in it; the sound daemon reads what streams there are and starts and stops the card (ABI 1.38) |
| `0xb7` | `helper_open` | `kind, handle_and_pages` | service | any process | `ipc` | a locked-in process of the system's that works for the caller alone (a PDF document's reader, a GPU worker): the handle of a channel to it, with the number of the memory they share in bits 32 and up (ABI 1.40); with HELPER_MORE the number of more memory between the caller and its GPU worker (ABI 1.46) |
| `0xb8` | `gpu_kick` | none | service | any process | `ipc` | a GPU worker has put something into its box: wakes the display driver (ABI 1.46) |

`mmap` with `MAP_FILE` and `spawn` with `SPAWN_PATH` also need the `files` group.

## Notes on the calls

The doc comments on the call numbers in `abi/syscall.rs`. Calls not listed here are described by the table alone.

- **`nic`** (`SYS_NIC`): nic(op, address): network drivers only. Op 0 registers the driver's DMA mailbox (see `nic`).
- **`blk`** (`SYS_BLK`): blk(op, address): storage drivers only. Op 0 registers the driver's DMA mailbox (see `blk`).
- **`snd`** (`SYS_SND`): snd(op, address): sound drivers only. Op 0 registers the driver's DMA mailbox (see `snd`).
- **`usb`** (`SYS_USB`): usb(op, address): driver mailboxes that are not storage, network or sound. Op 0, from a USB host controller driver, registers its input and device-list mailbox (see `usb`); its mass storage goes through a `blk` mailbox registered as well. Op 1 (`chr::REGISTER`), from a legacy character-device driver, registers its `chr` mailbox. Op 2 (`sensor::REGISTER`, ABI 1.25), from a platform-management driver (IPMI), registers its `sensor` mailbox.
- **`pio`** (`SYS_PIO`): pio(port, op, value): drivers only, for the I/O-port BARs of their own device. `op` is the access width in bytes (1, 2 or 4), plus `PIO_WRITE` to write `value`; a read returns the value, a write 0, and a port the grant does not cover `u64::MAX`.
- **`drv_pm`** (`SYS_DRV_PM`): drv_pm(op, seq, ok) (ABI 1.20): drivers only, the power contract. Drivers take no messages, so it all goes through this call. `DRV_PM_TAKE` says the driver answers suspend and resume requests. `DRV_PM_POLL` returns the request waiting for it, `(step << 32) | seq` (`step` is `DRV_PM_SUSPEND` or `DRV_PM_RESUME`), or 0 for none; the kernel wakes the driver from `sleep` when it posts one, so a driver checks once per pass of its main loop. `DRV_PM_ANSWER` answers request `seq` with `ok` 1 (done) or 0 (the device did not make it). A suspend means: finish the request in hand, start no new DMA, leave the device alone until the resume. A resume means: set the device up again from scratch (it may have lost power) and go back to work. A driver that does not answer within the deadline (`aurora_drvpack::sleep`) is stopped and started again. `Inval` for a stale `seq`.
- **`pageout`** (`SYS_PAGEOUT`): Compresses the caller's own idle anonymous pages into the in-memory swap; they come back on the next touch.
- **`svc_report`** (`SYS_SVC_REPORT`): The service manager publishes its unit table (ABI 1.5); only initd may call it.
- **`sigaction`** (`SYS_SIGACTION`): Signals (ABI 1.5): `sigaction(sig, handler, trampoline)` returns the previous handler.
- **`sigreturn`** (`SYS_SIGRETURN`): Ends a signal handler: restores the frame the kernel saved on the user stack.
- **`setpgid`** (`SYS_SETPGID`): `setpgid(pid, pgid)`: pid 0 is the caller, pgid 0 makes a new group led by pid.
- **`setsid`** (`SYS_SETSID`): `setsid()`: a new session and group led by the caller; returns the session id.
- **`nice`** (`SYS_NICE`): nice(pid, value) (ABI 1.5): value -20..=19 as two's complement; returns the old value plus 20.
- **`msync`** (`SYS_MSYNC`): msync(addr): writes a `MAP_WRITEBACK` file mapping starting at `addr` back to its original live pathname; returns the bytes synchronized (ABI 1.5). Deleted/renamed files and removed mounts return `NoEnt` even if the name was reused. `MAP_SHARED` and `MAP_WRITEBACK` are currently restricted to native AuraFS; foreign volumes still support private file mappings.
- **`restrict`** (`SYS_RESTRICT`): `restrict(allow, flags)` (ABI 1.7): the system-call filter. A process keeps only the groups of calls in `allow` that it still has (the set can only shrink); threads share it and children inherit it. A call outside the set returns `Perm`, or with `RESTRICT_KILL` ends the process with `EXIT_SYSCALL_DENIED`. Returns the set now in force.
- **`abi_query`** (`SYS_ABI_QUERY`): `abi_query(nr)` (ABI 1.7): the minor ABI version that added call `nr`, with its filter group in bits 32 and up; `NoSys` if this kernel has no such call. Lets a program test for a call instead of comparing versions.
- **`call_async`** (`SYS_CALL_ASYNC`): `call_async(req, len, handle, tag)` (ABI 1.7): hands a request to the system service without waiting. The answer arrives later as a message on the channel whose end `handle` is (the kernel writes it through that end, so it reaches the other one): `tag` (u32), the answer's full length (u32), then up to `AIO_REPLY_MAX` bytes of it. At most `AIO_MAX` requests of one process are outstanding (`Again` beyond).
- **`unveil`** (`SYS_UNVEIL`): `unveil(path, len, mode)` (ABI 1.8): path limits. The first path a process names shrinks the file system it can reach, through the system service, file mappings and spawn by path, to the paths it named: each covers everything below it, the longest that covers a file decides, `UNVEIL_READ` and `UNVEIL_WRITE` say what may be done there and mode 0 hides a part. Up to `UNVEIL_MAX` paths, absolute and plain. `unveil(0, 0, 0)` locks them: nothing more can be added or changed. Threads share them and children inherit them. Errors: `Inval` (bad path or mode), `Perm` (locked), `TooBig` (full). A refused file request answers `Acces`.
- **`setuid`** (`SYS_SETUID`): `setuid(mode, uid)` (ABI 1.9): changes the caller's user ids. A process has a real id (who started it), an effective id (whose rights it uses) and a saved id (one it may return to). `SETUID_EFFECTIVE` switches the effective id to `uid`; `SETUID_ALL` sets all three to `uid`, giving up the others for good. Without admin rights `uid` must be one of the three ids already held; with them (effective id 0) it may be any account. Threads share the ids and children inherit them. Errors: `Perm`, `Inval` (bad mode or no such account).
- **`power`** (`SYS_POWER`): `power(op, a, b, name)` (ABI 1.10): requests to the power daemon (`powerd`), which owns the sleep and wake policy. The kernel stamps each request with the caller's pid and returns a ticket; collect the answer with `POWER_RESULT` (`Again` while it is on its way). Ops: `POWER_ASSERT` (a = kind `POWER_KIND_*`, b = timeout in ms or 0, name = 32-byte buffer naming it; value: the assertion id), `POWER_RELEASE` (a = id), `POWER_HOOK` (a = 1 to get sleep and wake notices as messages from pid 0, 0 to stop), `POWER_ACK` (a = the notice's sequence number; returns 0 at once), `POWER_SET` (admin: a = value, name = key), `POWER_SLEEP` (admin: a = seconds until the RTC alarm), `POWER_RESULT` (a = ticket), `POWER_STATUS` (a = buffer, b = its size; copies `powerd`'s status text, returns its length). Errors: `Srch` (no power daemon), `Perm`, `Again` (too many requests on their way, or no answer yet), `Inval`, `Fault`.
- **`sigmask`** (`SYS_SIGMASK`): `sigmask(how, mask)` (ABI 1.13): changes the process's blocked signals (`SIG_BLOCK` adds `mask`, `SIG_UNBLOCK` removes it, `SIG_SETMASK` replaces the set) and returns the old set. A blocked signal stays pending, its default action included, until it is unblocked. KILL and STOP cannot be blocked (they are dropped from the set). Errors: `Inval` (unknown `how` or signal).
- **`args`** (`SYS_ARGS`): `args(buf, len)` (ABI 1.13): copies the caller's argument block (see `SPAWN_ARGS`) into `buf`, as much as fits, and returns its whole length (0: none). Errors: `Fault`.
- **`exec`** (`SYS_EXEC`): `exec(name, len, flags, _, args, args_len)` (ABI 1.13): replaces the calling program with a signed system program (`name`) or, with `SPAWN_PATH`, a signed program or package file read with the caller's rights, with `SPAWN_ARGS` the argument block as for `spawn`. The process keeps its pid, parent, group, session, user, handles, messages, blocked signals, filter and path limits (they only narrow); handled signals return to their default. Does not return on success. Errors as `spawn`, and `Again` while the process has other threads.
- **`cpu_shares`** (`SYS_CPU_SHARES`): `cpu_shares(uid, shares)` (ABI 1.13): per-user fair share. The busy programs of one account share its weight (default `SHARES_DEFAULT`), so an account with many of them gets no more CPU than one with a single one, within a class. `shares` 0 reads the weight; setting one (`SHARES_MIN..=SHARES_MAX`) needs the admin. Returns the previous weight. Errors: `Perm`, `Inval`, `NoSpc` (16 accounts with their own weight already).
- **`overcommit`** (`SYS_OVERCOMMIT`): `overcommit(mode, ratio)` (ABI 1.13): the policy for pages promised to all processes. `OVERCOMMIT_HEURISTIC` (the default) allows the user budget times `ratio` percent plus the swap space; `OVERCOMMIT_STRICT` allows the budget plus the swap space, so every promised page can be backed; `OVERCOMMIT_ALWAYS` sets no system-wide limit (per-process limits still apply). `mode` `OVERCOMMIT_QUERY` changes nothing; changing it needs the admin. Returns the previous mode in the low 8 bits and the previous ratio above them.
- **`trace`** (`SYS_TRACE`): `trace(op, pid, buf, cap)` (ABI 1.14): system-call tracing. The traced process is one of the caller's own (admin: any user process); initd, drivers and system servers cannot be traced, and neither can the caller's own process. `TRACE_START` starts recording every call its threads make into a kernel ring of `TRACE_RING` records (the oldest go when it is full, and are counted); `TRACE_STOP` ends it; `TRACE_READ` moves recorded calls into `buf` (`cap` bytes) as `TRACE_RECORD`-byte records (see [`TraceRecord`]) and returns how many. Once the process has ended and its last record was read, `TRACE_READ` fails with `Srch`. A trace ends with its tracer. At most `TRACE_MAX` traces run at once (`Again` beyond that).
- **`limit`** (`SYS_LIMIT`): `limit(pid, kind, value)` (ABI 1.19): lowers a resource limit of the caller (`pid` 0) or of one of its own child processes (a supervisor sets them, typically on a child started with `SPAWN_STOPPED`). A limit can only be lowered: a higher value than the current one is `Perm`. `LIMIT_CPU`: CPU seconds from now (1 to 86400), after which the process ends with `EXIT_CPU_LIMIT`; `LIMIT_MEMORY`: pages of heap and mappings together (at least `LIMIT_MEMORY_MIN`), beyond which growing fails with `NoMem`; `LIMIT_CALLS`: the system-call groups (`ALLOW_*`) the process keeps, as `restrict` would set them. Returns the limit now in force.
- **`call_cancel`** (`SYS_CALL_CANCEL`): `call_cancel(handle, tag)` (ABI 1.26): withdraws the oldest `call_async` request the process sent with this handle and tag. 0: nothing was done for it, nothing will be, and no answer comes. That holds for a request the system service has not begun, and for one that waits: for a file lock, or for a network connection. `Again`: it is being carried out, which cannot be undone; its answer comes. `NoEnt`: no such request is outstanding; it was answered already (the answer may be waiting to be read) or never sent.
- **`sound`** (`SYS_SOUND`): `sound(op, a, b, c)` (ABI 1.38): streams of sound, which `soundd` mixes and the sound card plays (`abi/soundipc.rs`). `SOUND_OPEN` (a = kind) makes a stream and returns its id, for `mmap` with `MAP_SHM`; `SOUND_CLOSE` (a = id) ends it, as the end of the program does; `SOUND_KICK` (a = id) says that there is something new in it, so that `soundd` looks at once. `SOUND_STATE` (a = buffer, b = its size) and `SOUND_CARD` (a = 1 to start the card, 0 to stop it, b = the `begun` this is about, c = frames it has played; returns the request's number) are `soundd`'s own. Errors: `Perm`, `NoEnt` (no such stream of the caller), `Again` (as many streams as there can be), `NoMem`, `Srch` (`soundd` does not run), `Fault`, `Inval`.
- **`helper_open`** (`SYS_HELPER`): `helper_open(kind)` (ABI 1.40): a process of the system's that works for the caller alone, locked in so far that it can do nothing but compute and answer. `HELPER_PDF`: reads and draws one PDF document (`abi/pdfipc.rs`). `HELPER_GPU` (ABI 1.46): computes with the caller's shaders, on the GPU where there is one (`abi/gpuipc.rs`). Returns the handle of a channel to it, and in the high 32 bits the number of the memory the two share, for `mmap` with `MAP_SHM`; no other process can map that. It ends when the channel is closed or its program ends. `HELPER_MORE` (ABI 1.46), with a second argument: more memory between the caller and the GPU worker at the other end of that handle (low 32 bits), so many pages (high 32 bits, at most `HELPER_PAGES`). Returns its number alone. It is there until both have unmapped it; what nobody has mapped goes when the caller asks for more. Errors: `Again` (as many as there can be: two workers for a program, and so much memory for a worker), `NoMem`, `Inval` (an unknown kind, no such worker, no such size), `Perm` (not for the system's own processes), `NoSys` (it is not installed).
- **`gpu_kick`** (`SYS_GPU_KICK`): `gpu_kick()` (ABI 1.46): a GPU worker (`gpud`) has put something into its box (`abi/gpubox.rs`); wakes the display driver, which looks at once. Errors: `Perm` (the caller has no box), `Srch` (the driver that lent it has ended).

## Error codes

Calls from ABI 1.1 on return `-errno` (two's complement) on failure; any of the last 4095 values is an error.

| errno | Meaning |
|---|---|
| 1 `Perm` | not permitted |
| 2 `NoEnt` | no such object |
| 3 `Srch` | no such process |
| 4 `Intr` | interrupted by a signal |
| 9 `BadF` | no such handle |
| 11 `Again` | try again |
| 12 `NoMem` | out of memory |
| 13 `Acces` | access denied |
| 14 `Fault` | bad address |
| 17 `Exist` | already exists |
| 22 `Inval` | invalid argument |
| 27 `TooBig` | too large |
| 28 `NoSpc` | no space left (volume full or quota used up) |
| 32 `Pipe` | the other end is closed |
| 38 `NoSys` | call not implemented |
| 90 `MsgSize` | message too long |

## System-call filter groups (`restrict`)

| Group | Bit | Calls |
|---|---|---|
| `console` | `1 << 0` | Console text: `say`, `read`. |
| `memory` | `1 << 1` | Memory: anonymous and shared-memory mappings, `mem_grow`, `mem_shrink`, `shm_*`, `pageout`, `set_tls`. |
| `files` | `1 << 2` | Files and the system service: `call`, `mmap` with `MAP_FILE`, `msync`, `spawn` with `SPAWN_PATH`. |
| `proc` | `1 << 3` | New processes and threads: `spawn`, `thread`. |
| `signal` | `1 << 4` | Acting on processes: `kill`, `sigaction`, `setpgid`, `setsid`, `nice`, `setprio`, `affinity`. |
| `ipc` | `1 << 5` | Messages, channels and pipes: `msg_*`, `chan_*`, `handle_close`, `pipe_create`. |
| `socket` | `1 << 6` | Local sockets: `sock_listen`, `sock_connect`, `sock_accept`. |
| `service` | `1 << 7` | The service manager's `svc_report`. |
| `driver` | `1 << 8` | Device driver calls (for processes the kernel granted a device). |
| `net` | `1 << 9` | Network connections through the system service: the `CALL_NET_*` calls (ABI 1.16). They go through `call`, so a process needs `ALLOW_FILES` as well. |
