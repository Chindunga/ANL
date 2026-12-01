# AuroraOS gap checklist against mature kernels and operating systems

Reference points: Linux, FreeBSD, macOS (XNU), Windows NT, seL4 and Fuchsia for the microkernel side. Status reflects the unreleased ABI 1.2 work after 0.11.0 under QEMU emulation. Nothing here is verified on physical hardware.

Legend: [x] present, [~] partial, [ ] missing.

## 1. Process and thread model
- [x] Preemptive SMP scheduler, ring 3 tasks, private address spaces
- [~] Process control: end by shell, `kill` call (ABI 1.2). No signals, no process groups or sessions
- [~] spawn or exec from user mode, fork-like creation (ABI 1.3: signed built-in programs only, no exec of files, no fork, no real-time class, no nice values)
- [x] wait or exit-status collection by a parent, parent and child relationship
- [x] Threads inside one address space, thread-local storage
- [~] Priorities, nice values, real-time classes, CPU affinity API, per-process CPU accounting limits (ABI 1.3: three classes with aging, affinity is a request validated by the kernel, CPU limit per task)
- [x] Futex or other user-space synchronisation primitives
- [ ] Sleep and wake across CPUs by wait queues beyond the timer scan (the scheduler scans every task each tick)

## 2. Memory management
- [x] 4 KiB paging, NX, W^X for user pages, supervisor write protection
- [~] Anonymous memory: grow and shrink (newest pages first, 1024 page quota). No arbitrary map or unmap, no mprotect
- [ ] Demand paging, copy-on-write, page cache unified with memory, swap, overcommit policy
- [ ] Shared memory between processes, memory-mapped files
- [ ] Huge pages, ASLR for user programs (ABI 1.3 randomises only the heap base), guard pages, per-process address-space layout randomisation
- [ ] Out-of-memory handling policy (killing a process rather than refusing a call)
- [ ] Kernel heap hardening (red zones, slab caches), KASLR, SMEP and SMAP confirmed on all CPUs

## 3. IPC and system interface
- [~] Messages: 4 deep, 120 bytes, blocking receive with timeout (ABI 1.2), same user or admin
- [ ] Larger messages and capability transfer, channels or ports with endpoints, a select or poll across sources
- [ ] Pipes, sockets API for user programs, Unix-domain sockets
- [ ] A system-call filter per process (seccomp, pledge, sandbox profiles). Only `call` is policy checked today
- [ ] Stable syscall versioning beyond the console ABI minor number, vDSO for the clock
- [~] Random: `getrandom` from the CPU generator (ABI 1.2). No kernel entropy pool or fallback source when the CPU lacks one

## 4. File systems and storage
- [x] AuraFS with journal, compression, snapshots and reflinks (opt-in v4), FAT32 and others readable
- [ ] Block cache and read-ahead tuned for load, asynchronous IO, IO scheduler
- [ ] Per-file ACLs and extended attributes beyond private and public, quotas per user
- [ ] File locking, change notification (inotify, FSEvents)
- [ ] Full-disk encryption of live volumes, key rotation, secure erase
- [ ] fsck for every format, TRIM, SMART health reporting, hot-swap handling beyond USB
- [ ] Time machine style backup service

## 5. Security
- [x] User isolation, admin account, signed programs, System Integrity at the call layer, per-app permissions
- [ ] Filtering of every system call per process, kernel-enforced sandbox
- [ ] Mandatory access control labels, audit log, tamper-evident logging
- [ ] Verified boot chain on physical hardware, measured boot with attestation, revocation
- [ ] Independent security review and fuzzing of the parsers and syscall layer
- [ ] ASLR, stack canaries in user programs, control-flow integrity
- [ ] Credential changes at runtime (setuid style) and a privilege escalation prompt service

## 6. Drivers and hardware
- [x] xHCI, AHCI, NVMe, virtio, PS/2, basic GPU modes, user-mode driver framework
- [ ] Native GPU acceleration, hardware video decode path outside ring 0
- [ ] ACPI beyond sleep: battery, thermal, fan and CPU frequency scaling, hotkeys
- [ ] Wi-Fi, Bluetooth, mobile broadband, audio on real codecs, camera, printers
- [ ] Power management policies (idle states, device runtime suspend), hibernate
- [ ] IOMMU enforced DMA isolation, PCIe hot plug, SR-IOV
- [ ] Physical hardware testing on independent machines

## 7. Networking
- [x] Ethernet, IPv4 basics, DHCP, HTTP server for public directory
- [ ] Full TCP/IP stack with congestion control, IPv6, TLS in the kernel services, firewall, routing
- [ ] DNS client with caching and resolver policy, mDNS and service discovery
- [ ] VPN, proxy, network namespaces

## 8. Services and system management
- [x] Desktop, terminal, Find, Files, Settings, Task Manager, Software, permission prompts
- [ ] Service manager with dependencies, restart policy and logs (launchd or systemd equivalent)
- [ ] Crash reporting, core dumps and a debugger or tracing interface
- [ ] Scheduler for timed jobs, notifications service, clipboard service, drag and drop
- [ ] Update service with delta updates and rollback on device
- [ ] Localisation, input methods, right-to-left and complex text, accessibility beyond keyboard (screen reader, magnification)
- [ ] Multi-monitor, HiDPI scaling, window animation compositor with GPU
- [ ] Fast user switching and per-user sessions running at once

## 9. Developer platform
- [ ] SDK, libc or equivalent, dynamic linking, third-party signing workflow
- [ ] Graphical app API beyond kernel-drawn apps
- [ ] Compatibility layer for foreign binaries
- [ ] Documentation generation from the syscall table, conformance test suite

## Implemented in ABI 1.2 (unreleased) from this list
Blocking receive with timeout, kill, shrink, getrandom (ABI 1.2). See [Kernel reference](KERNEL.md).

## Implemented in ABI 1.3 (unreleased)

spawn, wait, thread, futex, setprio, affinity, rlimit_cpu, set_tls (0x79 to 0x7f, 0x90), parent and group ids, heap base randomisation. Still open in section 1: wait queues instead of the per-tick scan, signals, process groups and sessions. Sections 2 to 9 are untouched in this round. Emulation only.
