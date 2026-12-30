# Interface inventory

Roadmap Phase 0 deliverable. Each interface below is listed with where it is defined, how it is versioned, who
uses it, and what tests it. Status as of commit `675281b` plus the main merge, 16 December 2026.

**Stability classes:**

- **Public:** programs built separately from the kernel may depend on it. Changes follow the
  compatibility rules in [SYSCALLS.md](SYSCALLS.md): calls are added, never renumbered or redefined, and
  callers check the version.
- **Internal:** the kernel and one ring-3 service share it, built from the same tree. Each side checks an
  exact version number. A mismatch refuses the connection; neither side tries to work around it.
- **On-disk:** persistent formats. Old data must stay readable, or the format must be migrated explicitly.

## 1. Kernel system calls

| Interface | Defined in | Version | Stability | Consumers | Tests |
|---|---|---|---|---|---|
| System-call table: 81 calls (counted by class in [SYSCALLS.md](SYSCALLS.md)) | `abi/syscall.rs` (`SYSCALLS` table, `since()`, `filter_class()`) | ABI 1.15 (`ABI_MINOR`) | Public, except driver calls (driver grant only) | `userland/src/lib.rs`, aush, every program | `aush` host tests on the table; `aurora-abidoc` (10) generates [SYSCALLS.md](SYSCALLS.md); QEMU `sysfuzz` (`abiconf`: 449 checks, `abiold`: 27 checks of frozen ABI 1.0/1.1 behaviour) and `prism` |
| Error codes (`Errno`) and the historic `u64::MAX` failure of pre-1.1 calls | `abi/syscall.rs` | with the ABI | Public | as above | as above |
| Console ABI (`abi`, console read/write) | `abi/console.rs` | reports `ABI_MINOR` | Public | runtime, aush | QEMU `accessibility` (console ABI checks) |
| ELF loading (static and static-PIE) | `abi/elf.rs` | none (format fixed by ELF) | Public | kernel loader; host fuzzer | `fuzz` target `elf` |
| Process trace records (`SYS_TRACE`) | `abi/syscall.rs` (`TraceRecord`) | ABI 1.14 | Public | `trace` program | QEMU `process` |
| Clock page (vDSO-like data page) | `abi/syscall.rs` | ABI 1.7 | Public | runtime `clock_page()` | QEMU `prism` |
| App surfaces (`CALL_SURFACE`: create, commit with changed rectangles, destroy; input as `SURF_MSG` messages from pid 0; since 1.31 sizes the person chooses, and titles; since 1.33 the other mouse button and the Menu key; since 1.34 dragged text; since 1.35 menus on the bar; since 1.36 the print sheet; since 1.37 Ctrl with digits and signs; since 1.39 notifications with buttons) | `abi/syscall.rs`, `kernel/src/surface.rs`, runtime `surface_*` | ABI 1.15 | Public | `surfdemo` | QEMU `display` (`app_surfaces`); `aurora-preview damage` |

**Gaps:** the 1.0 to 1.15 history is recorded in `since()`, but no test runs an old binary against a new
kernel (roadmap 6.3). Extensible structures (trace records, crash reports) carry no per-structure version.

## 2. Kernel and ring-3 service protocols (internal)

Shared memory plus `msg_send`/doorbell, one control block per service. Lengths and offsets from the service
are untrusted, and the kernel clips and checks them.

| Interface | Defined in | Version | Peer | Tests |
|---|---|---|---|---|
| Desktop control block, commands and outcomes | `abi/deskipc.rs`, `gfx/src/remote.rs` | 35 (what each one added is in the file) | `desktopd` | `aurora-gfx` round-trip test; QEMU main, sessions, task-manager, accessibility |
| Desktop session calls (`Provider`, 82 methods) | `gfx/src/provider.rs`, `gfx/src/wire.rs` | with deskipc | kernel answers for `desktopd` | `aurora-gfx` wire tests (mock provider) |
| File-system service | `abi/fsipc.rs` | 2 | `fsd` (one per foreign volume) | `aurora-vfs` (46); QEMU storage, hotswap, boot 8 |
| Network service | `abi/netipc.rs` | 4 | `netd` | `netproto` (host; fuzz targets `net`, `dns`, `certs`, `tls`), `wgproto` (18), `wifiproto` (14); QEMU firewall, vpn, wifi, ipv6 (also multicast DNS), main (DHCP/DNS/HTTP) |
| Sound streams: a page of numbers and a ring, shared by the program that plays and `soundd`; the card's ring, lent to `soundd` | `abi/soundipc.rs`, call `sound` | ABI 1.38 | `soundd` | `aurora-mixer` (8); QEMU `player` (two sources at once, against the recording), `process` (`abiconf`) |
| Media decoder | `abi/mediaipc.rs` | 6 | `mediad` | `aurora-media` (23), `pictures` (16); QEMU player, main, display |
| Document worker: questions and answers in a channel, bytes and pixels in shared memory | `abi/pdfipc.rs`, call `helper_open` | 1 | `pdfd` (one per document) | `aurora-pdf` (16), `aurora-pdf-view` (7), `abiconf`, fuzz target `pdf`; QEMU `display` (`pdf_viewer`), `print` |
| GPU worker: questions and answers in a channel, data in shared memory | `abi/gpuipc.rs`, call `helper_open` | 3 | `gpud` (one per program) | `aurora-gfx` (`compute`, `venus`), `gputest`; QEMU `hardening` (on the processor), `gpu-vulkan` |
| GPU layer: a page that says what the display driver shows of a picture, where, how large and how strongly, and the picture | `abi/gpulayer.rs`, call `screen` (ops 7, 10) | with deskipc | `desktopd` through the kernel; `virtio-gpu` | `aurora-gfx` (its own tests, `motion`); QEMU `gpu-compose` |
| The GPU workers' box and window: a message at a time to the display driver, and device memory | `abi/gpubox.rs`, calls `gpu_kick` and `screen` (ops 12, 13) | ABI 1.46 | `virtio-gpu`; the kernel gives out the places | `driver_guard` (what may be lent), `queue.rs`; QEMU `gpu-vulkan` |
| Update port | `abi/updateipc.rs` | 2 | `updaterd` | `apppkg` (list and facts), fuzz target `updates`; QEMU `updates`, `system-update` |
| What the boot selector tells the system: UEFI variable `AuroraBootInfo1` (volatile, boot services only, 72 bytes) | `crypto/src/update.rs` (`BootInfo`), `boot-selector/src/efi.rs`, `kernel/src/trial.rs` | 1 | the system that is started | `aurora-crypto` (`BootInfo` round trip); QEMU `system-update` |
| Power port | `abi/poweripc.rs` | 3 | `powerd` | `powerd` scenarios (13); QEMU main (sleep/wake) |
| Service manager messages (`svc`: ready, client, text requests) | `userland/src/lib.rs` (`svc`), `initd/src/aurora.rs` | none (text verbs) | initd, notifyd, logd, configd, echod | `initd` (58); QEMU services |

The IPC contract (limits, byte budgets, timeouts, handle transfer, peer termination, protocol versions and the
`svc` grammar, version 1, with its `version` request) is [IPC.md](IPC.md). Since ABI 1.18 queued IPC bytes are
charged to their writer (4 MiB per account, 16 MiB in all).

## 3. Driver interfaces (ring-3 drivers, driver grant required)

| Interface | Defined in | Stability | Consumers | Tests |
|---|---|---|---|---|
| Device access: `dev`, `cfg`, `map`, `dma`, `phys`, `pio`, interrupts (`uirq`) | `abi/syscall.rs` (driver class), `kernel/src/udrv.rs`, `kernel/src/uirq.rs` | Internal to signed drivers | every driver in `userland/src/bin` | QEMU per driver; `iommu` |
| Sensor mailbox `sysabi::sensor` (`usb` op 2, ABI 1.25): power supplies and fans with their state | `abi/syscall.rs`, `kernel/src/usensor.rs`, `userland/src/bin/ipmi.rs` | New in 1.25 | ipmi | `bmc` |
| Screen handoff `screen` op 0 (map), 1 (bounding damage), 2 (shown), 3 (damage rectangles one by one), 4 (a monitor connected or disconnected), 5 (devd's answer for a new monitor) | `kernel/src/udrv.rs`, `userland/src/lib.rs` (`drv::damage`, `drv::damage_next`, `drv::display_changed`, `drv::display_answer`) | Op 1 kept for older drivers | virtio-gpu (ops 3 to 5), radeon-rv100 (op 1) | QEMU display, radeon, main, `monitors` |
| Mailboxes: `nic`, `blk`, `snd`, `usb` (op 0 registers a DMA mailbox) | `kernel/src/udrv.rs`, `kernel/src/ublk.rs`, `usnd.rs`, `uusb.rs`, `drivers/nic.rs` | Internal | e1000, rtl8139, virtio-net; ahci, nvme; hda; xhci, ehci, uhci | QEMU storage, nic-vendors, player, main |
| Character devices (LPT, COM2) and PS/2 | `kernel/src/uchr.rs`, `ups2.rs` | Internal | lpt, uart, ps2 | QEMU main |
| Driver packages `.adp` (metadata, PCI match, signature over name and body) | `drvpack/src/lib.rs`, [DRIVERS.md](DRIVERS.md) | On-media format | driver store at boot | `aurora-drvpack` (4); QEMU nic-vendors |

**Gaps:** mailbox layouts are documented only in code comments. No interface states what a driver may still
touch after its grant is revoked mid-transfer (roadmap 7.2). The device lifecycle states are implicit
(roadmap 9.1).

## 4. On-disk and on-media formats

| Format | Defined in | Version | Tests |
|---|---|---|---|
| AuraFS volume (superblock `AURAFS\0\x01`) | `aurafs/src/lib.rs` | 5 (3 before 2026-12-26); shared volumes 4 | `aurafs` (67), `aurafs-tool`; QEMU aurafs-data, mend, fde, main |
| AuraFS journal (`AURAJNL1`) and extended attributes (`AXA1`) | `aurafs/src/lib.rs` | 1 | `aurafs` host tests (journal replay) |
| Full-disk encryption of AuraFS volumes | `aurafs/src/fde.rs`, [AURAFS.md](AURAFS.md) | per volume header | `aurafs`; QEMU fde |
| Backup store (`/Aurora Backups/<name>`: key, objects, snapshots) | `vfs/src/backup.rs` | implicit: a snapshot with a long file, a label, a tag or an access list is refused by versions before 2026-12-26 | `aurora-vfs`, `aush`; QEMU backup |
| Application packages (`AAP1`) and deltas (`AAD1`) | `apppkg/src/lib.rs`, `apppkg/src/delta.rs`, [APP-PACKAGES.md](APP-PACKAGES.md) | magic only | `apppkg` (20); QEMU app-permissions; fuzz `packages` |
| Installation media (GPT, FAT32 ESP, `MANIFEST.txt`, enrollment hashes) | `scripts/make-media.sh` | none | QEMU every boot |
| Service units (TOML) | `initd/src/unit.rs`, `userland/units/*.toml`, [SERVICES.md](SERVICES.md) | none | `initd` |
| Crash reports and core dumps (ELF `ET_CORE`) | `kernel/src/proc.rs`, `coredump/src/lib.rs` | none | `coredump` (4, readelf and gdb); QEMU process |
| WireGuard configuration (wg-quick subset) | `wgproto/src/conf.rs` (`parse_conf`) | n/a | `wgproto`; QEMU vpn |
| Foreign file systems read and written by `fsd`, with ext4's journal (jbd2) | `vfs/src` | external formats | `aurora-vfs` (checked by each format's own tools); fuzz `fs_image`; QEMU boot 8 |

**Gaps:** the backup store, unit files, crash reports and media layout have no format version field. AuraFS
has no migration test from version 2 or 3 images made by older builds (roadmap 8.1).

## 5. Shell and user-facing command surface

| Interface | Defined in | Stability | Tests |
|---|---|---|---|
| Aura Shell commands (`calls` lists them) | `aush/src/lib.rs`, `aush/src/apps.rs` | Unversioned; scripts in QEMU tests depend on output wording | `aush` (53); every QEMU suite |
| Kernel console commands (`hw.rs`: `cpu`, `net`, `drivers`, ...) | `kernel/src/hw.rs` | Unversioned, diagnostic | QEMU main |
| Test-log lines the harness matches (`frame:`, `wm:`, `crash|`, ...) | many | Internal to `scripts/qemu-test.py` | the harness itself |

**Gap:** nothing separates diagnostic output from stable output, so rewording a message can break a QEMU check
(roadmap 14.3).

## 6. Not yet defined

These interfaces the roadmap calls for do not exist yet:

- application SDK: window, surface, input and widget APIs for third-party programs (roadmap 11.2);
- application surfaces with shared buffers and acquire/submit/release (graphics stage 5);
- clipboard and drag and drop (roadmap 11.3);
- an application-facing socket permission model beyond the manifest sandbox (roadmap 10.1);
- IPv6 and TLS.
