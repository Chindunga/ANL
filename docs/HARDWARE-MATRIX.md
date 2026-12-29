# Hardware matrix

Roadmap Phase 0. Statuses:

- **Tested (emulated):** a QEMU suite in `scripts/qemu-test.py` exercises the
  device and fails if it misbehaves.
- **Partially tested:** some paths have run (probe, read-only, one direction),
  but not the full function.
- **Untested:** code exists, but no test has run it.
- **Unsupported:** no driver.

**No AuroraOS image has been run on a physical PC.** Every "tested" row below
means tested under QEMU + OVMF 2024.02 on the q35 machine, without KVM: QEMU 8.2.2 until 2026-12-21, QEMU
11.2.0 since 2026-12-22.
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
| Thermal, battery, AC adapter, lid, fan | Tested (QEMU) | `acpid` (ring 3, AML via `acpidev`) | QEMU declares none; the test SSDT adds one of each with fixed readings. The `ec` suite adds an embedded controller with a battery and lid behind it. No laptop has been tried yet |
| Intel VT-d IOMMU | Tested (emulated) | `iommu`, `hostile-driver` (`intel-iommu`) | One unit |
| AMD-Vi IOMMU | Tested (emulated) | `iommu`, `hostile-driver` (`amd-iommu,dma-remap=on`) | No AMD machine tried |
| TPM 2.0 (TIS) | Tested (emulated) | `attest`, `fde` (`tpm-tis` + swtpm) | CRB interface unsupported |
| Display hot plug (HDMI/DisplayPort hot-plug detect) | Tested (emulated) | `monitors` (virtio-gpu output 1 through QEMU's VNC desktop-size requests) | No native Intel/AMD GPU driver, so real connectors are untested |
| IPMI KCS (BMC): redundant power supplies, fans | Tested (emulated) | `bmc` (`pci-ipmi-kcs` + `ipmi-bmc-extern`, BMC played by the test) | Real BMCs, BT/SSIF interfaces, the System Event Log untested |
| SFP/SFP+ transceivers | Unsupported | — | No driver for a network card with SFP cages; QEMU emulates none |
| PCIe hot plug | Tested (emulated) | `hotswap` (NVMe), `sasbay` (MegaRAID and AHCI cards) on `pcie-root-port` | Network and display cards are not hot-plugged |
| PCIe link inventory | Partially tested | `pcie-links` | Read-only, no link training |
| USB4 / Thunderbolt / OCuLink | Partially tested | `pcie-links` | Policy and inventory only; no tunnels opened |

## Storage

| Device | Driver (ring) | Status | Evidence |
|---|---|---|---|
| NVMe | `nvme` (3) | Tested (emulated) | `storage`, `fde`, `hotswap`, `swap-partition` |
| AHCI SATA | `ahci` (3) | Tested (emulated) | main boots, `storage`; port hot plug untested (QEMU's AHCI cannot hot-plug) |
| LSI MegaRAID SAS (MFI) | `megasas` (3) | Tested (emulated) | `sasbay` (`megasas-gen2`: boot disk, hot plug, eject, pull); SAS 1078 and real cards untested; no RAID volumes |
| ATA PIO (IDE) | `ata.rs` (0) | Tested (emulated) | main boots |
| USB mass storage (BOT) | xHCI/EHCI/UHCI (3) | Tested (emulated) | main boots 4 and 8; `usb` (sticks that fail, hot plug) |
| SMART, TRIM | `nvme`, `ahci` | Partially tested | QEMU returns synthetic data |
| SD/MMC, UAS, virtio-blk | — | Unsupported | |

## USB and input

| Device | Driver (ring) | Status | Evidence |
|---|---|---|---|
| xHCI | `xhci` (3) | Tested (emulated) | main boots (`qemu-xhci`) |
| EHCI, UHCI | `ehci`, `uhci` (3) | Tested (emulated) | main boots |
| USB hubs | USB core (3) | Tested (emulated) | main boots (`usb-hub`); `usb` (hot plug behind one) |
| USB keyboard | USB core (3) | Tested (emulated) | `usb-kbd` |
| USB mouse with a wheel, USB tablet | USB core (3) | Tested (emulated) | `usb` (`usb-mouse` on EHCI and behind a hub, `usb-tablet`) |
| USB receiver for a wireless keyboard and mouse | USB core (3) | Tested (emulated) | `usb` (`aurora-usb-receiver`, QEMU patch 0005, on all three controllers) |
| PS/2 keyboard and mouse with a wheel | `ps2` (3); scancodes are decoded in ring 0 | Tested (emulated) | main boots; `display` (the wheel) |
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
| USB printers, IPP over USB (protocol 4) or plain (1284 device ID: PDF, PostScript, PWG raster, PCL 5) | `xhci`, `ehci`, `uhci` (3), `printd` | Tested (emulated) | `usb-print`; no physical printer tried |
| Network printers (IPP, IPPS) | `printd` | Tested (emulated) | `print`; no physical printer tried |
| Cameras | — | Unsupported | |

## What would change a row

A row moves to **Tested (physical)** only with a recorded run on named
hardware: vendor, model, firmware version, PCI IDs, the image hash and the
serial log, stored under `docs/evidence/`. See
[HARDWARE-BRINGUP.md](HARDWARE-BRINGUP.md) for the procedure.

## Physical validation run (`hwcheck`)

Each machine in the matrix is tested with the same run. Boot the image on the machine, sign in, and in the
Terminal type `pkg install hwcheck`, `permit hwcheck all` and `run hwcheck`. hwcheck is an app package (any user can install it for themselves, into `~/Applications`) that
declares system.info, network and files.write, and it runs with exactly those rights. It cannot change the
display mode or put the machine to sleep. If the firmware offers S3, also type `power sleep 10` and then
`run hwcheck` again: lifecycle must still pass after the wake. It prints one verdict for
each category and saves `~/hwcheck-report.txt`:

| Category | Checked automatically | Left to a person (MANUAL) |
|---|---|---|
| boot | The system is up; uptime | — |
| lifecycle | No device failed; no lifecycle move outside the allowed table | — |
| display | A mode is set | Picture sharp, right size, no flicker |
| input | Keyboard and pointer drivers found | Typing and pointer movement work |
| storage | A file in the home folder is written, read back, synced and removed; no drive reports a health problem | — |
| usb | Host controllers found; devices enumerated | Plug a device in if none was enumerated |
| network | Link up and an address | — |
| audio | The HD Audio driver runs | A sound is heard (`player`) |
| power | acpid's readings: PASS when every device was read and is in range (charge 0–100 %, temperature −20 to 120 C), FAIL when out of range | MANUAL when a reading needs hardware acpid may not use |
| suspend | S3 offered | Sleep with `power sleep 10`, then run again; lifecycle must still pass |

Verdicts are PASS, FAIL, ABSENT (no such device) or MANUAL. The report names the machine by CPU model,
firmware tables and PCI vendor:device ids. It holds no disk serial numbers, MAC addresses or user files. Store
it with the serial log and the image hash under `docs/evidence/<date>-<machine>/`, then update the machine's
rows here. A row needs runs on at least two separate boots before it reads **Tested (physical)**.

The main QEMU suite runs `hwcheck` on every build. Under QEMU, boot, lifecycle, storage, usb and network
must PASS; display and input must come out MANUAL; nothing may FAIL. The current QEMU result (with the test SSDT) is
6 pass, 0 fail, 0 absent and 4 to check by hand.
