# AGX native GPU vendor bring-up

Status: inventory and host reference testing only (2027-01-01). Native
hardware acceleration is not enabled by this change. The existing signed
Intel Haswell live-image probe, QEMU RV100 scanout and virtio-gpu remain
separate, with their previous restrictions. See [native GPU bring-up](NATIVE-GPU.md)
and [AGX](AGX.md).

## Research and implementation boundaries

A Vulkan/GL userspace driver translates API work into vendor-specific GPU
programs, but it also relies on a kernel device interface for initialization,
virtual memory, scheduling, firmware, interrupts, reset and display.
The Linux driver ABI is not an Aurora syscall ABI. Do not copy its ioctls
or presume that loading a Linux shared library provides a native driver.

| Vendor | PCI vendor | First physical target (proposed) | Public reference and next device-specific step |
| --- | --- | --- | --- |
| AMD/ATI | 1002 | RDNA2 Navi 21 (confirm PCI ID/revision and board) | [AMDGPU core](https://docs.kernel.org/gpu/amdgpu/driver-core.html), [RADV](https://docs.mesa3d.org/drivers/radv.html). Identify exact IP versions and firmware dependencies; document GMC/GFX/SDMA initialization, GPU VM and fence/event writeback, then implement an isolated, fixed SDMA copy before PM4 or shaders. |
| Intel | 8086 | Haswell GT2 0412 for the existing probe; modern Xe/Arc is a separate track | [Intel graphics reference manuals](https://www.intel.com/content/www/us/en/developer/articles/guide/intel-graphics-developers-guides.html), [i915](https://kernel.org/doc/html/next/gpu/i915.html), [Intel hardware table](https://dgpu-docs.intel.com/overview/hardware-table.html). Validate firmware scanout snapshot and existing VCS gate; review Gen-specific GTT, ring, status-page and reset rules. For Xe, review GuC/GPU VM and ANV before writing commands. |
| NVIDIA | 10de | Turing, exact board/PCI ID to be confirmed | [NVIDIA open kernel modules](https://github.com/NVIDIA/open-gpu-kernel-modules), [Mesa NVK](https://docs.mesa3d.org/drivers/nvk.html). Identify firmware/GSP-RM dependencies and channel, runlist, memory and fence interfaces. Open kernel module code still depends on matching firmware/userspace; it does not replace an ICD. Evaluate Nouveau/NVK before any import. |
| Moore Threads (MTT) | 1ed5 | MTT S80, exact PCI ID/revision to be confirmed | [PCI ID database example](https://github.com/powersj/pciids), [S80 product](https://en.mthreads.com/product/S80), [MUSA SDK](https://developer.mthreads.com/resources/musa-sdk?tab=overview). Obtain legally available device-matched programming information, firmware and Linux reference evidence. MUSA compute SDK availability is not a native Vulkan implementation. Do not guess register addresses, firmware formats or packet encodings. |

The first targets are engineering priorities, not support declarations.
The public references identify research paths; no third-party kernel or
driver source or firmware is imported or redistributed. Before importing
anything, record a pinned source revision, per-file licence and notices,
firmware distribution rights, dependencies and Aurora-specific changes.
Do not assume an entire Linux or Mesa driver has one uniform licence.

## What is implemented here

- AGX's `native::Adapter` classifies type-0 display-class PCI functions;
  it never advertises acceleration. AMD CPU bridges, GPU audio functions,
  absent or malformed config headers and unrelated accelerator classes
  are not treated as supported graphics devices.
- The kernel uses the same AGX classifier at firmware handoff and in
  `devices <slot>`. Six standard BAR dwords are decoded without sizing
  them or disabling decoding; 64-bit pairs consume the next slot. A BAR
  base is neither a size nor a grant. Firmware GOP remains intact.
  A reported route is advisory; signed driver matching, subsystem checks
  and the existing kernel grant policy still decide which driver can run.
- The Linux reference collector reads only standard PCI sysfs metadata,
  kernel-reported resources and symbolic driver/IOMMU group names. It
  never opens BAR files, config-space device nodes, ROMs or driver debugfs,
  unbinds a driver, or writes registers. A group number is NOT evidence
  that the GPU is exclusively isolated. Missing data stays null; empty
  or unavailable inventories fail, rather than implying GPU support.
- The host Vulkan scene runner accepts `amd`, `intel`, `nvidia`, `mtt`,
  `cpu` and `any`. Explicit vendor modes reject CPU/virtual device types;
  a reported integrated/discrete device is not proof of a physical GPU.
  Offscreen mode uses an ordinary device-local color image rather than a
  swapchain. It executes the existing compute shader, indexed graphics,
  fenced transfer and comparison with the independent AGX reference,
  without demanding headless WSI. WSI mode is unchanged in intent.
  Offscreen verifies no presentation or native Aurora driver functionality.

## Reproduce on Linux reference machines

From the repository root, with the exact supported host driver installed.
Keep driver, firmware, kernel, ICD and PCI evidence with the source revision.

```sh
python3 tools/agx-vulkan/inventory.py --vendor all
python3 tools/agx-vulkan/inventory.py --vendor amd
bash scripts/test-agx-vulkan.sh 1.3 amd offscreen
bash scripts/test-agx-vulkan.sh 1.3 intel offscreen
bash scripts/test-agx-vulkan.sh 1.3 nvidia offscreen
bash scripts/test-agx-vulkan.sh 1.3 mtt offscreen
```

Run only the matching device command on each machine, with an appropriate
vendor ICD selected by the system loader (or `VK_DRIVER_FILES`). Failure to
find a compatible device/API or to match the pixels fails the run; never
substitute a CPU ICD and call it a hardware pass. The same commands accept
1.4 where genuinely supported. For the headless WSI test pass `wsi` or
omit the third argument. Logs, device ID and reference readbacks are under
`target/agx-vulkan/`. On native Aurora, collect the boot log and `devices <slot>`
from the existing RAM-only diagnostic image. No new GPU writes are enabled.

## Acceptance gates for native backends

1. Device-matched public or authorized specification, real hardware and
   captured baseline; exact PCI/subsystem/revision rather than vendor wildcard.
2. Signed vendor-specific ring-3 driver, audited firmware loader and
   kernel-owned reset/teardown. Exclusive device ownership; DMA domain
   isolation, bounded BAR windows and no arbitrary physical memory access.
   Reconcile the current 256 MiB userspace BAR cap with large VRAM apertures
   using checked windows, not an unrestricted mapping.
3. Minimal fixed copy/fill test in one kernel-authorized GPU VM, isolated
   from GOP and other apps. Confirm completion from the correct GPU fence,
   verify bytes against CPU, reject invalid offsets/packets and handle timeouts.
4. Introduce per-generation validated encoders, buffer/image memory mapping,
   protected per-client contexts, asynchronous timeline completions, device
   loss, reset and bounded queues. No raw guest-supplied packet execution.
5. Integrate shader compilation and render/compute pipelines, then native
   presentation, display link/modeset and compositor ownership. Retain GOP
   until a verified replacement is active. Powerd retains policy ownership.
6. Test reset, suspend/resume, hotplug, multi-GPU, memory isolation, stale
   handles and malformed commands; independently run Vulkan CTS for each
   supported API level. Host readback and VM virgl do not count as native tests.

## Verification on this checkpoint

- Local C++17 adapter-selection static assertions passed.
- Linux evidence collector: two synthetic tests passed (four vendors,
  audio exclusion, malformed/missing metadata and 64-bit resource range).
- The full C++ Vulkan runner compiled and linked with all warnings treated
  as errors except the existing aggregate-initializer exemption, using a
  temporary upstream Vulkan-Headers v1.4.321 checkout via file retrieval
  and the system loader. Unknown adapter/output mode both rejected.
- Shell syntax check passed. No PCI sysfs inventory, ICD, shader compiler
  or Rust toolchain was present in the execution environment. The Vulkan
  instance creation attempt failed with VK_ERROR_INCOMPATIBLE_DRIVER;
  therefore no actual GPU or software-renderer execution was verified here.
- Rust classifier regression tests and the CPU offscreen Vulkan scene are
  included in the existing AGX GitHub Actions workflow. CI, QEMU and
  physical hardware outcomes must be recorded once observed; no claim of
  successful native driver execution or Vulkan conformance is made.
