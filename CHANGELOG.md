# Release notes

## Unreleased (after 0.11.0)

- [Gap checklist](docs/GAPS.md) comparing AuroraOS with mature kernels and operating systems.
- Kernel ABI 1.2: blocking `msg_recv` with timeout and sender wake-up, `getrandom`, `kill`, `mem_shrink`. New test programs `msgwait` and `msgsend`.
- QEMU `prism` test now covers the new calls: shrink, random bytes, timeout, wake-up and kill. `accessibility` and `app-permissions` tests pass on the new build. The app-permissions test needed a 1.5 second settle after `become admin`, because keys typed during the session change were lost twice in a row. I did not check whether 0.11.0 behaves the same.
- Kernel ABI 1.3: `spawn`, `wait` (with WNOHANG), `thread` (up to 8 per process, shared address space), `futex`, `setprio`, `affinity`, `rlimit_cpu`, `set_tls`, plus parent and group ids in `getid`. Spawn is limited to signed built-in programs and 8 children. Threads cannot grow memory. No signals, process groups or sessions yet.
- Scheduler picks by priority class with aging; heap base is randomised per process.
- New programs `threads`, `spawner`, `burn` and a QEMU `process` test; `prism`, `accessibility` and `app-permissions` still pass. Host tests pass.
- Kernel ABI 1.4 (console ABI 1.4): `mmap`, `munmap`, `mprotect`, `shm_open`, `shm_unlink`, `mem_stat`. Demand paging, guard pages, copy-on-write private shared-memory mappings, file mapping as a private snapshot, randomised image, stack and mapping addresses, a per-process page quota and an out-of-memory policy that ends the largest ordinary process (exit code -23). Errno values NoEnt, Acces, Exist and TooBig added.
- New programs `memtest`, `guard`, `stackbomb`, `shmtest`, `shmkid`, `filemap`, `hog`, `oomtest` and a QEMU `memory` test. `process`, `prism`, `accessibility` and `app-permissions` still pass. Host tests pass.
- Screenshot: [memory policy test, three of five hogs ended with code -23](docs/screenshots/qemu-memory-model.png) (QEMU capture). Updated [gap checklist](docs/GAPS.md) for section 2.
- Huge pages: `mmap` flag `MAP_HUGE` gives 2 MiB pages, 2 MiB aligned. Swap stage 1: new call `pageout` (0x97) moves a process's own idle anonymous pages into a compressed in-memory store (LZ4, 16 MiB limit); pages return on the next touch. New `mem_stat` selectors 8 to 11. Programs `hugetest` and `swaptest` and a [QEMU capture](docs/screenshots/qemu-swap-huge-pages.png).
- Swap stage 2: reclaim under memory pressure (quiet processes only, second-chance scan), background reclaim above 75% of the budget, and disk-backed swap in sealed 32-page cluster files under `/var/swap`. New `pageout` force flag, `mem_stat` selectors 12 to 15, programs `hogrand` and `swapdisk`, a reworked `oomtest`, and a [QEMU capture](docs/screenshots/qemu-reclaim-disk-swap.png). Emulation only.
- TLB shootdown: inter-processor interrupt 0xFD with acknowledgement. Background reclaim now also takes pages from processes running on other CPUs (limbo slots, frames freed after the flush). `mem_stat` selector 16 counts shootdowns. Programs `spinhog` and `spintest`: three flat-out programs holding 14 MiB each stayed intact with 19 shootdowns and no kills in QEMU (2 CPUs, emulation only).
- `munmap`, `mprotect` and `pageout` now work in multi-threaded processes: the changes are made under the lock, then a TLB shootdown runs before frames are freed and the caller continues. Program `threadmem`: two threads incrementing a shared page at full speed on other CPUs lost no increments across 30 forced swap-outs and 63 shootdowns (QEMU, emulation only).
- Reclaim now also covers processes blocked in system calls (message wait, child wait, console read, service call). Buffers the kernel still has to fill or read are pinned; processes with a memory-setup or driver request in flight are skipped. Programs `blockhog` and `blocktest`: a program blocked in message receive lost 1,191 pages to reclaim, then received its message intact and read back all its data (QEMU, emulation only).
- Service manager: `initd` crate (supervisor, unit parser, dependency graph, restart policy, endpoint registry) with an AuroraOS adapter, the `initd` program and demo services `echod` and `echoc`. It starts units in dependency order, waits for readiness, starts on-demand services on first use, introduces permitted clients and refuses others, restarts with backoff, and blocks dependents of a failed unit. See [Services](docs/SERVICES.md) and the [QEMU capture](docs/screenshots/qemu-services.png). New QEMU `services` test; `process` still passes. Host tests pass. Emulation only.
- initd is now the first process: the kernel starts it at boot as pid 1 under a new system account (uid 901), before drivers and the shell. It cannot be killed, ended or started again; if it ends, the kernel ends its services and restarts it (3 per minute). Service output goes to the kernel log, and `services` lists initd and its services. Normal images start `setup`, `echod` and `echoc`; test images add the failure units (`test-units` feature).
- Kernel ABI 1.5: `wait` flag `WNOTIFY` (exit notices as messages from pid 0) and call 0x98 `svc_report` (initd publishes its unit table). initd no longer polls for exits. As the admin, `services stop|start|restart <unit>` and `services reload` control it, and `services` shows initd's unit table. Service lines go to `/var/log/services.log` (rotated at 64 KiB). Power off and restart ask initd to stop units in reverse dependency order first (5 s limit). The QEMU `services` test covers all of it, ending with an orderly power off. The `task-manager` test was waiting for the old `/apps` path and passes again.
- Signals, process groups and sessions (ABI 1.5): `sigaction`, `sigreturn`, `setpgid`, `setsid`, `kill` with a signal number and `KILL_GROUP`, errno `Intr`, `getid` selectors 5 and 6. Handlers run through a trampoline with the full register state saved on the user stack; blocked calls end with `Intr`; CHLD reaches a parent's handler. New programs `sigtest` and `sigkid`; the QEMU `process` test covers handlers, ignore, default end, KILL, group signals, sessions and the init protection. `services`, `memory`, `task-manager` and `prism` still pass. Emulation only.
- Nice values and a real-time class (ABI 1.5): call 0x9d `nice`, `setprio` class 3 (admin only, 95% of each second per CPU at most), `getid` selectors 7 (CPU ticks) and 8 (nice). Within a class the scheduler runs the task with the least weighted run time. New programs `rttest` and `rtspin`; in QEMU nice 5 against nice 19 ran 119 and 30 ticks, and a real-time spinner against a normal one ran 144 and 5. Emulation only.
- Scheduler wake-ups: expired timeouts are found by keeping the earliest deadline instead of scanning every task each tick, child waits are checked only while someone waits, and idle application processors get a reschedule interrupt (vector 0xFC) when a task becomes ready. New `mem_stat` selectors 17 to 19. In QEMU, 702 scheduler passes needed 167 timer scans; 176 reschedule interrupts were sent. Emulation only.
- `spawn` flag `SPAWN_PATH` (ABI 1.5): start a signed program or app package from a file by absolute path, read with the caller's rights; renamed, unsigned or altered files, relative or dotted paths, the shell and initd are refused. New program `execer` and checks in the QEMU `process` test. Emulation only.
- Executable and fixed-address mappings (ABI 1.5): `mprotect` with `PROT_EXEC` makes private anonymous pages executable and read-only (W^X both ways, refused for apps), and `mmap` flag `MAP_FIXED` maps at a free address without replacing anything. Programs `jittest` and `jitkid` in the QEMU `memory` test. Each CPU now reports its SMEP, SMAP, UMIP, write protection and NX state at boot. Emulation only.
- File mappings can be written back (ABI 1.5): `mmap` flag `MAP_WRITEBACK` and call 0x9e `msync`, with the write rules of `put`. A program's own data folders are now made on first use, so the `filemap` test reaches its allowed path for the first time (map, private write, write-back, refusals). Emulation only.
- Kernel heap hardening: guarded headers (per-boot cookie), red zones and poisoning of freed memory; a double free, a damaged header or an overrun stops the kernel with a report when the block is freed. Page-aligned blocks pass through unguarded. Boot self-test. Emulation only.
- Global commit accounting: mappings past 192 MiB promised in total (touched or not) are refused; `mem_stat` selectors 20 and 21. Program `lazymap` in the QEMU `memory` test.
- Open: synchronous reclaim of running processes, a dedicated swap partition, slab caches, KASLR, shared file mappings and a unified page cache.
- Emulation only, not physical hardware.

## 0.11.0 "Prism" (tagged release, 2026-12-01)

Kernel
- Kernel ABI 1.1: getid, clock, mem_grow, mem_info, msg_send and msg_recv (0x70 to 0x75) with negative errno results. See docs/KERNEL.md.
- `syscalls [class]` lists the call table from the terminal; `sysprobe` exercises the new calls.
- Messages are non-blocking, 4 deep, 120 bytes, same user or admin sender. Memory only grows, quota 1024 pages.

Desktop
- Terminal is text-only on production images; open, shut, theme and away are desktop actions. Diagnostic test builds keep them for scripted tests.
- Prism colour system: Settings > Appearance with light and dark modes, three wallpapers (Borealis, Bloom, Dusk), eight accents plus Auto, and a distinct hue for each app.

Verification
- Workspace host tests pass. The `prism` QEMU test passes: sysprobe results, the syscalls listing, and the Appearance page with Bloom and Dusk. Emulation only, not physical hardware.
- Strict terminal refusal is covered by host tests, not by a QEMU run on a production image.
- No screen reader support. Syscalls other than `call` are not filtered per process.

Binaries (UEFI x86-64 disk images, gzip): aurora-install, aurora-native-probe, aurora-performance-live, with SHA256SUMS. Setup and recovery codes are generated per build and are not included.

## 0.10.0 "Permissions"

App bundles, signed package manager under /opt/aura, Software app, graphical permission prompts, Settings Permissions page, keyboard accessibility, native console ABI 1.0, AuraFS snapshot restore.
- First driver moved out of the kernel: the e1000 Ethernet driver now runs as a signed ring-3 program (`e1000`, new driver call `nic` 0x88, frame mailbox in its DMA memory). DHCP, ping, DNS, the HTTP server and S3 wake pass in QEMU. Disk, USB, audio, input and ACPI drivers are still in the kernel. Emulation only.
- Console-read reclaim test: the user shell takes a diagnostic `memprobe <MiB>` command that holds incompressible memory, `run readtest` squeezes the system with four hogs while the shell waits at its prompt, and `memprobe check` verifies the data. QEMU: 1352 of 3072 shell pages taken while it was blocked in a console read, no mismatches, no kills. Emulation only.

