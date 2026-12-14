# AuroraOS gap checklist against mature kernels and operating systems

Reference points: Linux, FreeBSD, macOS (XNU), Windows NT, seL4 and Fuchsia for the microkernel side. Status reflects the unreleased ABI 1.5 to 1.7 work after 0.11.0 under QEMU emulation. Nothing here is verified on physical hardware.

Legend: [x] present, [~] partial, [ ] missing.

## 1. Process and thread model
- [x] Preemptive SMP scheduler, ring 3 tasks, private address spaces
- [~] Process control: end by shell, `kill` call (ABI 1.2). Signals with handlers, process groups and sessions (ABI 1.5: catch, ignore, default end, KILL, group signals, interrupted waits, CHLD). No signal masks, no stop and continue, no per-thread signals, no queued repeats, no terminal job control
- [~] spawn or exec from user mode, fork-like creation (ABI 1.3: signed built-in programs; ABI 1.5: signed program and package files by path, read with the caller's rights. No exec that replaces the caller, no arguments or environment, no fork)
- [x] wait or exit-status collection by a parent, parent and child relationship
- [x] Threads inside one address space, thread-local storage
- [~] Priorities, nice values, real-time classes, CPU affinity API, per-process CPU accounting limits (ABI 1.3: three classes with aging, affinity is a request validated by the kernel, CPU limit per task; ABI 1.5: nice -20 to 19 weighting run time within a class, an admin-only real-time class capped at 95% of each CPU). No deadline scheduling, no priority inheritance for futexes, no per-group CPU shares
- [x] Futex or other user-space synchronisation primitives
- [~] Sleep and wake across CPUs by wait queues beyond the timer scan (ABI 1.5: timeouts are scanned only when the earliest one is due, child waits only while someone waits, and idle CPUs get a reschedule interrupt when a task wakes. Picking the next task still walks the task table; no per-CPU run queues)

## 2. Memory management
- [x] 4 KiB paging, NX, W^X for user pages, supervisor write protection
- [x] Anonymous memory: `mmap`, `munmap`, `mprotect` (ABI 1.4), 4096 pages per mapping and per process, 24 regions, never executable
- [x] Demand paging (zero-filled on first touch, allocation-free fault path), guard pages around every mapping and below each stack
- [x] Shared memory: named objects per user (up to 64 pages each), mapped shared or private; private mappings are copy-on-write
- [~] Memory-mapped files: private snapshot copied at map time (up to 64 pages), same permission check as `read`; with `MAP_WRITEBACK`, `msync` writes the mapping back (ABI 1.5, the rules of `put`). With `MAP_SHARED` (ABI 1.5) every process that maps the same file shares one page-cache entry; a writable shared mapping needs write access to the file, and the last writable mapping writes the pages back when it goes. While a file is mapped, `read` and `put` go through its cached pages. Tested in QEMU in the program's own data folder
- [~] Overcommit: lazy mappings are counted against a per-process quota and a 48 MiB per-user budget; global commit accounting (ABI 1.5) refuses mappings past a fixed 192 MiB limit. The limit is not scaled to memory or swap, and there is no strict mode
- [x] Out-of-memory policy: when the budget or the kernel heap runs low, the largest non-admin, non-driver process is ended with code -23 and everyone else continues
- [x] ASLR for user programs: image slide, stack top, heap base and mapping base are randomised per process (needs a CPU random generator; otherwise unrandomised)
- [x] Huge pages: `MAP_HUGE` maps 2 MiB pages (2 MiB aligned, allocated at once, whole-region unmap and mprotect only, up to 8 per process, no transparent promotion)
- [~] Swap, stages 1 and 2: `pageout` compresses a process's own idle anonymous pages (LZ4, only if they shrink by a quarter; the new force flag also moves pages that do not compress). Under pressure the kernel reclaims pages of quiet processes (second-chance scan of the accessed bit, largest process first) before it ends anything, and a background step reclaims above 75% of the budget. Swap held in memory over 1 MiB is written to sealed cluster files (32 pages each, ChaCha20-Poly1305 with an ephemeral per-boot key) under `/var/swap` on the root volume; a program touching such a page waits while the kernel task fetches it, and system calls on such a buffer restart. Pages of processes running on another CPU are taken by the background step through a TLB shootdown (inter-processor interrupt with acknowledgement; frames wait in limbo until every CPU has flushed). Processes blocked in a call (message wait, child wait, console read, service call) are reclaimable too (tested for message waits and for the shell blocked in a console read); the buffers the kernel still has to fill or read are pinned, and processes with a memory-setup or driver request in flight are skipped. A Linux swap partition (GPT or MBR type) on another disk, if blank, made by mkswap or already AuroraOS's, is claimed at boot and used for the sealed clusters instead of the files (one 132 KiB slot per cluster, up to 4096 slots). When a request cannot wait for the background step (a page fault, `MAP_POPULATE`, `mem_grow`) and quiet processes do not give enough, the kernel now takes pages from running processes on the spot (into limbo, freed after the kernel task's next shootdown); the request waits up to 2 seconds for them before anyone is ended (`mem_stat` 22). Verified in QEMU only
- [~] Page cache unified with memory: a file mapped with `MAP_SHARED` lives in the kernel's page cache (frames shared by every mapping), and the file system reads and writes it there while it is mapped, so mappings, `read` and `put` always agree. Entries exist only while mapped (at most 16, 64 pages each): there is no cache of unmapped files, no read-ahead and no dirty-page tracking (a writable mapping is written back whole)
- [x] Executable and fixed-address mappings (ABI 1.5): `PROT_EXEC` through `mprotect` on private anonymous pages, W^X both ways, refused for apps; `MAP_FIXED` at a free address, never replacing a mapping. `munmap`, `mprotect` and `pageout` now work in multi-threaded processes through a TLB shootdown (frames are freed after every CPU has flushed; in a multi-threaded process `pageout` also moves pages that do not compress)
- [x] SMEP and SMAP are enabled and logged at boot, and confirmed on every CPU from its control registers (with UMIP, supervisor write protection and NX)
- [~] Kernel heap hardening (red zones, slab caches), KASLR: guarded headers with a per-boot cookie, red zones and poisoning of freed memory, with double free and overrun caught on free and a boot self-test. Slab caches in 11 size classes (48 to 512 bytes) for small blocks. KASLR: the kernel copies itself to a random 4 KiB-aligned physical address between 16 MiB and 4 GiB at boot, applies its PE relocations and wipes the firmware's copy. No per-type caches; the kernel runs identity mapped, so its virtual address is its physical one, and the heap and page tables are placed by the firmware's allocator

## 3. IPC and system interface
- [x] Messages: 4 deep, 120 bytes, blocking receive with timeout (ABI 1.2), same user or admin. Larger messages go through channels (below)
- [x] Larger messages and capability transfer, channels or ports with endpoints, a select or poll across sources (ABI 1.6: channels with two endpoints and per-process handles, 4 KiB messages carrying up to 4 handles, `chan_wait` across 8 handles and the message queue, a handle passed to a child at spawn). Tested in QEMU
- [x] Pipes, sockets API for user programs, Unix-domain sockets (ABI 1.7: pipes, and named local socket listeners with connect and accept giving two-way byte streams, on the channel handles; the connector's pid and uid on accept). No socket files in the file system, no datagram mode, no network sockets yet. Tested in QEMU
- [x] A system-call filter per process (seccomp, pledge, sandbox profiles) (ABI 1.7: `restrict` with nine groups of calls, narrowing only, shared by threads and inherited by children, `Perm` or kill mode, three profiles). Filters by call and by the file-reaching flags of `mmap` and `spawn`, not by other arguments or paths; app manifests do not name a profile yet. Tested in QEMU
- [x] Stable syscall versioning beyond the console ABI minor number, vDSO for the clock (ABI 1.7: `abi` reports the kernel ABI, `abi_query` gives each call's version or `NoSys`, written stability rules with host tests; a read-only clock page in every process, read without a system call). The page has 10 ms resolution and holds data, not code. Tested in QEMU
- [x] Random: `getrandom` (ABI 1.2) from the kernel's ChaCha20 generator, seeded from the CPU generator mixed with an entropy pool (interrupt timing, firmware RNG, CPU jitter), or from the pool alone when the CPU has no generator. No per-source entropy estimate; disk and network interrupts not stirred in. Tested in QEMU with RDRAND and RDSEED off

## 4. File systems and storage
- [x] AuraFS with journal, compression, snapshots and reflinks (opt-in v4), FAT32 and others readable
- [x] Block cache and read-ahead tuned for load, asynchronous IO, IO scheduler (LRU block cache sized from free memory, write-through, adaptive read-ahead, multi-block AHCI and IDE reads; `call_async` with answers on a channel; requests ranked by class, nice and age within a time budget per pass). Open: NVMe multi-block reads, interrupt-driven disk completion so the device overlaps requests. Tested in QEMU
- [x] Per-file ACLs and extended attributes beyond private and public, quotas per user (access lists of up to 32 named readers and writers on top of the sphere, extended attributes in a per-node block, per-user block quotas; shell `allow`, `tag`, `quota`). Open: grantees read a shared encrypted file only while its owner is signed in (no per-grantee key wrapping), groups as ACL subjects, v4 volumes. Tested in QEMU
- [x] File locking, change notification (inotify, FSEvents) (whole-file shared and exclusive locks with fair waiting and timeouts, exclusive locks mandatory for writes through the file service; watches on a file, folder or tree with create, modify, remove, move and attribute notices on a channel, filtered by read access). Open: byte-range locks, watches on `/media` volumes. Tested in QEMU
- [x] Full-disk encryption of live volumes, key rotation, secure erase (encrypted AuraFS on other disks with a wide-block cipher, 8 passphrase slots, data-key rotation while mounted that survives a crash, header erase; per-account file-key rotation; `shred` and free-space scrub). Open: the system volume (needs a pre-boot unlock), no integrity protection of encrypted blocks, a passphrase typed in the shell shows in a test-serial log, shred and scrub on v4 volumes. Tested in QEMU
- [x] fsck for every format, TRIM, SMART health reporting, hot-swap handling beyond USB (checks for AuraFS, FAT, exFAT, ext, NTFS, APFS and ISO 9660; repair for AuraFS and FAT; TRIM on SATA and NVMe; SMART status and attributes, NVMe health log; native PCIe hot-plug of NVMe drives with orderly eject). Open: repair of ext, exFAT and NTFS, offline AuraFS repair of a volume that no longer mounts, SATA port hot-plug, ejecting a drive present at boot. Tested in QEMU
- [x] Time machine style backup service (`backup`: encrypted, deduplicated, incremental snapshots of the system disk to a folder on another writable disk, run every hour or as set, all kept for a day, then one a day for a month and one a week after; browse, restore of a file or folder to a new place, verify; the store key is sealed to the admin's escrow key, so backups run on their own after the admin's first sign-in each boot). Open: files of accounts not signed in since boot keep their last backed-up version, no graphical app, whole files only (no block-level deltas), a passphrase typed in the shell shows in a test-serial log, a full backup disk fails the run instead of thinning early. Tested in QEMU

## 5. Security
- [x] User isolation, admin account, signed programs, System Integrity at the call layer, per-app permissions
- [x] Filtering of every system call per process, kernel-enforced sandbox (`restrict` filters system-call groups per process. `unveil` (ABI 1.8) limits paths across service requests, file mappings, spawn by path and locks. Both are inherited by children and can be locked. App manifests choose a sandbox with `sandbox=app|compute|filter|server`, put in place before the first instruction). Open: no filtering on other call arguments (as seccomp programs do), no network sandbox, no per-process memory or CPU sandbox beyond the existing limits. Tested in QEMU
- [x] Mandatory access control labels, audit log, tamper-evident logging (four-level labels on files and folders and clearances on accounts, enforced for every caller; no reading above clearance, and no copy, move or unpack to a lower level; an audit log of sign-ins, account, permission, label, package, backup and volume changes and refusals, with forward-secure HMAC chaining checked by `audit verify`). Open: no per-session working level (an account can retype what it read into a lower file), labels on AuraFS only, no remote log copy, and appended forgeries by someone holding the current key. Tested in QEMU
- [~] Verified boot chain on physical hardware, measured boot with attestation, revocation (a TPM 2.0 driver over TIS; the kernel measures itself, the built-in programs, drivers, the revocation list (PCR 9) and every program started (PCR 10) and keeps an event log; `attest <nonce>` returns a TPM quote that `scripts/attest-verify.py` checks on another machine with `tpm2_checkquote` and an event-log replay; signed, generation-numbered revocation lists made by `aurora-revoke` block program images and package versions at every start and at install, and cannot be rolled back). Open: not tried on physical hardware, no endorsement-key certificate check (the attestation key is trusted on first use), CRB TPMs not driven, the firmware event log for PCRs 0 to 7 is not passed through (they can only be compared with recorded values), nothing sealed to PCRs. Tested in QEMU with swtpm
- [~] Independent security review and fuzzing of the parsers and syscall layer (libFuzzer targets in `fuzz/` for partition tables and every mountable file system, media, packages and lists, units, TPM replies, the ELF loader and shell lines; `sysfuzz` makes random system calls from 160 processes in QEMU; a review by hand of the system-call, network and loader paths. Eight problems found and fixed, five of which could stop the kernel from a crafted disk or file; see [Security review](SECURITY-REVIEW.md)). Open: the review is not independent, fuzzing ran for minutes to half an hour per target, system-call fuzzing has no coverage feedback, USB descriptors, ACPI and fonts are not fuzzed
- [x] ASLR, stack canaries in user programs, control-flow integrity (21 to 24 bits of randomisation for the image, heap, mappings, stack and clock page, plus the stack pointer within its page; random stack canaries in every user function with a stack buffer; KCFI type checks on every indirect call in user programs and their core and alloc libraries, reported by the kernel as a control-flow integrity violation; read-only relocated data (RELRO)). The kernel itself has random stack cookies and KCFI, proved by self-tests that must stop it. User binaries are marked CET-ready (`ENDBR64`, IBT and shadow-stack notes), and the kernel reports CET support at boot. Open: no shadow stack and no enforced IBT, because CET is not in QEMU's emulation and could not be tested; LLVM has no software shadow call stack for x86-64. KCFI checks types, not exact targets. Tested in QEMU
- [ ] Credential changes at runtime (setuid style) and a privilege escalation prompt service

## 6. Drivers and hardware
- [x] xHCI, AHCI, NVMe, virtio, PS/2, basic GPU modes, user-mode driver framework
- [~] Drivers in user space: display (virtio-gpu, Radeon) and the e1000 Ethernet adapter run in ring 3 as signed packages. AHCI, NVMe, xHCI, EHCI, UHCI, USB class drivers, HD Audio, PS/2, PCI and ACPI are still in the kernel; storage is the hard part because AuraFS lives in the kernel. No IOMMU, so a ring-3 driver can still DMA anywhere. QEMU only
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
- [~] Service manager with dependencies, restart policy and logs: `initd` (see [Services](SERVICES.md)) does dependency order, readiness, restart budgets, on-demand endpoints and a state-change log in the kernel log and `/var/log/services.log`. The kernel starts it at boot as pid 1 (system account, protected, restarted with its services if it dies), wakes it on child exits (`WNOTIFY`), and lets the admin stop, start, restart and reload through `services`. Power off and restart stop units in reverse dependency order first. Units are built in, not read from disk; no per-user manager. QEMU only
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
