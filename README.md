# AuroraOS 1.0 preview (development after 0.11.0 "Prism")

A Rust operating system that boots on UEFI, takes over the machine and runs its
own desktop. It has its own microkernel-style core with paging, a preemptive
multi-CPU scheduler, ring-3 user programs and a user-mode shell, its own journaled file system (AuraFS), a
mouse-driven window manager, a shell built around a numbered call list (Aura
Shell), universal search (UDSP) that enforces user isolation, and drivers for
AHCI SATA, NVMe, USB (xHCI, EHCI and UHCI controllers, hubs) and Intel e1000
networking. It can sleep (ACPI S3, suspend to RAM) and wake on an RTC alarm,
on request or on a daily schedule.

The 1.0 file system layer (in development on top of 0.9.0) gives one tree for
every disk. AuraFS stays the root `/`; other disks appear under
`/media/<label>`, and Files, Find and the shell use them the same way. FAT,
exFAT and ext4 can be read and written; ext2/ext3, NTFS, ISO 9660 and APFS can
be read. USB sticks are mounted too, including ones plugged in while the
system runs. See [File system layer (1.0 preview)](#file-system-layer-10-preview).

1.0 also adds sound and video: Intel HD Audio, WAV, MP3 and AVI (Motion JPEG),
JPEG and BMP stills, and native H.264/HEVC video in MP4 or Annex B. The
Player synchronizes AVI and MP4 with supported sound tracks to the sound
card's clock. See [Audio and video](#audio-and-video)
and the tutorial [Playing media files in the Player](docs/PLAYER.md).

Task Manager shows live previews of open and minimized windows, scheduler
processes you can inspect or end, and 60 seconds of CPU, RAM, disk activity,
and disk read/write throughput.
GPU utilization requires driver-reported engine counters; current drivers do
not supply them, so the GPU panel reports **Unavailable**.
Open it with `Ctrl+Shift+Esc` or Find. See [Task Manager](docs/TASK-MANAGER.md)
for controls, permissions, and the QEMU test.

1.0 also starts moving drivers out of the kernel: `virtio-gpu`, a display
driver for the virtio GPU of QEMU/KVM and most cloud VMs, runs as a signed
ring-3 program. Drivers are not bundled with the kernel; they ship on the
installation media (`target/aurora-install.img`) and are installed into
`/system/drivers/store` at boot. See [User-mode drivers](#user-mode-drivers).

0.9 "Lumen" adds a sign-in screen (blurred wallpaper, clock, account avatars,
PIN pill, Sleep / Restart / Shut Down), Super+L and a 5-minute idle lock, a
redesigned Files app (colour-coded layered folder cards, Quick Access, a
breadcrumb, a Name / Kind / Access / Size table), corner notifications, and
light and dark appearances. See [Sign-in and appearance](#sign-in-and-appearance)
and [docs/DESIGN.md](docs/DESIGN.md).

0.8 brought security up to current practice: Private files are encrypted at
rest with XChaCha20-Poly1305 under per-account keys, PINs are stored with
Argon2id, every user program (including the shell) must carry a valid Ed25519
signature before the kernel loads it, randomness comes from a ChaCha20 DRBG
seeded by RDRAND, and the kernel turns on NX, SMEP, SMAP and UMIP. 0.7 brought
in smoltcp (TCP/IP and a small HTTP server for `/public`) and miniz_oxide +
crc32fast for gzip. See [Security](#security).

Current state (2026-12-20): `main` is the unreleased 1.0 preview after the tagged 0.11.0 "Prism" release,
at kernel ABI 1.24 and roadmap phases 0 to 6 (see [ROADMAP-STATUS.md](docs/ROADMAP-STATUS.md)). Everything
past 0.11.0 is verified in QEMU or on the host only; the 1.0 gates (physical-hardware boot, production Secure Boot
keys, recovery for enrolled accounts, power-loss durability) are still open ([RELEASE-1.0.md](docs/RELEASE-1.0.md)).
On 2026-12-20, `cargo test` on `main` (commit `7be137b`, nightly rustc 1.103.0, with ffmpeg installed) passed 421 host tests with 0 failures; the
QEMU figures below were last measured on 2026-12-14 to 2026-12-16 with QEMU 8.2.2 and OVMF
2024.02 (no KVM) and were not re-run. Earlier, `cargo test` passed 253 host tests (305 on 2026-12-16; the
measured baseline and its logs are in [BASELINE.md](docs/BASELINE.md)). The ten-boot
`./scripts/qemu-test.sh` passes apart from three things this machine limits:
- S3 resume: with this QEMU/OVMF pair the firmware never reaches the waking
  vector and cold-boots instead, at older commits too. The test records a
  `[limit]` for QEMU older than 10 and skips the resume checks;
  `S3_STRICT=1` makes it a failure.
- The public DNS lookup: the host has no resolver, so only the call is checked;
  `LOCAL_DNS=1` tests DNS offline.
- One Player check: an AAC clip's presentation delay was 52 ms against a 50 ms
  limit (45 to 50 ms in other runs). This is emulation timing, and it is tight
  on a slower or busier host.

These suites also pass on the final build: `process`, `sysfuzz`, `sessions`,
`elevation`, `accessibility` (with the magnifier), `attest` (with a developer
package), `app-permissions`, and boot 10 three times in a row (the driver
restart that failed about one run in three before the fix in
[finding 13](docs/SECURITY-REVIEW.md#findings-and-fixes)).

Earlier, on 2026-11-29, with rustc nightly 1.100, QEMU 10.2.1 and OVMF:
`./scripts/qemu-test.sh` passes (ten boots; the tenth boots from the
installation media with a virtio GPU and no VGA card, so everything on screen
is shown by the user-mode `virtio-gpu` driver, which is also ended, restarted,
taken through sleep and wake, and refused when altered; the ninth plays a video and an MP3
through HD Audio and compares what the emulated sound card output with the
decoder's samples; the eighth reads and writes ext4, reads NTFS, writes exFAT
over USB, moves a folder from ext4 to the stick, and hot-plugs a USB stick
holding an ISO 9660 image; the seventh mounts, shares and edits a FAT32 disk and checks it on the
host with `fsck.fat` and mtools; the first six, unchanged from 0.9.0, run on a q35 machine with SATA, NVMe,
xHCI/EHCI/UHCI USB with hubs, keyboard, mouse and sticks and HD Audio (the e1000 Ethernet driver runs in ring 3)
attached; the fourth boot sleeps and wakes twice, and every disk, including the USB sticks on xHCI, EHCI and UHCI, plus HD Audio, comes back after wake; the fifth checks the
open-source components, including HTTP requests from the host; the sixth checks
encryption at rest, Argon2id unlock, admin escrow, PIN lockout, signed and
tampered programs, and NX/SMEP/SMAP), and
the host tests include file system and media decoder tests and an Argon2id
known-answer test against the argon2-cffi reference.

## What's new since 0.11.0 (unreleased)

Everything below runs in QEMU only; the full list is in [CHANGELOG.md](CHANGELOG.md), and
[docs/GAPS.md](docs/GAPS.md) marks each item present, partial or missing against mature systems.

- **Kernel interface (ABI 1.2 to 1.14):** processes and threads (`spawn`, `wait`, `thread`, `futex`), signals, process groups and
  sessions, nice values and an admin-only real-time class, `mmap` with demand paging, copy-on-write, shared and file mappings,
  huge pages and swap, channels, pipes and local sockets, per-process system-call filters (`restrict`) and path limits
  (`unveil`), a clock page, `setuid` and an admin rights prompt. The [system-call reference](docs/SYSCALLS.md) is generated
  from the table and checked against the running kernel.
- **Services:** `initd` is pid 1, with dependencies, restart budgets, on-demand endpoints and timed jobs
  ([Services](docs/SERVICES.md)). Crash reports go to `/var/log/crash/`.
- **Updates:** a server that an administrator names is asked once a day for a signed list. What is newer is fetched, as deltas
  where possible, and installed when a person says so ([App packages](docs/APP-PACKAGES.md#updates-from-a-server)).
- **Drivers out of the kernel:** the AHCI SATA, NVMe, HD Audio, USB (xHCI, EHCI, UHCI) and PS/2 drivers now run in ring 3 (signed programs
  built into the kernel image, confined by the IOMMU; a hot-plugged NVMe drive gets its own driver process). Disks, USB
  sticks, keyboard and mouse reports and the sound card are reached through checked mailboxes, and a driver crash is a
  restart, not a kernel failure: the disk request that finds its driver gone brings it back and is sent again.
  [USERSPACE-MIGRATION.md](docs/USERSPACE-MIGRATION.md) has what comes next (the network stack runs in the `netd` service, the parsers for foreign disks in `fsd`, and the sleep and wake policy in the `powerd` daemon; see [POWER.md](docs/POWER.md)).
- **Storage:** block cache with read-ahead, asynchronous requests and an IO scheduler, access lists, extended attributes and
  quotas, file locks and change watches, encrypted data disks with key rotation and secure erase, checks for every format,
  TRIM, SMART, NVMe hot plug, and encrypted incremental backups (`backup`).
- **Security:** labels and clearances, a forward-secure audit log, a TPM 2.0 driver with measured boot, remote attestation and
  revocation lists, wider ASLR, stack canaries and KCFI in user programs, stack cookies, KCFI and KASLR in the kernel, kernel
  heap red zones, media decoding in a sandboxed `mediad` process, VT-d DMA isolation for ring-3 drivers, fuzzing and a
  [security review](docs/SECURITY-REVIEW.md).
- **Hardware and power:** ACPI power and sleep buttons, thermal and battery discovery, idle and runtime power states, a
  stateful firewall (connection tracking, inbound denied by default, rules by port and network both ways, kept across restarts) and a DNS cache.
- **Apps and desktop:** package updates from signed deltas with rollback, third-party developer signing
  ([App packages](docs/APP-PACKAGES.md)), a screen magnifier (Super+= / Super+- / Super+0) and fast user switching: a
  second person signs in while the first person's session keeps running in the background (`sessions`).
- **Application SDK (ABI 1.23):** third-party graphical apps are built on `appkit` and `aurora-sdk`. These give a
  lifecycle, input, standard controls (menus and text areas among them), a file dialog, the clipboard, notifications, appearance, sound, the network,
  and drag and drop from Files with a one-time read ([SDK guide](docs/SDK.md)). `aurora-dev new` begins an app in a folder of
  its own ([guide](docs/DEVELOPERS.md)); Calculator, Archive (zip files), Clock, Fractals and Models (STL and OBJ files; both use the graphics card) in `apps/` are made that way and offered in Software. The 1.x
  interface is pinned by a compatibility test.
- **Desktop fundamentals:**
  - A notification centre (click the clock): history, Do Not Disturb, and Reopen for apps that stopped.
  - An Alt+Tab switcher with live previews.
  - A clipboard that is emptied on lock and after 10 minutes; the Terminal selects text by dragging, copies it
    with Ctrl+Shift+C and pastes with Ctrl+V.
  - Settings > Status shows the network, storage, updates and backups, with what to do about problems.
  - Background sessions get a smaller CPU share.

## First-party apps and third-party components

AuroraOS first-party system apps are closed source and ship in compiled form.
Development source stays in private repositories. See the
[system app source policy](docs/SYSTEM-APP-SOURCE-POLICY.md) for the scope and
how third-party licenses are handled.

AuroraOS uses third-party components where appropriate. The table lists
selected `no_std` crates used with default features off:

| Crate | Version | License | Used for |
|---|---|---|---|
| [uefi](https://crates.io/crates/uefi) | 0.35 | MIT OR Apache-2.0 | UEFI entry, GOP framebuffer, memory map, exiting boot services |
| [x86_64](https://crates.io/crates/x86_64) | 0.15 | MIT OR Apache-2.0 | page-table, GDT/IDT and port types |
| [pic8259](https://crates.io/crates/pic8259) | 0.11 | MIT OR Apache-2.0 | legacy interrupt controller |
| [spin](https://crates.io/crates/spin) | 0.9 | MIT | spin locks |
| [linked_list_allocator](https://crates.io/crates/linked_list_allocator) | 0.10 | MIT OR Apache-2.0 | kernel heap |
| [fontdue](https://crates.io/crates/fontdue) | 0.9 | MIT OR Apache-2.0 OR Zlib | font rasterising |
| [libm](https://crates.io/crates/libm) | 0.2 | MIT | float maths for the renderer |
| [smoltcp](https://crates.io/crates/smoltcp) | 0.12 | 0BSD | the whole TCP/IP stack: ARP, IPv4, ICMP, UDP, TCP, DHCP and DNS clients (replaces the 0.6 hand-written stack); runs in the ring-3 `netd` service, not in the kernel |
| [argon2](https://crates.io/crates/argon2) (RustCrypto) | 0.5 | MIT OR Apache-2.0 | PIN hashing and key derivation (Argon2id v1.3, 19 MiB, 2 passes) |
| [chacha20poly1305](https://crates.io/crates/chacha20poly1305), [chacha20](https://crates.io/crates/chacha20) (RustCrypto) | 0.10 / 0.9 | Apache-2.0 OR MIT | XChaCha20-Poly1305 file and key encryption; ChaCha20 DRBG |
| [hkdf](https://crates.io/crates/hkdf), [sha2](https://crates.io/crates/sha2) (RustCrypto) | 0.12 / 0.10 | MIT OR Apache-2.0 | HKDF-SHA256 key separation; SHA-256 for `sum` and fingerprints |
| [x25519-dalek](https://crates.io/crates/x25519-dalek) | 3 | BSD-3-Clause | admin key escrow (X25519 sealed boxes) |
| [ed25519-dalek](https://crates.io/crates/ed25519-dalek) | 3 | BSD-3-Clause | program signatures |
| [zeroize](https://crates.io/crates/zeroize) | 1 | Apache-2.0 OR MIT | wiping key material |
| [hmac](https://crates.io/crates/hmac), [pbkdf2](https://crates.io/crates/pbkdf2) (RustCrypto) | 0.12 / 0.12 | MIT OR Apache-2.0 | reading PINs saved by 0.7 (PBKDF2), upgraded at first sign-in |
| [miniz_oxide](https://crates.io/crates/miniz_oxide) | 0.8 | MIT OR Zlib OR Apache-2.0 | DEFLATE for `pack` / `unpack` |
| [crc32fast](https://crates.io/crates/crc32fast) | 1 | MIT OR Apache-2.0 | gzip CRC-32 |
| [nanomp3](https://crates.io/crates/nanomp3) | 0.2 | MIT OR Apache-2.0 | MP3 decoding (pure Rust, based on minimp3) |
| [hayro-syntax](https://crates.io/crates/hayro-syntax), and ports of hayro-interpret, hayro-font and hayro-cmap (`pdf/vendor/`) | 0.10 | Apache-2.0 OR MIT | reading PDF documents, in a process for each |
| [zune-jpeg](https://crates.io/crates/zune-jpeg), [zune-core](https://crates.io/crates/zune-core) | 0.4 / 0.4 | MIT OR Apache-2.0 OR Zlib | JPEG decoding for Motion JPEG video |

The way AGX packs its version number (`gfx/src/agx.rs`) is adapted from Khronos Vulkan-Headers 1.3.290 (Apache-2.0, [text](gfx/licenses/Apache-2.0.txt)).
The tables of the keyboard layouts are made from the X11 keyboard data ([licences](intl/XKB-LICENSE.txt)).

`scripts/run.sh` starts QEMU with `-cpu max` (override with `CPU=`), which
gives hardware randomness, NX, SMEP, SMAP and UMIP under TCG. PINs saved by 0.6 (FNV-1a) or
0.7 (PBKDF2) are accepted once and upgraded to Argon2id with a new file key at
that sign-in.

## Security
**Development media only.** AuroraOS still provisions known demo credentials.
Do not use this image for sensitive data or production systems. See
[the security baseline and release gates](docs/SECURITY-BASELINE.md)
and the [1.0 release checklist](docs/RELEASE-1.0.md).

**Reporting a security hole:** not in a public issue. Use the repository's private vulnerability reporting
(Security tab) where it is switched on; otherwise open an issue that asks the maintainer for a private
contact, with no details of the hole.

| Area | Current design |
|---|---|
| Files at rest | Each account has a random 256-bit file key. Every Private file is stored as XChaCha20-Poly1305 ciphertext (random 192-bit nonce per write), authenticated together with its inode number and owner so blocks cannot be swapped between files. Sharing a file to Public decrypts it; making it private again re-encrypts it. |
| PINs | Argon2id v1.3 (19 MiB, 2 passes, 128-bit salt; about 1.4 s per sign-in under QEMU TCG, far less with KVM). HKDF-SHA256 splits the result into a PIN verifier and a key-encryption key that wraps the file key. 5 wrong PINs pause sign-in for 30 s. |
| Locking | The sign-in screen gates the desktop. `unlock <pin>` loads the account key after a file lock; `lock` discards loaded file keys. |
| Admin access | Each user's file key is also sealed (X25519 + XChaCha20-Poly1305) to the admin's public key, so the single admin can still open every home after signing in with the admin PIN, without knowing user PINs. |
| Accounts file | `/etc/aura/users` belongs to a system owner and is never encrypted with a user key; it holds only verifiers and wrapped keys. |
| Programs | `tools/sign` signs programs with a local Ed25519 build key (`target/keys/`). On Unix it creates new keys with mode `0600` and rejects existing keys accessible to group or others. The kernel embeds the public key and checks program signatures before parsing the ELF. This does not authenticate the UEFI image. |
| Randomness | ChaCha20 generator with fast key erasure, requiring successful CPU RNG samples (`RDSEED` or `RDRAND`) before PCI device or account initialization. Reseeds before exceeding 64 KiB or 256 generation steps and stops rather than falling back to timestamps or deterministic bytes. |
| Identifier privacy | The e1000 driver uses a new locally administered MAC on each boot. Normal media omits interactive terminal input and output from serial tracing, and storage bring-up no longer logs disk or AuraFS serials. |
| Kernel | EFER.NXE: heap, stacks, MMIO, the framebuffer and user data/stack pages are no-execute; user code pages are read-only. CR4.SMEP, SMAP and UMIP on every CPU (the kernel reaches user memory only through its identity map). |
| Kernel hardening | KASLR (the kernel moves itself to a random physical address at boot), a W^X kernel image, random stack cookies and KCFI type checks on indirect calls, and a kernel heap with guarded headers, red zones and poisoning. |
| User programs | Signed before they load; 21 to 24 bits of address randomisation, stack canaries, KCFI and read-only RELRO. System-call filters (`restrict`), path limits (`unveil`) and sandbox profiles in app manifests. |
| Packages | Signed by the build key or by a developer whose key the build key certified. A developer may only sign `<id>-...` packages within the permissions of their certificate, must declare a sandbox, and cannot hold a system id such as `aurora`. Revocation lists (generation-numbered, signed) can block a program, a package version or a developer. |
| Labels and audit | Files take sensitivity labels and accounts a clearance; nothing is read above clearance or copied to a lower level. Sign-ins, account, permission, label, package, backup and volume changes go to an HMAC-chained, forward-secure audit log. |
| Measured boot | With a TPM 2.0 the kernel measures itself, built-in programs, drivers, the revocation list and every program started; `attest <nonce>` returns a quote that `scripts/attest-verify.py` checks elsewhere. |
| Isolation of risky code | Media files are parsed and decoded in a `mediad` process per file, PDF documents in a `pdfd` process each, and programs' shaders are checked and run in a `gpud` process each (ring 3, no files, sockets or devices). Display and Ethernet drivers run in ring 3; with an Intel VT-d IOMMU their devices reach only their own DMA buffers. |
| Credentials in logs | PINs, passwords and passphrases typed as command arguments are kept out of Terminal echo, history and the diagnostic serial trace, and the PIN fields of the sign-in screen and the admin rights prompt are wiped after use. |

## Layout
| Path | What |
|---|---|
| `kernel/` | UEFI entry, own page tables, GDT/TSS with ring 3 segments, IDT, PIC + PIT (100 Hz), scheduler, syscalls, signals, futexes and process memory (`proc.rs` and `proc/`), ELF loader, ACPI, PCI, drivers (`drivers/`: ACPI, PCI, TPM, the kernel side of the ring-3 network driver; ATA PIO fallback in `ata.rs`), the kernel side of ring-3 storage, sound and USB drivers (`ublk.rs`, `usnd.rs`, `uusb.rs`), media playback (`player.rs`), the network proxy and firewall (`drivers/stack.rs`; the smoltcp stack and HTTP server run in the ring-3 `netd` service), PS/2 scancode and packet decoding (`keyboard.rs`, `mouse.rs`; the i8042 itself is served by the ring-3 `ps2` driver through `ups2.rs`), CMOS RTC, COM1, event loop |
| `userland/` | `aurora_rt` runtime (with `drv`, the user-mode driver interface) and the user programs installed in `/bin` (`hello`, `primes`, `ticker`, `spin`, `crash`) |
| `userland/src/bin/virtio-gpu.rs`, `userland/drivers/`, `drvpack/` | The user-mode virtio-gpu driver, package metadata, and the package parser and ranking rules |
| `kernel/src/udrv.rs` | User-mode driver host: installing from the media, device grants, the driver system calls, restarts |
| `scripts/make-media.sh` | Builds the installation media: GPT + EFI System Partition with the kernel and the drivers |
| `aurafs/` | AuraFS: `no_std` extent-based file system with ownership "spheres" (Private / Public / System), CRC-checked metadata, write-ahead journal and `check` (fsck). See `docs/AURAFS.md` |
| `vfs/` | File system layer: one tree over AuraFS and the disks under `/media`, per-disk access rules, MBR/GPT partition scanning, file system detection, and drivers for FAT12/16/32 with long names, exFAT, ext2/3/4, NTFS, ISO 9660 and APFS (`vfs/src/`; the kernel runs these in the ring-3 `fsd` service, one process per volume, and keeps only AuraFS) |
| `media/` | `aurora-media`: freestanding WAV, MP3, AVI/MJPEG, H.264/AVC and H.265/HEVC decoding, plus stereo conversion and presentation timing |
| `aush/` | Aura Shell: the call list, accounts (`/etc/aura/users`), the first-boot FHS seed, and the session that runs commands |
| `gfx/` | `no_std` renderer and window manager: SDF shapes, blur/glass, shadows, text, icons, windows (drag, edge resize, focus, minimise, maximise, close), Terminal, Files, Notes, Settings, Player, Find |
| `appkit/`, `userland/sdk/`, `textedit/`, `pictures/`, `pdf/` | The application SDK: controls, input, lifecycle and file dialog (host-tested), and the system side (the app runner, files, clipboard, notifications); see `docs/SDK.md`. The Text Editor (`docs/TEXT-EDITOR.md`) and Pictures (`docs/PICTURES.md`) are built with it; `pictures/` reads PNG, JPEG and BMP in little memory |
| `udsp/` | Universal Directory Search Protocol: per-user index; authorisation happens before matching |
| `tools/preview/` | Runs the real desktop + shell + AuraFS on the host (RAM disk) and writes `target/preview/*.ppm`; `signs` as its argument writes a sheet of all icons |
| `crypto/` | `aurora-crypto`: CSPRNG, AEAD, Argon2id/HKDF, sealed boxes, program signatures (thin wrappers over the crates above) |
| `tools/aurafs-tool/` | `aurafs` host CLI: `mkfs`, `ls`, `cat`, `get`, `raw` (stored bytes, ciphertext for encrypted files), `tree`, `df` on disk images |
| `tools/sign/` | `aurora-sign` signs the user programs with the build key; `aurora-revoke` makes revocation lists, `aurora-delta` package deltas, `aurora-dev` developer keys, certificates and signed packages, `aurora-update` signs and checks EFI update manifests |
| `abi/` | Shared between the kernel and its tools: the system-call table (`syscall.rs`), console ABI, ELF loader and the `mediad` interface |
| `apppkg/` | App packages: manifests, permissions, signatures, developer certificates, deltas and revocation lists |
| `tpm2/` | `aurora-tpm2`: TPM 2.0 commands and replies for measured boot and attestation |
| `boot-selector/` | The A/B boot selector (Secure Boot, TPM NV rollback counter); see `docs/BOOT-RECOVERY.md` |
| `tools/abidoc/` | Generates `docs/SYSCALLS.md` from the system-call table |
| `fuzz/` | libFuzzer targets for the parsers, file systems, media, packages, TPM replies, ELF loader and shell (see `docs/SECURITY-REVIEW.md`) |
| `initd/` | Unified init and service manager core (`no_std`): units, dependency graph, restart policy, endpoints, and the AuroraOS adapter. The program is `userland/src/bin/initd.rs`, the demo units are in `userland/units/`. See `docs/SERVICES.md` |
| `docs/` | `KERNEL.md` and `SYSCALLS.md` (kernel interface), `SECURITY-BASELINE.md` and `SECURITY-REVIEW.md`, `GAPS.md` (what is missing), `APP-PACKAGES.md`, `SERVICES.md`, `AURAFS.md` (on-disk format), `DRIVERS.md`, `USERSPACE-MIGRATION.md` (moving code out of ring 0), `BOOT-RECOVERY.md`, `ENROLLMENT.md`, `PLAYER.md`, `TASK-MANAGER.md`, `DESIGN.md`, `RELEASE-1.0.md`, `screenshots/` (real QEMU captures) |

## Setup
    curl -sSf https://sh.rustup.rs | sh -s -- -y
    rustup toolchain install nightly --component rust-src
    rustup target add --toolchain nightly x86_64-unknown-uefi x86_64-unknown-none
    sudo apt-get install qemu-system-x86 ovmf
    # the suites expect QEMU 11.2.0 (Ubuntu 24.04's 8.2 cannot resume from S3); builds into /opt/qemu-11.2.0:
    sudo apt-get install ninja-build libglib2.0-dev libpixman-1-dev libslirp-dev libfdt-dev flex bison python3-venv
    sudo bash scripts/build-qemu.sh && sudo ln -sf /opt/qemu-11.2.0/bin/qemu-system-x86_64 /usr/local/bin/
    # for scripts/qemu-test.py (host-side checks of the disks, media and TPM):
    sudo apt-get install dosfstools mtools fdisk e2fsprogs ntfs-3g exfatprogs xorriso \
        ffmpeg imagemagick tesseract-ocr swtpm swtpm-tools tpm2-tools

## Run
    cargo test -p aurafs -p aush -p udsp       # file system, shell and isolation tests
    cargo run --release -p aurora-preview      # host render
    bash scripts/build-media.sh                # build signed userland, UEFI kernel and installer
    ./scripts/run.sh                           # boot in a QEMU window
    ONLY=accounts ./scripts/qemu-test.sh        # verify setup, code reset and reboot (needs ImageMagick and Tesseract)
    ONLY=player ./scripts/qemu-test.sh          # verify video, audio and still pictures
    ONLY=security-smoke ./scripts/qemu-test.sh  # normal boot, no entropy, and on-wire MAC rotation
    ./scripts/qemu-test.sh                     # headless ten-boot test with mouse + keyboard + screenshots
    BOOT=media VGA=virtio ./scripts/run.sh     # boot the installation media on a virtio GPU
    cargo run -p aurafs-tool -- ls target/aurora-disk.img /home

`run.sh` builds and signs the user programs, then creates `target/aurora-disk.img`
(48 MiB SATA root), `target/nvme.img` (64 MiB) and `target/usb-stick.img`
(16 MiB FAT) once, and rebuilds the installation media
`target/aurora-install.img` every time. QEMU forwards host loopback port 8081 to guest port 80, so after
signing in as `admin` and running `net serve`, `curl http://127.0.0.1:8081/welcome.txt`
on the host reads the guest's Public folder. Set `NETDUMP=file.pcap` to
capture the guest's network traffic.

On first boot the kernel formats the root image as AuraFS and seeds the tree;
later boots mount it, so files you write in Terminal survive restarts. Delete
the image to start fresh. Screenshots from the test are in `docs/screenshots/`
(qemu-01 to qemu-39; 19 to 21 show the security checks, 34 and 35 the Player, 36 to 39 the user-mode virtio-gpu driver).

Fresh normal installs have no default password or administrator session.
The media builder prints paths to private `*.setup-code.*` and
`*.recovery-code.*` files. Store them separately, off the boot media.
At First-Boot Setup, enter the 32-character setup
code, choose and confirm a unique administrator password of 15 to 64
printable characters, then sign in as `admin` with that password. The code
cannot be reused on the enrolled disk. If lost before enrollment, select
**Reset Setup Code** and use the separate recovery code. For multiple
installations, build separate media and codes for each.

Existing private administrator passwords continue to work; the old public
password does not. See [First-boot administrator enrollment](docs/ENROLLMENT.md)
for the upgrade procedure and what to do if setup cannot continue.
After sign-in, `enrol <name> <password>` adds standard users with private
homes. The Terminal shows PINs and passwords as dots while they are typed, and
its history and the diagnostic serial trace leave them out. Never enter real credentials or attach
real volumes when running serial-traced diagnostic media.

## Using the desktop
- Mouse (PS/2 or USB): click to focus, drag a window by its header, drag its
  left, right or bottom edge or a bottom corner to resize, use the three controls
  (minimise, maximise, close), click shelf icons to launch, click Files tiles
  to select and click again to open.
- Super+Space (or Ctrl+Space), or the Find pill in the bar, opens Find. Type to
  search, arrows to select, Enter to open, Esc to close.
- The menus in the bar (File, Edit, View, Go, Window, Help) belong to the window
  in front. Click one, or press Super+F10 and use the arrow keys, a first letter,
  Enter and Esc. Help > Keyboard Shortcuts lists the keys, and there you can
  choose others, or give an app a key.
- The speaker in the bar opens the volume: a slider and a mute button. The wheel
  over it works too, and so do the keyboard's keys for louder, quieter, mute and
  play, also on the sign-in screen. Each person's volume is kept.
- The right mouse button, or the Menu key or Shift+F10, opens a menu for what is
  there: files and folders, an open folder, the Terminal, Notes, a title bar, the
  desktop. Dragging from an empty place in Files draws a box that chooses what it
  touches; Ctrl keeps what was chosen before.
- Selected text is dragged to another place, into another program or onto the
  Terminal's line, and a file from Files onto a program or the Terminal. Esc
  gives a drag up.
- Print (or Super+Shift+3) takes a picture of the screen, Alt+Print
  (Super+Shift+5) of the window and Shift+Print (Super+Shift+4) of an area you
  choose. They go to Pictures in your home. No program can take one.
- There are four desktops. Super+Ctrl+Left and Super+Ctrl+Right go from one to
  the next, with Shift the window goes along, and Super+1 to Super+4 go straight
  there. So do the boxes on the bar, and the Window menu
  ([how both work](docs/GRAPHICS.md#screenshots)).
- Super+F6 focuses the shelf. Use Left/Right or Tab/Shift+Tab to move,
  Home/End to jump, Enter/Space to open, and Esc to return to the desktop.
  Shift+F10 or a right click opens an item's menu: its windows, Keep on the
  Shelf, and where it stands. Dragging an icon does that too, and a file let
  go on an icon is opened with it ([more](docs/GRAPHICS.md#the-shelf)).
  A high-contrast outline and label identify the focused item.
- Alt+Tab and Alt+Shift+Tab cycle through visible windows in a fixed order.
  Super+Up maximizes or restores the focused window, and Alt+F4 closes it.
  Use the shelf or Task Manager to restore minimized windows.
- Super+= magnifies the screen (2x, 3x, 4x), Super+- steps back and Super+0
  turns the magnifier off. The view follows the pointer and keeps the point
  under it in place, so clicks land where they would unmagnified; after a key
  press it goes to what has the keyboard, in text to the caret. The choice is
  kept for each person. It works on the lock screen too ([screenshot](docs/screenshots/qemu-magnifier.png)).
- In the other windows Tab and Shift+Tab go through the controls, with an outline
  around the one that has the keyboard, and Enter or Space presses it. Ctrl+Tab
  goes to the window's next tab. Super+N opens the notifications.
- Terminal: Tab completes call names, Up/Down recalls history, PageUp/PageDown
  scrolls.
- The mouse wheel scrolls what is under the pointer, in front or not. Files,
  Notes and the Terminal have a scroll bar when there is more than fits.

For native console programs, see the [versioned console ABI](docs/NATIVE-CONSOLE-ABI.md). Apps are self-contained `.app` bundles installed with the Software app or `pkg`, with per-app, per-user permissions managed in Settings and asked for in a dialog; see [App bundles and packages](docs/APP-PACKAGES.md).

## Sign-in and appearance
- The desktop starts on the sign-in screen. Pick an account with the mouse or
  Left/Right, type the PIN, press Enter (or the arrow). Signing in switches the
  session and the user-mode shell to that account (shell starts in its home)
  and unlocks its encrypted files. A wrong PIN shows an error and counts
  toward the 0.8 lockout.
- Ctrl+E (or Edit in the title bar) opens the document in Notes in the [Text Editor](docs/TEXT-EDITOR.md), which can
  also be started from Files, Find, or with `run edit <file>`.
- A PDF document opens in [PDF Viewer](docs/PDF.md): pages, sizes, finding and copying text, links, contents.
- A PNG, JPEG or BMP file opens in [Pictures](docs/PICTURES.md): Left and Right go through the folder, + and - make it larger
  and smaller, R and L turn it. Use as Wallpaper in its menu in Files puts it
  [behind the windows](docs/PICTURES.md#a-picture-as-the-wallpaper).
- View > Everything as Cards in Files, or the third button in its title bar, shows small pictures of the pictures in a folder.
- Space in Files shows a quick look at what is chosen: a picture, how a text begins, or what it is. The arrow keys go on to the
  next one, Space or Esc takes it away, Enter opens the file.
- Files makes folders (Ctrl+N), gives other names (F2), copies and moves (Ctrl+C, Ctrl+X and Ctrl+V, or dragging onto a
  folder or a place at the side). Delete puts things into the Trash, from where File > Put Back returns them;
  Shift+Delete deletes for good, after a question. Shift or Ctrl with a click, Shift with the arrows and Ctrl+A choose
  several. A long copy shows how far it is and has a Stop button. A press on a heading (Name, Changed, Kind, Size) sorts;
  the two buttons in the title bar show folders as cards or in one list with the files.
- Ctrl+P (or Print in the title bar) prints the file chosen in Files or open in
  Notes: pick a printer with Up and Down, then Enter. Tab goes on to the copies, paper, sides, colour and pages,
  as far as the printer has them. An administrator finds and adds printers in Settings > Printers; one on USB is there as soon as it is plugged in.
- Super+L, clicking your avatar in the bar, `away` (alias `xlock`), waking from
  sleep, and 5 minutes without input all return to the sign-in screen.
- Fast user switching: signing in as someone else on the sign-in screen keeps
  the previous person's session running in the background (their shell,
  programs, windows and Terminal, and their file key in memory), and gives the
  new person a desktop of their own. Signing back in returns to the session as
  it was left; output of background programs lands in their own Terminal.
  Prompts for permission or admin rights reach only the person they belong to.
  `sessions` lists who is signed in; the admin ends a background session with
  `sessions end <user>`. Up to 4 sessions, while 40 MiB of kernel heap stay
  free (a desktop takes 10-15 MiB); otherwise the old session is signed out
  of the screen as before. Returning to a session that is already in the
  background always works. `become` still switches inside one session.
- Sleep, Restart and Shut Down are available on the sign-in screen without
  signing in, as on most desktops (anyone at the machine can pull the plug).
- `theme dark` / `theme light` (alias `appearance`) switch Files, Notes and
  Settings between the two palettes.
- Notifications appear as toasts under the bar on the right for 6 s (sign-in,
  blocked untrusted programs); click to dismiss.

## Aura Shell call list
Every system command has a fixed call number. You can type the name, the
classic alias, or the number itself (`0x44` is the same as `disk`). Names are
held in a sorted table and resolved by binary search; dispatch is a single
`match` on the number (a jump table). `calls <name>` explains one call.

| No. | Call | Alias | Arguments | What it does |
|---|---|---|---|---|
| `0x00` | `calls` | `help` | `[command]` | list every call, or explain one |
| `0x10` | `look` | `ls` | `[folder]` | list a folder (only what you may see) |
| `0x11` | `go` | `cd` | `[folder]` | change the current folder |
| `0x12` | `here` | `pwd` | - | print the current folder |
| `0x13` | `read` | `cat` | `<file>` | print a file |
| `0x14` | `new` | `touch` | `<file>` | create an empty file |
| `0x15` | `nest` | `mkdir` | `<folder>` | create a folder |
| `0x16` | `put` | - | `<file> <text>` | write text to a file (replaces it) |
| `0x17` | `add` | - | `<file> <text>` | append a line of text to a file |
| `0x18` | `drop` | `rm` | `<path> [all]` | delete a file or an empty folder, or all in it |
| `0x19` | `move` | `mv` | `<from> <to>` | move or rename |
| `0x1A` | `dup` | `cp` | `<from> <to>` | duplicate a file |
| `0x1B` | `info` | `stat` | `<path>` | sphere, owner, size, extents, times |
| `0x1C` | `tree` | - | `[folder]` | folder tree |
| `0x1D` | `share` | - | `<path>` | make public (everyone may read) |
| `0x1E` | `seal` | - | `<path>` | make private (owner only) |
| `0x1F` | `volumes` | `mount` | - | every mounted file system: AuraFS and the disks under /media, with size, free space and who may use them |
| `0x20` | `seek` | `find` | `<query>` | universal search: your files + public |
| `0x21` | `index` | `updatedb` | - | rebuild the universal search index |
| `0x30` | `me` | `whoami` | - | who you are signed in as |
| `0x31` | `people` | `users` | - | list accounts |
| `0x32` | `become` | `su` | `<user> <pin>` | switch to another account |
| `0x33` | `enrol` | `useradd` | `<user> <pin>` | create a new account (admin only) |
| `0x34` | `repin` | `passwd` | `<old pin> <new pin>` | change your PIN (Argon2id; the file key is re-wrapped, files are not re-encrypted) |
| `0x35` | `unlock` | `login` | `<pin>` | unlock your encrypted files |
| `0x36` | `lock` | - | - | erase all file keys from memory |
| `0x37` | `vault` | `fscrypt` | - | encryption status: cipher, KDF, counts, escrow key |
| `0x38` | `away` | `xlock` | - | lock the screen (sign in to return) |
| `0x40` | `sys` | `uname` | - | kernel, CPU, display and disk |
| `0x41` | `mem` | `free` | - | memory in use and available |
| `0x42` | `up` | `uptime` | - | time since boot |
| `0x43` | `time` | `date` | - | local date and time |
| `0x44` | `disk` | `df` | `[scrub \| trim \| upgrade]` | usage of AuraFS and of every disk under /media you may use; `upgrade` gives a disk from before the newest format, with checksums in files (admin) |
| `0x45` | `log` | `dmesg` | - | kernel boot log |
| `0x46` | `sync` | - | - | flush every volume to disk |
| `0x47` | `restart` | `reboot` | - | sync disks and reboot |
| `0x48` | `wipe` | `clear` | - | clear the terminal |
| `0x49` | `say` | `echo` | `<text>` | print text |
| `0x50` | `open` | `xdg-open` | `<app\|path>` | open an app, folder or document |
| `0x51` | `shut` | `xkill` | `<app>` | close an app window |
| `0x52` | `wins` | `wmctrl` | `[reopen on\|off]` | list open windows; open them again at sign-in |
| `0x53` | `theme [light\|dark]` | `appearance` | - | switch the light or dark appearance |
| `0x60` | `run` | `exec` | `<program>` | start a user-mode program from /bin |
| `0x61` | `tasks` | `ps` | - | running processes |
| `0x62` | `end` | `kill` | `<pid>` | stop a process you own |
| `0x63` | `progs` | - | - | programs installed in /bin |
| `0x64` | `trust` | `codesign` | `[program]` | check Ed25519 signatures of programs |
| `0x70` | `devices` | `lspci` | - | PCI devices and their drivers |
| `0x71` | `drives` | `lsblk` | - | every disk: SATA, NVMe, IDE, USB |
| `0x72` | `usb` | `lsusb` | - | USB controllers and attached devices |
| `0x73` | `net` | `ip` | `[ping\|dns\|udp\|get\|serve ...]` | interface and DHCP lease; `net ping <ip>`, `net dns <name>`, `net udp <ip> <port> <text>`, `net get <ip> <port> <path>`; `net serve [port\|stop]` serves `/public` read-only over HTTP (admin only) |
| `0x74` | `power` | `poweroff` | `[off\|sleep [s]\|schedule\|status\|wakes]` | `power` / `power off`: sync and power off (S5, admin only). `power sleep 30`: suspend to RAM (S3) and wake on the RTC alarm 30 s later (any user). `power schedule sleep 23:00 wake 07:00`: daily schedule in `/etc/aura/power` (admin only; `power schedule off` removes it). `power status`: S3 support and sleep history |
| `0x75` | `cpu` | `lscpu` | - | processor model, features and cores |
| `0x76` | `check` | `fsck` | `[repair \| files [folder] \| salvage <file>]` | verify the volume and its journal, and every disk under /media you may use; `repair` fixes what it can (admin); `files` reads all files and names damaged ones; `salvage` makes one readable again |
| `0x77` | `eject` | `umount` | `<volume>` | sync and detach a disk under /media |
| `0x78` | `grant` | - | `<volume> everyone\|admin\|<user>` | admin only: who may use a disk under /media (remembered per disk) |
| `0x79` | `drivers` | `lsmod` | - | user-mode drivers: device, pid, state, restarts, and where they were installed from |
| `0x80` | `pack` | `gzip` | `<file>` | gzip-compress a file to `<file>.gz` |
| `0x81` | `unpack` | `gunzip` | `<file.gz> [to]` | expand a gzip file (CRC-32 and size checked) |
| `0x82` | `sum` | `sha256sum` | `<file>` | SHA-256 digest of a file |
| `0x83` | `random` | `urandom` | `[bytes]` | random bytes from the kernel CSPRNG |

## Processes
- The kernel builds its own page tables (identity map, 2 MiB pages; device
  memory uncached). Each program gets a private address space in its own PML4
  slot at `0x4000_0000_0000`, so one program cannot see another's memory.
- `run <program>` loads a static ELF from `/bin` (read with your own
  permissions), maps it with a 64 KiB stack and starts it in ring 3. The timer
  preempts every 10 ms (round robin, per-CPU local APIC timer, which an idle CPU
  turns off) and switches CR3
  and the TSS stack. `tasks` shows which CPU each program is on.
- A fault in a program (page fault, protection fault, invalid opcode, divide)
  ends only that program; the kernel reports it and carries on.
- `end <pid>` works for the owner or the administrator only.
- The kernel starts `initd`, the service manager, at boot as pid 1 under the
  system account. It starts the units built into it in dependency order,
  restarts them by policy and logs every state change to the kernel log;
  `services` shows it. See [docs/SERVICES.md](docs/SERVICES.md).
- System calls use `int 0x80` and reuse the call-list numbers:

| No. | Syscall | Arguments |
|---|---|---|
| `0x49` | say | pointer, length: print a line |
| `0x42` | up | returns milliseconds since boot |
| `0x62` | end | exit code |
| `0x64` | pid | returns the caller's pid |
| `0x65` | yield | give up the rest of the time slice |
| `0x66` | sleep | milliseconds |
| `0x67` | read | buffer, capacity: wait for a console line |
| `0x68` | call | request, reply: run one Aura call (the shell uses this) |
| `0x69` | cpu | returns the CPU the caller runs on |
| `0x80`-`0x85`, `0x88`, `0x89` | dev, cfg, map, dma, phys, screen, nic, blk | user-mode drivers only; see [docs/DRIVERS.md](docs/DRIVERS.md) |

## Hardware support
Drivers are bound by PCI class at boot. "Verified" means exercised by
`qemu-test.sh` on QEMU's q35 machine; none of this has been run on a physical PC yet.

| Area | Hardware | Status |
|---|---|---|
| Firmware | UEFI boot, GOP framebuffer, ACPI (RSDP, XSDT, MADT, FADT, FACS), ACPI reset and S5 power off | verified (tables parsed; `power` ends the QEMU process via S5; reboot uses the ACPI reset register, untested) |
| Sleep | ACPI S3 suspend to RAM: FACS waking vector, RTC alarm wake (PM1 RTC_EN), then CPU tables, PIC, local APIC, PCI config, display mode, SATA/NVMe, all USB controllers, e1000 (new DHCP lease) and the APs are brought back | verified (QEMU reports the VM as suspended; it wakes on the RTC alarm; files, the user-mode shell on cpu1, DNS and the desktop work after wake; a daily schedule fired and woke 60 s later) |
| Bus | PCI configuration space, BARs, bus mastering | verified |
| SATA | AHCI with DMA, multiple ports, driver in ring 3 | verified (root disk on `sata2`) |
| NVMe | NVMe 1.x admin + I/O queues, namespace 1, multi-block reads, driver in ring 3 | verified (identify, queues, block 0 probe, hot plug) |
| IDE | ATA PIO | fallback for legacy machines |
| USB | xHCI (USB 2 and 3 ports), EHCI (USB 2 high speed), UHCI (USB 1.1), enumeration, descriptors; all three drivers in ring 3 | verified (all three controllers in one machine) |
| USB hubs | hub class: power, reset and enumerate downstream ports, nested hubs; xHCI route strings | verified (hubs on xHCI and UHCI with storage behind them; a keyboard behind a UHCI hub drives the desktop) |
| USB input | boot keyboards; mice with a wheel, and tablets, read by their report descriptor; receivers that are a keyboard and a mouse in one device | verified on xHCI, EHCI (mouse) and UHCI (keyboard behind a hub, tablet); the test drives the desktop through them |
| USB storage | Mass storage, bulk-only, SCSI INQUIRY / READ CAPACITY / READ(10) / WRITE(10), unit-attention retry, reset recovery when a stick fails or answers wrongly | verified on all three controllers: files copied over sticks that make every third command fail, compared byte by byte and checked by `fsck.fat` (`usb` suite) |
| USB hot plug | xHCI, EHCI and UHCI, on root ports and behind hubs: a stick plugged in is enumerated and mounted, a stick pulled out is unmounted | verified (QEMU `device_add` / `device_del`, `usb` suite) |
| Network | Intel e1000 (82540EM) driver running in ring 3, with smoltcp 0.12 on top in the ring-3 `netd` service: DHCP, ARP, ICMP echo, UDP, DNS (A records), TCP client (HTTP GET) and a TCP server (HTTP/1.0, 6 connections, `/public` only) | verified (`net ping`, `net dns example.com`, `net udp` to a host echo server, `net get` from a host web server; the host fetched files, a folder listing and 4 parallel requests from `net serve`, and `..` escapes were refused with 403) |
| PS/2 | keyboard (scancode set 1) and mouse, with a wheel if it has one, on the i8042; the driver runs in ring 3, granted ports 0x60 and 0x64 and woken by IRQ 1 and 12 | verified in QEMU |
| Audio | Intel HD Audio: CORB/RIRB codec verbs, codec walk (output pin, DAC, optional mixer, amps, EAPD), volume and mute in the codec's amplifier, 48 kHz 16-bit stereo output stream with a 512 KiB cyclic DMA ring, the stream position (DMA position buffer) as the playback clock; the driver runs in ring 3 | verified in QEMU (`intel-hda` + `hda-duplex`): the card's output, recorded by QEMU's wav backend, matches the decoded track at 124 dB SNR; the `volume` suite checks how loud each setting is in such a recording |
| Graphics | any GPU through the UEFI framebuffer; virtio GPU (virtio 1.0, 2D scanout) through the user-mode `virtio-gpu` driver when the firmware gives no framebuffer | framebuffer verified; virtio-gpu verified in QEMU (`-vga none -device virtio-gpu-pci`), including restart and sleep/wake; no native Intel/AMD/NVIDIA driver |
| CPU | CPUID, ACPI MADT, local APIC timer, AP start-up (INIT/SIPI) | verified with 2 CPUs: cpu0 runs the kernel and desktop, user programs run on cpu1+ |

Not supported yet: OHCI USB controllers, EHCI split transactions (low/full
speed devices behind a USB 2 hub on EHCI; QEMU and most PCs route those to a
UHCI/xHCI companion instead), USB isochronous transfers, hibernation (S4),
Wi-Fi radios (a WPA2 station runs in netd, tested over a simulated radio) or mobile broadband connectivity, audio input, native GPU drivers (beyond 2D virtio-gpu), and
interrupt-driven I/O (drivers are polled).

PCI Wi-Fi candidates and USB CDC MBIM interfaces can be inventoried without
attaching radio drivers. See [Wireless bring-up](docs/WIRELESS.md).

## File system layer (1.0 preview)
Files, Find and the shell see one tree. AuraFS is the root `/`. Every other
disk is scanned at boot (MBR or GPT, or a file system on the whole disk), each
partition's file system is identified, and readable ones are mounted under
`/media/<label>` (for example `/media/aurora-data`). The Files sidebar lists
them under DEVICES and the breadcrumb starts at the disk's label.

| File system | Detect | Read | Write |
|---|---|---|---|
| AuraFS | yes | yes | yes (root `/`) |
| FAT12 / FAT16 / FAT32 with long names (VFAT) | yes | yes | yes: create, replace, append, folders, rename and move, delete |
| exFAT | yes | yes | yes: create, replace, append, folders, rename and move, delete (checksums and name hashes kept) |
| ext4 | yes | yes: extents, block maps, htree folders, symlinks, inline data | yes, on ext4 with extents: create, replace, append, folders, rename and move, delete; every `metadata_csum` checksum kept, every change through the volume's journal |
| ext2 / ext3 | yes | yes, also with a journal that was not finished | no (mounted read-only) |
| NTFS | yes | yes: resident and non-resident data, sparse runs, attribute lists, $I30 indexes | no (read-only); compressed and encrypted files are refused |
| ISO 9660 with Joliet and Rock Ridge | yes | yes | no (the format is read-only) |
| APFS | yes | yes: checkpoints, object maps, B-trees, extents, every volume in the container | no (read-only); FileVault volumes and macOS-compressed files are skipped |
| XFS, Btrfs, HFS+ | yes | not yet | not yet |

Access works the same way as the rest of the system:
- A newly found disk is admin-only. Other users cannot list it, open it or
  find its files (it does not appear in `/media` for them).
- The admin shares it with `grant <disk> everyone` or with one user
  (`grant <disk> alice`). The rule is saved in `/etc/aura/volumes` by the
  disk's file system and serial number, so it applies the next time the disk
  is found. Shared disks show as Public in Files.
- FAT has no owners or permissions, so a disk is shared or private as a whole.
  `share`/`seal` on single files under `/media` are refused.
- The boot partition (an EFI system partition, or any FAT volume with
  `/EFI/BOOT`) is mounted read-only.
- Changes are written through to the disk at once (FAT copies and FSInfo
  included), so a disk can be removed after any command; `eject` also syncs.
- Copying between AuraFS and a FAT disk works in both directions (a Private
  AuraFS file is decrypted by its owner on the way out, and files that arrive
  in a home folder become the user's). `move` also takes whole folders across
  disks: the whole tree is copied, then removed from the source.
- USB sticks are mounted like any other disk. On xHCI root ports they can be
  plugged in and pulled out while the system runs: a new stick is mounted
  at once, and a removed one disappears from `/media`, Files and Find.

How it was checked:
- `cargo test -p aurora-vfs` (10 tests): images are made by `mkfs.fat`
  (FAT12, FAT16, FAT32) and filled by mtools, then changed by AuroraOS's
  driver (long and Unicode names, multi-cluster files, appends, folders that
  outgrow one cluster, renames across folders, deletes), and then checked by
  `fsck.fat -n` and read back with `mtype`/`mdir`/`mcopy`. MBR and GPT disks
  made by `sfdisk` are scanned, and the per-disk access rules are tested.
- Boot 7 of `qemu-test.py`: the NVMe drive is a GPT disk with a FAT32
  partition made by `mkfs.fat` and filled by mtools on the host. AuroraOS
  mounts it at `/media/aurora-data` (admin-only); alice cannot see it until
  the admin runs `grant aurora-data everyone`; then she reads, writes,
  appends, copies, moves, makes and removes on it, Find and `seek` find its
  files, and `check` is clean. Afterwards, on the host, `fsck.fat -n` passes
  and `mtype`/`mdir` show the edits.

Real QEMU captures from boot 7:
[Files on the FAT32 disk](docs/screenshots/qemu-30-files-disks.png),
[Find hitting a file on it](docs/screenshots/qemu-31-find-disk.png),
[`check` and `disk` covering both volumes](docs/screenshots/qemu-29-volumes.png).

More checks, added with the readers and writers above:
- `cargo test -p aurora-vfs` (58 tests): ext4 images made by `mkfs.ext4`
  (default and 1 KiB blocks without checksums) are edited by AuroraOS and
  then pass `e2fsck -fn`, with `debugfs` reading the changes; exFAT images
  made by `mkfs.exfat` pass `fsck.exfat` after edits; NTFS images made by
  `mkntfs`/`ntfscp`, ISO images made by `xorriso`, and APFS containers made
  by `mkapfs` are read; and images made on other systems (the dfVFS test set:
  APFS from macOS, ext4, NTFS, ISO 9660) are read file for file. Changes on
  FAT, exFAT and ext4 are cut off after every single write, as a power cut
  would: each file is then the old one or the new one. exFAT and ext4
  volumes are damaged in chosen and random ways and repaired; `fsck.exfat`
  and `e2fsck` find nothing afterwards. AuraFS volumes too: no account reads
  more after it than before.
- Boot 8 of `qemu-test.py`: ext4 (SATA), NTFS (SATA) and exFAT (USB stick)
  volumes made on the host are mounted; ext4 and exFAT are written, a folder
  moves from ext4 to the stick, then a USB stick holding an ISO 9660 image is
  hot-plugged, read and pulled out. On the host afterwards, `e2fsck -fn` and
  `fsck.exfat -n` pass, and `debugfs` and `dump.exfat` show the edits.

Real QEMU captures from boot 8:
[`disk` with every volume](docs/screenshots/qemu-32-disks-terminal.png),
[Files on `/media`](docs/screenshots/qemu-33-files-media.png).

Still not done: XFS, Btrfs and HFS+ contents, and writing NTFS or APFS.

## Audio and video
Media files are decoded in `mediad`, a sandboxed program that can reach neither files
nor the network; the kernel keeps the clock. Open a supported file in Files or run
`open <file>` in the shell. Playback and still images available in this
build are listed in the [Player tutorial](docs/PLAYER.md), along with the host
import helper for formats the Player cannot yet decode.

| Part | What it does |
|---|---|
| HD Audio driver (`userland/src/bin/hda.rs`, ring 3) | Ours. Resets the controller, talks to the codec over CORB/RIRB, picks an output pin (speaker, then headphones, then line out) and its DAC, powers and unmutes the path, and runs one 48 kHz 16-bit stereo output stream from a 512 KiB cyclic DMA ring. The controller writes the stream position into the shared mailbox (its DMA position buffer); that is the playback clock. |
| Sound daemon (`userland/src/bin/soundd.rs`, `mixer/`, ring 3) | Ours. Mixes what programs play into the card's ring, which the driver shares with it; other sounds are quieter while the screen reader speaks. No sound goes through the kernel. |
| `aurora-media` crate | WAV (8/16/24/32-bit PCM, 32-bit float, WAVE_FORMAT_EXTENSIBLE), MP3 (MPEG-1/2 layer III through `nanomp3`, a Rust port of minimp3), AVI (RIFF and OpenDML) with Motion JPEG video through `zune-jpeg` (missing Huffman tables are filled in, as MJPEG cameras expect) and PCM or MP3 sound; any rate and channel count is converted to 48 kHz stereo. `no_std`, so `mediad` uses it as is. |
| Native AVC / HEVC | Rust software decoding of progressive 4:2:0 AVC and HEVC from regular MP4 or Annex B, including HEVC Main 10. MP4 composition timestamps control presentation. SSE2 accelerates conversion to display RGB on x86-64, not compressed video decoding. Pictures of up to 1280 × 736 coded pixels; films in MP4 may be as long as they like, as files are read in parts while they play. |
| MP4 sound | Native AAC-LC at 44.1 or 48 kHz, mono or stereo, decoded on demand using the [freestanding `rusty_aac` port](media/vendor/rusty_aac/README.md). The Player applies common AAC priming and leading-silence edits and sends 48 kHz stereo to HD Audio. |
| A/V sync (`media/src/sync.rs`, `kernel/src/player.rs`) | Sound is the master clock. `mediad` reads how many sample frames were heard, and shows the newest picture whose time has come; pictures that are late are skipped, never sound. Without a sound card, the 100 Hz system timer is the clock. |
| Player app | Our design: a dark stage that fits the picture, a sign and a level meter for sound-only files, seek bar (click, drag), ten seconds back and on (buttons, Left and Right), play/pause (Space), the format, the output device, and how many pictures were skipped, if any. Only the picture and controls are redrawn while it plays. |

How it was checked:
- `cargo test -p aurora-media`: every WAV format against ffmpeg's
  conversion (SNR over 80 dB for 16/24/32-bit, over 35 dB for 8-bit), the
  resampler against ffmpeg's (over 30 dB), MP3 against ffmpeg's decoder at
  three rate and channel combinations (over 40 dB), AVI pictures against
  ffmpeg's decode (about 57 dB PSNR) with PCM and MP3 sound, and the sync logic.
- Native video tests compare AVC and HEVC RGB frames to FFmpeg references
  in display order, including B-frames, 10-bit HEVC, and variable-frame-rate
  AVC MP4. The QEMU Player smoke test also opens these codec families from
  FAT32 media and checks presentation through the last frame. Host tests
  compare the AAC PCM with FFmpeg, and the QEMU test checks the actual HDA
  recording for both AVC+AAC and HEVC+AAC, along with pause and replay.
- Boot 9 of `qemu-test.py`: a 4-second 25 fps MJPEG clip with a beep and a
  white flash at every second, and a 5-second MP3, both made by ffmpeg on a
  FAT32 disk. The kernel plays them through QEMU's HD Audio. QEMU records the
  card's output to a WAV file; on the host it matches the decoder's samples
  at 124 dB SNR, with every beep at the right time. The Player reports its
  largest picture-to-sound gap (under one frame, 40 ms, is required; runs give
  34 to 40 ms) and how many pictures it skipped.

Real QEMU captures from boot 9:
[a video playing](docs/screenshots/qemu-34-player-video.png),
[an MP3 playing](docs/screenshots/qemu-35-player-audio.png).

Limits, plainly:
- Under QEMU without KVM, about 70 to 75 of the clip's 100 pictures are shown
  (the rest are skipped to keep sync); each picture is decoded and scaled on
  the CPU in emulation. Sound is never skipped.
- Step-by-step use (making files with ffmpeg, putting them on a stick,
  controls, the sync badge): [docs/PLAYER.md](docs/PLAYER.md).
- No native VP9, AV1 or GPU video decoding. All
  decoders run in `mediad`, a process that can reach nothing but its own memory.
- QEMU's `hda-duplex` must run with `use-timer=off` for the recorded output
  to be sample-exact; with its default timer mode QEMU itself drops a block
  of 2048 frames to stay on its own clock (seen in testing and checked by
  the 124 dB result with the option off).
- 48 kHz 16-bit stereo; several programs can play at once (`soundd` mixes them), with
  one volume for everything that plays, no USB audio, and only the HD Audio controller
  family (most PCs since 2004) is supported.

## User-mode drivers

For USB4 and Thunderbolt controller detection, PCIe link inventory, and
physical GPU bring-up limits, see [Hardware bring-up](docs/HARDWARE-BRINGUP.md).

Display drivers ship on the installation media as signed ring-3 programs.
The store includes `virtio-gpu` and QEMU's emulated ATI Radeon `radeon-rv100`.

- `scripts/make-media.sh` builds `target/aurora-install.img`: a GPT disk with
  an EFI System Partition (`AURORA-BOOT`) holding `EFI/BOOT/BOOTX64.EFI`,
  signed `.adp` packages under `aurora/drivers`, and a SHA-256 media manifest.
- At boot the kernel verifies each package before staging it in the System
  sphere driver store. It selects from the store, preferring exact PCI
  subsystem matches over plain PCI IDs and display classes, then higher
  versions within the same rank.
- The selected driver runs as user `driver` with access to its own PCI
  function, up to 16 MiB of DMA memory, and the screen buffer.
- A driver that ends is restarted (three times at most); bus mastering is
  turned off before its memory is freed. `drivers` lists them.
- `virtio-gpu` creates a 2D resource backed by the screen buffer, sets it as
  scanout 0, and sends only the changed rectangles. It is used when the
  firmware has no framebuffer (OVMF on a virtio GPU is "Blt only").
- `radeon-rv100` provides 1280×800 2D scanout for QEMU's emulated RV100
  (`BOOT=media VGA=rv100 ./scripts/run.sh`). Its subsystem match excludes
  physical Radeon cards; this is not physical AMD GPU support.

Limits: the display, e1000 network, AHCI and NVMe storage, HD Audio, USB and
PS/2 drivers are in user mode (see
[docs/USERSPACE-MIGRATION.md](docs/USERSPACE-MIGRATION.md)); device interrupts
(MSI, MSI-X or INTx, programmed by the kernel) wake them, but AHCI and NVMe
still spin while a request is in flight; 2D only, no 3D/virgl, no hardware cursor; without a VT-d IOMMU the
device itself is not confined.
Details and the test: [docs/DRIVERS.md](docs/DRIVERS.md).

Physical GPU support is separate from virtio-gpu. The first native bring-up
target is Intel Haswell desktop `8086:0412`. Its signed, read-only display
probe ships on a separate RAM-only image; it does not replace firmware
scanout. See [Native GPU bring-up](docs/NATIVE-GPU.md) before testing a PC.
The [Intel AVC bring-up test](docs/INTEL-AVC.md) verifies H.264 hardware
decode on a Linux host with a supported Intel render node; it is not a
native Aurora decoder and does not change Player's CPU playback.
The [Aurora VCS broker](docs/INTEL-VCS.md) builds a fixed completion request
and a restricted DMA table image. GPU submission stays disabled until a
live VT-d context and engine ownership can be established and verified.

## Isolation model
- Every node has an owner and a sphere. Private nodes are readable only by
  their owner and the administrator; Public nodes by everyone; System nodes
  are readable by everyone but writable only by the administrator.
- Users can create files only in their own home or in Public folders.
- Listings and Find silently skip anything the caller cannot read, so other
  users' files are not even visible by name.
- Disks under `/media` are admin-only until the admin shares them with
  everyone or with one user (see the file system layer above).

## Honest status
- 0.9 sign-in screen, Super+L, account switching, lock-screen Sleep and Shut
  Down, toasts and both themes are exercised in QEMU by `qemu-test.py`; the
  5-minute idle lock is only covered by code review, not by an automated
  run. Restart from the sign-in screen is not automated either.
- The sign-in screen is a desktop lock, not a separate login process: the
  kernel, the shell process and other users' running programs keep running
  behind it. With fast user switching up to 4 sessions run at once while
  40 MiB of kernel heap stay free; a background session's file key stays in
  kernel memory until it is ended (`sessions end <user>`, admin only).
- Verified in QEMU (q35, OVMF, no KVM): everything in the hardware table marked
  verified; user programs in ring 3 with private address spaces; preemption
  between two compute-bound programs and a sleeping one; a crashing program
  ended by the kernel without affecting the desktop; `end` denied across users;
  AuraFS format, journal commits, `check` clean on both boots, data persisted
  across reboots; window drag, corner resize, focus, minimise, close; Find
  opening a document; admin-only power off; sleep and wake through ACPI S3
  (requested and scheduled), with the display, disk, USB, network and cpu1
  restored and checked after wake.
- `tasks` reports CPU load over the last second (it used to be a since-boot
  average, which is why an always-busy core showed 9%).
- S3 has only been tested on QEMU. Real boards need more after wake (chipset
  and GPU state that QEMU does not lose); the native display restore only
  knows the Bochs/QEMU VGA adapter.
- The Aura Shell runs in user mode as `/bin/aush` (ring 3, own address space,
  on cpu1). It parses commands itself and asks the kernel for the rest through
  system calls; the kernel restarts it if it dies. File isolation is enforced
  by AuraFS.
- TCP/IP is smoltcp's, not ours: retransmission, windows and timers are its
  well-tested implementation. The HTTP server on top is ours and deliberately
  small (GET/HEAD, HTTP/1.0, no keep-alive, no TLS on the server); it reads as an anonymous
  user, so AuraFS refuses anything Private even if a path check were wrong.
- Encryption at rest covers file contents only. Names, sizes, owners and the
  folder tree are not encrypted. Public and System files are never encrypted.
- A 4-digit PIN is only 10 000 possibilities. Argon2id makes each guess cost
  19 MiB and real time, and the lockout slows online guessing, but someone
  with the disk image can still try all 10 000 offline (hours, not years).
  Longer PINs (up to 64 characters) are accepted and strongly preferred. A TPM
  is used for measured boot and attestation, but keys are not sealed to it
  yet, so nothing binds them to the machine.
- Keys live in kernel memory while unlocked and are wiped on `lock`, but the
  kernel does not yet protect them from cold-boot or DMA attacks.
- Program signing uses one build key on the build machine. Programs, package
  versions and developers can be revoked with a signed list, and the A/B boot
  selector needs Secure Boot (tested with OVMF), but the build key itself
  cannot be rotated and there is no certificate expiry for developers.
- The kernel image is mapped W^X; only the two low pages for
  the AP and S3 trampolines are writable and executable.
- TLS 1.3 and 1.2 are available to programs (client side, certificate checks always on; see [ROADMAP-STATUS.md](docs/ROADMAP-STATUS.md#tls-for-programs)), but `net get` and the built-in HTTP server are still plain HTTP.
- The crypto crates are well-reviewed implementations, but this composition of
  them has not had an independent security review.
- Media decoding runs in a sandboxed ring-3 `mediad` process, and the
  display, Ethernet, storage (AHCI, NVMe), HD Audio, USB and PS/2 drivers run in ring 3. The
  file systems still run inside the kernel (ring 0): a bug in one of them can
  take the whole system down. Moving them into user-mode servers is future work.
- Linux's GPL drivers, Mesa and FFmpeg are not part of AuroraOS. They are
  written in C against Linux's (or a full libc's) internal interfaces and
  cannot be dropped into a `no_std` Rust kernel; the drivers here are our
  own, plus the small `no_std` Rust crates listed above.
- No physical hardware testing yet. "All hardware" is not realistic for any
  OS this young; the table above is the real list.
- Performance under QEMU without KVM: full frames take roughly 80-420 ms;
  pointer moves only redraw the cursor rectangle.

## Releases

- **Unreleased (1.0 preview, `main`):** kernel ABI 1.2 to 1.23, ring-3 drivers behind VT-d, `initd` as pid 1, program sockets with
  TLS 1.3 and IPv6, power-state machine, native app SDK and desktop fundamentals. See
  [What's new since 0.11.0](#whats-new-since-0110-unreleased) and [CHANGELOG.md](CHANGELOG.md).
- **0.11.0 "Prism" (latest tag):** kernel ABI 1.1 (see docs/KERNEL.md), a text-only terminal on production images, and a
  colour-rich desktop with three wallpapers, eight accents and per-app hues. Verified in QEMU only, not on physical hardware.

See [docs/GAPS.md](docs/GAPS.md) for what is still missing compared with mature operating systems.
