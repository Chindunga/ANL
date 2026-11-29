# AuroraOS 0.9.0 "Lumen"

A Rust operating system that boots on UEFI, takes over the machine and runs its
own desktop. It has its own microkernel-style core with paging, a preemptive
multi-CPU scheduler, ring-3 user programs and a user-mode shell, its own journaled file system (AuraFS), a
mouse-driven window manager, a shell built around a numbered call list (Aura
Shell), universal search (UDSP) that enforces user isolation, and drivers for
AHCI SATA, NVMe, USB (xHCI, EHCI and UHCI controllers, hubs) and Intel e1000
networking. It can sleep (ACPI S3, suspend to RAM) and wake on an RTC alarm,
on request or on a daily schedule.

The 1.0 file system layer has begun (in development on top of 0.9.0): one tree
for every disk. AuraFS stays the root `/`; other disks appear under
`/media/<label>`, and Files, Find and the shell use them the same way. FAT12,
FAT16 and FAT32 (with long names) can be read and written today; other file
systems are recognised but not yet readable. See
[File system layer (1.0 preview)](#file-system-layer-10-preview).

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

Verified on 2026-11-29 with rustc nightly 1.100, QEMU 10.2.1 and OVMF:
`./scripts/qemu-test.sh` passes (seven boots; the seventh, added with the 1.0
file system layer, mounts, shares and edits a FAT32 disk and checks it on the
host with `fsck.fat` and mtools; the first six, unchanged from 0.9.0, run on a q35 machine with SATA, NVMe,
xHCI/EHCI/UHCI USB with hubs, keyboard, mouse and sticks, e1000 and HD Audio
attached; the fourth boot sleeps and wakes twice; the fifth checks the
open-source components, including HTTP requests from the host; the sixth checks
encryption at rest, Argon2id unlock, admin escrow, PIN lockout, signed and
tampered programs, and NX/SMEP/SMAP), and
`cargo test` passes (57 tests, 10 of them for the file system layer,
including an Argon2id known-answer test against the argon2-cffi reference).

## Open-source components
Everything else (kernel, scheduler, drivers, AuraFS, window manager, shell,
UDSP) is written for AuroraOS. These crates are pulled in from crates.io, all
`no_std`, with default features off:

| Crate | Version | License | Used for |
|---|---|---|---|
| [uefi](https://crates.io/crates/uefi) | 0.35 | MIT OR Apache-2.0 | UEFI entry, GOP framebuffer, memory map, exiting boot services |
| [x86_64](https://crates.io/crates/x86_64) | 0.15 | MIT OR Apache-2.0 | page-table, GDT/IDT and port types |
| [pic8259](https://crates.io/crates/pic8259) | 0.11 | MIT OR Apache-2.0 | legacy interrupt controller |
| [spin](https://crates.io/crates/spin) | 0.9 | MIT | spin locks |
| [linked_list_allocator](https://crates.io/crates/linked_list_allocator) | 0.10 | MIT OR Apache-2.0 | kernel heap |
| [fontdue](https://crates.io/crates/fontdue) | 0.9 | MIT OR Apache-2.0 OR Zlib | font rasterising |
| [libm](https://crates.io/crates/libm) | 0.2 | MIT | float maths for the renderer |
| [smoltcp](https://crates.io/crates/smoltcp) | 0.12 | 0BSD | the whole TCP/IP stack: ARP, IPv4, ICMP, UDP, TCP, DHCP and DNS clients (replaces the 0.6 hand-written stack) |
| [argon2](https://crates.io/crates/argon2) (RustCrypto) | 0.5 | MIT OR Apache-2.0 | PIN hashing and key derivation (Argon2id v1.3, 19 MiB, 2 passes) |
| [chacha20poly1305](https://crates.io/crates/chacha20poly1305), [chacha20](https://crates.io/crates/chacha20) (RustCrypto) | 0.10 / 0.9 | Apache-2.0 OR MIT | XChaCha20-Poly1305 file and key encryption; ChaCha20 DRBG |
| [hkdf](https://crates.io/crates/hkdf), [sha2](https://crates.io/crates/sha2) (RustCrypto) | 0.12 / 0.10 | MIT OR Apache-2.0 | HKDF-SHA256 key separation; SHA-256 for `sum` and fingerprints |
| [x25519-dalek](https://crates.io/crates/x25519-dalek) | 2 | BSD-3-Clause | admin key escrow (X25519 sealed boxes) |
| [ed25519-dalek](https://crates.io/crates/ed25519-dalek) | 2 | BSD-3-Clause | program signatures |
| [zeroize](https://crates.io/crates/zeroize) | 1 | Apache-2.0 OR MIT | wiping key material |
| [hmac](https://crates.io/crates/hmac), [pbkdf2](https://crates.io/crates/pbkdf2) (RustCrypto) | 0.12 / 0.12 | MIT OR Apache-2.0 | reading PINs saved by 0.7 (PBKDF2), upgraded at first sign-in |
| [miniz_oxide](https://crates.io/crates/miniz_oxide) | 0.8 | MIT OR Zlib OR Apache-2.0 | DEFLATE for `pack` / `unpack` |
| [crc32fast](https://crates.io/crates/crc32fast) | 1 | MIT OR Apache-2.0 | gzip CRC-32 |

`scripts/run.sh` starts QEMU with `-cpu max` (override with `CPU=`), which
gives RDRAND, NX, SMEP, SMAP and UMIP under TCG. PINs saved by 0.6 (FNV-1a) or
0.7 (PBKDF2) are accepted once and upgraded to Argon2id with a new file key at
that sign-in.

## Security
| Area | What 0.8 does |
|---|---|
| Files at rest | Each account has a random 256-bit file key. Every Private file is stored as XChaCha20-Poly1305 ciphertext (random 192-bit nonce per write), authenticated together with its inode number and owner so blocks cannot be swapped between files. Sharing a file to Public decrypts it; making it private again re-encrypts it. |
| PINs | Argon2id v1.3 (19 MiB, 2 passes, 128-bit salt; about 1.4 s per sign-in under QEMU TCG, far less with KVM). HKDF-SHA256 splits the result into a PIN verifier and a key-encryption key that wraps the file key. 5 wrong PINs pause sign-in for 30 s. |
| Locking | The desktop opens as alice with her files locked. `unlock <pin>` loads her key; `lock` erases every key from memory. Locked files cannot be read or written by anyone, the kernel included. |
| Admin access | Each user's file key is also sealed (X25519 + XChaCha20-Poly1305) to the admin's public key, so the single admin can still open every home after signing in with the admin PIN, without knowing user PINs. |
| Accounts file | `/etc/aura/users` belongs to a system owner and is never encrypted with a user key; it holds only verifiers and wrapped keys. |
| Programs | `tools/sign` signs every program in `/bin` with an Ed25519 build key (`target/keys/`, created once from `/dev/urandom`). The kernel embeds the public key and refuses unsigned, altered or renamed programs before parsing the ELF. `trust` lists the signatures. |
| Randomness | ChaCha20 DRBG with fast key erasure, reseeded from RDRAND (TSC jitter if absent) every 64 KiB or 256 requests. `random [n]` prints bytes from it. |
| Kernel | EFER.NXE: heap, stacks, MMIO, the framebuffer and user data/stack pages are no-execute; user code pages are read-only. CR4.SMEP, SMAP and UMIP on every CPU (the kernel reaches user memory only through its identity map). |

## Layout
| Path | What |
|---|---|
| `kernel/` | UEFI entry, own page tables, GDT/TSS with ring 3 segments, IDT, PIC + PIT (100 Hz), scheduler and syscalls (`proc.rs`), ELF loader, ACPI, PCI, drivers (`drivers/`: AHCI, NVMe, xHCI, EHCI, UHCI, e1000; ATA PIO fallback), smoltcp glue and HTTP server (`drivers/stack.rs`), PS/2 input, CMOS RTC, COM1, event loop |
| `userland/` | `aurora_rt` runtime and the user programs installed in `/bin` (`hello`, `primes`, `ticker`, `spin`, `crash`) |
| `aurafs/` | AuraFS: `no_std` extent-based file system with ownership "spheres" (Private / Public / System), CRC-checked metadata, write-ahead journal and `check` (fsck). See `docs/AURAFS.md` |
| `vfs/` | File system layer: one tree over AuraFS and the disks under `/media`, per-disk access rules, MBR/GPT partition scanning, file system detection, and the FAT12/16/32 driver with long names (`vfs/src/fat.rs`) |
| `aush/` | Aura Shell: the call list, accounts (`/etc/aura/users`), the first-boot FHS seed, and the session that runs commands |
| `gfx/` | `no_std` renderer and window manager: SDF shapes, blur/glass, shadows, text, icons, windows (drag, edge resize, focus, minimise, maximise, close), Terminal, Files, Notes, Settings, Find |
| `udsp/` | Universal Directory Search Protocol: per-user index; authorisation happens before matching |
| `tools/preview/` | Runs the real desktop + shell + AuraFS on the host (RAM disk) and writes `target/preview/*.ppm` |
| `crypto/` | `aurora-crypto`: CSPRNG, AEAD, Argon2id/HKDF, sealed boxes, program signatures (thin wrappers over the crates above) |
| `tools/aurafs-tool/` | `aurafs` host CLI: `mkfs`, `ls`, `cat`, `get`, `raw` (stored bytes, ciphertext for encrypted files), `tree`, `df` on disk images |
| `tools/sign/` | `aurora-sign`: signs the user programs with the build key |
| `docs/` | `DESIGN.md` (Aurora design language), `AURAFS.md` (on-disk format), `screenshots/` (real QEMU captures) |

## Setup
    curl -sSf https://sh.rustup.rs | sh -s -- -y
    rustup toolchain install nightly --component rust-src
    rustup target add --toolchain nightly x86_64-unknown-uefi x86_64-unknown-none
    sudo apt-get install qemu-system-x86 ovmf

## Run
    cargo test -p aurafs -p aush -p udsp       # file system, shell and isolation tests
    cargo run --release -p aurora-preview      # host render
    ./scripts/run.sh                           # boot in a QEMU window
    ./scripts/qemu-test.sh                     # headless five-boot test with mouse + keyboard + screenshots
    cargo run -p aurafs-tool -- ls target/aurora-disk.img /home/alice

`run.sh` builds and signs the user programs, then creates `target/aurora-disk.img`
(32 MiB SATA root), `target/nvme.img` (64 MiB) and `target/usb-stick.img`
(16 MiB FAT) once. QEMU forwards host port 8081 to guest port 80, so after
`become admin 0000` and `net serve`, `curl http://127.0.0.1:8081/welcome.txt`
on the host reads the guest's Public folder. Set `NETDUMP=file.pcap` to
capture the guest's network traffic.

On first boot the kernel formats the root image as AuraFS and seeds the tree;
later boots mount it, so files you write in Terminal survive restarts. Delete
the image to start fresh. Screenshots from the test are in `docs/screenshots/`
(qemu-01 to qemu-21; 19 to 21 show the security checks).

Accounts: `alice` (PIN 1111), `bob` (2222) and `admin` (0000, the only
administrator). The desktop opens as alice with her files locked: type
`unlock 1111` in Terminal first. Switch with `become <user> <pin>`.

## Using the desktop
- Mouse (PS/2 or USB): click to focus, drag a window by its header, drag its
  left, right or bottom edge or a bottom corner to resize, use the three controls
  (minimise, maximise, close), click shelf icons to launch, click Files tiles
  to select and click again to open.
- Super+Space (or Ctrl+Space), or the Find pill in the bar, opens Find. Type to
  search, arrows to select, Enter to open, Esc to close.
- Terminal: Tab completes call names, Up/Down recalls history, PageUp/PageDown
  scrolls.

## Sign-in and appearance
- The desktop starts on the sign-in screen. Pick an account with the mouse or
  Left/Right, type the PIN, press Enter (or the arrow). Signing in switches the
  session and the user-mode shell to that account (shell starts in its home)
  and unlocks its encrypted files. A wrong PIN shows an error and counts
  toward the 0.8 lockout.
- Super+L, clicking your avatar in the bar, `away` (alias `xlock`), waking from
  sleep, and 5 minutes without input all return to the sign-in screen.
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
| `0x18` | `drop` | `rm` | `<path>` | delete a file or an empty folder |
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
| `0x44` | `disk` | `df` | - | usage of AuraFS and of every disk under /media you may use |
| `0x45` | `log` | `dmesg` | - | kernel boot log |
| `0x46` | `sync` | - | - | flush every volume to disk |
| `0x47` | `restart` | `reboot` | - | sync disks and reboot |
| `0x48` | `wipe` | `clear` | - | clear the terminal |
| `0x49` | `say` | `echo` | `<text>` | print text |
| `0x50` | `open` | `xdg-open` | `<app\|path>` | open an app, folder or document |
| `0x51` | `shut` | `xkill` | `<app>` | close an app window |
| `0x52` | `wins` | `wmctrl` | - | list open windows |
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
| `0x74` | `power` | `poweroff` | `[off\|sleep [s]\|schedule\|status]` | `power` / `power off`: sync and power off (S5, admin only). `power sleep 30`: suspend to RAM (S3) and wake on the RTC alarm 30 s later (any user). `power schedule sleep 23:00 wake 07:00`: daily schedule in `/etc/aura/power` (admin only; `power schedule off` removes it). `power status`: S3 support and sleep history |
| `0x75` | `cpu` | `lscpu` | - | processor model, features and cores |
| `0x76` | `check` | `fsck` | - | verify the volume and its journal, and every disk under /media you may use |
| `0x77` | `eject` | `umount` | `<volume>` | sync and detach a disk under /media |
| `0x78` | `grant` | - | `<volume> everyone\|admin\|<user>` | admin only: who may use a disk under /media (remembered per disk) |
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
  preempts every 10 ms (round robin, per-CPU local APIC timer) and switches CR3
  and the TSS stack. `tasks` shows which CPU each program is on.
- A fault in a program (page fault, protection fault, invalid opcode, divide)
  ends only that program; the kernel reports it and carries on.
- `end <pid>` works for the owner or the administrator only.
- System calls use `int 0x80` and reuse the call-list numbers:

| No. | Syscall | Arguments |
|---|---|---|
| `0x49` | say | pointer, length: print a line |
| `0x42` | up | returns milliseconds since boot |
| `0x62` | end | exit code |
| `0x64` | pid | returns the caller's pid |
| `0x65` | yield | give up the rest of the time slice |
| `0x66` | sleep | milliseconds |

## Hardware support
Drivers are bound by PCI class at boot. "Verified" means exercised by
`qemu-test.sh` on QEMU's q35 machine; none of this has been run on a physical PC yet.

| Area | Hardware | Status |
|---|---|---|
| Firmware | UEFI boot, GOP framebuffer, ACPI (RSDP, XSDT, MADT, FADT, FACS), ACPI reset and S5 power off | verified (tables parsed; `power` ends the QEMU process via S5; reboot uses the ACPI reset register, untested) |
| Sleep | ACPI S3 suspend to RAM: FACS waking vector, RTC alarm wake (PM1 RTC_EN), then CPU tables, PIC, local APIC, PCI config, display mode, SATA/NVMe, all USB controllers, e1000 (new DHCP lease) and the APs are brought back | verified (QEMU reports the VM as suspended; it wakes on the RTC alarm; files, the user-mode shell on cpu1, DNS and the desktop work after wake; a daily schedule fired and woke 60 s later) |
| Bus | PCI configuration space, BARs, bus mastering | verified |
| SATA | AHCI with DMA, multiple ports | verified (root disk on `sata2`) |
| NVMe | NVMe 1.x admin + I/O queues, namespace 1 | verified (identify, queues, block 0 probe) |
| IDE | ATA PIO | fallback for legacy machines |
| USB | xHCI (USB 2 and 3 ports), EHCI (USB 2 high speed), UHCI (USB 1.1), enumeration, descriptors | verified (all three controllers in one machine) |
| USB hubs | hub class: power, reset and enumerate downstream ports, nested hubs; xHCI route strings | verified (hubs on xHCI and UHCI with storage behind them; a keyboard behind a UHCI hub drives the desktop) |
| USB input | HID boot keyboard and mouse | verified on xHCI, EHCI (mouse) and UHCI (keyboard behind a hub); the test drives the desktop through them |
| USB storage | Mass storage, bulk-only, SCSI INQUIRY / READ CAPACITY / READ(10) | verified (read) on all three controllers |
| Network | Intel e1000 (82540EM) driver, with smoltcp 0.12 on top: DHCP, ARP, ICMP echo, UDP, DNS (A records), TCP client (HTTP GET) and a TCP server (HTTP/1.0, 6 connections, `/public` only) | verified (`net ping`, `net dns example.com`, `net udp` to a host echo server, `net get` from a host web server; the host fetched files, a folder listing and 4 parallel requests from `net serve`, and `..` escapes were refused with 403) |
| PS/2 | keyboard and mouse | verified |
| Audio | Intel HD Audio | detected only, no driver |
| Graphics | any GPU through the UEFI framebuffer | no native GPU driver |
| CPU | CPUID, ACPI MADT, local APIC timer, AP start-up (INIT/SIPI) | verified with 2 CPUs: cpu0 runs the kernel and desktop, user programs run on cpu1+ |

Not supported yet: OHCI USB controllers, EHCI split transactions (low/full
speed devices behind a USB 2 hub on EHCI; QEMU and most PCs route those to a
UHCI/xHCI companion instead), USB isochronous transfers, hibernation (S4),
Wi-Fi, other network cards (Realtek, virtio), IPv6, TLS/HTTPS,
sockets for user programs (networking is a kernel service reached through
shell commands), audio output, native GPU drivers, and
interrupt-driven I/O (drivers are polled).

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
| exFAT, NTFS, ext2/3/4, XFS, Btrfs, APFS, HFS+, ISO 9660 | yes | not yet | not yet |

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
  in a home folder become the user's). Moving folders between disks is not
  supported yet; files are fine.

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

Not yet: USB sticks are detected but not mounted (the USB storage driver only
reads so far), exFAT/NTFS/ext4/ISO 9660/APFS reading, ext4 writing, hot plug
(disks are scanned at boot), and moving folders between disks.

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
  behind it.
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
  small (GET/HEAD, HTTP/1.0, no keep-alive, no TLS); it reads as an anonymous
  user, so AuraFS refuses anything Private even if a path check were wrong.
- Encryption at rest covers file contents only. Names, sizes, owners and the
  folder tree are not encrypted. Public and System files are never encrypted.
- A 4-digit PIN is only 10 000 possibilities. Argon2id makes each guess cost
  19 MiB and real time, and the lockout slows online guessing, but someone
  with the disk image can still try all 10 000 offline (hours, not years).
  Longer PINs (up to 64 characters) are accepted and strongly preferred. There
  is no TPM or hardware-bound key yet.
- Keys live in kernel memory while unlocked and are wiped on `lock`, but the
  kernel does not yet protect them from cold-boot or DMA attacks.
- Program signing uses one build key on the build machine; there is no key
  rotation, revocation, or UEFI Secure Boot chain for the kernel itself.
- The kernel image's own 2 MiB pages stay readable, writable and executable
  (it is not yet split into separate text and data mappings), and the first
  2 MiB stay executable for the AP and S3 trampolines.
- No TLS yet: `net get` and the HTTP server are plain HTTP.
- The crypto crates are well-reviewed implementations, but this composition of
  them has not had an independent security review.
- No physical hardware testing yet. "All hardware" is not realistic for any
  OS this young; the table above is the real list.
- Performance under QEMU without KVM: full frames take roughly 80-330 ms;
  pointer moves only redraw the cursor rectangle.
