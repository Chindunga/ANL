# Security claims by hardware configuration

What AuroraOS claims depends on what the machine offers. This page states, for each hardware
feature, what holds with it, what is lost without it, and what the kernel does when it is missing.
It is the per-configuration view the roadmap (Sprint 3) asks for; [DMA-POSTURE.md](DMA-POSTURE.md)
covers DMA in more depth and [RISKS.md](RISKS.md) holds the open risks.

Evidence level for every row: **QEMU tested** at most. No row is hardware validated
([HARDWARE-MATRIX.md](HARDWARE-MATRIX.md)). Last reviewed 2026-12-16.

## Features

| Feature | With it | Without it | Kernel behaviour when missing | Test |
|---|---|---|---|---|
| NX (EFER.NXE) | W^X for the kernel image and user pages; data cannot be run | No W^X at all | **Refuses to boot** ("requires CPU NX support"); the disk is not touched | `security-smoke` (no-nx boot, disk hash unchanged) |
| SMEP | The kernel cannot run code from user pages | A kernel control-flow bug can jump into user memory | Boots; `[warn]` line names what is missing | boot line in every run |
| SMAP | The kernel touches user memory only through checked copies | A missed check can read or write user memory silently | Boots; `[warn]` line | boot line |
| UMIP | User code cannot read descriptor-table addresses (`sgdt` etc.) | Kernel layout hints for KASLR bypass | Boots; reported | boot line |
| RDRAND/RDSEED | DRBG seeded from the CPU generator mixed with the interrupt/jitter pool | Seeding from the pool alone | Boots with `[warn]` after collecting 8192 jitter samples (`BOOT_SAMPLES`; the suite requires at least 4096) | `security-smoke` (no-entropy boot), `entropy` |
| KASLR room and randomness | Kernel image at a random address; firmware copy wiped | Fixed kernel address | Boots; `[warn]` | `kaslr` |
| VT-d or AMD-Vi covering all devices | A ring-3 driver's device reaches only that driver's DMA buffers; a device without a driver reaches nothing, except a display device before its driver starts; ended drivers' buffers quarantined until the block is confirmed | Any device can read and write all memory | Boots; `[info] iommu: no DMAR or IVRS table; ring-3 drivers can reach all memory by DMA`. With the admin policy `iommu=required` (`/system/drivers/dma-policy`), driver packages (network, display) are not started; built-in storage, USB and sound drivers still are | `iommu` (both kinds, policy on and off, after sleep), `hostile-driver` (both kinds) |
| Interrupt messages checked by the IOMMU | A device can raise only the vector it was given (VT-d with interrupt remapping, AMD-Vi) | A device can forge MSIs | boot log says "interrupts checked" | `hostile-driver`, `iommu` |
| TPM 2.0 | Boot components and programs measured into PCRs; quotes for attestation | Measurements are logged only; no attestation | Boots; `[info] no TPM` | `attest` (swtpm) |
| UEFI Secure Boot | Firmware refuses an unsigned loader | Any loader starts | Boots; state reported | `secure-boot` (OVMF keys) |
| CET shadow stack / IBT | — (detected, not enabled) | Return and indirect-branch hijacks rely on stack cookies and KCFI only | Reported | boot line |

## Combined claims

| Configuration | Claims |
|---|---|
| NX + SMEP + SMAP + RDRAND + VT-d + TPM + Secure Boot | All rows above. Device DMA confined for ring-3 drivers; boot measured and attestable; loader verified by firmware. Remaining exclusions: pre-boot DMA, peer-to-peer below a switch without ACS, devices of in-kernel drivers (DMA-POSTURE.md). |
| As above without VT-d (most consumer AMD machines today) | **No DMA confinement.** A faulty or malicious device, or a compromised ring-3 driver programming its device, can reach all memory. Process isolation by paging still holds against software. |
| Without TPM | No measured-boot or attestation claim. Local integrity rests on Secure Boot and signed programs. |
| Without Secure Boot | No claim about what started the kernel. Signed-program checks inside the OS still apply. |
| Without SMEP/SMAP | Kernel bugs are easier to exploit; no change to the isolation the design claims, only to its depth. |
| Without NX | Not supported (no boot). |

## Not claimed on any configuration

- Resistance to physical attacks beyond full-disk encryption at rest (cold boot, bus probing, fault
  injection).
- Protection from firmware or SMM.
- Side-channel resistance beyond what the CPU and its microcode provide.
- Any property on real hardware until a row of HARDWARE-MATRIX.md is hardware validated.
