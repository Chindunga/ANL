# Moving code out of the kernel

Goal: the kernel keeps only what must run in ring 0. That is memory and address spaces, the scheduler,
system calls, the IOMMU, interrupt and timer entry, and the checks that decide what each process may do.
Drivers and services move to signed ring-3 programs that get exactly the device or data they serve. A bug
in a moved driver then ends one process (which the kernel restarts) instead of taking the system down. It
cannot reach memory the kernel did not give it either: with an IOMMU this covers the device's DMA as well.

This page tracks the order and the state of each step. [DRIVERS.md](DRIVERS.md) describes the driver
framework, and [GAPS.md](GAPS.md) section 6 has the summary line.

## Done

| Piece | Since | How it talks to the kernel |
|---|---|---|
| virtio-gpu, Radeon RV100 (display) | 0.9 | shared screen buffer and damage rectangles (`screen`) |
| Intel e1000 family (network) | 0.11 | frame rings in a DMA mailbox (`nic`, `sysabi::nic`) |
| AHCI SATA (storage) | 1.0 preview | one request slot in a DMA mailbox (`blk`, `sysabi::blk`); built into the kernel image as a signed program because the root disk is behind it |
| NVMe (storage, hot plug included) | 1.0 preview | the same `blk` mailbox; one driver process per controller, started at boot or when a drive is hot-plugged, stopped on eject |
| HD Audio (sound) | 1.0 preview | a 512 KiB PCM ring and one command slot in a DMA mailbox (`snd`, `sysabi::snd`); the controller writes its play position into the mailbox, which is the playback clock |
| xHCI USB host, hubs, HID keyboard and mouse, mass storage | 1.0 preview | two mailboxes: `usb` (`sysabi::usb`: a ring of HID boot reports and the device list as text) and `blk` (each stick is a disk; arrivals and removals raise the disk table's change counter) |
| EHCI and UHCI USB hosts | 1.0 preview | the same two mailboxes; the bus code they share is `userland/src/usbbus.rs`. UHCI reaches its registers through `pio` (0x8C), which allows only the ports of the controller's own I/O BAR |
| PS/2 keyboard and mouse (i8042) | 1.0 preview | a `usb` mailbox of kind `KIND_PS2` whose input ring carries the raw controller bytes (the kernel still decodes scancode set 1 and mouse packets). The driver's grant is not a PCI function: it is ports 0x60 and 0x64 through `pio`, and no configuration space. IRQ 1 and 12 no longer touch the controller; they wake the driver |

## Next, in order

Every hardware driver except the kernel's own platform code (PCI configuration access, ACPI, the TPM, the
IOMMU, the interrupt controllers and timers) now runs in ring 3.

Device interrupts now wake ring-3 drivers (MSI, MSI-X or legacy INTx, programmed by the kernel; see
[DRIVERS.md](DRIVERS.md#interrupts)). Left for later: interrupt-driven completion waits inside AHCI and NVMe
requests (they still spin), and IOMMU interrupt remapping.

## After the drivers

These are larger moves. Each needs the IPC paths to be fast enough first.

- ~~Network stack and HTTP server~~: done. smoltcp, DHCP, DNS and the HTTP server run in `netd` (see
  [KERNEL.md](KERNEL.md#the-network-service-netd)); the firewall stays in the kernel, in front of it. Left
  for later: user programs do not reach the network yet (the `sock_*` calls are local), so there is no
  socket-to-message path to `netd` for them.
- ~~Sleep and wake policy~~: done. `powerd` decides when to sleep, tells registered processes and waits for
  their acknowledgements (see [POWER.md](POWER.md)); the kernel keeps ACPI S3 entry, resume and the devices, and
  enforces its own deadline on every ack token.
- **File systems**, first stage done: FAT12/16/32, exFAT, ext2/3/4, NTFS, ISO 9660 and APFS run in `fsd`, one
  process per volume (see [KERNEL.md](KERNEL.md#file-systems-of-other-disks-in-ring-3-fsd)). The kernel routes
  each call of a `/media` volume to its `fsd` and serves the sectors it asks for. Second stage done: unencrypted
  AuraFS data volumes on other disks run in `fsd` too, with TRIM (`OP_TRIM`). Left in the kernel: AuraFS on the
  root disk and on encrypted volumes (their keys must stay there), the block cache and the page cache.
- **The shell call layer** (aush `Session`), first stage done: byte-stream file requests (ABI 1.11) let programs
  work on files without the kernel reading their format, and `pack`, `unpack` and `sum` moved into the Aura Shell
  program in ring 3 (see [KERNEL.md](KERNEL.md#byte-stream-files-and-archives-out-of-the-kernel-abi-111)).
  Second stage done: `CALL_LIST` and `CALL_STAT` (ABI 1.12) answer with data, and `look`, `info`, `tree` and
  `syscalls` are laid out in the shell program (see [KERNEL.md](KERNEL.md#listings-as-data-abi-112)). Left in the
  kernel: the calls that need accounts, keys, devices or the window manager, and the text formatting of the rest.
- **The desktop and window manager**, first stage done: the window manager, the built-in apps and all their
  drawing run in `desktopd` (uid 906, console/memory/messages only), one per session at the screen or parked.
  The kernel sends input and timer steps as commands, answers the session calls it makes (checked like the
  kernel's own desktop calls), and copies finished pictures to the screen (see
  [KERNEL.md](KERNEL.md#the-desktop-in-ring-3-desktopd)). Left in the kernel: the event loop, input routing,
  presenting to the framebuffer, the Player's sound and pictures, and the session calls themselves; and a
  fallback desktop in the kernel for when `desktopd` cannot start or keeps failing.

## What stays in the kernel

- Page tables, the frame allocator, swap, and copy-on-write.
- The scheduler, timers and the system call gate, including signals and the sandbox filters.
- The IOMMU, and the grant table that says which process drives which device.
- ACPI table parsing and sleep, and CPU bring-up.
- Program signature checks, the revocation list, and the TPM measurements.
