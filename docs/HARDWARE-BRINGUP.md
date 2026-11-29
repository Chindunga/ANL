# External PCIe and physical GPU bring-up

## What AuroraOS can report

`devices` lists USB4 host interfaces and selected Intel Barlow Ridge
controllers as detected only. `devices links` reads each boot-enumerated
PCIe device's current Link Status, including negotiated width and speed.
Identification uses the [Linux Thunderbolt NHI IDs and USB4 class](https://raw.githubusercontent.com/torvalds/linux/master/drivers/thunderbolt/nhi.h).
Config-space register definitions are cross-checked against the
[PCI register definitions](https://raw.githubusercontent.com/torvalds/linux/master/include/uapi/linux/pci_regs.h).
The command does not enumerate hot-plugged PCI devices, manage a USB4 fabric,
authorize devices, or configure USB, DisplayPort or PCIe tunnels. External
PCIe tunneling needs a connection manager and a DMA isolation/authorization
policy; see the [Linux USB4 and Thunderbolt documentation](https://docs.kernel.org/admin-guide/thunderbolt.html).

OCuLink is a [PCIe cable and connector specification](https://pcisig.com/PCIExpress/Specs/Cable/OCuLink_1.1).
The OS can report the link for a PCIe device that firmware has already
enumerated, but cannot infer from Link Status alone whether the link crosses
an OCuLink cable. This is not OCuLink hot-plug or eGPU support.

## Physical graphics

- **AMD:** `radeon-rv100-1.adp` is a QEMU-only driver. Its manifest requires
  the emulated controller's QEMU subsystem ID. Do not remove that requirement
  or use the QEMU register sequence for physical-hardware bring-up. Start
  with the exact PCI and subsystem IDs and a working linear UEFI GOP mode.
- **NVIDIA:** The [NVIDIA open kernel module release](https://github.com/NVIDIA/open-gpu-kernel-modules/releases/latest)
  is a Linux package, not an AuroraOS `.adp`. NVIDIA's [build and compatibility notes](https://github.com/NVIDIA/open-gpu-kernel-modules)
  require a Linux kernel interface plus matching GSP firmware and userspace
  components. Re-signing the upstream bits with AuroraOS's package signer
  would not supply that interface or make them loadable.
- **Intel:** The [Linux Xe graphics driver](https://docs.kernel.org/gpu/xe/index.html)
  uses the Linux DRM interface and shares display code with `i915`.
  AuroraOS currently has a snapshot-only [Haswell probe](NATIVE-GPU.md),
  not a port of Xe or i915.

For a physical AMD test, record the GPU and subsystem IDs with
`lspci -nnv` from the machine's existing OS. Obtain a serial capture on a
dedicated x86-64 UEFI test bench. First verify firmware scanout and native
device identification; a desktop displayed by GOP is not evidence that
an AuroraOS AMD driver controlled the card. A native scanout test needs a
driver written for the exact device and should be done separately from the
QEMU RV100 package.

## Reproduce inventory checks

```sh
mkdir -p target
rustc --edition=2021 --test kernel/src/drivers/pci_caps.rs -o target/pci-caps-test
target/pci-caps-test
ONLY=pcie-links ./scripts/qemu-test.sh
```

The unit tests exercise host-interface detection and malformed PCI capability
lists, while QEMU exercises the PCIe inventory command against an emulated
root port. Neither test verifies a physical USB4, Thunderbolt, or OCuLink link.
