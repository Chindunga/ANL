# User-mode drivers and the installation media

AuroraOS 1.0 starts moving drivers out of the kernel. A user-mode driver is an
ordinary signed ring-3 program with its own address space. The kernel gives it
one PCI device and nothing else. The first one is `virtio-gpu`, the display
driver for the virtio GPU that QEMU, KVM, crosvm and most cloud VMs offer.
A second package targets QEMU's emulated ATI Radeon RV100.

Drivers do not ship inside the kernel image. They are files on the
installation media, installed onto the system disk at boot.

## Installation media

`scripts/make-media.sh` (run by `scripts/run.sh`) builds
`target/aurora-install.img`, a 64 MiB GPT disk with one EFI System Partition
labelled `AURORA-BOOT` (FAT32):

    EFI/BOOT/BOOTX64.EFI        the kernel
    aurora/drivers/virtio-gpu-1.adp  signed driver package (manifest and ELF)
    aurora/drivers/radeon-rv100-1.adp  signed QEMU Radeon RV100 driver
    aurora/MANIFEST.txt         SHA-256 of each file (informational)

To use it, write it to a USB stick (`dd if=target/aurora-install.img of=/dev/sdX bs=4M`)
or attach it to a VM. In QEMU, `BOOT=media VGA=virtio ./scripts/run.sh` boots
from it with a virtio GPU and no VGA card.

## Driver store and selection

AuroraOS borrows the separation of staging and binding from the
[Windows Driver Store](https://learn.microsoft.com/en-us/windows-hardware/drivers/install/driver-store)
and the exact-before-compatible rule from
[Windows driver package selection](https://learn.microsoft.com/en-us/windows-hardware/drivers/install/step-2--a-driver-for-the-device-is-selected).
It does not use Windows binaries or Microsoft's INF format.

- At boot, the kernel searches `aurora/drivers` on volumes mounted under
  the read-only boot media policy.
  It verifies each Ed25519 signature and checks the package format before
  admitting it to `/system/drivers/store` on AuraFS. A staging file is renamed
  into place only after the complete package is written. An identical
  package is a no-op; different bytes under the same name and version are
  refused. Builders must bump the version for changed releases.
- Binding is a separate pass that reads and re-verifies the local store,
  including when no package media is present. A matching PCI vendor/device
  and subsystem pair outranks a plain vendor/device match, which outranks a
  compatible display class/subclass. For the same match
  type, the higher numeric version wins, then filename and PCI enumeration
  order break ties. Older versions remain staged; there is no manual rollback
  command or automatic rollback for a driver that crashes after launch.
- Only one display package can bind at present. It starts in ring 3 under
  user `driver` (uid 900) only when there is no linear firmware framebuffer.
  If GOP is entirely absent, the normal installer boots with a 1280×800
  RAM screen buffer; without a matching driver, output is serial-only.
  `drivers` shows both staged packages and the source of the active driver.

An `.adp` contains `AURDRV1` and an LF, then an ID, a space, a human-readable
description, and an LF, followed by the x86-64 ELF and the Ed25519 trailer.
The signature covers the complete body and the filename `<name>-<version>.adp`,
so renaming a package or editing its match ID invalidates it. Use `1af4:1050`
for exact PCI vendor/device matching, `1002:5159/1af4:1100` to additionally
require a subsystem vendor/device pair, or `class:0380` for a compatible
class/subclass. `userland/drivers/*.adp.meta` contains the header and is
combined with the ELF by `scripts/build-media.sh`. The media's SHA-256 list
is for inspection; it does not authorize a driver. The older unsigned
`drivers.conf` is no longer used for binding. The separate Haswell probe
image retains its dedicated read-only path.

## What a driver may do

Seven system calls, `0x80` to `0x85` and `0x88`, are valid only for a process holding a
device grant. A driver may not read the console (`0x67`) or run shell calls
(`0x68`).

| No. | Call | What it does |
|---|---|---|
| `0x80` | dev | Describe the granted device: bus/slot/function, IDs, IRQ line, BAR sizes, and (8 more bytes, when the buffer has room) how its interrupt is wired: 0 none, 1 MSI, 2 MSI-X, 3 legacy INTx, then the vector or line, then flags (bit 0: the IOMMU confines the device's DMA to this driver's buffers) |
| `0x81` | cfg | Read or write one 32-bit register in the device's own PCI configuration space. Writes to the BARs (0x10 to 0x27), the expansion ROM (0x30) and the MSI and MSI-X capabilities are refused, so a driver can neither move the device over RAM nor aim its interrupt messages at another vector or CPU |
| `0x82` | map | Map one of the device's memory BARs into the driver (uncached, not executable). Only the device's own BARs, and one smaller than a page only if nothing else is in its page; the pages holding the MSI-X table and pending bits are left out |
| `0x83` | dma | Allocate zeroed, physically contiguous memory for the device to read and write (up to 16 MiB per driver), freed when the driver ends |
| `0x84` | phys | Physical address of the driver's own DMA memory, so it can give it to the device |
| `0x85` | screen | Display drivers only: map the kernel's screen buffer, ask what changed since last time, and report a frame shown |
| `0x88` | nic | Network drivers only: register the DMA mailbox through which Ethernet frames pass to and from the kernel's TCP/IP stack |

When a driver ends, normally or by a fault, the kernel turns off bus mastering
on its device before freeing its DMA memory, then starts it again. After three
restarts it gives up and logs it. `drivers` (alias `lsmod`, call `0x79`) lists
each driver, its device, pid, state and restart count.

## Device identity and resources

`devices <bus:dev.fn>` describes one PCI function. Every device gets the same fields:

| Field | What it holds |
|---|---|
| identity | Vendor and device id, subsystem vendor and id, class (class.subclass.interface), revision, all read from configuration space |
| stable id | `pci-<vendor>-<device>-<subsystem vendor>-<subsystem>@<bus:dev.fn>`. The ids say what the device is, and the address says where it sits. A card moved to another slot keeps the first half |
| state | The lifecycle state (discovered, assigned, active, suspended, failed, removed; see below) |
| driver | The driver's name and pid, or none |
| granted | What the driver was given: the BARs it may map or reach by port, whether the IOMMU confines its DMA, and the mailboxes it registered |
| resources | For a device without a driver: its BARs (display adapters are left out, since sizing a BAR stops decoding for a moment) |

A device that has left answers `no longer present`. The hot-swap suite checks these fields for the hot-plugged NVMe drive, and checks the answer again after it is ejected.

## Driver startup and shutdown contract

**Startup.** The kernel:

1. finds the function at enumeration or hot plug (state *discovered*) and picks a signed driver for it from the
   driver store;
2. sizes the BARs, arms the interrupt (MSI, MSI-X or INTx; `uirq::arm`), confines the function to its own IOMMU
   domain where there is one, and starts the driver process with a grant for that one function (*assigned*);
3. the driver sets the device up through `dev`, `cfg`, `map`, `dma` and `phys`, then registers its mailbox
   (`blk`, `nic`, `snd`, `usb`, or the screen). The supervisor sees the registered driver serving and moves the
   device to *active*.

A storage driver must answer its first request within the block layer's time-outs (10 s for reads and
writes, 30 s for flushes; KERNEL.md, "Block requests"). A driver that took the power contract (`drv_pm`) must
answer each suspend or resume request before the round's deadline, or it is ended and restarted.

**Shutdown.** When a driver ends, by exit, fault, `end`, a missed deadline or a hung request:

1. its grant is taken away (`udrv::ended`): the interrupt is disarmed, bus mastering is turned off in the command
   register, and the IOMMU blocks the function;
2. its DMA memory is freed only once the task is off every CPU. If the IOMMU did not confirm the block, the memory
   is kept until a later block succeeds;
3. the supervisor starts a new driver (back to *assigned*). After three restarts the device is *failed* and is
   left off.

When the device itself goes (an eject or a pull), `Drivers::stop` ends the driver without restarting it, and
the device becomes *removed*. Its volumes are synced and unmounted first when the slot asks to eject.

**I/O during revocation.** Block requests are posted by the kernel task one at a time, and removals and driver
restarts run on that same task, so a grant is never taken away while a request is in the driver's mailbox. A
request that is in flight when its driver dies or hangs is resent to the replacement (KERNEL.md). After a
removal, a later request for the device fails with an I/O error, and the file system above it has already been
unmounted. The hot-swap suite ejects a drive while an app is saving files to it without pause. The app's saves
before the eject work, the ones after it fail with an error, and the root disk and the next round of hot plug
behave as before.

## Suspend and resume (the power contract)

A driver that calls `drv_pm(DRV_PM_TAKE)` (ABI 1.20; `drv::pm_take`) answers the kernel's suspend and resume
requests itself. It checks once per pass of its main loop (`drv::pm_check`); the kernel wakes it when it posts
a request. Drivers take no messages, so the request comes through the same call.
- **Suspend.** Finish the request in hand, start no new DMA, answer, then leave the device alone until the
  resume.
- **Resume.** Set the device up from scratch, as if it had lost power, then answer with whether that worked.
Each step has a 3 s deadline. A driver that misses it, or answers that its device failed, is marked for
termination and supervisor-managed restart. A failed suspend round cancels S3 rather than assuming that
marking a process dead immediately stops its DMA; a failed resume also requests termination. The states,
the ordering against powerd's clients and `power check` are in [POWER.md](POWER.md). AHCI, NVMe, HD Audio,
xHCI, e1000, RTL8139 and virtio-net take the contract. The others are quiesced and restarted by the kernel
(the mailbox epoch) as before.

## Interrupts

A ring-3 driver never runs in interrupt context. The kernel programs the device's interrupt itself when it
starts the driver (`kernel/src/uirq.rs`), and an interrupt only ends the driver's current `sleep` early
(`proc::nudge`). A driver works the same with or without one; with one it can sleep longer when idle.

- **MSI** if the device has it: one of 16 vectors (0x50 to 0x5F), fixed delivery to CPU 0, edge-triggered,
  not shared. **MSI-X** otherwise: entry 0 gets the vector, every other entry is masked. **Legacy INTx** on
  the PIC as the last resort: the handler masks the (level-triggered, possibly shared) line and wakes every
  driver on it; the line is unmasked when one of them next sleeps, by which time it has acknowledged its device.
- The driver cannot reprogram any of this: `cfg` refuses writes to the MSI and MSI-X capabilities, and `map`
  leaves out the MSI-X table pages. (Without IOMMU interrupt remapping a device can still forge a message by
  DMA to the interrupt address range; this closes the path through the driver's own system calls.)
- A wake-up that arrives while the driver is awake is not lost: its next `sleep` returns at once. One the
  scheduler lock was too busy to deliver from the interrupt is delivered on the next scheduling pass.
- `drivers` shows each driver's interrupt and how many were delivered. Boot lines:
  `[ ok ] drivers: 00:03.0 (xhci) interrupt: MSI-X vector 0x53, wakes pid 5`.

Which drivers use them:

| Driver | Interrupt in QEMU | Turned on in the device | Idle behaviour |
|---|---|---|---|
| xHCI | MSI-X | IMAN.IE and USBCMD.INTE; IOC on transfer TRBs | sleeps 250 ms once the interrupt has been seen to work, else polls every tick |
| EHCI, UHCI | INTx | USBINTR; IOC on interrupt-transfer descriptors | the same |
| e1000 | INTx | IMS: received frames, link changes | sleeps 250 ms once proven; the kernel also wakes it for each frame it queues, and when there is room again for frames after its mailbox was full |
| AHCI, NVMe | MSI, MSI-X | not turned on | sleep 500 ms; the kernel wakes them for each request |
| HD Audio | MSI | not turned on | sleeps 500 ms; the kernel wakes it for each request |
| PS/2 | IRQ 1, 12 | yes | sleeps 500 ms once an interrupt was seen to wake it, else looks every 20 ms |
| Second serial port | IRQ 3 | IER: received bytes | sleeps 500 ms once proven, else looks every tick (also in loopback, which cuts the interrupt off) |
| Printer port | none | - | sleeps 500 ms; the kernel wakes it when there is something to print |
| virtio-gpu | MSI-X | used ring of the control queue | the kernel wakes it after each frame; it looks for displays that came or went every 250 ms. While it waits for the GPU it looks for 0.5 ms, then sleeps until the interrupt |
| Radeon | - | - | the kernel wakes it after each frame |

"Seen to work" (`drv::Rest`): a sleep that ended before its last timer tick, followed by news from the device.
Until then the driver keeps polling as before, so a machine whose interrupt routing does not work only loses
the saving, not input.

## virtio-gpu

`userland/src/bin/virtio-gpu.rs`, about 9 KiB once built:

1. Walks the device's virtio PCI capabilities, maps the BAR that holds them,
   resets the device and accepts `VIRTIO_F_VERSION_1`, plus `VIRTIO_GPU_F_VIRGL` (3D) when offered, and with it blob
   resources and kinds of contexts, for Vulkan.
2. Sets up control queue 0 (64 entries) in DMA memory, polled.
3. Reads the display size (`GET_DISPLAY_INFO`), creates a 2D resource in
   B8G8R8X8, attaches the kernel's screen buffer as its backing memory, and
   sets it as scanout 0.
4. Loops: asks the kernel what part of the screen changed, then sends
   `TRANSFER_TO_HOST_2D` and `RESOURCE_FLUSH` for that rectangle. When the
   kernel says the device must be set up again (after wake from sleep), it
   starts again from step 1.
5. With 3D, the GPU composes the screen: the scanouts show a texture only the GPU holds, and each change is
   copied into it on the GPU after step 4's transfer. A self-test read back pixel for pixel comes first; see
   [GRAPHICS.md](GRAPHICS.md#gpu-composition-stage-1-2026-12-23).
6. With blending, the driver also composes GPU layers: it maps the kernel's layer buffer (`screen` op 10),
   says so (op 7), and blends the layer of a window on its way over each changed rectangle (GRAPHICS.md, "Windows on a GPU layer").
7. The areas of a frame go out together, with one wait for the GPU. A device that is silent for 5 s is reset and set up again,
   then without 3D (GRAPHICS.md, stage 5).
8. Where the device takes Vulkan calls (capset 4, Venus) and has a window to the host's memory (`hostmem`), it offers four places
   for programs' GPU workers (`screen` op 12; the kernel checks that the window is a prefetchable BAR of this device) and passes their messages on, with
   descriptors apart from the display's. It wakes a worker with op 13. See [AGX.md](AGX.md), "Programs compute on the GPU".

On QEMU with `-vga none -device virtio-gpu-pci`, OVMF offers only a "Blt only"
graphics output with no framebuffer. The kernel then draws the desktop into a
RAM screen buffer and leaves showing it to the driver. With an ordinary VGA
card or a real PC's firmware framebuffer, the kernel draws straight to the
framebuffer and the virtio driver is not started.

**Several displays (mirrored).** The driver reads `num_scanouts` from the device configuration and sets the
same resource on every other scanout, so each display the host has shows the desktop; `RESOURCE_FLUSH`
updates all of them at once. A scanout whose host display reports a size shows the top-left part of that
size; one without (QEMU's extra outputs under `-display none`) shows the whole desktop. The boot log names
them (`[ ok ] virtio-gpu: 2 scanouts; the desktop is mirrored on scanout 1 (...)`). The `boot10` QEMU test
runs with `max_outputs=2`. These outputs are mirrored from the start. A monitor that is connected at
start (the host reports its display as enabled) is then offered to devd like one plugged in later, and
devd usually extends the desktop onto it (below).

**Display hot plug (hot-plug detect).** A monitor plugged into or pulled from an HDMI or DisplayPort
connector reaches the driver as virtio-gpu's display event: the device raises `events_read` and the host's
display list changes. The driver checks four times a second, clears the event, and reads the list again.

- An output whose monitor went away is turned off at once (`SET_SCANOUT` with no resource), and the kernel
  is told.
- What each monitor says about itself (its EDID) goes to the kernel as it is, at the start and with every change (`screen` op 11 with
  the output in bits 8-15 and which eight bytes in bits 16-23; the bytes are the second argument). GRAPHICS.md, "What a screen says
  about itself", tells what comes of it.
- For an output that gained a monitor, the driver reports the monitor's size (`screen` op 4). The kernel
  sends devd `display display<N> <W>x<H>`, and devd answers `bind display<N> extend` (its default),
  `mirror` or `none` (DAEMONS.md). The driver polls for the answer (`screen` op 5: 1 mirror, 2 dark, 3
  extend). With `extend` the output shows the screen buffer right of the primary output, at the monitor's
  size within the room the buffer has (`[ ok ] virtio-gpu: scanout 1 extends the desktop (1024x768 at
  x=1280 in the screen buffer)`), and the desktop grows onto it (GRAPHICS.md, extended displays). Only one
  output extends the desktop; for another the kernel answers mirror. With `mirror` it shows the desktop on
  the output, at the monitor's size or the desktop's, whichever is smaller. With `none` the output stays
  dark. Without devd, or after 10 s of silence, the kernel answers `mirror` itself.
- An output that keeps its monitor but changes mode follows the new size without asking (a mirrored one;
  an extended one keeps the size the desktop was given).
- When the extended monitor goes away, the desktop shrinks back to the primary output.
- A monitor connected at start-up is reported the same way once the first frame is shown. The kernel holds
  it until devd runs (at most 30 s after start, then it mirrors), so devd decides it too.
- The user can switch an output's role: `display <output> extend|left|right|above|below|mirror|dark`
  (`left`, `above` and `below` place the extended output on that side of the primary one; `extend` and
  `right` to its right; `by <pixels>` after it moves the output along that edge). The kernel sends devd
  `displayset display<N> <role>`; devd keeps the choice for monitors connected to that output later and
  answers at once (`bind display<N> <role>` or `none`). The driver, which checks for new answers about the
  outputs it shows, carries it out. Leaving extend shrinks the desktop back. `display` lists the outputs,
  their monitors' sizes and what each shows. devd keeps the choices in `/etc/aura/displays`, so they hold
  after a restart.
- After a wake from sleep the driver sets an extended output up again and keeps a dark one dark.
- Output 0, the primary, keeps the desktop whatever happens to its monitor.

Tested in the `monitors` suite. QEMU's VNC server on output 1 (`-vnc ...,display=gpu0,head=1`) sends the
desktop-size requests that stand in for plugging and pulling. The suite signs in, connects a monitor at 1024x768
(devd extends the desktop), drags the Terminal across onto it and checks that output 1 shows it, lists the
outputs with `display`, switches output 1 to mirror with `display 1 mirror` (output 1 then matches output
0), and disconnects it. It connects one at 800x600, which devd mirrors as chosen before, switches it back
with `display 1 extend`, and disconnects it. After the 160x120 monitor, it connects 1024x768 and restarts
the machine (`system_reset`): the driver reports the monitor at start, devd extends the desktop, the
extended output is dark at the sign-in screen and lit after sign-in. Before that restart it places the
output left of the primary (`display 1 left`) and then above it (`display 1 above`), dragging the Terminal
across each edge; after it, devd restores the placement above from its file. Last, a 160x120 monitor that devd leaves dark. Real HDMI
and DisplayPort hot-plug detect lines (on Intel, AMD or other GPUs) need those GPUs' own drivers, which
Aurora does not have, so it is not tested on real hardware.

## Screen size

The kernel lists the modes the firmware's graphics output offers. If the screen says which one it is made for (its EDID, read
from the firmware) and that has more pixels than the one the firmware has set, the kernel sets it. A line `mode
<width>x<height>` in `\aurora\display.conf` on the boot volume comes before that; a mode the firmware offers is then
set before the desktop starts (read with the firmware's file protocol, before the kernel has a heap). The
desktop lays itself out for the size it gets. `display` shows the current size, the setting and the modes
offered; `display mode 1920x1080` (admin; alias `xrandr`) stores the setting for the next start and
`display mode auto` removes it. `display mode firmware` (`mode firmware` in the file, which can be written on another computer if the
screen stays dark) leaves the firmware's mode as it is. The boot partition stays read-only: the one file the system may write on it
is this setting (`vfs::BOOT_SETTINGS`). The `display` QEMU suite starts at 2560x1600 and at 1024x768 from
the setting and stores one with `display mode`. How large things are drawn on it is another matter: see "The size of
everything" in [GRAPHICS.md](GRAPHICS.md).

## Radeon RV100

The `radeon-rv100-1.adp` package targets QEMU's
[emulated RV100](https://raw.githubusercontent.com/qemu/qemu/v10.2.1/hw/display/ati.c),
PCI `1002:5159`, and requires QEMU's subsystem `1af4:1100`. It does not claim a
matching physical PCI device without that subsystem. The driver writes the
emulated CRTC registers for a fixed 1280×800 BGRX mode, then copies changed
rectangles into VRAM on the CPU. It does not use GPU DMA, shaders, or a 3D API,
and is not a driver for modern AMD GPUs or a physical RV100 card.

Use `BOOT=media VGA=rv100 ./scripts/run.sh` to boot it in a VM, or
`ONLY=radeon ./scripts/qemu-test.sh` to verify it. The test stages both
packages, checks that only Radeon binds, and checks QEMU screendumps before
and after a real sign-in.

## How it is checked

Boot 10 of `scripts/qemu-test.py` boots from `target/aurora-install.img` with
`-vga none -device virtio-gpu-pci` and a blank root disk. It checks that:

- the driver is installed from the media and started;
- the sign-in screen and desktop appear (screendumps are taken through QEMU's
  virtio-gpu display, and must not be dark);
- `drivers` and `tasks` show it running as user `driver`;
- `end <pid>` gets it restarted with the screen back;
- after sleep and wake (ACPI S3) the device is set up again;
- a second boot reports "already staged";
- a change to the package's matching ID invalidates the signature. The
  altered package cannot replace the stored one and cannot start a driver
  on a blank root disk.

Real captures: [sign-in](screenshots/qemu-36-virtio-signin.png),
[drivers](screenshots/qemu-37-virtio-drivers.png),
[after a restart](screenshots/qemu-38-virtio-restarted.png),
[after wake](screenshots/qemu-39-virtio-after-sleep.png).

## Limits, plainly

- In user mode: the two virtual display drivers, the e1000 Ethernet driver, the AHCI (SATA) and NVMe
  storage drivers, the HD Audio driver, the xHCI, EHCI and UHCI USB drivers and the PS/2 keyboard and mouse
  driver. [USERSPACE-MIGRATION.md](USERSPACE-MIGRATION.md) has what moves next.
- Selection is boot-time PCI only. No live Plug and Play rebinding, driver
  update service, Windows `.sys` loading, or WDDM/KMDF/UMDF ABI compatibility.
- Device interrupts wake drivers but do not run driver code (see "Interrupts" below). The AHCI, NVMe and HD Audio
  drivers still poll inside a request; they do not turn their controllers' interrupts on.
- Except on virtio-gpu (GRAPHICS.md): 2D only, no 3D, no hardware cursor, one scanout, fixed
  1280x800 (the size the firmware set).
- Without a VT-d IOMMU a driver's device could still be told to DMA anywhere.
  Signing limits which programs may be drivers, and the kernel limits what
  they can map, but only the IOMMU confines the device itself.
- It has only been tested on QEMU. Native drivers for Intel, AMD or NVIDIA
  GPUs do not drive the desktop yet. The separate
  [Intel Haswell native bring-up image](NATIVE-GPU.md) probes firmware display
  state without taking over scanout.
- Neither display package exposes a codec engine to Player. GPU decoding
  needs a separate device backend with supported codec profiles, confined
  bitstream and surface DMA, and completion reporting. The current Player
  decodes on the CPU; SSE2 color conversion is not GPU decoding.

## e1000 (network, ring 3)

`userland/src/bin/e1000.rs` drives the Intel 8254x family (PCI 8086:100e, 100f,
10d3, 153a, 10ea; one signed package per ID, all carrying the same program).
The kernel no longer contains an Ethernet driver or a TCP/IP stack; the kernel's network
code (`drivers/stack.rs`: the firewall and the frame copy to `netd`) talks to the
program through a 132 KiB mailbox in the driver's DMA memory: a 4 KiB header
(magic, kernel-chosen MAC, link, speed, reset epoch and acknowledgement,
producer and consumer indices, heartbeat) and 32 transmit and 32 receive slots
of 2 KiB. The kernel treats everything the driver writes as untrusted: indices
are clamped, lengths checked, and the mailbox is reached only under the grant
lock, so a driver that dies leaves nothing dangling. The MAC is a fresh locally
administered address each boot, generated by the kernel and kept across driver
restarts and S3. After wake the kernel raises the epoch; the driver resets the
adapter and acknowledges, then DHCP runs again. Frames are polled; there are no
interrupts. Without an IOMMU a ring-3 driver can still make its device DMA to
any memory, so this move removes driver code from the kernel but is not DMA
isolation. The storage, sound and USB drivers have moved to ring 3 since (below).

## RTL8139 (network, ring 3)

`userland/src/bin/rtl8139.rs` drives the Realtek RTL8139 (PCI 10ec:8139), through the same `nic` mailbox as
the e1000 driver, so the kernel's network code and `netd` do not know which card is fitted. It uses the
memory-mapped registers (BAR 1), a 3-page receive ring in WRAP mode and the chip's four transmit slots, and
resets the receive ring when the chip reports an error. Its DMA buffers must lie below 4 GiB (the chip has
32-bit addresses); the driver refuses to start otherwise. The kernel now hands every Ethernet controller
(class 2, subclass 0) to the driver store and picks the package by PCI ID, so a new vendor needs only a
signed package; a controller without one is reported as `no driver package`. The `net` call names the card
(`eth0  Realtek RTL8139  link up`). Checked by the `nic-vendors` QEMU suite (DHCP and HTTP). Frames are
polled, as with the e1000.

## virtio-net (network, ring 3)

`userland/src/bin/virtio-net.rs` drives the virtio network card of most virtual machines (PCI 1af4:1041, and
the transitional 1af4:1000 through its virtio 1.0 capabilities; a legacy-only device is refused). It uses the
same `nic` mailbox. Only VERSION_1, MAC and STATUS are negotiated: no checksum or segmentation offloads, no
merged receive buffers and no control queue, so every frame is one 2 KiB buffer behind the 12-byte virtio-net
header. Two queues of 32 buffers: all receive buffers are posted at start and posted again once their frame
has been copied to the mailbox; transmit buffers are reclaimed from the used ring. Without the control queue
the device does not filter by address, so the kernel's per-boot address works unchanged (a host that filters
by the address it assigned would drop the replies; such hosts are not covered). Interrupts (MSI-X vector 0,
or INTx acknowledged by reading the ISR register) only wake the driver. Used-ring entries with an unknown
descriptor or an impossible length are skipped and their buffer is posted again. Checked by the `nic-vendors`
QEMU suite (`-device virtio-net-pci`).

## AHCI (storage, ring 3)

`userland/src/bin/ahci.rs` drives AHCI SATA controllers (PCI class 01:06:01).
It is the first storage driver outside the kernel. Unlike the packaged drivers
it is built into the kernel image (`BOOT_DRIVERS` in `kernel/src/bootdrv.rs`),
because the driver store and `/bin` are on the disk it serves. It is still
an ordinary signed program: the kernel checks its signature and the
revocation list before starting it, measures it into the boot PCR, and never
installs it in `/bin`, so nobody else can start it.

At boot the hardware scan marks each AHCI controller and starts one driver
process per controller (uid 900, the driver filter only). With an IOMMU the
controller starts in an empty DMA domain. The kernel serves the driver's setup
calls (`dev`, `map` of BAR 5, `dma`, and `blk` to register its mailbox) until it
reports ready, at most 10 s, then reads its disk table and mounts the root
volume through it.

The mailbox (`sysabi::blk`, 132 KiB) is a 4 KiB header plus a 128 KiB data
area:

- the header holds the magic, ready flag, reset epoch and acknowledgement, a
  heartbeat, a disk table (up to 8 disks: size in 4 KiB blocks, TRIM and SMART
  flags, port, model, serial), and one request slot (sequence, done, operation,
  disk, block, count, status, result);
- operations are read and write (up to 32 blocks), flush, TRIM and SMART health
  (returned as text lines);
- the controller moves data directly to or from the data area, so the driver
  copies nothing.

The kernel posts one request at a time, wakes the driver early from its idle
sleep, and waits. The driver is not trusted:

- the kernel checks every block range itself and reads only fixed offsets;
- it touches the mailbox only under the grant lock, so a driver that ends
  cannot free it mid-copy;
- health text is filtered to printable ASCII, 64 lines of 160 characters;
- a driver that crashes or is ended does not fail the file system: the request
  that finds it gone brings it back itself (every disk request runs on the
  kernel's main loop, which would otherwise wait on its own restart). It
  releases the old grant once the task is off every CPU, starts the
  replacement, answers its setup calls and sends the request again, waiting at
  most 15 s for the new driver to report ready. This matters because AuraFS
  treats a failed write during a commit as fatal until the next mount;
- a driver that stays alive but does not answer within 30 s fails the request
  with an I/O error instead of stalling the kernel. Restarts stop after three.

After wake from sleep the kernel first restores DMA remapping and the
application processors that user-mode drivers run on. It then raises the
mailbox epoch; the driver enables AHCI again, reprograms every port, checks each
disk with IDENTIFY, and acknowledges.

Limits:

- Requests are polled, one at a time per controller, so there is no command
  queueing (NCQ).
- SATA port hot plug is handled but untested: about once a second while idle
  the driver reads each port's link state. A disk that lost its link leaves
  its table entry, a new link gets a free entry (the other disks keep theirs),
  and the kernel unmounts or mounts it (see "Drive bays" below). It needs a
  hot-plug-capable port on real hardware. QEMU's AHCI cannot hot-plug disks,
  so no suite covers it. A port holding something other than an ATA disk is
  not probed again until its link drops.
- On a machine with one CPU, the driver runs only when the timer preempts the
  waiting kernel, so each request costs at least one 10 ms tick.
- The file systems are still in the kernel, so the kernel still sees every
  block; what moved out is the code that programs the controller and parses
  its replies.

## MegaRAID SAS (storage, ring 3)

`userland/src/bin/megasas.rs` drives LSI MegaRAID SAS controllers through their MFI interface (class 01:04,
vendor 1000, devices 0060 for the SAS 1078 and 0078/0079 for the SAS 2108), built into the kernel image like
the AHCI and NVMe drivers and served through the same `blk` mailbox. The driver brings the firmware to READY,
hands it a reply queue (MFI INIT), and sends SCSI commands straight to each physical disk (MFI PD SCSI I/O):
INQUIRY, READ CAPACITY (16), READ and WRITE (16), and SYNCHRONIZE CACHE. Disks are named `sas<target>`.
Completion is polled through each frame's status byte; no interrupts.

About once a second while idle the driver reads the controller's physical-disk list (DCMD PD GET LIST) again.
A disk that appears is set up in a free table entry, and one that is gone leaves its entry empty. The kernel
then asks devd and mounts the disk, or drops its volumes (see "Drive bays").

Limits: logical drives (RAID volumes) are not served, and firmware with a RAID personality may refuse I/O to
disks it does not expose to the host (JBOD). The controller's event notices (AEN) are not used; the list is
polled, because QEMU's model sends none. There is no TRIM (UNMAP) or SMART. Tested in the `sasbay` suite, on
QEMU's `megasas-gen2`. The SAS 1078 path (BAR 0, outbound message register) and real cards are untested.

## Drive bays (disk hot plug on SATA and SAS)

`kernel/src/ubay.rs` watches every SATA and SAS controller after boot. Its driver raises the mailbox's change
counter (`blk::O_CHANGES`) when its disk table changes, and the kernel compares the table with the disks it
knows.

- A disk that left has its volumes dropped. Run `eject <volume>` first: it syncs and detaches the volume,
  as for a USB stick.
- A disk that arrived is offered to devd (`disk <name> <bus> <MiB> <model>`). devd answers
  `bind <name> sata-disk | sas-disk` or `none`. The kernel checks the name against the controller's kind and
  mounts the disk. Without devd, or after 10 s of silence, the kernel mounts it itself.

The `sasbay` suite covers a disk present at boot, a disk plugged in, ejected and pulled, and a disk pulled
while still mounted.

### Controller cards in PCIe hot-plug slots

A SATA (AHCI) or MegaRAID SAS controller card can also arrive in a PCIe hot-plug slot. devd names its driver
(`ahci` or `megasas`), and the kernel checks the name against the card. Then the kernel places every memory
BAR the card has in the slot's window. The MegaRAID 2108 uses BARs 1 and 3; AHCI uses BAR 5. It starts the
driver confined by the IOMMU, as for a card present at boot, and makes the card a drive bay of its own. Each
disk on the card, at once or later, is offered to devd and mounted.

The card's disks are named after its kind with a letter when a controller of that kind already exists, so
`sasb4` is target 4 on the second SAS controller. The slot's eject button (QEMU `device_del`) syncs and
unmounts every disk on the card, stops the driver, and turns off the slot's power. A card pulled without an
eject has its volumes dropped.

Tested in the `sasbay` suite: a MegaRAID card with a disk added after it, then an AHCI card with no disks,
each ejected. QEMU's AHCI disks cannot be hot-plugged, so a disk on a hot-plugged AHCI card is untested.

## NVMe (storage, ring 3)

`userland/src/bin/nvme.rs` drives NVMe controllers (class 01:08:02) the same way: built into the kernel
image, one process per controller, the controller confined by the IOMMU, and the same `blk` mailbox. The
driver sets up the admin queue and one I/O queue pair in its own DMA pages, then identifies the controller
and namespace 1. It serves:

- reads and writes of up to 32 blocks in one command, through a PRP list over the mailbox's data area,
  within the controller's largest transfer (MDTS);
- flush;
- Dataset Management with Deallocate (TRIM);
- the SMART / Health log, as text.

The disk table also carries the sector size and firmware revision.

Which driver a device hot-plugged after boot gets is devd's choice (see DAEMONS.md), checked by the kernel against
the driver's signed identity before it binds. A drive hot-plugged into a PCIe slot gets its own driver process once the kernel has given it a memory
window. An eject stops that process before the slot's power goes off, and a drive pulled out without an
eject stops it too, so neither is restarted. After wake from sleep the driver resets the controller and
sets its queues up again in the same memory.

Limits: namespace 1 only, one I/O queue with one command in flight, polled.

## HD Audio (sound, ring 3)

`userland/src/bin/hda.rs` drives the first Intel HD Audio controller (class 04:03). It is built into the
kernel image like the storage drivers, started after them, and confined by the IOMMU. It owns the
controller: reset, the CORB and RIRB verb rings, the codec walk (an output pin, speaker first, then
headphones, then line out, the DAC that reaches it directly or through one mixer, powered and unmuted,
EAPD on) and one 48 kHz 16-bit stereo output stream.

The kernel and the driver share one mailbox in the driver's DMA memory (`snd`, call 0x8A, layout
`sysabi::snd`): a header page, a page for the positions the controller stores (its DMA position buffer), and the 512 KiB
PCM ring the stream plays from. The kernel posts one command at a time (start, stop, volume, codec id). It reads fixed offsets
only, checks the stream index and filters the setup log.

**Mixing.** The ring and the positions are lent to `soundd`, a daemon under initd that mixes what programs play
([ADR 0013](adr/0013-sound-mixed-by-a-daemon.md)); no sound goes through the kernel. A program opens a stream with the call
`sound` and writes 48 kHz stereo into memory it shares with `soundd` (`abi/soundipc.rs`, `userland/src/sound.rs`). `soundd`
puts all there is into the card's ring, up to 2.7 s ahead, and mixes anew what the card has not reached yet when
a stream starts, stops or changes. While the screen reader speaks, the others are 12 dB quieter. A stream that plays alone reaches
the card bit for bit. The card stops a second after the last sound. If `soundd` ends, the kernel stops the card, and the next
`soundd` goes on where the streams are. `services` says how many streams are open.

**Volume.** One of the amplifiers on the way from the DAC to the pin sets how loud it is: the one with the widest
range, as its capabilities say; the others stay at 0 dB (`userland/src/amp.rs`, host-tested; `volume: 74 steps at node 2`
in the log). 100 percent is 0 dB, never more, and each
percent less is half a decibel, as far as the amplifier goes; 0 percent and mute are silent. The kernel holds the volume
and writes it into the mailbox (`O_VOLUME`) before it asks for `OP_VOLUME`, so a driver that starts anew, and the card
after sleep, have it before anything plays. A codec without such an amplifier says so, and the desktop shows that there
is no volume control. Everything that plays goes through it, the screen reader's voice too.

**Recording.** The driver also sets up a capture path: an ADC (input converter) that a microphone pin
reaches, or failing that a line-in or other input pin, directly or through one selector or mixer; powered,
input amplifiers unmuted at 0 dB, pin input enabled. The first input stream captures 48 kHz 16-bit stereo
into a 128 KiB capture ring after the playback ring, and the controller writes its position into the same
position buffer, so the kernel reads exactly what is new. `record <file.wav> [seconds]` (1 to 60, default 5;
alias `arecord`) creates the file at once with the caller's rights, so a refusal comes before any sound is
taken, then returns: the kernel drains the ring on every main-loop pass and writes the WAV file as the caller
when the time is up (`[ ok ] audio: recorded N ms (B bytes, peak P) into ...`). Apps may never record, every
recording is in the audit log, and one recording runs at a time. The controller is kept out of D3hot while
recording.

A driver that ends is restarted like the others; the next call sees the new process and starts from a
silent ring. After wake from sleep, or from D3hot, the kernel raises the mailbox epoch and the driver sets
the controller and codec up again.

Limits: one output and one capture stream of the card, fixed 48 kHz stereo, sound is up to 50 ms late, one volume for all that plays, no input gain control, no
recording indicator on screen yet (the log and the audit trail only), polled.

## Storage durability boundaries (GPT hardening)

- USB mass-storage flushes now require a successful SCSI SYNCHRONIZE CACHE
  status. One transient failure can be retried; a second failure is reported
  as I/O error, including on devices that do not implement that command.
  Such devices are not assumed to be write-through without evidence.
- Legacy ATA PIO verifies the final status of reads, writes and flushes
  (including ERR, DF and a disconnected bus), and rejects requests crossing
  the LBA28 limit. USB READ/WRITE(10) checks the complete 32-bit sector span.
- A failed filesystem sync or root-device flush cancels S3 before any driver
  suspend request. The power-state machine returns to Running and reports
  failure to the caller; persistent power-setting writes also report sync errors.
- The power-cut QEMU workflow is included in the overflow-check CI matrix.
  QEMU forced termination and host write-back fault models do not replace
  power interruption tests on physical drives or controllers.

## xHCI (USB, ring 3)

`userland/src/bin/xhci.rs` drives the xHCI controller (class 0C:03, interface 30). It is built into the
kernel image like the storage and sound drivers, started after them, and confined by the IOMMU. It owns the
controller: BIOS hand-off, reset, scratchpad, command and event rings, port reset, Enable Slot / Address Device and
transfers. Every address the controller sees is a device address of the driver's DMA memory.

Everything above the controller is shared by the xHCI, EHCI and UHCI drivers:
- `userland/src/usbbus.rs`: descriptors, Set Configuration, hubs (up to five deep), hot plug on root ports and
  behind hubs, HID boot keyboards, mice and tablets, and mass storage (SCSI INQUIRY, READ CAPACITY with
  unit-attention retry, READ(10), WRITE(10), SYNCHRONIZE CACHE). A device may have several of these at once, one per
  interface: a wireless receiver is a keyboard and a mouse, and often keys for the sound and settings besides, which are
  left alone. Up to four interfaces with input are read per device, and one stick or printer. A driver is chosen for each
  interface; devd sees the second and later ones as `<port>:<interface>`.
- `userland/src/pointer.rs`: what a pointing device says about its movements. The driver reads the HID report
  descriptor for the places of the buttons, the axes, the wheel and the sideways wheel in a report, so a mouse with a
  wheel or fine steps works, and so does a tablet, which reports places instead of movements. A mouse whose
  descriptor cannot be used speaks the boot protocol (three buttons, no wheel). Keys for
  the sound (louder, quieter, mute, play) that a keyboard, a headset or a remote control reports as consumer controls are
  found in the same descriptor, whether they are bits, a range or a list of usages. Any other HID device is listed as
  `not a keyboard or mouse; not used`.
- `userland/src/usbmsc.rs`: the wrappers of the Bulk-Only Transport. A command is done only when its own status
  says so and every byte came. After anything else the stick is reset as the class specification (5.3.4) says and
  the command is sent again, a bounded number of times.
- `userland/src/usbdesc.rs` reads descriptors, and `usbcore.rs` has the DMA arena and the two mailboxes.

The devices are not trusted. The fuzz target `usbbus` runs these files against devices that misbehave, and the QEMU
suite `usb` copies files over sticks that make every third command fail, on all three controllers, and plugs sticks
in and out of root ports and hubs. The same suite types and scrolls with a receiver on each controller and presses its volume keys (QEMU patch
0005, `aurora-usb-receiver`: a keyboard, its volume keys with reports of their own, and a mouse whose reports have a
number and 12-bit movements).

The kernel and the driver share two mailboxes:

- `usb` (call 0x8B, layout `sysabi::usb`): a ring of 64 input records of 8 bytes and the device list as text, which
  `usb` prints. A keyboard's record is its HID boot report, which the kernel turns into key presses. A pointing
  device's is a `usb::Motion`, the same for every device: the buttons, how far or where, and the wheels. Keys for the
  sound are two bytes: which of four went down, and which were let go. The kernel
  reads only fixed-size records and printable text.
- `blk` (call 0x89): each USB stick is one disk of the disk table, served like any other `ublk` disk, so
  block ranges are checked by the kernel and the block cache sits in front of it. A stick that arrives or
  leaves (port status change) changes the table and raises its change counter; the kernel mounts the new
  stick as `usb<slot>` or drops the one that left.

A driver that ends is restarted like the others; a disk request in flight is sent again to the
replacement, and sticks that are still plugged in keep their mounts. After wake from sleep the kernel
raises both mailbox epochs and the driver resets the controller and enumerates the bus again.
The lights of keyboards (`O_LIGHTS`, set by the kernel) are sent to every keyboard when it is found and when they change
(SET_REPORT); one that refuses is not asked again.

Limits: one xHCI controller, polled (input is read every 5 ms when the bus is idle), 512-byte-sector sticks
only, no isochronous transfers.

## EHCI and UHCI (USB 2.0 and 1.1, ring 3)

`userland/src/bin/ehci.rs` and `userland/src/bin/uhci.rs` drive EHCI and UHCI controllers, one process per
controller, built into the kernel image and started after the xHCI driver. They share the bus code above and serve the same `usb` and `blk` mailboxes as the xHCI driver; their sticks are named
`usb-e<n>-<address>` and `usb-u<n>-<address>`.

EHCI uses its memory BAR: an asynchronous schedule with one work QH for control and bulk transfers and a
periodic schedule with one interrupt QH per HID device. It drives high-speed devices; full- and low-speed
ones belong to companion controllers. UHCI is programmed through I/O ports: each access is a `pio` call
(0x8C), which the kernel allows only for ports inside the controller's own I/O BAR. Its frame list, QHs and
TDs live in the driver's DMA memory. Both controllers use 32-bit device addresses, so a driver whose DMA
memory lies above 4 GiB stops with a log line.

Limits: polled; no split transactions (a full- or low-speed device behind a high-speed hub on EHCI is
listed but not used).

## USB cameras (detected only)

The USB host drivers read every device's whole configuration descriptor; for one with a video interface
(`userland/src/uvc.rs`, included by all three) they parse the UVC class descriptors: the video control
header (UVC version) and, on the video streaming interface, each format (uncompressed YUY2, NV12 and other
FourCCs, MJPEG, frame-based H.264) with its frame sizes and fastest default rate. `usb` then names the device
as, for example, `UVC 1.10 camera: YUY2 640x480..1280x720 @30, MJPEG 1920x1080 @15; detected only, no video
streaming yet`. Streaming needs isochronous (or bulk) video transfers and the UVC probe and commit
negotiation, which no driver does yet; QEMU has no USB camera to test them against. The parser has host
tests (well-formed webcam descriptors, broken and truncated ones).

## PS/2 keyboard and mouse (i8042, ring 3)

`userland/src/bin/ps2.rs` is built into the kernel image and started after the USB drivers. The i8042 is
not a PCI function, so its grant is made by hand (`udrv::start_ps2`, address `PS2_BDF` = ff:ff.255, which no
PCI function can have): ports 0x60 and 0x64 through `pio`, no configuration space, and DMA memory only for
the mailbox it shares with the kernel (the controller does no DMA, so the IOMMU is not involved).

- **Set-up.** The driver flushes the controller, turns on both ports' interrupts and translation to
  scancode set 1, enables the mouse port and sends the mouse F6 (defaults) and F4 (stream). Between them it sets the
  sample rates 200, 100 and 80, after which a mouse with a wheel says so (identity 3) and sends 4-byte packets. Boot
  line: `[ ok ] ps2: i8042 keyboard and mouse on IRQ1/IRQ12, served by the ring-3 ps2 driver (N ms)`.
- **Interrupts as wake-ups.** The kernel's IRQ 1 and 12 handlers no longer read the data port. They add
  the interrupt's timing to the entropy pool and wake the driver (`proc::nudge`); the byte stays in the
  controller, and the edge-triggered line stays quiet until the driver has read it. The driver also wakes
  every 20 ms on its own, so a missed wake-up costs at most that.
- **Input to the kernel.** The driver writes the keyboard's raw bytes into the input ring of a `sysabi::usb` mailbox
  (`KIND_PS2`), up to 12 per entry. The mouse's packets it reads itself (`pointer.rs`) and passes on as
  `usb::Motion` records, like the USB drivers. A pause of half a second inside a packet starts a new one, so a lost
  byte cannot shift the rest. It never overwrites an entry the kernel has not taken: while the ring is full it leaves
  the bytes in the controller and the devices hold the rest. The kernel (`ups2::poll`, every main-loop pass) feeds
  them to `keyboard.rs`, which decodes scancodes, and `mouse.rs`, a queue.
- **Lights.** The kernel writes what keyboards are to show (`O_LIGHTS`: Caps Lock) into the mailbox and wakes the driver when
  that changes. `kbdlights.rs` tells the keyboard (0xED, then a byte), without the driver waiting: the keyboard's answers
  come between the bytes of keys. One that asks for a byte again gets it three times; one that does not answer within half a
  second is left alone.
- **Crash and resume.** A driver that ends is restarted (up to three times; devd decides for drivers started after boot, see DAEMONS.md) and sets the controller up
  again. After S3 the kernel raises the mailbox epoch and wakes the driver, which does the same.

Limits: one controller, the fourth and fifth buttons of a mouse are not asked for, the US layout table is in the kernel.

## Printers (printd, IPP, USB)

Printing to a printer on the network goes through `printd`, the print daemon (a port daemon under initd, see
[DAEMONS.md](DAEMONS.md); protocol in `abi/printipc.rs`). It speaks IPP/1.1 over HTTP (RFC 8010, 8011; the
`printproto` crate), which nearly every network printer of the last fifteen years and every CUPS server
understands.

- **Printers.** An admin adds one in Settings > Printers, or by name and address: `print add office
  ipp://10.0.2.2:47631/ipp/print` (port 631 when none is given). The list is `/etc/aura/printers`, one
  `name<TAB>address` per line, the first the default (`print default <name>` changes it); `print printers` shows
  it, `print remove <name>` takes one out. Adding asks the printer what it is (Get-Printer-Attributes): its name,
  state, whether it accepts jobs and the formats it takes, shown in `print status`; `print check <name>` asks
  again. It also says what can be chosen for a job, which `print printers` shows in words.
- **What is chosen for a job.** Copies, pages (`1-3,5`, `4-`), both sides (turned on the long or the short
  edge), greyscale and the paper: in the print sheet of Files and Notes, which programs can open too (`SURF_PRINT`, ABI 1.36; Text Editor, Pictures and PDF Viewer do), or as words after the file, `print
  report.pdf copies 2 pages 1-3 two-sided grey paper a4`. They go to the printer as attributes of the job
  (`copies`, `page-ranges`, `sides`, `print-color-mode`, `media`), only those that were chosen. What the printer said
  it cannot do is refused before anything is sent; a printer that never said is asked for it. One that prints
  without something of it says so (RFC 8011, 4.1.7), and the notice of the finished job tells which. The printer
  does the work: a file is sent as it is, whatever was chosen. What is drawn here is the exception.
- **Text and pictures.** Most printers of the last ten years take no text files and no PNG, only PDF, JPEG and pages as pictures. A printer
  that names no `text/plain` but PWG raster (PWG 5102.4), or only Apple raster (`image/urf`, what AirPrint asks for), gets a text file as pages: `printd` lays it out
  (`gfx::paper`: 9.5 point JetBrains Mono with the other alphabets of the desktop, 15 mm margins, lines broken between
  words, form feeds, name and page number at the foot if there is more than one) and draws it while it is sent, one
  line of text high at a time, so a long text needs no more memory than a short one. Chosen pages, copies and empty
  backs are made here, and backs are turned the way the printer says it needs (`pwg-raster-document-sheet-back`). At
  300 dots per inch if the printer has them, in grey if it takes grey; otherwise with what comes nearest. The
  page headers are those CUPS writes, byte for byte, in both kinds of raster. A printer nothing was heard from is asked first what it takes. If
  the connection ends after pages were sent, the job fails and is not tried again: some may be printed.
  A picture of a kind the printer does not take (PNG and BMP nearly always, JPEG rarely) goes the same way
  (`gfx::paper::Photo`, `pictures::page`): one page, in the middle, turned if it is larger that way, 10 mm from the edges
  or 72 of its pixels an inch, whichever is smaller; in colour if the printer takes that and greyscale was not chosen. Up
  to 3 million of its pixels are kept, about 200 an inch on A4. It is read 20 ms at a time, so `printd` answers meanwhile,
  and a damaged one is refused before anything is printed.
- **PDF documents.** A printer that takes PDF gets the file. For one that takes only pages as pictures (PWG raster), `printd` has them drawn
  by a `pdfd` of its own ([ADR 0014](adr/0014-pdf-documents.md)): it does not read the document itself. The pages come in strips of
  at most 2 MiB and go out as they come, at the printer's resolution, so the first one is on its way before the last is drawn
  (`gfx::paper::Leaves`). A page as large as the paper (2 mm more or less) is printed in full size, another one in the middle, made
  smaller if it has to be, 5 mm from the edges, and turned if the paper stands the other way. Chosen pages, copies, both sides and grey
  work as for text. A document with a password fails with that reason: only a printer that reads PDF can ask for it. One that is
  damaged fails before anything is sent.
- **Jobs.** `print <file>` sends to the default printer, `print <file> on <name>` to another, `on lpt` to the
  parallel port (the only printer when no network printer is listed). The file is read with the asker's rights
  and clearance, as for the parallel port, and its format comes from its extension (`text/plain`,
  `application/pdf`, `application/postscript`, `image/png`, `image/jpeg`, PWG and URF raster, otherwise
  `application/octet-stream` for the printer to recognise). The answer names the job number; the job runs
  in the background. `print status` lists the jobs waiting and the last eight done, and the printers heard
  from.
- **Retries.** A printer that is busy (IPP `server-error-busy`, `service-unavailable`, `not-accepting-jobs`,
  HTTP 503) or does not answer is tried again, 3 s apart, four times in all; any other refusal (a format it
  does not take, a bad request) fails the job at once with the printer's reason in words. An admin cancels a
  job still waiting with `print cancel <job>`.
- **Long documents** (over 4 MiB, up to 512) are neither read whole nor copied. The kernel holds the file open as it is at that moment
  ([ADR 0008](adr/0008-aurafs-held-files.md)), so it may be changed or deleted while the job waits, and `printd` asks for the parts it sends or
  draws next, 256 KiB each. It keeps the last eight. The file is given back when the job is over, or when `printd` ends. If the disk
  is taken out before, the job fails and says that its file cannot be read any more. Pages are drawn here only of texts up to
  4 MiB and PDF documents up to 64 MiB; the parallel port takes 4 MiB.
- **Limits.** At most 16 long documents and 16 MiB of short ones wait. A restarted `printd` starts with
  an empty queue: jobs waiting in it are lost (the log names them only by number).
- **Privacy.** The log names jobs by number, size, format and printer; never their content.
- **Finding printers.** Find in Settings > Printers, or `print find`, asks by multicast DNS for `_ipp._tcp` and `_ipps._tcp` (plain and over
  TLS). A printer that announces both is listed twice, once per address.
- **Encrypted printers.** `ipps://` is TLS 1.3, or 1.2 for printers that have no newer one (`tls/`, see
  [TLS for programs](ROADMAP-STATUS.md#tls-for-programs)). The printer signs with a P-256 key, or with an RSA key of
  2048 to 4096 bits. An admin confirms the certificate once, by its
  SHA-256: Settings shows all of it, and Trust takes the one that was shown and no other. Jobs go before checks, so
  a printer that is switched off does not keep a job for another one waiting.
- **On USB.** A printer that is plugged in is there without a search: a notification says so, and `print found` and Settings list it, with
  an address made of its vendor, product and serial number (as a 16-bit number), so it is known again on another port:
  `ippusb://03f0-1234-1a2b/ipp/print` or `usb://04f9-0042-1a2b`. Adding it is an administrator's, as with the others.
  - *How it is reached.* The driver of its controller holds the pipes (`userland/src/usbprn.rs`, for xHCI, EHCI and UHCI), and `printd`
    speaks with the printer over a channel to that driver. The kernel says which printers there are and makes the channel
    (`kernel/src/usbprn.rs`), and then has no part in it: no document goes through the kernel. A driver may read, write
    and close the channel it was given, and cannot make one.
  - *IPP over USB* (interface protocol 4, which most printers since about 2012 have) is what is spoken over the network, over a pipe: the same
    requests, options and pages. A pipe has no end, so answers need a length, and what an earlier request left in it is
    thrown away first.
  - *Others* print what they are sent. What languages one reads is in its IEEE 1284 device ID. PDF, PostScript and PWG
    raster go to one that reads them; text, pictures and PDF go as pages that are drawn here, in PWG raster, PCL 5 or Apple raster
    (`printproto::pcl`: grey as spots of dots, 300 dots per inch, the page sizes PCL has a number for). Copies, sides,
    paper and grey are set in PJL (`printproto::plain`). A document it does not read is refused, as it would come out as
    pages of signs. Printers whose driver does the work (GDI, host-based) or that read only PCL XL cannot be used.
  - *When it stops.* Out of paper, off or not ready: the job waits up to 15 minutes, `print status` says for what, and whoever
    printed gets a notification. If it is unplugged after something was sent, the job fails and is not tried again.
    `print cancel` works while a job is sent; the printer is reset then, so that it forgets the first half.
- **Not done.** Printers that know only TLS 1.1 or older ciphers (CBC), PCL XL, the
  ink and fault messages of printers on USB that speak no IPP. The `print` suite tests against `scripts/ippprinter.py`, an IPP printer written apart from
  `printproto`, which reads the pages it gets and checks how many lines are on them. The `usb-print` suite has printers on all three kinds of USB controller
  (`-device aurora-usb-printer`, a patch to QEMU, with `scripts/usbprinter.py`, which reads PCL, behind it). The fuzz target `paper` lays out and draws any
  text and any picture. No physical printer has been tried.

## Printer port and second serial port (LPT1, COM2, ring 3)

`userland/src/bin/lpt.rs` and `userland/src/bin/uart.rs` are built into the kernel image and started after
the PS/2 driver, but only when a chip answers: the printer port's data latch must read back what was
written, the serial port's scratch register must hold a value. Like the i8042 they are not PCI functions;
`udrv::start_chr` makes their grants by hand (addresses `LPT_BDF` ff:fe.0 and `COM2_BDF` ff:fd.0): eight I/O
ports (0x378 or 0x2f8) through `pio`, no interrupt (the drivers poll, every 10 to 20 ms when idle), and DMA
memory only for the mailbox. COM1 stays the kernel's own log and is not given to any program.

- **Mailbox** (`sysabi::chr`, `usb` op 1): a 4 KiB header (magic, ready, kind, port status, ring indices,
  reset epoch and acknowledgement, error count, mode), an 8 KiB transmit ring the kernel fills and the
  driver drains, and a 4 KiB receive ring the other way. The kernel keeps up to 4 MiB per device in its own
  queue and moves it into the transmit ring as room frees up (`uchr::pump`, every main-loop pass). Indices the
  driver writes are checked against the ring sizes.
- **Printer.** The driver resets and selects the printer, then hands each byte over with the classic
  handshake (wait until not busy, put the byte on the data lines, pulse STROBE). A printer busy for 10 s
  counts as a stall and the byte is retried. `print <file>` reads the file with the caller's rights and
  clearance (an app may not print), turns LF into CR LF for plain text and passes anything else (PCL,
  PostScript, ESC/P) unchanged; `print status` shows ready, busy, offline, error or out of paper.
- **Serial.** 115200 baud, 8N1, FIFOs on. Received bytes go into the receive ring; when the ring is full they
  stay in the chip. `serial test` sets the mailbox mode to loopback (the chip's internal loopback, MCR bit 4),
  sends a pattern, checks it comes back intact and turns loopback off. `serial send` and `serial read` are
  admin only.

Limits: one printer port, compatibility mode only (no ECP/EPP, no bidirectional status beyond the five
status lines), no printer languages or spooling across reboots; one extra serial port at a fixed speed, no
flow control.

## IPMI (power supplies and fans behind the BMC, ring 3)

`userland/src/bin/ipmi.rs` drives a PCI IPMI system interface in KCS mode (class 0C:07:01), the path a
server's operating system uses to reach its baseboard management controller (BMC). It is built into the kernel
image and gets the interface's I/O ports and one page for its sensor mailbox (`sysabi::sensor`, registered
with `usb` op 2, ABI 1.25).

1. It asks the BMC who it is (Get Device ID).
2. It walks the BMC's sensor data records (Reserve SDR, then Get SDR in 16-byte pieces, as many BMCs
   require) and keeps the power-supply sensors (type 08h) and fan sensors (type 04h). Both compact and full
   records are read, and a fan's reading is converted with the record's M, B and exponents.
3. Once a second it reads each of those sensors (Get Sensor Reading).
   - A power supply is *absent* when its presence bit is clear, *failed* when its failure bit is set, and
     *without input power* when its input-lost bit is set.
   - A fan is *absent* when its reading is unavailable, and *failed* (stopped) at 0 RPM.
   - Any change of state, or a fan speed moving by more than a tenth, goes into the table, and the change
     counter is raised.

The kernel (`kernel/src/usensor.rs`) compares the table with what it knew. It reports a part pulled out,
failed, or without input power. After each change it reports what is left: "2 of 2 power supplies working;
redundant", "1 of 2 ...; redundancy lost", or "2 of 3 fans turning". A part put in is offered to devd
(`part <name> psu|fan <state>`), which answers `bind <name> psu` or `fan` (DAEMONS.md). The kernel checks the
role against the part. Without devd, or after 10 s of silence, the kernel gives the role itself.

KCS is polled; there are no interrupts or BMC event messages (the System Event Log is not read). Every
request waits at most 3 s for the BMC. After a failure the interface is put back to idle with the KCS abort
sequence.

Tested in the `bmc` suite. QEMU's `pci-ipmi-kcs` is connected to `ipmi-bmc-extern`, and the test itself
plays the BMC on a Unix socket (OpenIPMI's "VM" protocol), with two power-supply bays and three fans. One
power supply goes into the empty bay, devd gives it the `psu` role, and the server becomes redundant. A
power supply loses its input and gets it back. One fails and is pulled out. A fan stops, is pulled out, and a
new one goes in.

Not tested: real BMCs (their SDRs are larger, and some answer only after retries), the BT and SSIF
interfaces, and ISA KCS without a PCI function. Nothing reaches powerd yet: power-supply redundancy is
reported, not acted on (no throttling when it is lost).

**SFP and SFP+ transceivers** are not supported. A transceiver's presence and identity (SFF-8472 EEPROM at
I2C addresses A0h and A2h) are read by the network card it plugs into. None of Aurora's network drivers
(e1000, RTL8139, virtio-net) drives a card with SFP cages, and QEMU emulates none.

### HDA command-ring recovery and UHCI resume
HDA halts stream DMA and both codec-command rings before acknowledging
suspend, and PCI mastering stays disabled until reset and the new DMA
addresses are programmed. The polled RIRB enables per-response status
and acknowledges each reply; global controller interrupts remain off.
This prevents response-credit exhaustion across repeated codec operations
and lets a replacement driver initialise without using the previous
instance's DMA addresses. Responses from other codecs or unsolicited
events are not accepted as solicited command results.

UHCI joins the driver power contract. It disables interrupts, halts the
controller and turns off bus mastering before acknowledging suspend.
The kernel does not set its PCI master bit during S3 restore: the driver
sets it only after restoring the frame list and queue heads. A failure to
halt or disable mastering is an incomplete handshake, not permission to
sleep.
