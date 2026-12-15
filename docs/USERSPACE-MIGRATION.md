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

1. **Interrupt forwarding for all ring-3 drivers.** The PS/2 driver is woken by its interrupts
   (`udrv::ps2_irq` calls `proc::nudge`); every other moved driver still polls. An MSI vector or legacy IRQ
   that wakes the driver's thread the same way would cut idle CPU use and request latency.

## After the drivers

These are larger moves. Each needs the IPC paths to be fast enough first.

- **Network stack and HTTP server** (smoltcp, DHCP, DNS, the firewall's decision point stays in the kernel
  or moves with the stack). Sockets become messages to a network service.
- **File systems** (AuraFS, FAT, exFAT, ext4, NTFS, ISO 9660, the block cache). The kernel would keep a
  small page cache and route file calls to file-system services. This is the step that takes block data out
  of the kernel entirely.
- **The shell call layer** (aush `Session`), which today runs inside the kernel task, becomes a service of
  its own.
- **The desktop and window manager**, which draws into the shared screen buffer from the kernel task today.

## What stays in the kernel

- Page tables, the frame allocator, swap, and copy-on-write.
- The scheduler, timers and the system call gate, including signals and the sandbox filters.
- The IOMMU, and the grant table that says which process drives which device.
- ACPI table parsing and sleep, and CPU bring-up.
- Program signature checks, the revocation list, and the TPM measurements.
