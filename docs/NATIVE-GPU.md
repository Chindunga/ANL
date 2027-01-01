# Native GPU bring-up

Virtio-gpu and a physical GPU use different driver interfaces. Keep the
virtio-gpu path for VMs that expose that device. The first native target is
Intel Haswell desktop GT2, PCI ID `8086:0412`
([Linux Intel PCI ID table](https://codebrowser.dev/linux/linux/include/drm/intel/pciids.h.html)).
Other Haswell IDs, newer Intel graphics, AMD, and NVIDIA are not enabled by
this image.

## What this build does

`intel-hsw-probe` is a signed Rust ring-3 program loaded from the EFI boot
volume. On a matching PCI display controller with a valid, already enabled
firmware BAR0, it reads the pipe A/B source sizes and primary plane control,
stride, offset, and programmed/live surfaces. The addresses and fields come
from the [i915 display registers](https://codebrowser.dev/linux/linux/drivers/gpu/drm/i915/display/intel_display_regs.h.html)
and [primary plane registers](https://codebrowser.dev/linux/linux/drivers/gpu/drm/i915/display/i9xx_plane_regs.h.html);
see also [Intel's programmer reference index](https://www.intel.com/content/www/us/en/docs/graphics-for-linux/developer-reference/1-0/code-documentation.html).
The kernel allows exactly those 32-bit reads through syscall `0x86`. It does
not grant writable PCI config, BAR mappings, DMA allocation or the screen
mapping. The probe runs once and exits; QEMU's standard VGA is not a match.

The desktop still uses the UEFI framebuffer. This does not set a mode,
program a display plane, initialize rendering, support DisplayPort/HDMI link
training, or handle suspend/resume. The register snapshot is evidence for
implementing native scanout, not proof that scanout already works.
For the separate Linux H.264 reference test and its pass criteria, see
[Intel AVC hardware decode bring-up](INTEL-AVC.md). A pass there does not
validate media engine access from Aurora.
The same signed probe can request the kernel's fixed
[Intel VCS completion test](INTEL-VCS.md); the shipping backend still
blocks DMA and does not program media registers.

## Build and boot

```sh
NATIVE_PROBE=1 bash scripts/build-media.sh
sha256sum target/aurora-native-probe.img
```

Use only `aurora-native-probe.img` for initial PC tests, not the standard
`aurora-install.img`. The probe kernel uses a RAM root and skips storage
controller initialization and disk mounts. These protections are compiled
in and remain active if reading the driver from USB fails. S3 is disabled.
The live image also skips network, audio and USB input driver initialization,
so treat the keyboard and mouse as PS/2-only for this bring-up.

- From the test PC's current Linux install, check the exact GPU with
  `lspci -nn | grep -Ei 'vga|display|3d'`. Use an x86-64 UEFI PC with
  `8086:0412` and the monitor connected to the integrated GPU. The firmware
  must provide a working linear GOP framebuffer.
- If using the attached `.img.gz`, decompress it to an `.img` first.
  Write the probe image to a spare USB drive with an image-writing tool.
  Check the target carefully: writing the image erases the contents of that
  USB drive. Use the firmware's one-time UEFI boot menu. The experimental
  EFI executable is not Secure Boot signed; use a dedicated test PC that is
  already configured to boot unsigned development images.
- Capture COM1 serial output (115200 8N1) if available. Look for the
  `native GPU live probe` lines and `intel-hsw-probe: primary plane` lines.
  With PS/2 input, you can also sign in as Alice (default PIN `1111`) and
  run `log` in Terminal. The desktop can appear without the probe running,
  so a photo of the desktop alone does not validate native register access.
- A passing hardware bring-up run has the exact PCI ID, a verified
  signature, a ring-3 start, readable register output, and a desktop
  that keeps displaying through GOP. Capture the boot log before rebooting;
  the live image keeps no persistent logs.

## VM smoke test

```sh
ONLY=native-probe ./scripts/qemu-test.sh
```

This checks EFI-volume loading, signature verification, the unsupported-GPU
fallback, DMA remaining disabled with and without an emulated Intel IOMMU,
and byte-for-byte preservation of an attached blank-looking SATA disk.
It does not emulate Haswell or test its register reads.

## Multi-vendor discovery and Linux reference validation

See [AGX native GPU vendor bring-up](NATIVE-GPU-VENDORS.md) for the AMD, Intel,
NVIDIA and Moore Threads PCI inventory, host testing commands, public driver
references and native driver acceptance gates. Device identification does not
expand this live image's existing Haswell-only register-access policy.
