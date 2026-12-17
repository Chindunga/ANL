# External PCIe and physical GPU bring-up

## What AuroraOS can report

`devices` lists USB4 host interfaces (class 0c:03:40, any vendor) and the
Intel Thunderbolt host interfaces (NHIs) Linux knows by ID, from Falcon Ridge
(Thunderbolt 2) through Alpine and Titan Ridge (Thunderbolt 3), Maple Ridge and
the integrated controllers of Ice Lake to Lunar Lake (Thunderbolt 4), to Barlow
Ridge (Thunderbolt 5), as detected only. `devices links` reads each boot-enumerated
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

`devices links` also reads the Slot Capabilities and Slot Status of every root
and downstream port that implements a slot: slot number, whether it is
hot-plug capable (and allows surprise removal), and whether a card is present.
Cabled and external PCIe (OCuLink docks, and the PCIe side of Thunderbolt and
USB4 tunnels) arrives through such slots; the NVMe hot-plug support (see
`hotplug.rs`) is what brings a drive up there.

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
- All bare-metal requests are denied in this build because there is no hardware
  backend for the connection manager or DMA isolation. There is no saved
  approval and no firmware or controller state change. Firmware-created
  tunnels are outside this policy. See the [Linux USB4 and Thunderbolt
  documentation](https://docs.kernel.org/admin-guide/thunderbolt.html)
  for the distinction between firmware and OS connection managers.

### Linux host backend

`aurora-usb4-linux` uses the Linux kernel's native Thunderbolt connection
manager. It is a stand-alone Linux tool, not a driver loaded into the
AuroraOS kernel or a bridge from an AuroraOS VM into the host.

```sh
cargo build --release -p aurora-usb4-linux
target/release/aurora-usb4-linux status
# Replace ROUTER_NAME and ROUTER_UUID with values from status.
sudo target/release/aurora-usb4-linux authorize "$ROUTER_NAME" "$ROUTER_UUID"
```

The write path requires native Linux sysfs write permissions, a domain
with `security=secure` and `iommu_dma_protection=1`, and a matching,
currently unauthorized router in that domain. Linux must already have the
router's enrolled key loaded for the current connection through the host's
trusted key-management process. The tool does not read or manage keys.
It requests the [Linux secure challenge](https://docs.kernel.org/admin-guide/thunderbolt.html)
by writing `2` to `authorized`, never `1`. Linux's software connection
manager exposes `user` mode rather than `secure`, so the tool will inspect
those domains but deliberately not approve routers on them
([Linux USB4 connection managers](https://docs.kernel.org/admin-guide/thunderbolt.html)).

The tool keeps the selected sysfs objects open, rechecks them and the DMA
protection flag before the request, and checks again afterward. Sysfs
does not let userspace combine all of those checks with the write into a
single transaction. If the kernel accepts the write but the post-check
fails, the tool reports an unconfirmed result rather than retrying or
claiming to have revoked it. This does not inspect pre-existing firmware
tunnels or promise that DMA protection was newly enabled. Run it only in
the trusted Linux host's own mount namespace.

Run `cargo test -p aurora-usb4-linux` to exercise the backend against sysfs
fixtures. A successful fixture write is not a physical secure-challenge
test.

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
