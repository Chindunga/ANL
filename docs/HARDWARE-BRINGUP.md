# External PCIe and physical GPU bring-up

## What AuroraOS can report

`devices` lists USB4 host interfaces and selected Intel Barlow Ridge
controllers as detected only. `devices links` reads each boot-enumerated
PCIe device's current Link Status, including negotiated width and speed.
Identification uses the [Linux Thunderbolt NHI IDs and USB4 class](https://raw.githubusercontent.com/torvalds/linux/master/drivers/thunderbolt/nhi.h).
Config-space register definitions are cross-checked against the
[PCI register definitions](https://raw.githubusercontent.com/torvalds/linux/master/include/uapi/linux/pci_regs.h).
The inventory does not enumerate hot-plugged PCI devices, manage a USB4 fabric,
or configure USB, DisplayPort or PCIe tunnels.

OCuLink is a [PCIe cable and connector specification](https://pcisig.com/PCIExpress/Specs/Cable/OCuLink_1.1).
The OS can report the link for a PCIe device that firmware has already
enumerated, but cannot infer from Link Status alone whether the link crosses
an OCuLink cable. This is not OCuLink hot-plug or eGPU support.

## USB4 PCIe tunnel authorization

- `usb4 status` lists detected hosts and shows whether AuroraOS can
  authorize an OS-created PCIe tunnel.
- `usb4 authorize <PCI-slot> <router-UUID>` is admin-only. The host is chosen
  from live controllers enumerated at boot. The UUID selects a connected
  router; knowing it is not proof of identity. The kernel policy requires
  verified identity and active DMA isolation before asking a trusted
  connection manager to activate the same connection. Activation must
  recheck these facts against the live connection and keep DMA isolation
  active for its lifetime.
- All requests are denied in this build because there is no hardware
  backend for the connection manager or DMA isolation. There is no saved
  approval and no firmware or controller state change. Firmware-created
  tunnels are outside this policy. See the [Linux USB4 and Thunderbolt
  documentation](https://docs.kernel.org/admin-guide/thunderbolt.html)
  for the distinction between firmware and OS connection managers.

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
rustc --edition=2021 --test kernel/src/drivers/usb4_auth.rs -o target/usb4-auth-test
target/usb4-auth-test
ONLY=pcie-links ./scripts/qemu-test.sh
```

The unit tests exercise host-interface detection and malformed PCI capability
lists, while QEMU exercises the PCIe inventory command against an emulated
root port. The authorization tests use a mock backend to check that only a
verified, isolated and unchanged router can be activated; QEMU checks the
booted shell's admin gate and missing-host rejection. Neither test verifies a
physical USB4, Thunderbolt, or OCuLink link or opens a hardware tunnel.
