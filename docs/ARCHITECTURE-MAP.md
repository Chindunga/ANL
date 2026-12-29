# Architecture and ownership map

Roadmap Phase 0, task "architecture and ownership map". This page lists each
subsystem, where it runs, what it is responsible for, what it depends on, and
who maintains it. Interfaces between the parts are in
[INTERFACES.md](INTERFACES.md). The measured state is in
[BASELINE.md](BASELINE.md).

**Maintainers:** the project has one maintainer, the repository owner, plus
AI-assisted sessions. No subsystem has a second reviewer. The roadmap's
review and ownership requirements are open for every row (see
[RISKS.md](RISKS.md), R-12). The **Owner** column below names the *role* that
should own each area when there are more people. **Proposed** means no one
holds that role yet.

## Layers

```
 ring 3   apps (aush, Files, Notes, Player, Terminal, third-party .app)
          desktopd (compositor + WM)   mediad (sandboxed decoders)
          initd ── notifyd  logd  configd  devd; port daemons: powerd  netd  acpid  soundd
            speechd  printd  timed  updaterd
          workers bound to a resource: desktopd (per session)  fsd (per volume)
            mediad (per clip)   pdfd (per document)   gpud (per program)
            drivers (per device): ahci nvme hda xhci/ehci/uhci ps2 e1000 rtl8139
            virtio-net virtio-gpu radeon-rv100 uart lpt intel-hsw-probe
 ─────────────── syscalls (ABI 1.46, 81 calls) / channels / shared memory ───
 ring 0   scheduler + processes (proc, smp)   memory (paging, heap, swap, shm)
          IPC (chan, fslock)   driver brokers (udrv, uirq, ublk, uchr, uusb,
          usnd, ups2, nic, udesk, ufs, pwrport)   security (measure, entropy,
          iommu, signing check, AuraFS root keys)   boot (UEFI, ACPI, PCI)
 firmware UEFI → AuroraOS boot selector → kernel (signed PE)
```

## Kernel (ring 0)

| Subsystem | Files | Responsibility | Depends on | Owner role |
|---|---|---|---|---|
| Boot and entry | `kernel/src/main.rs` (boot order), `early.rs` (KASLR, stack cookie, entropy), `bootdrv.rs` (built-in drivers), `programs.rs` (built-in programs, signature checks, revocation), `arch/` (gdt, idt, pic, pe) | UEFI hand-off, KASLR relocation, bringing the machine up in order | UEFI, `paging`, `heap` | Kernel core (proposed) |
| Kernel task | `evloop.rs` (the order of one pass), `passes.rs` (services, network, storage, power, exits), `desk.rs` (input, frames, app windows, sessions, media), `calls.rs` (calls by message), `memserve.rs`, `services.rs` (initd, shell, logs, crash reports), `console.rs`, `host.rs`, `displays.rs`, `rootfs.rs`, `storplug.rs`, `log.rs`, `settings.rs` | Everything the kernel does outside interrupts and system calls, one phase at a time. `passes.rs` does not know the desktop: what a person should see goes into its `Outbox`, which `desk.rs` shows | proc, service ports | Kernel core |
| Memory | `paging.rs`, `heap.rs`, `swap.rs`, `shm.rs` | Page tables, W^X, hardened heap, compressed and disk swap, named shared memory | boot | Kernel core |
| Processes and scheduling | `proc.rs` (tasks, spawn, calls, status), `proc/` (`scheduler.rs`, `syscall.rs`, `signal.rs`, `futex.rs`, `memory.rs`), `smp.rs` | Address spaces, threads, signals, nice and real-time classes, wait queues, CPU placement (APs plus CPU 0 when the kernel task dozes) | memory, `arch` | Kernel core |
| IPC | `chan.rs`, `fslock.rs` | Channels with handles, file locks, change watches | proc | Kernel core |
| Driver brokers | `udrv.rs`, `uirq.rs`, `ublk.rs`, `uchr.rs`, `uusb.rs`, `usbprn.rs`, `usnd.rs`, `ups2.rs`, `drivers/nic.rs` | Give a signed ring-3 driver its BARs, DMA memory and interrupts; forward block, character, USB, sound, input and Ethernet traffic | proc, `iommu`, PCI | Drivers (proposed) |
| Service ports | `udesk.rs`, `ufs.rs`, `pwrport.rs`, `drivers/stack.rs`, `player.rs` | Kernel side of desktopd, fsd, powerd, netd and the Player; versioned IPC (magic + version checks) | chan, shm | Per-service owner |
| Display | `video.rs` | GOP framebuffer or the virtio-gpu/radeon driver path; damage-limited presentation | udrv | Graphics |
| Hardware discovery | `hw.rs`, `drivers/pci.rs`, `pci_caps.rs`, `drivers/acpi.rs`, `acpi_events.rs`, `hotplug.rs`, `runtime_pm.rs` | PCI enumeration and binding, ACPI tables and events, PCIe hot plug, D3hot | boot | Hardware enablement |
| Power | `power.rs`, `rtc.rs` | ACPI S3 sleep and wake, RTC wake alarm | ACPI, pwrport | Hardware enablement |
| Security | `measure.rs`, `entropy.rs`, `iommu.rs`, `drivers/tpm.rs`, `drivers/usb4_auth.rs`, `intel_media/dmar.rs` | Measured boot (PCRs), entropy pool, VT-d DMA isolation, TPM 2.0 TIS, USB4 tunnel policy | ACPI, PCI | Security (proposed) |
| Legacy in-kernel drivers | `ata.rs`, `serial.rs`, `keyboard.rs`, `mouse.rs` | ATA PIO test disk, COM1 debug console, scancode decoding | — | Drivers |
| Accounting | `telemetry.rs`, `iosched.rs` | Resource counters, IO ordering | proc | Kernel core |
| Intel media probe | `intel_media.rs` | Haswell VCS completion probe only (no command buffers) | PCI | Graphics |

## Platform services (ring 3)

| Program | Source | Responsibility | Talks to | Owner role |
|---|---|---|---|---|
| initd | `userland/src/bin/initd.rs`, crate `initd/` | Service tree, restart policy, shutdown order, unit files (`userland/units/`). Every daemon is to run under it, each the sole authority for its domain ([DAEMONS.md](DAEMONS.md)) | kernel (spawn, exit notices), all daemons | Services |
| notifyd, logd, configd | `userland/src/bin/*.rs` | Notifications; the system log and `/var/log/services.log` (logd, fed by the kernel); the configuration store and the authority for host name, locale and time zone (configd, applied by the kernel) | initd | Services |
| powerd | `userland/src/bin/powerd.rs`, crate `powerd/` | The sole power authority: sleep/wake state machine, assertions, power domains. Started and restarted by initd (unit `powerd`); only initd may start it | `pwrport`, initd | Hardware enablement |
| netd | `userland/src/bin/netd.rs`, crates `netproto/`, `wgproto/`, `wifiproto/` | smoltcp stack, DHCP, DNS, HTTP server, WireGuard, the Wi-Fi station (the firewall runs in the kernel, and judges decrypted Wi-Fi frames netd hands back). Started and restarted by initd (unit `netd`) | `drivers/stack.rs`, NIC drivers, initd | Networking (proposed) |
| acpid | `userland/src/bin/acpid.rs` | Runs the firmware's AML for battery, AC, lid, fan and thermal readings; reports only (powerd decides). Started and restarted by initd (unit `acpid`) | `acpisvc.rs`, initd | Hardware enablement |
| soundd | `userland/src/bin/soundd.rs`, crate `mixer/`, `userland/src/sound.rs` | Mixes what programs play into the sound card's ring. Started and restarted by initd (unit `soundd`); only initd may start it | `soundport.rs`, `usnd.rs`, initd | Graphics/media |
| speechd | `userland/src/bin/speechd.rs`, crate `speech/` | The screen reader's voice: turns the reader's announcements into sound (English) and plays it. Started and restarted by initd (unit `speechd`); only initd may start it | `speechport.rs`, initd | Accessibility |
| printd | `userland/src/bin/printd.rs`, crate `printproto/` | Printing to printers on the network and on USB: the queue, IPP and IPPS, PJL and PCL, finding printers. Started and restarted by initd (unit `printd`); only initd may start it | `printport.rs`, netd, initd | Drivers |
| timed | `userland/src/bin/timed.rs`, `netproto::ntp` | The time of day: asks a server on the network (NTP) if an administrator wants that, or takes the time an administrator sets. Started and restarted by initd (unit `timed`); only initd may start it | `timeport.rs`, netd, configd's settings, initd | Networking |
| updaterd | `userland/src/bin/updaterd.rs`, `apppkg::updates`, `netproto::http` | New versions of programs and of the system: asks the server an administrator named for its signed list and fetches what is newer than what is here. Installs nothing. Started and restarted by initd (unit `updaterd`); only initd may start it | `updateport.rs`, netd, configd's settings, initd | Packages and permissions |
| fsd | `userland/src/bin/fsd.rs`, crate `vfs/` | FAT, exFAT, ext, NTFS, ISO, APFS parsers; encrypted AuraFS volumes | `ufs.rs`, block drivers | Storage |
| desktopd | `userland/src/bin/desktopd.rs`, crate `gfx/` | Desktop, window manager, renderer, damage | `udesk.rs` | Graphics |
| mediad | `userland/src/bin/mediad.rs`, crate `media/` | Sandboxed audio and video decoding | `player.rs` | Graphics/media |
| pdfd | `userland/src/bin/pdfd.rs`, crate `pdf/` | Reads and draws one PDF document for the program that has it ([ADR 0014](adr/0014-pdf-documents.md)) | `helperport.rs` | Graphics/media |
| gpud | `userland/src/bin/gpud.rs`, crate `gfx/` (`agx`) | Computes with one program's shaders, on the GPU or the processor ([ADR 0015](adr/0015-programs-and-the-gpu.md)) | `helperport.rs`, `gpuport.rs` | Graphics/media |
| aush | `userland/src/bin/aush.rs`, crate `aush/` | Shell, command list, app launch | kernel syscalls | Userland |
| Ring-3 drivers | `ahci nvme hda xhci ehci uhci ps2 e1000 rtl8139 virtio-net virtio-gpu radeon-rv100 uart lpt intel-hsw-probe` in `userland/src/bin/` | Device programming under broker limits; IOMMU-confined DMA | driver brokers | Drivers |

## Shared crates (host-testable)

| Crate | Used by | Responsibility |
|---|---|---|
| `abi/` | kernel and userland | Syscall numbers, IPC message layouts and versions |
| `aurafs/` | kernel (root), fsd, aurafs-tool | Native file system: extents, checksummed inodes, spheres, encryption |
| `crypto/` | kernel, netd, apppkg | CSPRNG, AEAD, Argon2id, HKDF, X25519, Ed25519 |
| `tls/` | tlsget, updaterd, printd | TLS 1.3 and 1.2 for programs: `rustls` with RustCrypto and dalek, and the checks of who a server is |
| `pdf/`, `pdf/view/` | pdfd, printd (`gfx::paper`); PDF Viewer | PDF documents: drawing, words, links; laying out pages and selecting. `pdf/vendor/` has the adopted reader |
| `apppkg/` | kernel, aush | App packages, permissions, signing, restart policy |
| `drvpack/` | kernel, build | Signed driver packages (`.adp`) |
| `tpm2/` | kernel | TPM 2.0 command encoding, quotes, event log |
| `coredump/` | kernel | ELF core files for crashed programs |
| `udsp/` | search | Per-user search index |
| `boot-selector/` | firmware stage | UEFI boot selector (not a host package) |
| `fuzz/` | CI | Parser and syscall fuzz targets |
| `tools/` | host | Image signing, preview renderer, ABI docs, AuraFS tool, WireGuard peer, USB4 Linux helper |

## Trust boundaries

1. **Firmware → boot selector → kernel:** a signed PE. Measured into TPM PCRs
   when a TPM is present.
2. **Kernel → ring-3 drivers:** a driver runs only if its signed package
   matches a PCI ID. It reaches only its own BARs and DMA memory, and with VT-d
   the device itself is confined.
3. **Kernel → services:** every IPC port checks magic and version and treats
   the peer as untrusted. A service crash is restarted by initd and does not
   panic the kernel.
4. **Kernel/services → apps:** manifest permissions, unveil path limits, MAC
   labels and audit records.

## Known structural debts

- `proc.rs` and `main.rs` were split on 2026-12-24 (see above). The largest
  parts left are the system-call gate, `proc/syscall.rs`, and `paging.rs`.
- The modules split out of `main.rs` share one namespace (`use super::*`):
  their borders are by subject, not yet by narrow interfaces. `desk.rs` still
  hands the session (`Console`) to the desktop as its `Provider`, so a desktop
  command can run a session call.
- Four legacy drivers stay in ring 0 (ATA PIO, COM1, scancode decoding, the
  Haswell probe). They are small and polling-only, but they are kernel code.
- No subsystem has a named second maintainer or a code-owners file.
