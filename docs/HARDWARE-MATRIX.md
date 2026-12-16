# Hardware matrix

Roadmap Phase 0. Statuses:

- **Tested (emulated):** a QEMU suite in `scripts/qemu-test.py` exercises the
  device and fails if it misbehaves.
- **Partially tested:** some paths have run (probe, read-only, one direction),
  but not the full function.
- **Untested:** code exists, but no test has run it.
- **Unsupported:** no driver.

**No AuroraOS image has been run on a physical PC.** Every "tested" row below
means tested under QEMU 8.2.2 + OVMF 2024.02 on the q35 machine, without KVM.
Emulated devices model the register interface but not real timing, errata,
firmware quirks or power behaviour. The physical-hardware programme in
[ROADMAP.md](ROADMAP.md) (Phase 3) is not started.

## Platform

| Area | Status | Evidence | Notes |
|---|---|---|---|
| x86-64 UEFI boot (OVMF) | Tested (emulated) | every suite | Secure Boot keys not enrolled in tests |
| SMP (4 CPUs) | Tested (emulated) | `process`, `task-manager`, main boot 1 | TCG serialises CPUs; real contention untested |
| ACPI tables, power button, GPEs | Tested (emulated) | `acpi` | |
| ACPI S3 sleep/wake | Partially tested | main boot 4 | With this QEMU/OVMF pair the firmware cold-boots instead of resuming; recorded as `[limit]` |
| Thermal and battery | Untested | — | QEMU exposes none |
| Intel VT-d IOMMU | Tested (emulated) | `iommu` (`intel-iommu`) | AMD-Vi unsupported |
| TPM 2.0 (TIS) | Tested (emulated) | `attest`, `fde` (`tpm-tis` + swtpm) | CRB interface unsupported |
| PCIe hot plug | Tested (emulated) | `hotswap` (`pcie-root-port`) | |
| PCIe link inventory | Partially tested | `pcie-links` | Read-only, no link training |
| USB4 / Thunderbolt / OCuLink | Partially tested | `pcie-links` | Policy and inventory only; no tunnels opened |

## Storage

| Device | Driver (ring) | Status | Evidence |
|---|---|---|---|
| NVMe | `nvme` (3) | Tested (emulated) | `storage`, `fde`, `hotswap`, `swap-partition` |
| AHCI SATA | `ahci` (3) | Tested (emulated) | main boots, `storage` |
| ATA PIO (IDE) | `ata.rs` (0) | Tested (emulated) | main boots |
| USB mass storage (BOT) | xHCI/EHCI/UHCI (3) | Tested (emulated) | main boots 4 and 8 |
| SMART, TRIM | `nvme`, `ahci` | Partially tested | QEMU returns synthetic data |
| SD/MMC, UAS, virtio-blk | — | Unsupported | |

## USB and input

| Device | Driver (ring) | Status | Evidence |
|---|---|---|---|
| xHCI | `xhci` (3) | Tested (emulated) | main boots (`qemu-xhci`) |
| EHCI, UHCI | `ehci`, `uhci` (3) | Tested (emulated) | main boots |
| USB hubs | USB core (3) | Tested (emulated) | main boots (`usb-hub`) |
| USB keyboard | USB core (3) | Tested (emulated) | `usb-kbd` |
| PS/2 keyboard and mouse | `ps2` (3) + decode in ring 0 | Tested (emulated) | main boots |
| USB video (UVC) | `uvc.rs` (3) | Untested | QEMU has no UVC device |
| USB audio, HID beyond keyboard/mouse, Bluetooth | — | Unsupported | |

## Network

| Device | Driver (ring) | Status | Evidence |
|---|---|---|---|
| Intel 82540EM, 82545EM (e1000); 82574L, 82577LM, I217-LM (e1000e) | `e1000` (3) | Tested (emulated) | main boot 5, `nic-vendors`, `firewall`, `vpn` |
| Realtek RTL8139 | `rtl8139` (3) | Tested (emulated) | `nic-vendors` |
| virtio-net | `virtio-net` (3) | Tested (emulated) | `nic-vendors` |
| Intel igb (82576) | — | Unsupported | used in `acpi` as an unbound device for runtime D3hot |
| Wi-Fi | — | Unsupported | see [WIRELESS.md](WIRELESS.md) |
| Mobile broadband, Bluetooth | — | Unsupported | |

## Display, audio, media

| Device | Driver (ring) | Status | Evidence |
|---|---|---|---|
| UEFI GOP framebuffer | `video.rs` (0) | Tested (emulated) | every suite |
| virtio-gpu (2D, cursor plane) | `virtio-gpu` (3) | Tested (emulated) | `display`, main boot |
| ATI Radeon RV100 (`ati-vga`) | `radeon-rv100` (3) | Tested (emulated) | `radeon`; QEMU model only, not physical Radeon support |
| Intel Haswell GT2 `8086:0412` | `intel-hsw-probe` (3), `intel_media.rs` (0) | Untested on hardware | Read-only display probe; see [NATIVE-GPU.md](NATIVE-GPU.md) |
| Other Intel, AMD, NVIDIA GPUs | — | Unsupported | |
| Multiple monitors | — | Unsupported | |
| Intel HD Audio (output) | `hda` (3) | Tested (emulated) | `player`, main boot 9 (sample comparison) |
| HD Audio input | `hda` (3) | Partially tested | `hda-duplex` attached; capture not checked |

## Legacy and serial

| Device | Driver (ring) | Status | Evidence |
|---|---|---|---|
| 16550 UART (COM1) | `serial.rs` (0), `uart` (3) | Tested (emulated) | every suite (test serial) |
| Parallel port (LPT1) | `lpt` (3) | Partially tested | probe only; no printer protocol |
| Printers, cameras | — | Unsupported | |

## What would change a row

A row moves to **Tested (physical)** only with a recorded run on named
hardware: vendor, model, firmware version, PCI IDs, the image hash and the
serial log, stored under `docs/evidence/`. See
[HARDWARE-BRINGUP.md](HARDWARE-BRINGUP.md) for the procedure.
