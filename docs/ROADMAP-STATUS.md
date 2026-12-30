# Roadmap status

Progress against [ROADMAP.md](ROADMAP.md). Status labels follow its §4:
`Not started`, `In progress`, `Blocked`, `Implemented`, `Host tested`,
`QEMU tested`, `Hardware validated`, `Independently reviewed`.

Check marks in ROADMAP.md were reconciled with this page on 2026-12-22. An item is checked when this page
records it as done, documented or tested. Items this page lists as partial, "not yet" or needing physical
hardware stay open.

Last updated 2026-12-22 (Phase 7 §12 and Phase 8 §13 added). Since 2026-12-16: the powerd roadmap (powerd owns the power policy; see below), the KDF and `mmap` overflow fixes (2026-12-17 and 2026-12-18), and VT-d DMA scope hardening (PR #9, 2026-12-20; see [DMA-POSTURE.md](DMA-POSTURE.md)). The 1.0 gates stay open: physical-hardware boot, production Secure Boot keys, recovery for enrolled accounts and power-loss durability.

## Phase 0 — Engineering baseline (Sprint 1)

| Work item | Status | Where |
|---|---|---|
| Refresh branch, record exact commit | Done | [BASELINE.md](BASELINE.md) |
| Reconcile divergence with `main` | Done: `main` merged (its one extra commit was identical); `main` can fast-forward | BASELINE.md |
| Run host tests, keep logs | Done: 305 passed, 0 failed (311 after the Sprint 2–4 additions) | `evidence/2026-12-16/host-tests-*.txt/log` |
| Run QEMU suite, keep logs | Done | BASELINE.md, `evidence/2026-12-16/` |
| Interface inventory | Done | [INTERFACES.md](INTERFACES.md) |
| Stale documentation list | Done (fixed items listed) | BASELINE.md §Documentation discrepancies |
| Ownership and dependency map | Done; owner roles all proposed (one maintainer) | [ARCHITECTURE-MAP.md](ARCHITECTURE-MAP.md) |
| Hardware compatibility matrix | Done; QEMU only | [HARDWARE-MATRIX.md](HARDWARE-MATRIX.md) |
| Bug severity and security classification | Done | [RISKS.md](RISKS.md) |
| Release evidence requirements | Done | [RELEASE-EVIDENCE.md](RELEASE-EVIDENCE.md) |

Phase 0 exit criteria:

- **Reproducible baseline:** see BASELINE.md §Reproducibility.
- **Owner per subsystem:** roles named, but none filled (risk R-12).
- **Verified vs planned:** the matrix and the claim levels exist; README
  still mixes levels in places.
- **No release decision on feature presence alone:** RELEASE-EVIDENCE.md.

## Sprint 2 — Kernel and storage assurance

| Work item | Status |
|---|---|
| Memory-management and SMP audit | QEMU tested: TLB shootdown race fixed; shared-memory unmap ordering fixed; lock rule checked at run time (`klock`), one violation found and fixed (powerd start); `wait` lost children reaped after 30 s, fixed ([KERNEL-INVARIANTS.md](KERNEL-INVARIANTS.md)) |
| Concurrency and lifecycle stress tests | QEMU tested: `threadmem` (3 workers, frame reuse under pageout), `synctest` waits, ahci ended mid-write in `power-cut` |
| Storage fault injection | Host tested: reordered writes, I/O errors, torn sectors (AuraFS) |
| File system recovery after forced shutdown | QEMU tested: `power-cut` (3 cuts on one disk, files whole or absent; driver restart mid-burst) |
| Record unresolved invariants and risks | Done for this pass: R-16..R-18, KERNEL-INVARIANTS.md §7–8. R-16 closed 2026-12-24: address spaces are borrowed through the scheduler guard |

## Sprint 3 — Security and driver boundaries

| Work item | Status |
|---|---|
| Document DMA/IOMMU posture | Done ([DMA-POSTURE.md](DMA-POSTURE.md)); driver memory quarantine added |
| Audit device grants and shared-buffer lifetime | Done (DMA-POSTURE.md); kernel objects and all service ports audited, 5 fixes (KERNEL-INVARIANTS.md §8) |
| Test driver crash, revocation, restart | Existing suites (storage, display, nic-vendors); `power-cut` adds a restart mid-write |
| Parser fuzz targets | 7 targets existed (dns, elf, fs_image, media, packages, shell, tpm2); WireGuard receive/config target added: 236,621 runs in 5 min, no crash (2026-12-16) |
| Security claims per hardware configuration | Done ([SECURITY-CLAIMS.md](SECURITY-CLAIMS.md)); boot line for missing SMEP/SMAP no longer claims protection it lacks |

## Sprint 4 — Physical validation and recovery

| Work item | Status |
|---|---|
| Bring up physical test machines | Blocked: no hardware available to this project yet |
| Boot, display, input, storage, USB, network, audio tests | Blocked on hardware; QEMU suites cover each class ([HARDWARE-MATRIX.md](HARDWARE-MATRIX.md)) |
| Recovery and update rollback | Host tested: app installs and updates swap bundles by rename, so a cut leaves the old or new version; recovery finishes or undoes it (`interrupted_installs_are_finished_or_undone`). Before, the old bundle was deleted first. `pkg rollback` covered by existing tests. QEMU test of a power cut mid-update not written yet |
| Record reproducible failures | Ongoing in [BASELINE.md](BASELINE.md) (player A/V start-up, task-manager graph check) |
| Reprioritize on evidence | After hardware runs |

## Phase 1 §6.1 — Memory management

Most of this section was covered by the Sprint 2 audit ([KERNEL-INVARIANTS.md](KERNEL-INVARIANTS.md)). Where each item stands:

| Work item | Status |
|---|---|
| Physical-page ownership and lifecycle | Audited (Sprint 2); `faults` suite checks no frames are lost after injected failures |
| Page-table creation, modification, destruction | Audited (Sprint 2): shared-memory unmap ordering fixed |
| Copy-on-write under concurrent faults and teardown | Not applicable: the kernel has no copy-on-write (`spawn` builds a fresh address space; no `fork`) |
| TLB shootdown ordering on several CPUs | QEMU tested: race fixed; `spintest` takes pages from programs running on another CPU |
| Demand paging, swap, reclaim, pressure | QEMU tested: `swaptest`, `swapdisk`, `oomtest`, `threadmem`, `spintest` (memory suite) |
| Memory for programs by what is installed | Done 2026-12-29 (ABI 1.41): three quarters of the memory for people's programs together, a third of that for one, memory above 4 GiB used; `memlarge` with 1 GiB and 6 GiB ([KERNEL.md](KERNEL.md#memory-for-peoples-programs)) |
| Allocation failure at important boundaries | QEMU tested: `kselftest fault` (frames, channels, processes, user page faults) |
| Huge pages: split, promote, teardown | QEMU tested: `hugetest` |
| Shared-memory mapping and revocation | QEMU tested: `shmtest`/`shmkid`, `sharetest` |
| Fragmentation, reclaim and swap telemetry | `mem_stat` counters (reclaimed, swapped, huge, shootdowns, commit); no fragmentation measure yet |
| Kernel heap hardening, address-space randomization | Done earlier (hardening suite: ASLR, canaries, CFI) |

## Phase 1 §6.2 — Scheduler and process lifecycle

Measured by `schedbench` (process suite, every run prints its numbers). 2-CPU QEMU guest, 2026-12-16:

| Programs spinning 1.5 s | CPU charged in all | Fairness (Jain) | Start and reap |
|---|---|---|---|
| 1 | 99% of a CPU | 1.000 | 1.86 s |
| 2 | 99% | 0.999 | 1.92 s |
| 4 | 99% | 0.999 | 2.04 s |
| 8 | 100% | 0.999 | 2.28 s |
| 16 | 94% | 0.998 | 2.76 s |
| 32 | 101% | 0.986 | 3.77 s |

Nice 0 against nice 10 on one CPU: 81% to nice 0. Waking from a 10 ms sleep with every CPU busy: median 0 ms late,
99th percentile 0 ms, worst 10 ms (one timer tick). 100 programs started and reaped: 80 ms each, no user pages or
kernel heap left behind.

| Work item | Status |
|---|---|
| Benchmark at increasing task counts | QEMU tested (`schedbench`, above) |
| Fairness across priority classes | Nice: `schedbench`, `rttest`; real-time class: `rttest`; priority inheritance: `pitest` |
| Fairness across users | Mechanism exists (per-account weights, `cpu_shares`; `sharetest`); `schedbench` runs as one user |
| CPU limits, affinity, migration, starvation | CPU limit: `rttest`/`sharetest`; affinity: `schedbench` pins its nice pair; the starvation guard for real-time tasks: `rttest` |
| Exit during IPC, I/O, shared memory | Done: `exitstorm` (process suite) ends 48 children at random moments inside a channel with queued bytes and a handle in flight, a blocked pipe write, a shared object being written, and memory growth; user pages, shared pages and free kernel heap all come back (520 and 520 user pages, 28438 and 28437 free heap pages on 2026-12-22). Earlier: `faults`, `power-cut`, `shmkid` |
| Process groups, sessions, orphans, zombies | QEMU tested (`sigtest`, `stopkid`; lost children reaped after 30 s) |
| Per-CPU run queues and load balancing | Not changed: the measurements show even sharing up to 32 programs; one global queue under one lock |
| Real-time guarantees and limits | Real-time tasks run first but get at most about 95% of a CPU (19 ticks in 20), so normal tasks are never starved (`kernel/src/proc/scheduler.rs`; `rttest` checks both). No deadline guarantees: 10 ms ticks |

Found and fixed with `schedbench`: a timer tick that found the scheduler lock busy (another CPU held it) was
not charged to anyone. Two spinners were charged 33 ticks each for 1.5 s of running, under half of the real
time. CPU limits, fair-share weights and `ps` all read that count. Missed ticks were then charged with the CPU's
next tick; since 2026-12-24 programs are charged for the time they ran instead
([KERNEL.md](KERNEL.md#how-cpu-time-is-charged)). Also measured: programs got about one CPU of the two. CPU 0 runs the kernel and the desktop, and
lends itself to programs only while the kernel is idle. During the test the desktop was drawing the
Terminal's output.

## Phase 1 §6.3 — Syscall and ABI stability

| Work item | Status |
|---|---|
| Compatibility and deprecation policy | Done ([ABI-POLICY.md](ABI-POLICY.md)) |
| Versioned extensible structures | Documented rules (versioned in place, sized by the caller, or fixed) |
| User-pointer and length validation | `user_buffer` on every pointer argument; `sysfuzz` (random calls in 160 children) |
| Consistent error semantics | 1.0 calls `u64::MAX`, 1.1+ negative POSIX errno; `wait` now refuses unknown flags like the other flag-taking calls |
| Generated syscall documentation | Done earlier (`aurora-abidoc` from `abi/syscall.rs`) |
| Machine-checked conformance tests | `abiconf` (every call's version and filter group, refused numbers, documented errors) |
| Older clients against newer kernels | `abiold`: ABI 1.0/1.1 numbers and meanings frozen in the program, run in the `sysfuzz` suite. Keeping old binaries built by an older toolchain: not yet |

## Phase 1 §6.4 — Kernel concurrency and failure handling

| Work item | Status |
|---|---|
| Lock ordering and interrupt-context rules | Documented ([KERNEL-INVARIANTS.md](KERNEL-INVARIANTS.md) §1) |
| Development-time lock diagnostics | Test images count spin locks held per CPU; dozing or lending CPU 0 with one held is reported (`lockcheck`), the main suite requires 0 |
| Blocking while holding critical locks | Audited; the one violation found (power port start) fixed |
| Interrupt storms and device timeouts | Storms: a message vector over 1000 per 10 ms tick has its device's messages held off for 100 ms, five storms in 10 s leave them off (driver polls); tested with a self-IPI storm on the root disk's AHCI vector (`kselftest storm`, about 260k/s, disk still works). INTx lines were already masked until the driver sleeps. Timeouts: block and file-system request limits (ufs), DMA fault quarantine |
| Watchdog for stuck paths | Done: CPU 0's timer reports a kernel task busy 5 s, a loop waiting 30 s, or an application CPU without ticks for 3 s, with the loop phase and code address (`kselftest hang`, `kselftest wedge-cpu` in the hardening suite) |
| Crash records with subsystem context | Done: panic report names CPU, uptime, image base, running task, locks held. Since 2026-12-25 it also has the stack and the end of the log, is kept in memory over the restart and written to `/var/log/crash/`; the screen says what happened, the computer starts again by itself, and stays stopped after three times in a row (hardening suite). Open: whether real PCs keep the memory |
| Fault injection | Storage (Sprint 2). Kernel: `kselftest fault` makes frame allocation, channel creation, process creation or user page faults fail on purpose (test images); the `faults` suite runs programs through each and checks clean failure, the out-of-memory end of the one program starved, normal operation afterwards and no lost frames. Driver-facing: a hung storage driver (stopped with `kselftest freeze`) now times out after 10 s (30 s for flush and trim), is ended and restarted, and the request is sent again. Before, it timed out after 30 s and every later request failed as busy (faults suite) |

## Phase 2 §7.5 — Fuzzing programme

| Target (ROADMAP §7.5) | Fuzz target | Status |
|---|---|---|
| ACPI tables and AML | `acpi` (RSDP, XSDT/RSDT, FADT, DSDT sleep types, MADT, SSDT, TPM2, DMAR; AML device scan) | New: 814,439 runs in 5 min, no crash (2026-12-16). The kernel now parses through it (`kernel/src/drivers/acpi_tables.rs`) |
| USB descriptors | `usb` (device, configuration with interfaces and endpoints, hub and string descriptors; CDC MBIM; UVC camera formats) | New: 32,294,607 runs in 5 min, no crash (2026-12-16). The xHCI, EHCI and UHCI drivers now share one parser (`userland/src/usbdesc.rs`) |
| File-system metadata and repair | `fs_image` | Existing. Found a 3.5 GB allocation from a 48 KiB image (2026-12-24, fixed) |
| Package manifests and archives | `packages` | Existing |
| Text and pictures on their way to paper | `paper` (layout, drawing, page raster, read back) | New (2026-12-26) |
| PDF documents | `pdf` (reading, repairing, unlocking, drawing, colour profiles, letters, links, contents) | New (2026-12-28) |
| IPC messages and handle transfer | `deskipc` (the desktop's outcomes and session calls, decoded by the kernel; its commands) | New: 37,643,000 runs in 5 min, no crash. Channel handle transfer: `sysfuzz` (QEMU) |
| Syscall arguments | `sysfuzz` (QEMU, random calls in 160 children), `abiconf` | Existing |
| Network packet parsers | `dns`, `wireguard`, `net` (packet filter, router advertisements, certificates), `wifi` (802.11 frames), `print` (HTTP and IPP answers), `stack` (smoltcp as netd sets it up) | `stack` is new (2026-12-25); `net`, `wifi` and `print` are new (2026-12-24) |
| Image and media decoders | `media`, `hevc`, `aac` | `hevc` and `aac` are new (2026-12-25) |
| Text for the screen | `text` | New (2026-12-25): found an unbounded glyph cache and names that could be turned around |
| USB class drivers | `usbbus` (hubs, input, mass storage, against devices that misbehave) | New (2026-12-25); with the `usb` QEMU suite, where sticks make every third command fail |
| Power port and `powerd` | `power` (the real daemon against a model of the kernel's side) | New (2026-12-25) |
| Boot and configuration metadata | `elf`, `tpm2`; unit files in `packages` | Partly |

The USB parsers already stayed inside their data. The xHCI driver and the EHCI/UHCI core each had their own copy,
and those two copies have now become one. The endpoint list of one interface is now capped at 30 (the USB limit).

Found while making the ACPI target: the kernel read firmware tables through raw pointers and checked only
their first 36 bytes. Three reads could go outside a table:
- The FADT parser read fields up to offset 148 whatever the table's length.
- The DSDT's length was used before it was checked. A DSDT shorter than 8 bytes made the `_S5_` scan length
  underflow, and the scan then ran through memory.
- MADT entries were read up to the table's claimed length (as much as 4 GiB) with no mapped-range check.
On a machine with broken or hostile firmware each of these faults or hangs the boot. The parser now works on
slices bounded by each table's length and by the memory the kernel can read. Fields a short table lacks read as
zero. Regression tests for each case run in the release gate (`fuzz` crate tests).

`scripts/fuzz.sh` runs a campaign over every target; the last one is recorded in
[SECURITY-REVIEW.md](SECURITY-REVIEW.md).

Since 2026-12-25:
- The `aml` target runs the firmware's bytecode and events, with hardware refused and with hardware that answers.
- `.github/workflows/fuzz.yml` runs every target each week and on request. It keeps the corpora and each run's
  coverage between runs, shows how the coverage of a target moved in its summary, and keeps the input of a failure. GitHub starts scheduled workflows
  from the default branch only, so the schedule begins once this is on `main`.

Not yet: continuous campaigns.

## Phase 2 §7.2 — Driver and process capabilities (inspection)

`tasks` (alias `ps`) now ends with a **Rights** table: one row for each process, read from what the kernel
enforces right now.

| Column | Source | Example |
|---|---|---|
| CALLS | The process's system-call filter (`restrict`); `(kill)` if a refused call ends it | `no signal,service,driver` |
| PATHS | Its path limits (veil): how many paths, and whether they are locked | `5 path(s), locked` |
| APP | The permission bits its app package declared | `0x0003` |
| DEVICE | A driver's grant: PCI address and ids, the BARs it may map or reach by port, whether its DMA has its own IOMMU domain, the mailboxes it registered | `00:02.0 1af4:1050 [mem 0xfe000000+0x4000] DMA confined, mailbox screen` |

The main suite checks the virtio-gpu driver's row. Since 2026-12-22: written shared-buffer ownership rules
([DMA-POSTURE.md](DMA-POSTURE.md), seven rules), and the `hostile-driver` suite. A deliberately hostile driver (`baddrv`,
test images only, bound to QEMU's edu device) tries 19 routes past its grant: moving a BAR or the ROM, config
offsets out of range, ports that are not its own (0xcf8, 0x60, COM1), BARs it does not have, registering mailboxes
of four other driver classes, the screen, 1 GiB of DMA, and physical addresses of its stack and of kernel memory.
All 19 are refused and its own BAR still works. It then crashes: the kernel restarts it three times, gives up, marks
the device failed, and the disk, the other drivers (0 restarts) and the desktop carry on.

Since 2026-12-22:
- **Revoking a grant with I/O in flight** is covered by §9.1: block requests, removals and restarts are
  serialized on the kernel task, and the hot-swap suite ejects a drive while an app writes to it.
- **§7.1, a malicious device and stale mappings.** The hostile-driver suite now runs with VT-d. The device
  itself (edu's DMA engine) writes to kernel memory, past the driver's buffer, and into the freed buffer of the
  driver instance before it. All three are blocked and logged (fault reason 0x5), while DMA inside the driver's
  own page works. Each restart gets a new DMA domain (DMA-POSTURE.md).

## Phase 2 §7.3 — Application sandboxing (escape tests)

`sandboxapp` starts as an app with locked path limits (the veil) and no driver, service or signal calls. It
then tries to get out by each route an app has. Every attempt must be refused where the boundary is enforced,
and the sandbox suite fails on any `BAD` line.

| Route | Attempt | Boundary that refuses it |
|---|---|---|
| Direct file mapping | `mmap_file` of `/etc/aura/users` | Kernel veil check (`Acces`) |
| Path traversal | `mmap_file("/public/../etc/aura/users")` | Kernel rejects any `..` before the veil (`Inval`) |
| Widening the limits | `unveil("/")`; `restrict(ALLOW_ALL)` | Locked veil (`Perm`); the filter can only narrow |
| Delegation through the file service | open, list and stat `/etc`; open through `..` | File service checks the caller's veil and app rights |
| Delegation through shell calls | read, delete, run, grant | `apppkg::check` (veil first, then permissions) |
| Signals | `kill` of the parent and of pid 1 | No signal right (`Perm`) |
| Inheritance by spawn | `escapekid` checks its own limits and declared set | The child inherits the veil and filter, locked, and runs as the app with the app's declared permissions (since 2026-12-22) |
| Inheritance by exec | `exec` into `escapekid` | Limits survive exec |

Found: none of the routes got through. The one failed check on the first run was the test's own mistake. It
expected `Acces` for a `..` path, but the kernel refuses such paths earlier, with `Inval`.

Since 2026-12-22 ([CAPABILITIES.md](CAPABILITIES.md)):

- A capability model with eight classes (files, network, devices, input, display, system information,
  processes, privileged), each tied to the boundary that enforces it.
- Inheritance is defined and enforced. Found on the way: a child an app started kept its filter and path
  limits but not the app's identity. It was checked as an unnamed program with no permissions, under its own
  program name, so it got a data folder of its own (`~/Library/Application Support/<child>`) outside the app's,
  could not use what the person had allowed the app, and a prompt for it would have named the wrong program.
  A child now runs as the app with the app's declared set (the intersection when the child is itself an app);
  `exec` keeps the app identity.
- Revocation semantics are written down: the next call for stored grants, policy blocks and Settings (which
  also ends "Allow this time"); open files and connections are not taken back.
- Prompts name the exact file or shell call and, for a child, the program that asked. The apps suite checks
  the file path in the prompt.

- Revoking while a request waits (2026-12-24): a file lock an app waited for is refused if its permission went
  meanwhile. It used to be granted. Tested in the `app-permissions` suite.

- Destination limits for `network` (2026-12-25): the `hosts` key of a manifest (APP-PACKAGES.md). `netlimit` in the
  main suite checks them for the app, a thread, a child and an `exec`.
- Threads of an app now count as the app. They had no permissions, and in a program an app had started they passed
  for that program instead.

## Phase 2 §7.4 — Encryption, TPM and audit

Written up in [STORAGE-CRYPTO.md](STORAGE-CRYPTO.md) (2026-12-22):

- **Review of metadata integrity and rollback.** Eight findings against an attacker with the disk. The main
  ones: metadata has CRCs, not keyed MACs (M1); system files such as the accounts file are in the clear (M2:
  the admin's PIN record or escrow public key can be replaced offline); nothing outside the disk counts volume
  generations, so the whole disk can be rolled back (M6). Program signatures and encrypted file contents hold.
- **Authenticated integrity** for encrypted volumes: a design with per-block HMAC tags, a Merkle tree whose root
  commits with each AuraFS journal commit, and a TPM NV counter against rollback. Not implemented.
- **System-volume encryption and preboot unlock:** eight requirements. The prompt runs in a minimal signed
  userspace from the ESP, because every keyboard driver is in ring 3. Unlock is by TPM (PCRs 0, 2, 4, 7, 9
  and a PIN), passphrase or recovery key, with resealing before an update's reboot. Not implemented.
- **Key lifecycle:** a table for every key (PIN KEK, file key, escrow pair, FDE master and data keys, audit
  keys, backup key, build key): how it is generated, derived, rotated, recovered and destroyed.
- **TPM enrolment and trust:** ownership, EK certificate check, an AK certified by the EK instead of trusted on
  first use, sealing policy, golden values, clearing. Not implemented.
- **Audit log under crash and a full disk (tested, aush host tests).** A power cut at each device write of a
  record never leaves a torn line or a broken chain. On a full disk, events used to be dropped silently. They
  are now counted, shown by `audit`, and recorded as one record ("N audit record(s) could not be written")
  once there is room.

Not yet: TPM validation on physical hardware, and an independent security review.

## Phase 3 §8.1 — File-system correctness (model tests)

`aurafs/tests/model.rs` runs random sequences of make-folder, write, append, truncate, remove and rename
against AuraFS and against a plain in-memory tree. Folders nest three deep, and the four names are shared, so
operations often collide. After every operation, AuraFS and the model must agree on whether it succeeded.
Every 16 operations the whole tree is compared, listings and file contents. Every 64 operations the volume is
unmounted, remounted and checked (`check` must report no errors).

| Test | Disk | What it shows | Result (3,000 seeds × 400 operations) |
|---|---|---|---|
| `random_operations_match_the_model` | 16 MiB | Name, nesting and move rules; data survives remount | Pass |
| `a_full_disk_refuses_cleanly` | 384 KiB | A write refused with `NoSpace` changes nothing; the volume still checks clean and remounts | Pass |

The same model runs against the formats AuroraOS writes on removable media (`vfs/src/tests_model.rs`). Each
seed starts from an image made by the format's own mkfs. Every 100 operations the volume remounts and runs its
own `check`. At the end the image goes to the reference checker.

| Format | Reference checker | Result (40 seeds × 300 operations) |
|---|---|---|
| FAT32 | `fsck.fat -n` | Pass |
| exFAT | `fsck.exfat -n` | Pass |
| ext4 | `e2fsck -fn` | Pass after two fixes |

Found:
- AuraFS: renaming a path that does not exist onto itself (`rename x x`) reported success. It now returns
  `NotFound`.
- ext4: a file deleted before the clock was set got deletion time 1. e2fsck reads a value that small as a link
  in the orphan list and reported the list as corrupt. The time now falls back to the volume's last write or
  mount time.
- ext4 refused `rename x x`, which FAT, exFAT and AuraFS accept. It now accepts it too, so all formats share one
  contract.

The release gate runs each AuraFS test with 64 seeds and each format with 6 (`AURAFS_MODEL_CASES` and
`VFS_MODEL_CASES` set more).

Crashes inside an operation (2026-12-25, `a_power_cut_inside_any_operation_leaves_before_or_after`): every random
operation, trim and wipe is cut short three times, on a drive that may keep any part of what was not flushed, in any
order, the last block torn. A quarter of the recoveries are cut short too. The volume must mount, check clean and hold
the tree from before the operation or after it, and a finished operation must not be lost. To show the test can
fail, each flush of a commit was taken out in turn: it noticed all of those that matter.

Found:
- The journal's checksum did not see the metadata in it. Inodes and the superblock end in their own CRC-32, which
  cancels their content out of a CRC-32 over the block, so a half-replaced journal could pass for a whole one. The
  flushes hid this; a drive that ignores one would not. Journal headers now also hold a CRC-32C (AURAFS.md).
- One of the five flushes of every save was not needed. The new data and the staged journal blocks now share one.

Several programs at once (2026-12-25, `fsrace` in the QEMU `storage` suite): four copies of one program replace, read, move
and remove the same four files and add to one log. A reader sees one whole write or none, every record added is in the
log once and in order, and the volume checks clean afterwards. No fault found.


Since 2026-12-22 ([FILESYSTEMS.md](FILESYSTEMS.md)):

- A capability matrix for the nine formats (AuraFS v3 and v4, FAT, exFAT, ext4, ext2/3, NTFS, ISO 9660, APFS),
  and which ones are installation targets (AuraFS v3 only) against removable media.
- One rule for unsupported operations: `ReadOnly` or `Unsupported`, never a silent or partial result; a move
  across volumes copies and removes. Noted: the file service maps both errors to generic errnos (`Acces`,
  `Inval`), so programs rely on the message.
- Concurrent access: aush test `concurrent_file_access_has_defined_results` (snapshot reads, overlapping
  writers with the last close winning and no mixed bytes, two appenders, removal while open, the shell and
  the file service seeing the same file).
- Feature interplay on v4: aurafs test `snapshots_reflinks_quotas_and_acls_together`. Found and documented:
  v4 volumes refuse access lists, extended attributes and quotas (v3 has them); a reflink is charged in full
  to each file's owner; blocks kept only by a snapshot are charged to nobody.
## Phase 3 §8.2 — Block layer and device recovery

Disks behind ring-3 drivers (AHCI, NVMe, USB storage) follow one contract (`kernel/src/ublk.rs`):
- One request at a time per controller. The kernel checks every block range itself.
- Reads and writes time out after 10 s; flush and trim after 30 s.
- A driver that crashes or does not answer is ended and restarted, and the request is sent again to its
  replacement (at most twice). A disk with no working driver after 15 s fails the request with `Io`.
- A device error comes back to the caller as `Io` ("device error").

| Test (storage suite) | What happens | Result |
|---|---|---|
| `kselftest fault blkerr 1 3 nvme0n1` | Writes to the NVMe FAT32 volume fail as device errors | The shell shows `put: device error`. Once the fault is off, writes and reads work and `fsck.fat` finds the image clean |
| `kselftest fault blkhang 1 1 nvme0n1` | A request is treated as unanswered | The NVMe driver is ended and restarted (restart 1 of 3); the write completes on the replacement |
| `end <ahci pid>` (existing) | The system disk's driver ends | Restarted; the root disk keeps working |
| PCIe hot removal (existing, `hotswap`) | An NVMe disk disappears | Its volumes go away; no request is left blocked |

The fault points exist only in test images. They can target one disk by name.

Since 2026-12-22:

- **Flush and ordering, checked at the device.** The `flush-order` suite has QEMU trace the commands the AHCI
  and NVMe devices receive. While a file is saved, every group of writes reaches the disk followed by FLUSH
  CACHE EXT, and the save ends with a flush (three saves: 42 to 57 writes, 23 to 32 flushes, no write left
  unflushed). A sync of the FAT volume on NVMe sends NVMe Flush.
- **Time-out and cancellation rules written down** (KERNEL.md, "Block requests"): one request outstanding at a
  time, so the device sees the file system's order; 10 s for reads and writes and 30 s for flush and TRIM; a
  request that times out ends the driver and goes again to its replacement, at most twice more; a request
  cannot be withdrawn from a device once posted. KERNEL.md had said a silent driver fails the request after
  30 s, which was out of date.
- **Mixed workload** (`perfbase`, `mixed.*`): a small read takes 3.1 ms alone and 12.1 ms (median; 21.9 ms
  worst) behind a process saving files without pause. Reads have no priority over writes; PERFORMANCE.md
  says what would shorten the wait.

- **Cancellation by the caller** (2026-12-24, ABI 1.26): `call_cancel` withdraws a request to the system service
  that has not begun, or that waits for a file lock or a connection (KERNEL.md; `aiotest` and `locktest` in the
  `process` suite). A request being carried out is finished and answered. A blocked `call` cannot be withdrawn.

## Phase 3 §8.3 — Backup and restore (recovery without AuroraOS)

The hourly encrypted backups (`backup`, `vfs/src/backup.rs`) can now be read on another machine.
`aurafs` (tools/aurafs-tool) opens the backup disk image directly: a partition table or a whole-disk FAT,
exFAT, ext or AuraFS volume. It reads the passphrase from `AURAFS_BACKUP_PASSPHRASE` or standard input.

| Command | Does |
|---|---|
| `aurafs tm-stores <disk>` | Lists the backup stores on the disk |
| `aurafs tm-list <disk> <store>` | Lists the snapshots with date, file count and size |
| `aurafs tm-verify <disk> <store>` | Opens every snapshot and authenticates every object; non-zero exit on a problem |
| `aurafs tm-restore <disk> <store> <n\|latest> <path> <new-dir>` | Copies a file or folder out of a snapshot. Refuses an existing destination and any path that could climb out of it |

The backup suite now checks these on the disk the VM wrote:
- `tm-list` and `tm-verify` pass.
- `tm-restore` of snapshot 1 and of `latest` give the old and new file versions.
- A wrong passphrase is refused.
- On a copy with one object deleted and another changed by one byte, `tm-verify` reports one as missing and
  the other as damaged.

Already in place: selective restore inside AuroraOS (`backup restore`), retention by thinning, `backup verify`,
and opening the store on a second boot.

Since 2026-12-22:

- **Full-system recovery onto replacement storage.** `aurafs tm-rebuild <disk> <store> <n|latest> <new-image>
  [MiB]` formats a new system volume, adds this build's system files, copies in everything in the snapshot with
  owners and spheres (accounts, key vaults, settings, every user's files), checks it and writes it as a new file.
  The procedure is in BOOT-RECOVERY.md. The `backup` suite rebuilds a disk from the backup the VM wrote and boots
  it as the only disk: alice signs in with her old PIN and reads her private file, and the admin reads theirs.
  Private files sit unencrypted on the new volume until their owner (or the admin, through escrow) signs in;
  this is documented, with `disk scrub` for the freed blocks.
- **Graphical backup and restore.** In Settings > Backups an administrator turns backups on (a disk, a passphrase), says how
  often they are made and turns them off; everybody sees their state and the snapshots they may see, with Back up now (admin)
  and Restore home folder. Restore copies the home folder from the selected snapshot into
  a new `Restored-<date>-<time>` folder and opens it in Files. It goes through a direct desktop call
  (`Provider::backup`, call 44; `backup_state` and `backup_on`, 81 and 82). Tested in the `backup` suite: the admin
  deletes a file, restores the home folder from the page, reads the file in the restored folder, turns backups off and,
  with the passphrase of those on the disk, on again.
  Screenshot: `docs/evidence/backup-settings.png`.
- **Recovery media**: the installer image with the host tool (BOOT-RECOVERY.md), as before. There is no
  bootable restore environment that runs `tm-rebuild` without a second machine.

## Phase 4 §9.1 — Device lifecycle

Every device has one explicit state, kept by the kernel (`kernel/src/devlife.rs`). The states and the moves
allowed between them are in `aurora_drvpack::life`, with host tests:

| State | Meaning | Entered from |
|---|---|---|
| discovered | Enumerated, no driver | Boot enumeration, hot plug, or removed (a new card in the slot) |
| assigned | A driver was started or restarted and is setting up | discovered, active (driver crash), suspended |
| active | Its driver registered and serves it | assigned, suspended (after a wake) |
| suspended | Powered down: system sleep, or D3hot for a device with no driver | discovered, assigned, active |
| failed | Its driver hit the restart limit (3) | assigned, active, suspended |
| removed | Ejected or pulled; driver ended, DMA blocked | any state except removed |

Every move is logged (`lifecycle: 00:03.0 e1000: assigned -> active`). A move the table does not allow is still
recorded, but logged as a warning and counted. `devices` shows each function's state and a summary line
(`lifecycle: 6 active, 9 discovered, ...; N move(s), 0 not allowed`).

QEMU checks:
- **Main suite:** no move that the table does not allow. The e1000 becomes active. Devices are suspended and
  made active again around S3. A virtio-gpu crash goes active → assigned → active.
- **Hotswap suite:** two rounds of hot-plugged NVMe go discovered → assigned → active → removed; in round 2 the
  slot also goes removed → discovered.

Since 2026-12-22 (the failed-device isolation item was closed with the hostile-driver suite):

- **Device identity and resources.** `devices <bus:dev.fn>` gives every device the same description: vendor,
  device, subsystem, class and revision; a stable id `pci-<vendor>-<device>-<subsystem>@<address>`; the
  lifecycle state; the driver and pid; and the grant (BARs, DMA confinement, mailboxes) or, with no driver, the
  BARs. A device that has gone answers `no longer present`.
- **Driver startup and shutdown contract** written down in DRIVERS.md: enumeration → grant (BARs, interrupt,
  IOMMU domain) → mailbox registration → active; when a driver ends: interrupt disarmed, bus mastering off,
  IOMMU block, and DMA memory freed only once the task is off every CPU (kept if the block was not confirmed);
  up to three restarts, then failed; for an ejected device, stop without restart → removed.
- **Revocation during active I/O.** Block requests, removals and driver restarts all run on the kernel task, one
  at a time, so a grant is never taken away under a request in a mailbox. The hot-swap suite ejects the drive
  while an app (`iowriter`, a test package that declares files.write) saves files to it without pause:
  111 to 131 saves before the eject in three runs, then clean failures ("put: no such file or folder"), no
  kernel fault, and the root disk still reads and writes.
- **Repeated enumeration.** The hot-swap suite now plugs and ejects the same slot six times: each round goes
  discovered → assigned → active → removed with no move the table forbids, and takes 1.3 s from `drive_add` to
  active every time. The files written in all six rounds are on the drive afterwards, and `fsck.fat` is clean.

Not covered: a surprise removal without the slot's eject request (QEMU's PCIe slots always ask first), and USB
and Thunderbolt devices.

## Phase 4 §9.2 — Hardware validation matrix (the validation run)

[HARDWARE-MATRIX.md](HARDWARE-MATRIX.md) lists every device class with its status. It is honest about the
gap: **no row is physically tested yet**. To make physical validation repeatable, `hwcheck` (an app package
that declares system.info, network and files.write) runs the roadmap's categories on the machine it boots on. The categories are boot,
device lifecycle, display, input, storage, USB, network, audio, power/thermal/battery and suspend. Each ends
PASS, FAIL, ABSENT or MANUAL, and the run saves a report with no serial numbers or addresses. The matrix
document gives the procedure and the rule for a row to read "Tested (physical)": two recorded runs on named
hardware.

The main QEMU suite runs `hwcheck` and requires PASS for boot, lifecycle, storage, usb and network, MANUAL for
display and input, and no FAIL. The current QEMU run gives 6 pass, 0 fail and 4 to check by hand (power passes since §9.3 added acpid and the test SSDT).

The app permission policy changed with it. `display` with no arguments and `power status` now need
system.info. Before, apps could not make these calls at all. With any other arguments (set a mode, sleep,
power off) they stay closed to apps; `apppkg` tests cover both.

Not yet: any physical run (it needs the hardware). Update/recovery and Wi-Fi categories will be added once
those paths can be checked from inside the OS.

## Phase 4 §9.3 — Driver expansion order

The roadmap gives an order, not a list of drivers:
1. stabilize what exists;
2. Ethernet and Wi-Fi experience;
3. battery, thermal, fan, lid and power button;
4. suspend/resume lifecycle;
5. Bluetooth;
6. cameras, printing, touch.

Where each step stands:

| Step | State |
|---|---|
| 1. Stabilize storage, USB, display, input, audio | The drivers run in ring 3 with lifecycle states (§9.1), fault injection (§8.2) and the hwcheck run (§9.2). The remaining intermittent failures are the last item of the roadmap work (flaky tests) |
| 2. Ethernet and Wi-Fi | Ethernet (e1000, rtl8139, virtio-net) in netd. Wi-Fi: a station with WPA2- and WPA3-Personal in netd (`wifiproto`), tested over a simulated radio against an independent access point (`wifi` suite); remembered networks rejoined on their own; a Wi-Fi menu on the desktop's bar; no chipset driver yet (WIRELESS.md) |
| 3. Battery, thermal, fan, lid, power button | Partially implemented: AML readings and sleep actions work when methods need no hardware; EC-backed laptop readings and active fan control remain unavailable |
| 4. Suspend/resume lifecycle | S3 with Suspended/Active lifecycle moves (§9.1), powerd's notices; resume tested in QEMU 11.2.0 (boot 4), not on hardware |
| 5. Bluetooth | Not started (after step 4 holds on hardware) |
| 6. Camera, printing, touch | Not started; the matrix lists them as unsupported |

Step 3: the firmware's AML now runs in `acpid`.
- **Isolation.** acpid is a ring-3 process with console, memory and messages only (uid 907). It runs the
  `acpidev` crate, whose interpreter is `acpidev/src/aml.rs` (until 2026-12-25 the `aml` crate). The kernel copies the DSDT and SSDTs to it and
  keeps the lines it prints. The interpreter's hardware is refused. Readings whose methods
  need it are reported as "needs hardware acpid may not use (not read)", never made up. The kernel ends an acpid that does not answer within 10 s and restarts
  it up to 3 times.
- **Readings.** `power status` lists the readings: battery charge, rate, capacity and voltage; AC adapter
  state; lid state; fans; thermal zones with their passive and critical points. Model and serial strings
  are never printed.
- **Actions.** Since the powerd roadmap (below), acpid only reports telemetry and powerd decides: a lid
  closing, or a battery at its critical level while discharging, asks for sleep.
- **Tests.** In QEMU, the test images add an SSDT (`scripts/mk-power-ssdt.py`, assembled without iasl) with
  one of each device. The `acpi` suite checks every reading. acpid loads QEMU's own DSDT too: "loaded 2 of
  2 table(s), 6 power device(s)". hwcheck's power category now passes in the main suite. The host tests
  (`cargo test -p acpidev`) cover:
  - the readings;
  - a battery behind the EC;
  - every AML operator, 120 methods compared with ACPICA (`scripts/aml-compare.py`);
  - code that polls hardware, never ends, nests without end or asks for huge objects;
  - bad and random tables;
  - the actions;
  - mAh batteries.

- **Embedded controller and events (2026-12-25).** acpid reads the EC through ports 0x62/0x66; the kernel passes on
  the two commands that read and refuses the rest. The firmware's GPE methods (`_Lxx`, `_Exx`, `_Qxx`) run in acpid,
  so a lid, battery or button is acted on at once. Tested in the `ec` suite with an EC added to QEMU, not on a laptop.

Not yet:
- methods that write to the EC (some laptops select a battery that way), or use the global lock;
- fan control;
- `_CST` C-states.

## Phase 5 §10.1 — Networking: the application socket API

Programs open their own network connections through the system service (ABI 1.16). Before, only the shell's
`net` call reached the network, one whole request and answer at a time.

- **The calls.**
  - `CALL_NET_OPEN` proto host port gives a connection id. A TCP connection may still be opening; its
    state comes with every receive. `host` may be a name, resolved through netd's DNS cache.
  - `CALL_NET_SEND` id + bytes answers how many bytes were taken (0 while opening or full).
  - `CALL_NET_RECV` id max answers the bytes and the state: `opening`, `open`, `eof` or `closed`.
  - `CALL_NET_CLOSE` id closes it.

  The calls are non-blocking; netd answers each at once. The userland library wraps them as `net_open`,
  `net_send`, `net_recv` and `net_close` (`NetConn`, `NetState`).
- **Where things run.** netd (ring 3) keeps the smoltcp sockets and knows only ids. The kernel keeps
  which process owns each id. Only the owner can send, receive or close (`BadF` otherwise). A process's
  connections are closed when it ends, and they go with netd if it restarts. Limits: 8 per process, 32 in
  all (`Again`).
- **Enforcement** comes from three layers:
  - The system-call filter has a new group, `ALLOW_NET` (`Perm` without it).
  - An app must declare and be granted the `network` permission (`Acces` otherwise). It is the same
    permission as the `net` call, with the same prompts and `permit`/`policy`.
  - The firewall's outbound rules apply to the frames.

  Opened connections are logged (`[ ok ] net: pid N opened tcp a.b.c.d:port`). Filter refusals are logged
  as `[deny]`.
- **Tests.** The main QEMU suite installs the `nettest` app package (declares `network`) and runs it. It
  checks:
  - an HTTP request to the host's web server, read to `eof`;
  - a UDP exchange with the host's echo server;
  - a refused port reporting `closed`;
  - bad protocol, port and host name;
  - another id not being usable;
  - the per-process limit and that closing frees room;
  - the filter group;
  - the kernel closing a connection left open when the program ends.

  The sandbox suite checks that `sandboxapp`, which does not declare `network`, is refused.

### Connection tracking and a stateful firewall

The firewall moved into `netproto::filter`, where it is tested on the host, and the kernel uses it on both sides
of `netd` as before (KERNEL.md, "Firewall").

- **Connection tracking.** TCP (opening, open, closing), UDP, ICMP echo, ICMP errors about a tracked connection,
  later fragments, and DHCP answers to a broadcast. At most 2048 connections are kept, each ending after a time
  without frames. Tracking replaces the old rule that ports 49152 and up were spared: a rule without a port no
  longer covers the TCP or UDP frames of a tracked connection.
- **Policies.** There is one policy per direction (`net firewall policy in|out allow|deny`). By default inbound
  frames pass only as replies, or to a service the system listens on (the HTTP server tells the firewall its
  port), and outbound frames pass. Policies are saved with the rules. A file from before has no policy lines and
  loads with the defaults.
- **Inspection.** `net firewall` shows the policies, the listening services and the counts of tracked
  connections. `net firewall conns` lists the connections. Both are open to every user.
- **Fix found along the way.** Resuming from sleep rebuilt the network and lost the rules, which had been loaded
  only at boot. They are now carried over; the tracked connections are dropped.

Tests:
- 19 host tests: the default policy, replies, services, rules without ports, lifetimes, the bounded table,
  broadcasts, ICMP errors, fragments, saving and loading, and every truncation and thousands of corrupted copies of
  frames, which must not panic.
- The QEMU firewall suite checks the policy, the listening service, `conns` for ping and HTTP, frames to a stopped
  server being dropped, and a policy change being logged.

### Listening sockets for programs (ABI 1.17)

`CALL_NET_OPEN` with host `*` listens on a port of every address. No new call number was needed: the listener
is a connection id like any other, used with the calls that already exist.

- **TCP listeners.** netd keeps four sockets waiting on the port. `CALL_NET_RECV` answers `listening`, or
  `accepted` with the new connection's id and peer, and puts a fresh socket in the taken one's place. A new
  connection counts towards the process's limit, and none is taken while the process is at it. A handshake that
  fails leaves its socket closed, and it listens again.
- **UDP listeners.** They take datagrams from anyone. Each receive names the sender, and a send answers the last
  sender.
- **Rules.**
  - Ports below 1024 are the admin's.
  - A port is held by one listener, and the HTTP server counts as one.
  - While a program listens, its port is a listening service for the firewall, so connections reach it under
    the default inbound policy.
  - Ownership, closing when the process ends, and the network permission work as for other connections.
- **Library.** The userland library adds `net_listen`, `net_accept`, `net_recv_from` and `NetPeer`.

Tests: in the main suite, `nettest` listens on TCP 8090 and UDP 8091, which QEMU forwards from host ports 8082
and 8083. A thread in the test harness connects once nettest says it is listening: it sends a line and expects
`hello aurora` back, then sends a datagram and expects `pong`. nettest also checks the admin-only ports, the
port held by one listener, a listener that sends nothing, an empty accept, a UDP listener with no sender yet,
and that closing frees the port.

### Malformed frames against the firewall and netd

Test builds have `net junk <count> [raw]` (admin only). It queues damaged frames addressed to this machine as if
the adapter had received them.
- **Frame kinds:** TCP SYNs to the server port, TCP segments with data, DHCP- and DNS-like answers with options,
  records and compression pointers that point anywhere, ICMP echo, IPv4 with options, ARP, fragments and IPv6.
- **Damage:** flipped bytes, cuts, and random length and header-size fields. Most frames get valid IPv4 and
  TCP/UDP/ICMP checksums after the damage, so smoltcp parses past its first check.
- **Paths:** without `raw` the frames go through the firewall; with `raw` they go straight to netd's stack.

The firewall suite sends 4,000 frames through the firewall and 8,000 raw ones. It then checks that netd is the
same process (it neither ended nor restarted), that nothing in the log failed or panicked, that the HTTP server
still answers, and that the firewall counted drops. It passes. The firewall's own parser has the host tests above
(every truncation of each test frame, and corrupted copies).

### IPv6: addresses, ping, and the firewall

- **Addresses.** netd's smoltcp now has IPv6. smoltcp 0.12 has no SLAAC, so netd does that part itself, in
  `netproto::ndp` (host-tested).
  - It makes the link-local address from the adapter's MAC (modified EUI-64).
  - It sends router solicitations, three at most, four seconds apart, until a router answers.
  - It reads router advertisements, keeping only those valid by RFC 4861: hop limit 255, a link-local source,
    a correct checksum and sane option lengths. From an autonomous /64 prefix it makes the address, which ends
    with the prefix's valid lifetime, and it takes the router as the default IPv6 route. Neighbour discovery
    itself is smoltcp's.
- **Commands.** `net` shows `inet6` (the address and its router) and `link6`. `net ping6 <address>` pings
  over IPv6.
- **Firewall.** It judges IPv6 frames as it does IPv4 ones.
  - It skips extension headers (eight at most); fragments past the first follow their host.
  - It tracks ICMPv6 echo, and passes ICMPv6 errors (packet too big included) when they concern a tracked
    connection.
  - Neighbour discovery and multicast listener messages pass, like ARP.
  - Addresses are kept as IPv6, with IPv4 ones mapped. Rules without a network cover both families; networks in
    rules are IPv4 only.
- **Tests.**
  - 7 more host tests for the firewall: the default policy, neighbour discovery, echo and errors, extension
    headers and fragments, rules, corrupted frames, and address text.
  - 5 for `ndp`: addresses, advertisements, invalid advertisements and prefixes, the solicitation, and parsing
    addresses.
  - The QEMU firewall suite waits for the address from QEMU's `fec0::/64` and checks `net`. It then pings
    `fec0::2`, sees the echo in `net firewall conns`, sees `deny icmp` drop the replies, and pings again after a
    reset.

### IPv6 for programs

- **Opening connections.** `CALL_NET_OPEN` takes IPv6 addresses (`fec0::2` or `[fec0::2]`), TCP and UDP.
  - A name is looked up for A records first. When it has none, its AAAA records are used. This needs an IPv6
    address of this machine, unless the address asked for is link-local.
  - The unspecified address, loopback and multicast are refused with `Inval`.
  - The ABI is unchanged; there is one more form of an argument.
- **Peers.** Peers on IPv6 (accepted connections, UDP senders) come back as `[address]:port`. The library's
  `NetPeer` gains `addr6`, and `parse_ip6` needs no heap.
  - netd passes an IPv6 peer to the kernel as `PEER_V6 | port`, with the address leading the answer's payload.
  - An IPv6 address goes to netd as the request's payload (`OP_SOCK_OPEN` with b = 0).
- **Lookups.** `netproto::dns` reads AAAA answers (`query6`, `parse6`; RFC 3596). netd caches A and AAAA
  answers separately, with their TTLs.
  - `net dns <name>` shows both kinds (`address`, `address6`).
  - `net dns` lists each cached entry's type.
- **Resolver.** `net dns server <a.b.c.d>[:port]` (admin only) names the resolver in place of DHCP's until
  restart. `net dns server auto` goes back to DHCP's. Either one empties the cache.
- **Tests.**
  - 1 more host test: AAAA answers, an A answer to an AAAA question refused, and records of the wrong length
    skipped.
  - The QEMU main suite points the resolver at the harness's DNS server (`scripts/testdata/dns-fixture.py`,
    10.0.2.2:5353). It checks A and AAAA records, an AAAA-only name, a missing name and the cache list.
  - `nettest v6` opens TCP and UDP to `fec0::2` and checks the kernel's line naming `[fec0::2]:8080`. It checks
    the refused addresses, that an AAAA-only name opens to `fec0::2`, that a name with both records opens over
    IPv4, and that a missing name gives `NoEnt`.
  - The test host has no IPv6, so QEMU's user network cannot carry the TCP connection to the host. The test
    reports how the connection ended but does not judge it. An IPv6 listener reached from outside is not tested
    (QEMU's port forwarding here is IPv4).

### DNS completion, interface configuration and diagnostics (2026-12-22)

- **DNS over TCP for cut answers (RFC 7766).** The resolver shares one 5 s budget across UDP and TCP, so netd
  always answers inside the kernel's limit.
- **Stale answers when no server answers (RFC 8767).** Expired answers are kept for a day and used for 30 s at a
  time.
- **Tests.** The harness's DNS fixture now also serves TCP:
  - `big.aurora.invalid` has 40 records, cut over UDP;
  - `flaky.aurora.invalid` has a 2 s TTL and is answered only once.

  The main suite checks the TCP retry and the stale answer. `netproto::dns::truncated` is host-tested.
- **Interface configuration.** `net static <a.b.c.d/len> [router] [dns]` and `net dhcp` (admin) take effect
  through `OP_IFCONFIG` in netd. The configuration is saved to `/System/Library/network.conf`, applied at start,
  and applied again after a netd restart.
- **Diagnostics.** `net diag` checks the link, netd, the address, the router and the resolver, and names the
  first step that fails.
- **Tests.** The `firewall` suite checks:
  - diagnostics with ICMP blocked and on a working network;
  - refused addresses and refused non-admins;
  - a static address across a restart, then DHCP again.

### Waiting for connections (ABI 1.24, 2026-12-22)

Before this the socket calls only polled, so a program looped on `net_recv` with `sleep`.

- `CALL_NET_WAIT` ms, want, id... sleeps until one of up to 8 of the caller's connections is readable
  (`r`: a receive would report data, a datagram, a taken connection, the end or a failure) or writable
  (`w`), or `ms` pass (at most 60 s; 0 only looks). It answers `ok <n>` and `<id>:<r|w|rw|x>` for each ready
  connection; `x` is an id that is not open.
- **How it works.** netd answers readiness without taking anything (`OP_SOCK_POLL`). A wait with nothing ready
  is held by the kernel, as a waiting file lock is, and looked at again every 10 ms tick. The program sleeps in
  its call meanwhile. A held wait is dropped when its process ends.
- **Library and SDK.** `net_wait(conns, read, write, ms, out)` gives `NetReady { conn, read, write, gone }`.
  The SDK's `net` module now also exports `net_recv_from`, `NetPeer` and `net_wait`.
- **Tests.** `nettest wait` in the main suite checks:
  - a 0 ms look, and a 1.5 s time-out;
  - a writable UDP connection;
  - the wake-up when the echo arrives;
  - a TCP connection becoming writable once open, and its answer carried to the end by waits;
  - ids that are closed or were never opened;
  - bad arguments.

With this, programs have TCP and UDP clients, listeners, IPv4, IPv6, names and blocking waits. Since ABI 1.28
(2026-12-25) `CALL_NET_SET` sets a TCP connection's time-out, keep-alive and no-delay, and finishes sending while
receiving goes on (a half-close). A send after the end is refused; before, it answered 0 bytes for ever.

### Fragments, loss, retransmission and time-outs (2026-12-22)

- **Fragments.** smoltcp in netd now has IPv4 fragmentation and reassembly: datagrams up to 8 KiB, with 4 being
  put back together at once. `net udp <host> <port> fill:N` sends N bytes (at most 8000) and says whether the
  reply ends with them. The firewall suite sends 4000 bytes to the harness's echo server: they go out in
  fragments, and the 4006-byte reply comes back in fragments and is reassembled.
- **Congestion control.** Every TCP socket in netd uses Reno (smoltcp's `socket-tcp-reno`). Before this it had
  none.
- **Loss and retransmission.** Test builds have `net impair <percent>` (admin). It drops that share of frames
  each way between the adapter and netd, spread evenly: at 10%, every tenth frame, so every run sees the same
  losses. With 10% dropped, the firewall suite downloads 32 KiB over HTTP and compares the body's SHA-256
  (`net get` now prints it) with the file on the host. 3 received and 2 sent frames were dropped, and the body
  arrived whole in about 8.7 s.
  - Most of that time is the sender's, QEMU's TCP. Early in a connection its window is too small for three
    duplicate ACKs, so it waits for its retransmission timer (about 3 s).
  - netd ACKs out-of-order segments at once (RFC 5681).
- **Time-outs.** With every frame dropped, `net get` gives up after its 10 s connection limit (11.9 s in the
  suite). netd keeps running under the same pid, and the next request works once the drops stop.
- **The netd local-request measure** no longer counts starting the HTTP server, which maps six socket buffers.
  One such request added over 4 ms to an average over 10, and failed the suite's 5 ms check. The 6 read requests
  now average 0.7 ms.
- **Congestion test.** `nettest upload <bytes>` (test app) sends a pattern to a sink in the harness
  (`scripts/testdata/upload-sink.py`, port 7778), which checks every byte. Here netd's own TCP is the sender,
  waiting for room with `net_wait`. Under 10% loss each way, 256 KiB arrived whole in 3.9 s, with 31 sent frames
  dropped and retransmitted by netd's Reno; without loss the same upload took 4.1 s.
  - That both take the same time shows the limit is not the link but the frame relay between the adapter's driver
    and netd, once per pass of the kernel's main loop: see [PERFORMANCE.md](PERFORMANCE.md#not-measured-yet).
  - Not done: a bandwidth-limited link with a queue, which would show the window shrinking.

### IPv6: router's DNS servers, temporary addresses, firewall networks (2026-12-25)

- **DNS servers from routers** (RFC 8106): netd asks them by turns with DHCP's, keeps them for the lifetime the
  router gives, and drops them when it takes them back. `net dns server` takes an IPv6 address too
  (`[address]:port`). `net dns` names the server that answered.
- **Temporary addresses** (RFC 8981): connections from this machine come from an address with a random end, not
  the one made from the adapter's MAC. A new one is made each day (up to 10 minutes earlier), and the old one stays
  a second day for its connections. `net` shows it as `private6`.
- **Firewall rules** take IPv6 networks (`deny in tcp from 2001:db8::/32`). `::/0` is all of IPv6, `0.0.0.0/0` all
  of IPv4.
- Joining another Wi-Fi network drops the IPv6 addresses, router and DNS servers of the one before and asks the new
  link's routers. They stayed until they expired before, and the question for routers went out of the wired port, so
  there was no IPv6 over Wi-Fi.
- **Duplicate addresses** (RFC 4862): each address of the router's prefix is used only after no other machine on the
  link answered for a second that it has it. A taken temporary address is replaced (three tries). A claim on an
  address already in use changes nothing. The link-local address is not checked.
- **Several routers and networks:** an address, lasting and temporary, in each of up to two networks routers advertise
  (what an interface has room for). The first router stays in use until it leaves or falls silent, then the next
  takes over. Its networks come first for new connections. An advertisement cannot end an address sooner than two
  hours ahead, since anyone on the link can send one.
- Tested in the `ipv6` suite against routers the test plays itself (`scripts/v6link.py`), which checks where the
  questions and pings came from and claims the first temporary address.

- **DHCPv6** (RFC 8415, 2026-12-25), where routers say so: an address (M flag) or only DNS servers (O flag). The client
  (`netproto::dhcp6`, host-tested and fuzzed) takes the best offer of the first second, renews, turns to any server when
  its own is silent, and declines an address another machine has. The address goes back to the server when the machine
  turns off or netd is stopped. The `ipv6` suite plays the server.

Not yet for IPv6: DHCPv6 prefix delegation.

### TLS for programs

Programs get TLS 1.3 and 1.2 from a library that runs inside them, not from a system service, so a flaw in TLS stays
inside the program that uses it. The crate is `tls/` (`aurora-tls`, `no_std`); `tlsget`, `updaterd` and `printd` use it. The
`tlsget` app (`userland/src/bin/tlsget.rs`) shows how.

- **What does what.** `rustls` 0.23 does the handshake and the records, without its own cipher library.
  `tls/src/suites.rs` gives it the ciphers, hashes and key exchanges of RustCrypto and dalek. `tls/src/who.rs` decides whom
  to believe: `netproto::chain` against the trust store, or one certificate that is expected (printers).
- **Protocol.** The newest version that both sides know. A server that knows 1.3 and answers with 1.2 is refused, as
  somebody on the way may have taken 1.3 out of the offer (RFC 8446 §4.1.3).
  - Ciphers: ChaCha20-Poly1305, AES-128-GCM and AES-256-GCM. Key exchange: X25519, P-256 and P-384, always with keys made
    for the one connection.
  - Not there, because they are weak: TLS 1.1 and older, CBC ciphers, key exchange with the certificate's RSA key, SHA-1,
    renegotiation, compression. Nothing is kept from one connection for the next (no session tickets, no early data).
  - The connection under it is an ordinary `CALL_NET_*` TCP connection, so the `network` permission, the system-call
    filter and the firewall govern it as before.
  - A connection that ends without the server saying so is an error for a web server's file, as it may have been cut.
- **Certificate checks.** None can be turned off.
  - The trust store is `/System/Library/Certificates`. Every DER or PEM certificate in it counts
    (`netproto::x509::trusted`). Only the admin writes there.
  - The path from the server to an authority is worked out by `rustls-webpki`: every signature, each certificate's
    dates against the clock, that each issuer is an authority at all, may issue for this name and this far down, and
    that the certificate is one for servers. It may carry RSA (2048 bits and more), P-256, P-384 and Ed25519 keys,
    in any mixture, and the order in which the server shows its certificates does not matter.
  - The server's certificate must name the host or the address the program asked for (SNI is sent for a name). A
    server's own certificate in the trust store counts for that server.
  - Withdrawn certificates: an authority's list of them (a CRL, DER or PEM) may lie in the trust store too. A certificate
    on it, or one that depends on an authority on it, is refused. The newest list of an authority counts, however old it is.
    An authority without a list withdraws nothing. A list that is not signed by the authority it names makes that
    authority's certificates refused; one that only says what changed since another (a delta) is not used, and the log says so.
  - The server's signature over the handshake must be made with the certificate's key.
  - Whatever is wrong ends the handshake before anything is sent, and the program can say what it was.
  - Until 2026-12-25 the TLS library's own check was used. It did not ask whether an issuer was an authority: whoever had
    an ordinary certificate under a trusted authority could make one for any other name. It also knew P-256 only.
- **Randomness.** Keys come from `CALL_RANDOM`; without it there is no connection.
- **Build.** The userland has no SSE, so the AES and GHASH code is forced onto its portable software paths
  (`aes_force_soft`, `polyval_force_soft` in `userland/.cargo/config.toml`). They are constant-time but slower
  than hardware AES, so ChaCha20 is offered first.
- **Until 2026-12-26** the library was `embedded-tls` 0.19: TLS 1.3 with one cipher and P-256 only. Its P-256 code had a
  timing weakness (RUSTSEC-2026-0387), which is gone with it.
- **Tests.**
  - `tls/tests/openssl.rs` (host) talks to OpenSSL's server: 24 combinations of version, cipher, key exchange and signature,
    each with three ways to know the server; servers to refuse; a byte changed at hundreds of places, and the connection cut
    at dozens; the offer talked down to 1.2; new keys during a connection.
  - The fuzz target `tls` has a server in the same process and somebody between who changes, removes or adds bytes: the
    program must hear nothing that the server did not say.
  - The test certificates are in `scripts/testdata/tls`. The keys of the two test authorities were
    deleted after they had signed. Only `test-serial` kernels put these authorities in the trust store.
  - The QEMU main suite runs the harness's TLS servers on the host. `run tlsget 10.0.2.2 8443
    aurora-test.invalid /hello.txt` must fetch the page and name the authority that checked the certificate.
  - A wrong name (`wrong-name.invalid`) must be refused before the request is sent.
  - A self-signed certificate (port 8444) must be refused as an unknown issuer, and so must one for `bank.invalid`
    made with the key of the first server (port 8445), and one that its authority withdrew (port 8449).
  - A P-256 server under a P-384 authority under an RSA one (port 8446), an RSA server asked for by its address
    (port 8447) and one that knows TLS 1.2 only (port 8448) must be reached. The `print` suite has an encrypted printer with
    TLS 1.2 only as well.
  - Host tests of `netproto::chain` go through 25 certificates, good and bad, and five lists; the fuzz target `certs` changes them.
  - 3 host tests cover `netproto::x509` (names, PEM, DER).

Not yet for TLS: asking for revocation over the network (OCSP, fetching lists); client certificates; a system
trust store with public authorities (release images ship it empty); TLS in the kernel's HTTP server and `net get`.

Not yet (rest of §10.1):
- a Wi-Fi driver for a real chip (the station itself runs over a simulated radio);
- throughput: 3.3 to 5.5 MB/s down and about 2.9 MB/s up over one TCP connection in QEMU (suite `netperf`; 1.4 to 2.0
  and 0.7 until 2026-12-25). Frames
  move between the adapter's driver and netd only at a few points of the kernel's main loop, and programs' calls wait
  for that loop.

## Phase 5, §10.2: IPC and service contracts

The contract is [IPC.md](IPC.md). What changed:

- **Byte budgets (ABI 1.18).**
  - Queued channel, pipe and socket bytes are charged to the user who wrote them: 4 MiB per account, 16 MiB
    in all. A message costs its length plus 64 bytes.
  - A write past a budget gets `Again`, like a full queue. Reading, closing or the writer's end pays it back.
  - Before this, the per-channel limits allowed up to 32 MiB of queued data in the 128 MiB kernel heap.
- **`ipc` command.** It shows the channels, the bytes queued against the budget and its peak, the writes
  refused, the users holding the most, and the handles moved since boot.
- **IPC tracing.** `ipc trace <pid>` (admin) logs that process's IPC calls with their results, and audit
  lines that name each transferred handle by channel end.
- **Handle transfer.** It was already all-or-nothing (checked under one lock before anything moves). It is now
  documented, tested from both sides, and counted.
- **Timeouts and cancellation.** They are written down, and a signal ending a wait with `Intr` is tested.
- **Service protocol versioning.** Each control-block protocol's `VERSION` is listed with the rules for
  raising it. The `svc` text protocol has a written grammar and a version: a `version` request answered
  `svc 1` (1 more initd host test, 59).
- **Tests.**
  - `ipctest` and `ipckid` in the QEMU process suite: 20 checks over the budget, handle transfer, deadlines, a
    signal, and the peer ending with messages queued, with a handle in flight, while blocked in a wait, with a
    connection not yet accepted, and with bytes in a pipe.
  - `ipctest trace` checks the trace lines.

Not yet: per-service quotas beyond the account budget (services share the system budget); the mailbox (4
messages of 120 bytes per process) has no budget, since it is fixed-size; no IPC latency measurements.

## Phase 5, §10.3: Service supervision

The manual is [SERVICES.md](SERVICES.md) ("Supervision" and "Per-user services"). What changed:

- **Declarative units, dependencies and readiness** were already in place (`requires`, `wants`, `after`,
  `ready = "notify"`, oneshots gating dependents). They are now written down with the rule for dependants:
  backoff keeps them running, a failure blocks them, recovery brings them back.
- **A grace before the end.** `[stop] grace_ms`: init asks the service to stop and ends it only when the grace is over.
- **Health checks.** `[health]`: init pings a running unit and restarts it when it misses the answer.
  notifyd, logd and configd have one.
- **Restart loops.** More than `loop_max` restarts within `loop_window_s` (default 10 in 300 s) marks the unit
  `failed (restart loop)`. This catches a service that keeps crashing just after `stable_ms`, which the
  budget alone never stops. It is reported in `services`, `services status` and the log.
- **Resource limits (ABI 1.19).** `SPAWN_STOPPED` starts a child stopped. `limit(pid, kind, value)` lowers a
  child's or the caller's CPU time, memory (heap and mappings) or kept system-call groups. initd sets a unit's
  `[limits]` before its first instruction. The three daemons run with 16 MiB and `console`, `memory`, `ipc`.
  Units can now pass `args`.
- **Per-user service management.** `agentd`, which initd starts for each person signed in and starts again if it crashes, runs `~/Library/LaunchAgents` as
  that person with the same core. It is reached privately through `agentd.<uid>` by the `agents` tool.
- **Logs and crash history.** Each unit keeps its last 8 exits with reasons, plus start and restart counts.
  State changes still go to `/var/log/services.log`.
- **Restart-safe state.** `stash` and `restore` keep up to 16 entries per unit in init, outside the service.
  configd uses them, so a restarted configd keeps its changes. The kernel keeps a copy that only init can store
  and read, so the entries also outlive init (`services reload`, or init ending). They do not outlive a reboot.
- **Kept settings and local time (2026-12-25).** configd keeps the changed settings in `/etc/aura/settings`, so they
  outlast the machine's restarts. The clock page carries the time zone (ABI 1.32): calendar jobs go by it, wait at
  start until it is known, and are moved when it changes. Apps have it with SDK 1.6 (`aurora_sdk::time`).
  Zones have names and summer time: `intl::zones`, 1 rule for each of the names in the IANA database, written by
  `scripts/gen-zones.py` and checked against Python's `zoneinfo`. Settings > Region has them in a list to search, with
  the language, the keyboard and the computer's name.
- **The clock (2026-12-25).** `timed` is a new daemon under initd and the sole authority for the time of day. It asks
  a server with NTP (`netproto::ntp`, 7 host tests, the `dns` fuzz target), once an administrator has switched that on
  (`network-time`, off at first), and takes a time set by hand (`clock set`, or the field in Settings > Region). The kernel sets its clock and the clock
  chip by what `timed` says, but only for a server that is to be asked, and only to a time between 2026 and 2099. Changes of a minute
  or more are in the audit log. A round is two questions that agree, then an hour or more of rest; without a server
  the daemon never runs. The question holds 64 random bits and nothing of the machine. The `clock` suite has a server
  of its own (`scripts/ntpserver.py`, written apart), also a silent, a forging, a busy, a lost and a lying one.
  Open: answers are not signed, so who controls the network can still set the clock wrong within these limits (NTS,
  RFC 8915, would prevent it); the server that DHCP names (option 42) is not used.
- **Updates from a server (2026-12-25).** `updaterd` is a new daemon under initd and the sole authority for new versions of
  programs. It asks the server an administrator named (`update-server`, none at first) once a day for a signed list with a
  number and a last day (`apppkg::updates`), and fetches what is newer than what is here, as a delta if there is one, what
  people asked for, and the revocation list. The kernel checks every signature again and keeps the files
  (`/Library/Updates`); people install them, after a notification, from Software or with `pkg update`. HTTP is `netproto::http`
  (redirects, `Range`, chunks), TLS that of programs and printers. `aurora-index` makes the list for any web server. The
  `updates` suite has a server of its own that misbehaves in nine ways; the `updates` fuzz target is new. See
  [App packages](APP-PACKAGES.md#updates-from-a-server). 
- **The system itself from a server (2026-12-25).** The signed list can name a version of the system. `updaterd` fetches
  it, the kernel's service layer writes it into the boot slot that is not in use, checked against the manifest that the
  update key signed, and an administrator has it start: once on trial, kept when it ran well for 30 s, and otherwise the
  version before is back at the next start, with a notice to people. The boot selector takes any generation up to 64 ahead
  now. Before, it took only the next one, so a computer that had missed a release, or had one fail its trial, could never
  be renewed again. It tells the system where it stands (`AuroraBootInfo1`), and a power cut while the TPM's counter goes
  up several steps is mended at the next start. The `system-update` suite goes through all of it with Secure Boot and a TPM. See
  [Boot recovery](BOOT-RECOVERY.md#new-versions-from-a-server). Open: deltas of the system.
- **Updates that install themselves (2026-12-26).** `auto-update` is a setting of configd's, `off` at first. With `programs`, what
  came from the server is installed while nobody has used the machine for two minutes: only what the list still names, not
  what runs, not a version somebody rolled back from, and nothing that is not installed yet. With `all`, a version of the system goes in
  place as well and starts, on trial, when people restart. People are told, and the package history says `by itself`
  (`aush::updates::install_unasked`; the `updates` and `system-update` suites). See [App packages](APP-PACKAGES.md#updates-from-a-server).
- **Slow programs and the size of their windows (2026-12-26).** A program that needed more than a second to answer while its window
  was being made larger could move the window back to a size on the way with its late answers. They no longer do (`gfx/tests/sizes.rs`).
- **A power cut on FAT and exFAT (2026-12-25).** Host tests (`vfs/src/tests_cut.rs`) record every write and flush of a
  change and cut the power after each one, also with any part of what was not flushed missing. After each cut
  the volume must open, `fsck` must find nothing worse than space to reclaim, and each file must be the old
  one or the new one. They found that a cut could damage the file being written and lose one being renamed, in all
  versions before. New data and the FAT are now flushed before the entry that names them, a rename adds the new name before it
  takes the old one, and adding to a file on FAT16 and FAT32 no longer writes all of it again (on exFAT and ext4 since
  2026-12-26).
- **ext4 through its journal (2026-12-25).** The same tests found ext4 worse off: written in no fixed order, a cut could
  lose a file or leave the volume unreadable. Every change is now one record in the volume's own journal, and a volume
  with something in its journal is recovered at the mount instead of being read-only. Checked by `e2fsck` after
  each cut in the host tests, by the Linux kernel (84 rounds in both directions: 432 volumes cut off from Aurora
  recovered by both with the same result, and volumes cut off from Linux taken over by Aurora), and by boot 8. Also
  found: on a volume fresh from `mkfs`, most groups are only marked as empty, and Aurora left those out, so a new
  20 GB disk was full after 1.2 GB. They are used now.
- **Damaged volumes (2026-12-26).** `check repair` repairs exFAT (`vfs/src/exfat/repair.rs`). Host tests damage a volume in
  chosen ways and in 20,000 random ones, and `fsck.exfat` judges each after the repair. The `storage` suite does it to
  a USB stick between two visits. `vfs/src/tests_damage.rs` damages the tables of every format, uses the volume as
  a person would, and allows neither a stop, nor reading without end, nor too much memory; what says it is repaired has to be clean
  for a check. It found more than ten faults, in all formats but ISO 9660 (finding 22 of [SECURITY-REVIEW.md](SECURITY-REVIEW.md)); the `fs_image` fuzz target has the same
  rule for repairs now.
- **Repair of ext4 (2026-12-26).** `check repair` repairs ext4 as well (`vfs/src/ext/repair.rs`), and the check of ext2, ext3 and
  ext4 now covers all that `e2fsck` looks at; before, it added up checksums and free counts. A damaged superblock, group list or
  journal no longer keeps a volume from being opened: it is read-only until it is repaired. Host tests damage volumes of eight
  kinds at random, repair and use them, and `e2fsck` judges each twice (32,000 volumes with 1.47.2). The `storage` suite does
  it to a USB stick.
- **Repair of AuraFS (2026-12-26).** One damaged inode or one wrong bit in the bitmap kept a whole AuraFS volume from being
  mounted, also the system disk. Now only what is damaged is set apart, and `check repair` puts it right or says what is lost
  (`aurafs/src/repair.rs`). The system disk does it by itself at the start, gives homes, system folders and the accounts
  their owners back, and tells an administrator (`aush/src/mended.rs`). `owner` gives a file to somebody. Host tests:
  12 chosen kinds of damage and 40,000 random ones, after which no account may read more than before and all that was not
  damaged is as it was. QEMU: `mend`. The list of accounts, without which nobody could sign in, has a copy with a digest
  now.
- **Checksums of what is in files (2026-12-26).** Every block of a plain file on AuraFS ends in two CRC-32C that name the file, the place
  and the version ([ADR 0012](adr/0012-aurafs-sums-in-files.md)). Damaged contents, blocks in the wrong place and lost writes are errors
  and no longer data; one wrong bit is put right. That is volume version 5: new disks have it, `disk upgrade` gives it to
  others. `check files` names damaged files, `check salvage` makes one readable again. Repairs use the sums to tell whose a block is.
  Host tests: every form of file with damage in every place, 500 lost writes, a cut at the writes of the upgrade, random damage to tables and contents
  (`any_damage`). QEMU: `mend`. Open: sums on version 4.
- **Menus of the other mouse button (2026-12-26).** The kernel passed only the first button on. The right one, the Menu key and Shift+F10
  open a menu for the item, folder, text, window or desktop there (`desktop/menus.rs`; its items are those of the bar's menus), on
  whichever display that is. In Files a box can be drawn around items, and the folder scrolls on under it. Tests:
  `gfx/tests/{menus,files,damage}.rs`, QEMU `main` (`context_menus`). In programs' windows the desktop passes the button and the key on (ABI 1.33), and the
  SDK's texts open a menu of their own (SDK 1.8; `appkit/src/menu.rs`, QEMU `text_editor`). It is in the person's language since SDK 1.20.
- **Dragging text (2026-12-26).** What is selected in a program's text or in the Terminal goes with the pointer to another program, to
  another place in the same text, or onto the Terminal's line (ABI 1.34, SDK 1.9; `desktop/dragged.rs`, `appkit/src/drag.rs`). A file dragged from
  Files onto the Terminal puts its path there. A label beside the pointer says what is dragged, on every display. A program can give text only while its
  window is held, and only the one it is let go over gets it. Tests: `gfx/tests/{drag,damage}.rs`, `appkit`, QEMU `display` (`text_drag`). Open: files out of
  programs, and scrolling a text while something is held at its edge.
- **Undo and Redo in Files (2026-12-26).** Ctrl+Z and Ctrl+Y, and the menus, take back moves, names, copies, new folders and what went into the
  trash can, up to 50 steps, until somebody else signs in. A copy or a new folder goes into the trash can by it, on other disks after a
  question. Deleting for good is not taken back. Tests: `gfx/tests/files.rs`, QEMU `main` (`context_menus`).
- **PINs and passphrases on the command line (2026-12-26).** `become`, `unlock`, `enrol`, `repin`, `backup to`, `volumes`, `net wifi join` and
  WireGuard keys: the Terminal shows dots from the first character of the secret on, and in the line that Ctrl+C or Ctrl+Z leaves.
- **Reading the system disk through (2026-12-26).** Once a month, while nobody is at the machine, all files are read from the disk, a tenth of the
  time at most; damaged ones are named to an administrator while a backup may still have them ([AURAFS.md](AURAFS.md), `config set file-check`).
  Host tests: a restart on the way, files that change, go or are shredded meanwhile. QEMU: `mend`. Open: other AuraFS disks.
- **Long files in parts, on AuraFS (2026-12-26).** A file was read and written whole in the kernel's memory, so `cat` on a
  file of a few MiB could stop the machine (seen in QEMU). AuraFS now writes files in parts as it reads them
  ([ADR 0009](adr/0009-aurafs-files-in-parts.md)): 64 MiB in less than 6 MiB of memory, and still the old file or the
  new one after a cut at any write. `vault rotate` goes file by file and survives a power cut; it lost files before. `read`
  shows files in the shell program, and says where it stops. QEMU: `storage` (40 MiB by a program, and what stopped the
  machine), `fde`. The formats of `fsd` and backups followed, see below.
- **Devices after the firmware (2026-12-26).** Bus mastering is off in every PCI device but displays, bridges and an AMD
  IOMMU right after boot services end, and read back. An ended driver's memory stays held, and its device without a driver, until
  the device is confirmed stopped ([DMA-POSTURE.md](DMA-POSTURE.md); every QEMU suite checks the first, `faults` the second).
- **Lock order (2026-12-26).** No lock is waited for under a leaf lock but seven listed kinds of pairs; `lock-check.py`
  refuses others in CI, and test images report any circle ([KERNEL-INVARIANTS.md](KERNEL-INVARIANTS.md) §1).
- **Long work beside everything else (2026-12-26).** Copies, moves to another disk, backups, restoring and checking them go on
  in steps of 20 ms in the main loop, so the desktop and other programs are served meanwhile, and Ctrl-C ends one
  ([ADR 0011](adr/0011-long-work-in-steps.md)). Backups hold files of any length, in pieces, and labels, tags and access lists. A full
  backup disk makes room by itself. Settings shows how far a backup or a restore is. Host tests in `aurora-vfs`,
  `aush` (with other calls in between) and `aurora-gfx`; QEMU `backup`.
- **Files changes files (2026-12-26).** It could only show and open them. Now it makes folders, renames, copies, moves and
  deletes, by menu, key and dragging, with progress and Stop for long work ([GRAPHICS.md](GRAPHICS.md)). Host tests in
  `gfx/tests/files.rs` and `aush/src/filework.rs`; QEMU `display` and `backup`. Several items at once
  and a trash can with Put Back followed (tests in the same places).
- **Long files on other systems' disks (2026-12-26).** 24 MiB was the longest file on FAT, exFAT, ext, NTFS, ISO 9660 and APFS
  disks, as each went whole through `fsd` and the kernel. They are held open and come in parts now, as on AuraFS
  ([ADR 0010](adr/0010-foreign-files-in-parts.md)), and adding to a file on exFAT and ext4 goes behind its end. Host tests: files of
  30 MiB on each format with a limit on memory, judged by `fsck.fat`, `fsck.exfat` and `e2fsck` and read back by mtools and `debugfs`;
  an ext4 file in 9,000 pieces and one beyond 2 GiB; the random model with files held and coming all along; the power cuts.
  The `storage` suite takes 26 MiB from FAT32 to AuraFS, exFAT and ext4.
  The damage tests, with longer files in them, and the `fs_image` fuzzer found that a damaged map let a new file be written over
  an exFAT root folder or an ext4 superblock, that a file could land behind the end of an exFAT folder, that a FAT32 volume with
  a broken root could not be opened or repaired, and that a full ext4 volume could not be repaired. All fixed.
- **Labels, whichever way (2026-12-26).** What a process has read by any call, a mapped file or another thread counts for
  what it may store (finding 26 of [SECURITY-REVIEW.md](SECURITY-REVIEW.md)). QEMU: `audit`.
- **The name on the network (2026-12-25).** `discoverable` is a setting of configd's, off at first. With it on, the
  kernel gives netd the name (`OP_NAME`) and opens UDP port 5353 in the firewall. netd tells the DHCP server and keeps
  `<name>.local` with `netproto::mdns` (10 host tests, one with several machines on one link; the `dns` fuzz target).
  Another machine in the `ipv6` suite (`scripts/mdnspeer.py`, written apart) checks the packets, takes the name away,
  asks from another network, and hears the goodbyes.
- **Status and diagnostics.** `services status <unit>` is open to anyone. It reads a 16 KiB detail report that
  initd publishes (`svc_report` kind 1) and shows state, counts, policy, dependencies, health, limits,
  endpoints, saved state and the last exits. `agents status <unit>` shows the same for a person's own units.
- **Tests.**
  - 11 more initd host tests (70).
  - In the QEMU services suite:
    - test units `silent` (health), `looper` (loop), `limited` (limits), `cpuhog` (CPU limit) and `stasher`
      (saved state);
    - `services status` checks;
    - configd's restore after a restart;
    - a person's own unit run by agentd: restarted twice with its state, then shown and stopped with `agents`.

Not yet:
- health checks prove the message loop runs, not that the work is correct.

## Phase 5, §10.4: Power management

The manual is [POWER.md](POWER.md) ("The power-state machine", "The driver power contract", "Thermal
policy"). What changed:

- **System-wide power-state machine.** The kernel keeps one machine state: running, preparing (powerd's
  clients), quiescing (drivers), suspended, resuming. The transitions are a pure, host-tested table
  (`drvpack/src/sleep.rs`); every move is logged and an out-of-order move is flagged. `power status` shows
  the state and the last 8 cycles.
- **Driver suspend and resume contract (ABI 1.20, `drv_pm`).** A driver takes the contract, then polls for a
  request once per loop pass (the kernel wakes it when it posts one) and answers. Suspend: finish the request
  in hand, stop DMA, leave the device alone. Resume: set the device up from scratch. AHCI, NVMe, HD Audio, xHCI,
  e1000, RTL8139 and virtio-net take it. Drivers without it are quiesced by the kernel as before.
- **Coordination through powerd.** Services go down first and come up last. powerd's `WillSleep` hooks finish
  (or time out) before the drivers are asked to suspend. The drivers resume before the kernel restarts the disks
  and before `HasPoweredOn` reaches powerd's clients.
- **Timeouts and recovery.** Each step has a 3 s deadline. A driver that misses its suspend is stopped before
  the sleep and started again by the driver supervisor after the wake. A driver that misses its resume is
  stopped and started again. A driver that reports a failure is treated the same way. `power check` runs the
  whole handshake without sleeping, which gives a way to test it on real hardware without risking a resume.
- **Battery and power-state reporting.** The battery line adds the time left (or time to full) from the
  present rate. `power status` adds the machine state, the drivers on the contract and the thermal throttle.
- **Lid and power-button events.** The power button was already an event (shutdown in order). A GPE now makes
  acpid read the devices at once, so firmware that signals lid, battery or temperature changes through a GPE is
  no longer limited to the 30 s poll. Lid close and critical battery still ask for sleep through powerd.
- **Thermal and fan policy.** (Superseded by the powerd roadmap below: powerd decides, acpid reports.) The policy ran in acpid. Above a zone's passive point it takes 1 to 6 of every 8
  ticks from applications, in proportion to how far the zone is towards its critical point, with 3 C of
  hysteresis. The critical point powers off in order. The kernel only bounds the level and applies it.
  Drivers, system servers, real-time and high-class tasks are never throttled. Fans are reported, not driven:
  switching their power resources needs hardware access that acpid does not have.
- **Tests.**
  - 5 host tests for the state machine and handshake (`aurora-drvpack`).
  - 4 more acpidev tests: time left, throttle and hysteresis, critical, and the hot test table.
  - In the QEMU acpi suite, with a second, hot thermal zone:
    - the throttle (3 of 8) and its report;
    - `power check` with every contract driver answering, and the disk still working afterwards;
    - an injected missed suspend (`fault pmlate`) that is contained: the driver is stopped and restarted, and
      the cycle shows as contained.
  - The main suite's S3 run checks the state moves and the drivers' suspend answers before S3.

Not yet:
- **Repeated sleep and wake on physical hardware.** Not done, so the first acceptance criterion is open.
  In emulation the whole cycle is tested since the suites moved to QEMU 11.2.0 (2026-12-22): the main suite's
  boot 4 sleeps, resumes and checks the devices, display and CPUs. QEMU 8.2's firmware cold-booted on resume.
- **Fans and active cooling, P-states and deeper C-states.** These need ACPI methods with hardware access.
- **Driver contracts for EHCI, UHCI, PS/2, the legacy ports and the display drivers.** These are still
  quiesced and restarted by the kernel.

## Powerd roadmap: one power policy authority

The manual is [POWER-POLICY.md](POWER-POLICY.md). The powerd branch (`powerd/finish-partial-integration`:
the policy resolver, the provider contract and the status lines) was merged and finished. powerd now owns the
whole power policy; acpid and the kernel report and apply.

| Phase | State |
|---|---|
| 0. Baseline | Done: host tests and the QEMU suites were run before the changes |
| 1. Versioned IPC | Done: power protocol 3 (`abi/poweripc.rs`). A protocol-1 powerd still works, and the kernel keeps the policy then; a protocol-2 powerd leaves device runtime PM to the kernel's rules |
| 2. Telemetry with freshness | Done: validated records, whole sets, 75 s freshness. Stale readings are never acted on. Unreadable devices are flagged |
| 3. Provider lifecycle, mock provider | Done: registration, generations, acks with observed state, retries, lost providers. Host-tested with a mock |
| 4. CPU provider | Done: `kernel-cpu`, 12.5% steps, never above the request, read back |
| 5. Thermal migration from acpid | Done: acpid's policy and action lines removed; firmware trip points, hysteresis and the hot curve in powerd |
| 6. Emergency thermal and battery | Done: notice, emergency generation, ordered power-off. The kernel's 15 s safety net and the emergency log. Battery warning, sleep, power-off |
| 7. Display | Done: timeout from the policy, `PreventDisplaySleep`, blank with read-back, wake on any input. No panel power control (reported) |
| 8. Device topology and runtime PM | Done (protocol 3): the PCI tree (bridges, PCI PM, wake capability, driver contract, unclaimed, class) reaches powerd. powerd decides each device's state (`OUT_DEVICE`); the kernel applies it, refuses unsafe requests, reads it back and answers (`EV_DEVICE_ACK`). The kernel's own rules are only a fallback when no protocol-3 powerd decides. Idle timeouts exist for the HD Audio controller only |
| 9. ACPI/EC/GPE | Done for reading: acpid reads the embedded controller and runs the firmware's GPE methods. The EC is never written to; readings that need that are flagged, never guessed |
| 10. Fan control | Not done: no provider; the fan mechanism is reported as unsupported (firmware-managed) |
| 11. Sleep/wake | Mostly: the wake source (RTC, button, input) reaches powerd. powerd decides dark wakes: an RTC wake from its own maintenance alarm (an idle or lid sleep with `idlewake`) is dark. The display is asked to blank after 1 s; input makes it a full wake with the policy's timeout; otherwise powerd sleeps again when the dark-wake window ends. Scheduled and requested sleeps wake fully. `CanSleep` stays unused: every idle sleep starts in powerd, so the kernel never needs to ask. Dark wake is host-tested, not exercised in QEMU |
| 12. Hardening | Done for this scope: only the kernel-started powerd is the port; request, payload and mask validation; rate limits; per-start generation seeds; fallback on powerd loss; fuzzed telemetry decoder. `power inject` is admin-only and in test builds only |

Tests:
- powerd: 36 unit and 17 scenario tests (policy table, hysteresis, stale hold, telemetry sets, providers, emergencies, notices, device decisions).
- acpidev: 11 tests (telemetry records, unreadable devices).
- The QEMU `acpi` suite at boot: protocol 3 (powerd puts the unclaimed NIC in D3hot, the kernel confirms and the
  fallback never runs), three providers, the policy (power-saver, hot, 63% asked, 62%
  applied), and every mechanism, provider, telemetry and emergency status line.
- After `become admin`:
  - an injected low battery gives the warning notice;
  - an injected critical zone arms the emergency (25%), and cooling calls it off;
  - `pmset displaysleep 3` blanks the display, and a screendump checks it is black;
  - a key wakes it;
  - `pwrtest display 8` holds blanking off until released.

## Phase 6, §11.1: Graphics workstream (system-level priorities)

The graphics plan in [GRAPHICS.md](GRAPHICS.md) stays the reference; this is how its stages meet §11.1.
- **Retained surfaces, with identity, dimensions, stride, format and generation.** Done as the surface
  contract (ABI 1.21, `gfx/src/surfspec.rs`). Window bodies were already retained canvases (stage 2).
- **Buffer ownership and acquire/submit/release.** Done: the program owns its buffer except during a
  submission, the kernel copies only the changed rows process to process, and the buffer is released when
  the call returns. Nothing is shared, so lifetimes are deterministic.
- **Bounded damage.** At most 16 rectangles per submission and per frame (stage 1).
- **Window management and composition split.** Done in stage 3.
- **Presentation boundary.** Done in stage 4: every step copies only the damage and is counted.
- **Presentation timing and frame pacing.** Pacing at the refresh rate that the screen says (EDID; 60 Hz if it does not), plus `SURF_EV_PRESENTED`: programs learn
  which of their submissions reached the screen and when.
- **Tests.**
  - `surfspec` host tests.
  - `aurora-preview damage` resizes a surface with the damage check on.
  - The QEMU `display` suite runs `surfdemo`'s 13 contract checks.

Not yet:
- **Backend independence.** The software `Canvas` is the only renderer. The compositor reaches pixels only
  through it, but no second backend exists to prove the boundary.
- **Multi-output.** A second monitor, connected at start or later, extends the desktop to the right
  left, above or below (GRAPHICS.md); `display <n> extend|left|right|above|below|mirror|dark` switches it,
  and devd keeps the choice across restarts. Up to three monitors extend the desktop at once, each beside
  the primary or another one (`display 2 right of 1`); a fourth mirrors (QEMU `monitors`, three outputs).
  An output can stand part-way along an edge (`display 2 right by 200`). Not yet: per-output scale.
- **GPU composition.** Done on a virtio-gpu with 3D (GRAPHICS.md, "GPU composition"; `gpu-compose` suite). Real
  GPUs still compose in software; there only the cursor uses a hardware plane.

## Phase 6, §11.2: Native application SDK

[SDK.md](SDK.md) is the guide. The SDK is two crates:
- **`appkit`** (host-tested, `no_std`): lifecycle, input, standard controls, file dialog, appearance and
  compatibility levels.
- **`aurora-sdk`** (`userland/sdk`): the runner, plus files, the network, clipboard, notifications and sound.

New system interfaces (ABI 1.22, through `CALL_SURFACE`, served by `desktopd`):
- Notifications, rate-limited and not shown while the screen is locked.
- A clipboard only the focused window may read or replace.
- Appearance.
- Playing a file the caller may read, checked as `CALL_OPEN` would check it.
- Pointer press, release and drag events, focus events, and more keys (Shift-Tab, Home, End, Delete,
  Ctrl+letter).

Status of each work item:
- **Lifecycle:** Launching, Running, Background, Closing, Ended (`appkit::lifecycle`), driven by the runner
  from focus and close notices.
- **Windows and surfaces:** the runner over the 1.21 surface contract.
- **Input:** keys, pointer and touch. Touch is emulated from the pointer; there is no touch-screen driver.
- **Controls:**
  - label, button, text field (clipboard keys), check box and list;
  - since SDK 1.2 text areas, menus with shortcuts, choices, images, and scroll bars on lists and text areas;
  - since SDK 1.3 selecting part of a text, with Shift and the keys that move or by dragging, and paging keys;
  - Tab focus order;
  - drawn by damage.
- **Files:** `fs::read`, `write`, `list` and `home`, plus the file dialog (open and save) in the app's own
  window.
- **Networking:** `aurora_sdk::net`.
- **Permissions:** `permissions()` and `denied()`. App permissions are still enforced call by call.
- **Sound and notifications:** `play` (the system player) and `notify`; since 2026-12-26 sound of the app's own
  (`cx.sound`, `sound::Stream`, SDK 1.15), mixed with what else plays; since 2026-12-28 notifications with up to two
  buttons the app hears of, that replace each other and can be taken back (`cx.notify_with`, SDK 1.16, ABI 1.39).
- **PDF documents (2026-12-28, SDK 1.17, ABI 1.40):** `aurora_sdk::pdf`, read and drawn by a process for each document ([ADR 0014](adr/0014-pdf-documents.md)); and fields for passwords (`Ui::secret_field`).
- **Memory (2026-12-29, SDK 1.18, ABI 1.41):** as much as the computer has for one program (`memory_limit`), 16 MiB at most before.
- **The file that shows (2026-12-29, SDK 1.19, ABI 1.42):** `cx.set_document`, so that a window can be opened again with it.
- **The person's language (2026-12-29, SDK 1.20, ABI 1.43):** `Ui::tr`, `tf`, `menu` and `language`, with an app's own tables; the SDK's
  words, the system apps and those in `apps/` in German, French, Arabic and Hebrew; Arabic and Hebrew letters in programs' windows,
  with the caret, clicks and selection where the text is read (`text_from_the_right`).
- **Clipboard:** `copy` and `paste`.
- **Appearance:** dark, accent, animations and scale, followed on every focus gain.
- **Screen reader (2026-12-25, SDK 1.3, ABI 1.30):** the runner describes the controls to the desktop, whose tree has them
  ([ACCESSIBILITY.md](ACCESSIBILITY.md#accessibility-tree)).
- **Undo, finding, tabs, sizes and titles (2026-12-25, SDK 1.4, ABI 1.31):** the window follows the pointer and the
  program is asked for one size at a time ([GRAPHICS.md](GRAPHICS.md), "The surface contract").
- **A real app:** the [Text Editor](TEXT-EDITOR.md), sealed with the system. Unsaved text survives a crash.
- **Documentation:** SDK.md, the template (`userland/sdk/template`, built with every image) and the samples
  `sdkdemo` and `sdkpad`.
- **Compatibility tests:**
  - `appkit/tests/api_v1.rs` pins the 1.0 and 1.2 to 1.4 interfaces, signature by signature.
  - `compat::Features` maps the ABI to the services offered, with fallbacks on older systems.
  - The QEMU display suite (`sdk_app`) runs sdkdemo's own checks, then drives it as a person would, and
    sdkpad after it (`sdk_pad`) and the Text Editor (`text_editor`).

Not yet:
- text in several styles;
- bindings for languages other than Rust.

## Phase 6, §11.3: Desktop fundamentals

New system interfaces (ABI 1.23, SDK 1.1): `SURF_EV_DROP` and `SURF_DROP` (drag and drop). Desktop IPC
gained `AppCrashed` and `DropTake`. The shell gained a `health` provider call for Settings > Status.

Status of each work item:
- **Clipboard policy:**
  - Only the focused window may read or replace the clipboard (1.22). It is emptied when the screen locks,
    when another person signs in, and 10 minutes after it was last set.
  - The Terminal pastes with Ctrl+V. Its text can be selected (dragging, double and triple press, Shift+Up and Down)
    and copied with Ctrl+Shift+C or the Edit menu.
  - `clipboard` and `clipboard clear` in the Terminal. The log records counts only, never the text.
- **Drag and drop:**
  - A file dragged from Files onto a program window becomes `SURF_EV_DROP` with a token.
  - `SURF_DROP` answers the path once and grants one read of that file, for a minute, whatever the app's
    permissions. Path limits still apply.
  - Built-in windows take no drops.
- **Notification centre:**
  - Opens from the clock. It keeps the last 30 notifications, newest first, and the bar shows an unread dot.
  - Do Not Disturb keeps notifications quiet, but warnings still show.
  - Behind the lock screen only warnings are shown.
  - `notifications [clear | dnd on|off | open | reopen]` in the Terminal.
- **Window switching:** Alt+Tab goes through built-in and program windows. An overlay shows a tile with a
  live preview for each window, and highlights the one coming forward.
- **Crash notifications:**
  - A program that stops with its window open (a fault, out of memory, or a panic) produces a warning
    ("… quit unexpectedly").
  - The notification centre has a Reopen button for it, which runs the program again.
  - Counted in `display`.
- **Disks plugged in:** whoever is signed in is told of a disk that arrives (a USB stick, a disk in a drive bay or a PCIe slot),
  as far as they may see it, with a button that opens it (`aush/src/newdisk.rs`, host-tested; `storage` suite). One that comes
  while the screen is locked is told of at the next sign-in, if it is still there.
- **Settings > Status:** network, storage, updates and backups, each with its state and what to do about it
  (`aush/src/health.rs`, host-tested).
- **Multi-user sessions:**
  - A parked session's programs run at a quarter of their account's CPU weight.
  - When memory runs short, its pages are swapped out before those of the session at the screen, and a program of
    its counts four times its size when one has to be ended (`kernel/src/pressure.rs`).
  - `sessions` shows each background session's processes, memory, CPU time and share.
  - The cap of 4 sessions and the heap reserve still apply.

Verification: host tests (`gfx::centre`, `aush::health`, appkit) and the QEMU display suite
(`desktop_fundamentals`). The suite covers:
- Terminal paste;
- the history, and Do Not Disturb;
- a file dragged onto `sdkdemo`: one read, then refused;
- `sdkdemo` stopping itself, the warning, and Reopen;
- Settings > Status, and the switcher.

The fast-user-switching test checks the background share.

Not yet: files dragged out of program windows (text can be since ABI 1.34), notification actions other than
Reopen, and a fixed memory limit for parked sessions (they get less CPU, and give up memory first when it is short).

## Phase 6, §11.4: Accessibility and localization

Details are in [Accessibility and localization](ACCESSIBILITY.md). New shell calls: `a11y` (0x54), `locale`
(0x55) and `keyboard` (0x56). New desktop effect: `Access` (wire tag 11). New crate: `intl`.

Status of each work item:
- **Accessibility tree and roles:** `gfx/src/a11y.rs` defines 14 roles, states and positions.
  - `Desktop::a11y_tree()` covers the lock screen, the bar, the shelf, windows (Files, Terminal, Settings),
    Find, the prompts and the current notification.
  - Secret fields (PINs and the Terminal command line) give only their length.
  - `a11y tree` prints the tree.
- **Screen reader:** announces the focused element whenever it changes, in the locale's language. Each
  announcement goes to a caption strip and to a `reader:` log line. There is no speech output yet.
- **Focus tracking:** exactly one focused element. Window focus gives way to modal surfaces. The Terminal caret
  is tracked as the command-line length; caret position within text is not yet.
- **Keyboard operation:**
  - Settings > Appearance and Settings > Accessibility now work from the keyboard. The shelf, windows, Find,
    the magnifier and the Permissions list already did.
  - The test switches pages, changes the theme and the accent, and goes through every accessibility row, with
    no pointer, over USB and over PS/2.
- **Text scaling, contrast, reduced motion:** five text sizes (100–200%), a high-contrast palette (white on
  black, yellow accent, no blur or shadows), and reduce motion (animations off). These last for the session
  and are not saved.
- **Locales and catalogs:** the `intl` crate provides six locales: en-US, en-GB, de-DE, fr-FR, ar-EG and he-IL.
  - Each has number, date and clock formats, native digits and CLDR plural rules.
  - The catalogs hold 56 messages in five languages, with no missing entries. Four more tables have the menus, the
    desktop's words, the notifications and what the system says of itself (about 700 texts;
    [ACCESSIBILITY.md](ACCESSIBILITY.md)). English still: the Terminal.
  - The bar clock follows `locale`.
- **Shaping, bidi, font fallback:** `rustybuzz` shapes the text and `unicode-bidi` orders the runs.
  - desktopd adds Noto Sans Arabic and Hebrew fallback fonts.
  - Host tests cover Hebrew right-to-left order, Arabic joining, mixed lines, mirrored brackets and a fuzz.
- **Input methods and layouts:** 27 layouts, Arabic, Hebrew, Greek and Cyrillic among them, with AltGr, dead keys and Caps Lock;
  up to four per person, with a key and a sign that go to the next (2026-12-29). PS/2 and USB share one composer. There are no input methods for CJK.

Verification: host tests (`intl`, `gfx::text`, `gfx::a11y`, `aush`). The QEMU `accessibility` suite, keys only,
over USB and over PS/2, covers:
- the tree;
- reader announcements across the shelf, the Settings tabs, Appearance and every Accessibility row;
- text size, and high contrast (the screen's black share went from 0.7% to 31%);
- reduce motion;
- the gb layout from Settings, and the de layout from the shell, typing `say züé` with the dead acute;
- Arabic: the reader speaks "الملفات, زر, ١ من ٦", and the shelf tooltip and the bar change.

Second round:
- choices are saved per person (`~/.aura-prefs`) and restored at sign-in;
- the Settings tabs and Accessibility rows are translated;
- the tree reports the Terminal caret position and the Notes line;
- the reader announces new notifications;
- Ctrl+U enters a character by its Unicode code in the Terminal and Find;
- Escape closes Settings, Notes and Files, and Home and End work in Files and Notes.

The QEMU suite locks and signs in again. It checks:
- that the saved choices are reloaded and that `~/.aura-prefs` holds `text 130`;
- that the reader says the welcome notification;
- that Ctrl+U 2 0 A C Space types €.

Not yet:
- speech or braille output (the reader writes captions and a `reader:` stream);
- CJK and Indic fonts, and conversion input methods.

Speech output since 2026-12-23: `speechd` under initd speaks the reader's announcements on the HD Audio card
(English, formant synthesizer, QEMU tested bit for bit), since 2026-12-26 also while something else plays. See [ACCESSIBILITY.md](ACCESSIBILITY.md#screen-reader).

Program windows since 2026-12-25: the tree and the reader have the controls of apps built with the SDK (`SURF_ACCESS`,
ABI 1.30). Host tests in `appkit`, `gfx/tests/access.rs` and the `deskipc` fuzz target; the QEMU suite goes through
`sdkpad` with the keys (`accessible_app`) and checks that what was chosen is not in the log.

Every control of the system's windows since 2026-12-25: one list of controls per window serves the reader, Tab, the focus
outline and Enter ([ACCESSIBILITY.md](ACCESSIBILITY.md#accessibility-tree)). `gfx/tests/controls.rs` checks all windows,
the QEMU suite (`system_controls`) the way through some of them. Notifications (Super+N), Wi-Fi networks and the power
buttons of the sign-in screen no longer need a pointer. Moving and sizing windows by keyboard came on 2026-12-25: halves,
quarters, displays and single steps (`gfx/tests/place.rs`, and the `accessibility` suite).

## Phase 7, §12: Packages, updates and the developer ecosystem

### §12.1 Package system

| Item | State |
|---|---|
| Manifest schema | Done: one table of every key, its limits and the rule that a new key needs a new `abi` ([App packages](APP-PACKAGES.md#package-format)) |
| Signatures, hashes, dependencies, provenance | Done: Ed25519 over the whole package; developer certificate chain; dependency order; `pkg inspect` shows the SHA-256, signer, certificate and verdict |
| Transactional installation | Done: staged bundle swapped in by renames, recovered after a power cut; a failed install takes out the dependencies it added |
| Rollback | Done: `pkg rollback`, kept `Contents/previous`, same-signer and signature checks; recovery tests cover interruption |
| Signing-key rotation and revocation | Defined, and for developers implemented: certificate end dates, revocation by id or by key, the developer moves to a new key and keeps their id. The build key (the root) is rotated only through a new system image ([App packages](APP-PACKAGES.md#signing-keys-rotation-and-revocation)) |
| Inspection and permission review | Done: `pkg inspect`, `pkg info`, the Software sheet (with the signer), Settings > Permissions |
| Malformed, conflicting, malicious packages | Done: host tests for every truncation, bit flips, oversized certificate lengths, names that take another's, doubly certified files, revoked and expired signers; a fuzz target (`fuzz/fuzz_targets/packages.rs`) |
| Graphical Software app | Done for the roadmap item: a History tab (newest first, failures in red with the reason, system updates too), keyboard tabs, the real signer on the sheet, search as you type, A to Z or updates-first order, an update count on the Installed tab, from-to versions and Update all (APP-PACKAGES.md) |

### §12.2 System updates and recovery

| Item | State |
|---|---|
| Staging before activation | Packages: yes. System image: the A/B selector boots a new image only as a trial in the inactive slot ([Boot recovery](BOOT-RECOVERY.md)) |
| Known-good bootable state | Yes: the confirmed slot stays until a trial is confirmed; the TPM counter stops older images |
| Compatibility of kernel, ABI, drivers, services | Partly. The kernel, the drivers and the system services ship in one signed image, so they cannot mismatch. Across versions: packages declare `abi` (checked at install) and programs check `abi_minor()`; a kernel never rewrites the AuraFS format of a volume it mounts, so the previous generation can still mount the root after a trial falls back (host test `format_version_survives_use_by_a_newer_kernel`, versions 1 to 4). System update manifests (version 2) sign a compatibility record (ABI major.minor, AuraFS formats mounted), and the boot selector refuses to try an image that would not keep the ABI or mount the current formats (host tests in `crypto/src/update.rs`, A/B smoke). Driver and service versions are not recorded separately: they ship inside the image |
| Automatic rollback | Packages: on a failed write or swap. System image: yes. A trial that runs healthily for 30 s (root mounted, desktop up, logd, powerd and devd running) writes a proof keyed to a secret only the selector and that boot saw, and confirms itself; one that does not falls back to the confirmed slot at the next start after a 3 s chance to confirm by hand (`kernel/src/trial.rs`, A/B smoke) |
| Power loss and disk full during updates | Packages: tested (power-cut recovery and fault injection, §8.1). System image: tested in the A/B smoke: an interrupted confirmation, a power cut while an image was copied (half an image, or a manifest without one: the confirmed slot starts), and a trial on a full boot partition (it runs, cannot write its proof or the history line, falls back, and the history survives because the selector writes it to a new file first), and a cut while the counter goes up several generations. Fetching and writing a slot from the running system: `system-update` suite |
| Graphical update history and recovery | Packages: done (Software > History, `pkg history`). System image: the selector records every trial, confirmation, fall-back and recovery in `\aurora\slots\history`; the system logs the newest line at boot and the admin can read the file (A/B smoke). Software > History shows these events with the packages, newest first: a confirmed generation as "Updated system generation N", each trial, recoveries, and a trial that did not prove its health or that the firmware refused in red with the reason (`sysui::system_history_lines`, host test `system_update_history_reads_as_entries`). Packages roll back from Software: an app that keeps the version an update replaced shows Roll back to <version> on its sheet (`Provider::pkg_rollback`, call 45; QEMU `app-permissions` rolls appdemo back from 1.1.0 to 1.0.0 and `pkg history` records it). System-image recovery stays with the boot selector (it falls back on its own; C confirms) and recovery media: the running system mounts the boot partition read-only, so Software shows those events but does not change the slots |
| Recovery media and offline repair | Documented ([Boot recovery](BOOT-RECOVERY.md#check-or-recover-an-aurafs-image-offline)) |

The writer for system images is in the system since 2026-12-25: the kernel's service layer alone writes to the boot
partition, which stays read-only for people and programs, and only to the slot that the selector says is not in use.

### §12.3 Developer ecosystem

| Item | State |
|---|---|
| SDK and API documentation | [SDK](SDK.md), and [Making and distributing an app](DEVELOPERS.md) from set-up to distribution |
| Reproducible environment | Locked dependencies, `--locked` builds, and CI pinned to one nightly (the guide shows how to use the same one) |
| Development signing and test installation | Lab build key from `build-media.sh`, `aurora-dev certify/sign`, install in a VM; `aurora-dev inspect` checks a package offline, including on a given day |
| Sample applications | `sdkdemo`, `sdkpad`, `appdemo`, `hello-tool`, `sandboxapp`, and the three apps below |
| Projects of their own | Done: `aurora-dev new <folder> <name>` begins an app outside this repository; `scripts/new-app.sh` builds, signs and checks one from an empty folder, and CI runs it |
| Debugging and logging | Done: each app's own log, `~/Library/Logs/<app>.log`, written with `aurora_sdk::log::line` and read with `applog show` (host test; QEMU main, `sdkdemo`); `trace <pid>` / `trace run <app>` for system calls; crash reports and core files in `/var/log/crash/` with `symbolize.py`; `proc:` serial lines, `pkg history`. No interactive debugger (breakpoints, single-step) |
| Enrollment and certificate lifecycle | Defined: issued by hand with an end date, renewed before it, revoked by id or key. No enrollment service |
| Repository and distribution policy | Written ([Making and distributing an app](DEVELOPERS.md#repository-and-distribution-rules)) |
| Third-party application set | Done as far as it can be without third parties: Calculator, Archive (zip), Clock, Fractals and Models (STL, OBJ) in `apps/`, a workspace that uses the SDK and nothing else of this repository. They are offered in Software, not installed. Host tests in `apps/`, fuzz targets `zip` and `models`, QEMU suites `apps` and `gpu-vulkan`. Nobody outside the project has written an app yet |

### Evidence

- Host: `apppkg` 23 tests (certificate end dates, key revocation, hostile packages); `aush`
  `package_inspection_expiry_and_history` and the changed dependency test (a failed install leaves nothing
  behind). 483 host tests in all.
- QEMU `app-permissions`:
  - `pkg inspect` of a catalog package: signer and verdict;
  - `pkg history` with the admin's install and removal;
  - the Software History tab reached by keyboard. [Screenshot](screenshots/software-history.png).
- `aurora-dev` run end to end on the host: keygen, certify with an end date, sign, and inspect; the package is
  refused the day after the end date.

## Phase 8, §13: Performance

Baselines first ([PERFORMANCE.md](PERFORMANCE.md)): `perfbase` measures system calls, yield, pipes, messages,
page faults, mmap and calls to the system service. Every boot logs the time to the first frame. The process
suite writes each run to `target/perf-latest.txt` and compares it with `docs/evidence/perf-baseline.txt`
(`scripts/perf-compare.py`).

| Work item | Status |
|---|---|
| Establish performance baselines before optimization | QEMU tested: `perfbase`, the boot line, `schedbench`; baseline recorded 2026-12-22 |
| Measure boot, syscall, scheduling, reclaim, storage, IPC, graphics, network | Each area has numbers that every run records and compares with a baseline (`perf-compare.py`), from 2026-12-23: boot; system calls; scheduling (`switch`, a round trip to another process, and `spawn`, besides `schedbench`); reclaim (`reclaim`); storage (`file.*`); IPC (pipes, messages, service calls); graphics (`frame.full` and `frame.part`, draw-and-present times from the frame lines); network (`net.udp.rtt`, `net.http`, `net.tcp.down` from `nettest perf` in the main suite). What they found is in [PERFORMANCE.md](PERFORMANCE.md#what-the-measurements-changed): the comparison had been comparing nothing (fixed), service calls take 3.5 times as long as on 2026-12-22, and the network path is slow (67 ms for a datagram's round trip). Reads from the disk are still not measured (the benchmark's reads come from the block cache) |
| Multi-monitor | Partly: a second monitor extends the desktop on any side (`display <n> extend\|left\|right\|above\|below`), mirrors it or stays dark, and devd keeps the choice (QEMU `monitors` suite). Up to three extended outputs, each beside the primary or another (`display 2 right of 1`), anywhere along its edge (`by <pixels>`); per-output scale is not done ([GRAPHICS.md](GRAPHICS.md)) |
| GPU-accelerated composition | Evaluated in four stages ([GRAPHICS.md](GRAPHICS.md), `gpu-compose` suite): on a virtio-gpu with 3D the driver composes on the GPU (self-tested at start, software otherwise), blends there, and lifts a dragged window onto a GPU layer of its own; stage 4 measured what remained and found redraws nobody needed, not composition the GPU could take. Every window on its own layer, and native GPUs, are next |
| Bluetooth, camera, printing, peripherals | Printing to network printers (2026-12-24): `printd` under initd sends jobs with IPP over HTTP, retries busy or silent printers and reports job results; QEMU tested (`print` suite, against an IPP printer written apart, `scripts/ippprinter.py`); no physical printer tried. Printers are found by DNS-SD over multicast DNS (`print find`), against a responder written apart (`scripts/mdnsprinters.py`). Files and Notes print through a sheet that lists the printers, and the owner of a job is told when it printed or failed. Printers are found, added, trusted, made the default and removed in Settings > Printers, and the sheet and `print` have copies, pages, paper, both sides and greyscale, as far as the printer says it has them (2026-12-26; `printproto::options`). `ipps://` printers are spoken to over TLS and are used only once an admin confirmed the SHA-256 of their certificate (`print trust`); another certificate at the address is refused before a document is sent. Their certificates may be P-256 or RSA (2048 to 4096 bits). `print find` lists printers announced for IPP (`_ipp`) and for IPP over TLS (`_ipps`). A text file goes as PWG raster to a printer that takes no text: `printd` lays it out and draws it while it is sent (`gfx::paper`, `printproto::raster`; the page headers agree with what CUPS 2.4.7 writes in 96 combinations of sides, sheet back, colour and paper), and so does a picture it does not take. PDF documents are drawn the same way (2026-12-28). Printers on USB (2026-12-29): IPP over USB, and plain ones that read PDF, PWG raster or PCL 5 (`usb-print` suite, with a printer QEMU gets from a patch and a reader of PCL written apart). Printers that take only Apple raster, as older ones made for AirPrint do, get their pages in it (2026-12-29; byte for byte what CUPS writes). Open: PCL XL. Bluetooth and cameras not started: QEMU emulates neither. Besides: the parallel-port printer path and USB storage, keyboard and mouse |
| Filesystem caching and read-ahead from measurements | Block cache and read-ahead exist and are counted (`iotest`). Measured: mapped reads come from memory at 3.5 GB/s; a 512 KiB encrypted file from the disk (`sync drop` first, admin only) at 16 MB/s against 24 MB/s with its blocks cached (`file.read.cold`, `file.read.warm`); read-ahead fetches its 128 blocks in 12 disk requests, so the disk is a third of a cold read and decryption most of the rest; appends copy only the last block since 2026-12-24 ([ADR 0007](adr/0007-aurafs-sealed-by-block.md)). A long file opened by a program is read in the parts it asks for (2026-12-25, [ADR 0008](adr/0008-aurafs-held-files.md), `file.part.cold`). So are the pages of a mapped one, as they are touched (ABI 1.32). Requests to the disk were counted for usual work and cut where they were most (2026-12-26, [PERFORMANCE.md](PERFORMANCE.md), "Requests to the disk"): writes go in runs of up to 128 KiB in all file systems and on the swap area, a change of AuraFS takes three flushes instead of four, and the cache keeps what is used again. Tests fail when they grow. Open: a cache of unmapped files, and reads that go on while the caller works |
| VPN and network isolation | WireGuard carries what programs do on the network (2026-12-25): connections, listeners and name look-ups for the networks in `AllowedIPs`, IPv4 and IPv6, with the firewall judging the packets inside the tunnel; it survives a restart of netd and can come up at every start ([KERNEL.md](KERNEL.md), `vpn` suite against boringtun). Isolation: `network` permission, the hosts an app may reach, and the firewall. No proxies, network namespaces or several peers |
| Desktop workflows and customization | Beyond §11.3 (2026-12-26): context menus, box selection, undo and the trash can in Files, dragging text and files between programs, placing windows by keyboard, screenshots of the screen, a window or an area (the QEMU `display` suite compares the file with the emulator's own picture, pixel by pixel), four desktops ([GRAPHICS.md](GRAPHICS.md)), an app that shows pictures, one that shows PDF documents ([PDF.md](PDF.md)), a picture of one's own as the wallpaper ([PICTURES.md](PICTURES.md)), and light or dark, wallpaper and accent kept for each person; programs' own menus stand on the bar (ABI 1.35, SDK 1.11); the desktop's keys can be changed and apps, files and folders opened by one, for each person; windows open again at the next sign-in for whoever wants it (2026-12-29, [GRAPHICS.md](GRAPHICS.md#windows-that-open-again)). What a key does is one table in the desktop now (`gfx/src/keys.rs`); the kernel had two, for USB and PS/2 |
| Localization and app ecosystem | §11.4 and §12 |
| Power efficiency | powerd phases 8 and 11 (dark wake, device runtime power). An idle machine is woken by its programs 67 times a second instead of 386, and idle processors but the first have no timer; `power wakes` shows it and the `process` suite holds it there ([POWER.md](POWER.md#what-wakes-an-idle-machine)). Open: the first processor's clock, deeper C-states |
| Regressions tracked over time | `perf-compare.py` reports every process-suite run against the baseline, and every main-suite run's network numbers against theirs (reported, not enforced: QEMU timing varies with the host). Until 2026-12-23 only the boot time reached the comparison (a moved log mark); fewer than 20 perfbase lines now fail the suite |

Found and fixed with `perfbase`: memory requests, spawn and every call to the system service waited for the
kernel task's next 10 ms timer tick, because they did not ring its doorbell. A service call fell from 10.2 ms
to 1.5 ms, and mapping plus unmapping 1 MiB from 20.3 ms to 4.7 ms. `schedbench` was unchanged. Also found:
an AuraFS append read and rewrote the whole file, which it no longer does since 2026-12-24 (see [PERFORMANCE.md](PERFORMANCE.md#what-the-measurements-changed)).

## §14.1: Continuous integration

| Work item | Status |
|---|---|
| Build all supported targets | Done: host workspace (`Host tests`), the UEFI kernel with KCFI (`kernel-check`), and the full test image (`Physical test installer image`, `QEMU smoke tests`) |
| Formatting, linting, static analysis, host tests | Host tests and Clippy's correctness and suspicious lints fail the build, on the host workspace (`lint` job), the ring-3 programs (`lint`, both their targets) and the kernel (`kernel-check`, test build) since 2026-12-23. Their first run found three loops that read like a missing `else` and two empty `loop {}` after the exit call (now asking again); none changed behaviour. Style lints are advisory. `cargo audit` checks both lockfiles against RustSec (`audit` job); its first run found curve25519-dalek 4.1.3 (RUSTSEC-2026-0620), now 5.1 through ed25519-dalek and x25519-dalek 3, and two advisories without a fix, ignored with their reasons in `.cargo/audit.toml` and `userland/.cargo/audit.toml`. Open: heapless 0.8 in smoltcp 0.12 carries "unsound" warnings. smoltcp 0.14 uses the fixed heapless 0.9, but it raises the minimum TCP retransmission time-out from 10 ms to 1 s (RFC 6298); in the firewall suite that made the 256 KiB upload under 10% loss take 22 s instead of 4, left the 32 KiB download under loss incomplete, and failed the VPN ping test. netd stays on 0.12 until the time-out can be set. rustfmt is not enforced: the code keeps its own dense layout, and formatting it would change about 5,700 places |
| QEMU boot and integration tests | Done: `qemu-smoke` boots the image and runs the process and services suites on every push; the main suite (boots 1-10) runs on demand. First run passed on 2026-12-22 |
| Preserve logs and test artifacts | Done: serial logs, suite output, screenshots and performance numbers kept 14 days; the diagnostic USB image 7 days |
| Regression tests for every fixed defect | Checked since 2026-12-23: `doc-check.py --since` (the `docs` job, on every push) finds commits whose subject says they fix something ("Fix ..." or "Area: fix ...") and fails unless each adds or changes a test (host tests, a QEMU or A/B suite, the fuzz crate, the preview tool, CI) or says why not in a `No-Test: <reason>` line. A fix whose subject does not say so is not caught; the review checklist asks for the test either way |
| Extended tests on release candidates | The release gate in [RELEASE-EVIDENCE.md](RELEASE-EVIDENCE.md) lists the suites; the full QEMU set runs locally, the main suite on demand in CI |
| Flaky tests tracked separately | Done: [FLAKY-TESTS.md](FLAKY-TESTS.md) |

## §14.2: Observability

| Work item | Status |
|---|---|
| Structured kernel and service logs | Every kernel line has one shape: a level tag (`[ ok ]`, `[info]`, `[warn]`, `[fail]`), the subsystem, then the message; `log` adds each line's uptime. `/var/log/services.log` lines carry the wall-clock time, level and unit. A line format, not key=value records |
| Boot-time diagnostics | Done: `log` shows when each line was logged and ends with the time to the first frame and the five longest steps before it (QEMU `services`) |
| Crash dumps with symbols | Done: crash reports and ELF core files (`/var/log/crash`) existed; `scripts/symbolize.py` turns a report's program offsets into function names from the build (QEMU `process` resolves `crash::main`). Source lines need a build with debug information |
| Per-process CPU and memory statistics | Done earlier: `tasks` (CPU, CPU ms, pages per process; per-CPU load), the Task Manager |
| Storage and network I/O statistics | Done: `sys` shows disk bytes and requests since boot and network packets; the Task Manager shows the rates. Per process (2026-12-25): `tasks io` and the Task Manager show the bytes each moved through open files and connections (a person sees their own, the admin all); what a shell call reads for a program is not counted |
| IPC and scheduler tracing | Done: `ipc trace <pid>` (each IPC call to the log), system-call tracing (ABI 1.14), and a scheduler trace: the last 64 context switches, the latest 12 shown under `tasks` |
| Driver health and restart history | Done: each user-mode driver keeps its last 8 events (start, restart, give-up, with uptime), shown in `drivers`; lifecycle states as before |
| Exportable diagnostic reports | Done: `diag [to <file>]` gathers 19 read-only calls as plain text, without secrets (host test; QEMU `services`) |

Found on the way: COM1 output had no lock, so lines from two CPUs could interleave byte by byte (an `ipc trace` line was split by an initd line in the `process` suite). Lines now go out whole.

## §14.3: Documentation governance

| Work item | Status |
|---|---|
| Canonical architecture overview | [ARCHITECTURE-MAP.md](ARCHITECTURE-MAP.md) (layers, subsystems, owners) with [INTERFACES.md](INTERFACES.md); `doc-check` keeps the source paths it names valid |
| ABI and syscall references generated from source | Done earlier: `tools/abidoc` writes [SYSCALLS.md](SYSCALLS.md) from `abi/syscall.rs`; a host test fails when it is stale |
| Docs reviewed in every interface-changing change | `scripts/doc-check.py --since <commit>` fails a push that changes `abi/` or the shell-call table without a change under `docs/` (CI job `docs`); the pull-request template asks for it |
| Stale ABI references detected automatically | Done: `doc-check` finds ABI versions newer than the kernel's, `SYS_` names not in `abi/syscall.rs`, and source paths that do not exist, in every document (CI) |
| Security claims aligned with enforcement | `doc-check` requires every test [SECURITY-CLAIMS.md](SECURITY-CLAIMS.md) names to be a QEMU suite and every command it shows to exist; the review checklist asks for the claims. The page carries its own review date |
| Capabilities labelled by implementation and verification status | The evidence scale (implemented, host tested, QEMU tested, hardware validated) labels each row of this page, SECURITY-CLAIMS and the hardware matrix |
| Architecture decision records | Done: [adr/](adr/) with six records of decisions already made (ring-3 drivers, ABI versions, AuraFS whole-file units, the doorbell, QEMU from source, whole serial lines) |

## §14.4: Contributor experience

| Work item | Status |
|---|---|
| Contributor guide | Done: [CONTRIBUTING.md](../CONTRIBUTING.md) |
| Cross-compilation and build setup | Done: its section 1 (targets, toolchain, packages, QEMU build) |
| Standard QEMU profile | `scripts/run.sh` (q35, 1 GiB, 2 CPUs, SATA, NVMe, USB, e1000, HDA), documented in section 2 |
| Debugging and crash analysis | Done: section 4 (serial log, `diag`, crash reports with `symbolize.py` and gdb, driver history, tracing) |
| Subsystem test instructions | Done: section 3 maps each area to its host tests and QEMU suites |
| Code and security review checklists | Done: [REVIEW-CHECKLIST.md](REVIEW-CHECKLIST.md), repeated in the pull-request template |
| Scoped issues and subsystem ownership | Done as far as one maintainer allows: [OWNERS.md](OWNERS.md) maps every path to an area and an owner role; issue forms for bugs (area, severity S1-S4, commit, evidence) and work items (area, roadmap section, what shows it done); `doc-check` fails on an unowned top-level directory or a form whose areas differ from the page. The roles still have one person behind them (R-12) |

## Coordinated workstream: graphics

| Stage ([GRAPHICS.md](GRAPHICS.md)) | Status |
|---|---|
| 1. Damage tracking | QEMU tested |
| 2. Retained surfaces | Bodies retained; composition clipped to damage; content changes damage only the changed part of a body (QEMU tested). Window moves damage the old and new rectangles. Toasts and typing in Find damage only their area |
| 3. Compositor/WM split | Done: `compositor.rs` owns surfaces, damage and composition; the WM hands it a scene. Composition redraws each damaged rectangle separately (host-tested equal to a full pass; QEMU checks every 4th clipped composition) |
| 4. Presentation boundary | Done: each step copies only the damage and is counted (`display`); Player pictures are copied once, process to process (`proc::transfer`), not twice through the kernel; large kernel copies take the scheduler lock 64 KiB at a time (QEMU checked) |
| 5. App surfaces | Done (ABI 1.15 `CALL_SURFACE`): programs open windows; commits copy only the changed rectangles, process to process, and release the buffer on return; kernel validation; keys, clicks and close as messages (QEMU `display`). ABI 1.21: the surface contract (generation, stride, format, submit/release with sequence numbers, presentation notices, resize; see below). Not yet: shared buffers |
| 6. Advanced output | Done: effects that can each be turned off (`theme effects`), animation scheduling (`desktopd` is ticked only when it asks), frame pacing at the screen's rate (EDID; QEMU `screens`), a sliding toast, windows that open, close and go to the shelf with a movement (AGX layers), extended displays on every side (`monitors`), GPU composition of dragged windows on a virtio-gpu (`gpu-compose`), everything drawn at 100 to 300% of its size as suits the screen or as chosen (`display scale`, QEMU `display` at 2560x1600), programs' windows as sharp as the desktop's (`SURF_SCALE`, ABI 1.45, SDK 1.23). Not yet: a scale of its own for each output, the refresh rate from EDID |
