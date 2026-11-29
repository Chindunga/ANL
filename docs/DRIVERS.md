# User-mode drivers and the installation media

AuroraOS 1.0 starts moving drivers out of the kernel. A user-mode driver is an
ordinary signed ring-3 program with its own address space. The kernel gives it
one PCI device and nothing else. The first one is `virtio-gpu`, the display
driver for the virtio GPU that QEMU, KVM, crosvm and most cloud VMs offer.

Drivers do not ship inside the kernel image. They are files on the
installation media, installed onto the system disk at boot.

## Installation media

`scripts/make-media.sh` (run by `scripts/run.sh`) builds
`target/aurora-install.img`, a 64 MiB GPT disk with one EFI System Partition
labelled `AURORA-BOOT` (FAT32):

    EFI/BOOT/BOOTX64.EFI        the kernel
    aurora/drivers/drivers.conf which driver goes with which device
    aurora/drivers/virtio-gpu   the signed driver program
    aurora/MANIFEST.txt         SHA-256 of each file

To use it, write it to a USB stick (`dd if=target/aurora-install.img of=/dev/sdX bs=4M`)
or attach it to a VM. In QEMU, `BOOT=media VGA=virtio ./scripts/run.sh` boots
from it with a virtio GPU and no VGA card.

At boot the kernel mounts every disk under `/media` as usual (this one as
`/media/aurora-boot`), looks for `aurora/drivers` on each, and copies any file
that is new or changed into `/system/drivers` on the AuraFS root disk.
`/system` belongs to the System sphere, so only the kernel and the admin can
change it. Later boots log "N already up to date". If the media is missing,
the installed copies in `/system/drivers` are used.

## drivers.conf

One driver per line; `#` starts a comment:

    # name        vendor:device  class    description
    virtio-gpu    1af4:1050      display  Virtio GPU (2D scanout, virtio 1.0)

For each line the kernel looks for a PCI device with that vendor and device ID
(hex). If one is present, it checks the program's Ed25519 signature (the same
check as every program in `/bin`), then starts it as user `driver` (uid 900)
with that device granted to it. A `display` driver is started only when the
firmware gave no linear framebuffer (see below).

## What a driver may do

Six system calls, `0x80` to `0x85`, are valid only for a process holding a
device grant. A driver may not read the console (`0x67`) or run shell calls
(`0x68`).

| No. | Call | What it does |
|---|---|---|
| `0x80` | dev | Describe the granted device: bus/slot/function, IDs, IRQ line, BAR sizes |
| `0x81` | cfg | Read or write one 32-bit register in the device's own PCI configuration space. Writes to the BARs (0x10 to 0x27) and the expansion ROM (0x30) are refused, so a driver cannot move the device over RAM |
| `0x82` | map | Map one of the device's memory BARs into the driver (uncached, not executable). Only the device's own BARs |
| `0x83` | dma | Allocate zeroed, physically contiguous memory for the device to read and write (up to 16 MiB per driver), freed when the driver ends |
| `0x84` | phys | Physical address of the driver's own DMA memory, so it can give it to the device |
| `0x85` | screen | Display drivers only: map the kernel's screen buffer, ask what changed since last time, and report a frame shown |

When a driver ends, normally or by a fault, the kernel turns off bus mastering
on its device before freeing its DMA memory, then starts it again. After three
restarts it gives up and logs it. `drivers` (alias `lsmod`, call `0x79`) lists
each driver, its device, pid, state and restart count.

## virtio-gpu

`userland/src/bin/virtio-gpu.rs`, about 9 KiB once built:

1. Walks the device's virtio PCI capabilities, maps the BAR that holds them,
   resets the device and accepts only `VIRTIO_F_VERSION_1`.
2. Sets up control queue 0 (64 entries) in DMA memory, polled.
3. Reads the display size (`GET_DISPLAY_INFO`), creates a 2D resource in
   B8G8R8X8, attaches the kernel's screen buffer as its backing memory, and
   sets it as scanout 0.
4. Loops: asks the kernel what part of the screen changed, then sends
   `TRANSFER_TO_HOST_2D` and `RESOURCE_FLUSH` for that rectangle. When the
   kernel says the device must be set up again (after wake from sleep), it
   starts again from step 1.

On QEMU with `-vga none -device virtio-gpu-pci`, OVMF offers only a "Blt only"
graphics output with no framebuffer. The kernel then draws the desktop into a
RAM screen buffer and leaves showing it to the driver. With an ordinary VGA
card or a real PC's firmware framebuffer, the kernel draws straight to the
framebuffer and the virtio driver is not started.

## How it is checked

Boot 10 of `scripts/qemu-test.py` boots from `target/aurora-install.img` with
`-vga none -device virtio-gpu-pci` and a blank root disk. It checks that:

- the driver is installed from the media and started;
- the sign-in screen and desktop appear (screendumps are taken through QEMU's
  virtio-gpu display, and must not be dark);
- `drivers` and `tasks` show it running as user `driver`;
- `end <pid>` gets it restarted with the screen back;
- after sleep and wake (ACPI S3) the device is set up again;
- a second boot reports "already up to date";
- a copy of the media with one bit changed in the driver is refused
  (`[deny] exec virtio-gpu: signature invalid`) and nothing runs.

Real captures: [sign-in](screenshots/qemu-36-virtio-signin.png),
[drivers](screenshots/qemu-37-virtio-drivers.png),
[after a restart](screenshots/qemu-38-virtio-restarted.png),
[after wake](screenshots/qemu-39-virtio-after-sleep.png).

## Limits, plainly

- Only `virtio-gpu` is a user-mode driver so far. AHCI, NVMe, USB, e1000 and
  HD Audio are still in the kernel and still ship inside the kernel image.
- The driver polls; there are no interrupts for user-mode drivers yet.
- 2D only: no 3D (virgl or Venus), no hardware cursor, one scanout, fixed
  1280x800 (the size the firmware set).
- There is no IOMMU support, so a driver's device could still be told to DMA
  anywhere. Signing limits which programs may be drivers, and the kernel
  limits what they can map, but the device itself is not confined.
- It has only been tested on QEMU. Native drivers for Intel, AMD or NVIDIA
  GPUs do not exist yet.
