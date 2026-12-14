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

## Next, in order

1. **EHCI and UHCI.** The xHCI driver's mailboxes and its shared code (`userland/src/usbcore.rs`) are
   ready for them. EHCI needs only the memory BAR. UHCI is programmed through I/O ports, so it waits for the
   I/O port grants below.
2. **PS/2 keyboard and mouse.** This needs two kernel features ring-3 drivers do not have yet: I/O port
   grants (0x60/0x64 only) and IRQ forwarding (IRQ 1 and 12 as wake-ups).

The kernel also needs **interrupt forwarding for all ring-3 drivers.** Today every moved driver polls. An
MSI vector or legacy IRQ that wakes the driver's thread would cut idle CPU use and request latency.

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
