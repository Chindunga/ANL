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

## Offline native copy encoders and queue — 2027-01-01

The next checkpoint begins gate 3/4 without activating a device. The AGX
software queue and recorded work now support exact linear buffer-to-buffer
copies, with usage, pool, handle, range and alias validation before any
change. This is the CPU reference for future native transfers. The existing
randomized recorded-work equivalence test includes buffer copies as well.

The new `gfx::agx::native::copy` module is the privileged service's proposed
in-process transfer metadata interface, **not** a new userspace syscall or
a C ABI. It accepts opaque scoped handles and page-aligned byte offsets,
not app-provided GPU addresses or raw packets. A trusted memory manager
must establish exclusive pinned mappings with non-aliased physical
backings and proper GPU VM permissions before registering their metadata.
It rejects duplicate backing IDs, intersecting virtual ranges, stale/foreign
handles, unsuitable access rights, overflow, same-buffer copies and out-of-
budget registrations. It enforces a common lower-half 47-bit VA limit,
4 KiB granularity, at most 256 registrations, 256 MiB aggregate metadata
budget (or a smaller caller budget), a 4 MiB single-copy limit and exactly
one in-flight submission. These are conservative software restrictions,
not claimed hardware limits.

A successful begin reserves a monotonic serial and returns an offline
command description. No completion is manufactured. The trusted driver
must append the proper device fence, observe it and establish memory
visibility before acknowledging the ticket. A foreign, stale, unsolicited
or duplicate completion is rejected. Mapping metadata cannot be mutated
while work is in flight. Loss permanently closes the queue and retains
its metadata for the future driver teardown path. A failed or uncertain
dispatch must be treated as loss. The queue itself does not pin pages,
prevent physical aliasing, revoke IOMMU mappings, or prove engine reset;
only the privileged service may discard the metadata after real quiescence.
No raw packet is accepted from clients, and there is no hardware dispatch
or new MMIO, DMA, firmware, device ownership, IOMMU or screen grant.

| Profile | Offline description | Required remaining device work |
| --- | --- | --- |
| AMD SDMA 5.2 | Seven dwords: linear virtual copy, byte count minus one, no TMZ/endian swap | Confirm exact IP/firmware; isolated VM, SDMA rings, coherency, TRAP/fence and reset |
| Intel Gen8 (Broadwell, not Haswell) | Ten dwords: XY_SRC_COPY_BLT, 32bpp linear 4 KiB pitch, one row per page | Select exact Gen8 BCS implementation; GTT/context, cache flush, breadcrumb and reset |
| NVIDIA Turing C5B5 | Nine method/value pairs, pitch-linear virtual copy, non-pipelined system flush, no remap or semaphore | Class binding, GPFIFO framing, channel/VM, real completion and GSP/firmware |
| Moore Threads | No encoder; intentionally unsupported | Device-matched authorized packet specification and firmware/queue evidence |

Profiles must be selected from verified generation/IP or class evidence,
not vendor PCI ID alone. The NVIDIA method list is *not* a GPFIFO packet.
The Intel packet is not valid for the existing Haswell probe. Neither the
AMD nor NVIDIA descriptions contain the engine-specific end-of-batch fence.
They cannot serve as a live driver yet. Words are numeric, not a serialized
little-endian transport ABI; the future driver owns serialization.

### Pinned packet-format provenance

- [Linux v6.12 AMD SDMA 5.2](https://github.com/torvalds/linux/blob/v6.12/drivers/gpu/drm/amd/amdgpu/sdma_v5_2.c),
  `sdma_v5_2_emit_copy_buffer` and `copy_max_bytes`, with
  [Navi10 packet fields](https://github.com/torvalds/linux/blob/v6.12/drivers/gpu/drm/amd/amdgpu/navi10_sdma_pkt_open.h).
- [Linux v6.12 Intel migrate](https://github.com/torvalds/linux/blob/v6.12/drivers/gpu/drm/i915/gt/intel_migrate.c),
  `emit_copy` Gen8 branch, and
  [Intel GPU commands](https://github.com/torvalds/linux/blob/v6.12/drivers/gpu/drm/i915/gt/intel_gpu_commands.h).
- [NVIDIA open GPU document C5B5](https://github.com/NVIDIA/open-gpu-doc/blob/9fdf5c4062007929d9f4e6cbad9c9771fe61b880/classes/dma-copy/clc5b5.h)
  and [Linux v6.12 Nouveau page-copy sequence](https://github.com/torvalds/linux/blob/v6.12/drivers/gpu/drm/nouveau/nouveau_boa0b5.c).
  Nouveau lists class C5B5 as a candidate in
  [nouveau_bo.c](https://github.com/torvalds/linux/blob/v6.12/drivers/gpu/drm/nouveau/nouveau_bo.c).
- Independently represented wire formats; no Linux driver implementation
  or firmware imported. Reference notices retained in
  [native-copy-MIT.txt](../gfx/licenses/native-copy-MIT.txt).

### Verification

Previous discovery commit `b1aecf783b88652d868038bd6e60887c1790070c`:
[host tests](https://github.com/Chindunga/ANL/actions/runs/53178896293)
and [AGX Vulkan host integration](https://github.com/Chindunga/ANL/actions/runs/53178896252)
completed successfully. [QEMU](https://github.com/Chindunga/ANL/actions/runs/53178896290)
and [fuzzing](https://github.com/Chindunga/ANL/actions/runs/53178896267)
were running at inspection.

New Rust tests include exact expected packet words and high VA bits for
each profile, maximum size, scope and lifetime, mapping budget/overlap,
stale/foreign/duplicate fences, loss, and order/atomic rejection of the
CPU copy. The host compile/test environment for this turn has no Rust
toolchain; execute the new tests in the pinned workspace CI, not by
assuming that the prior revision's success verifies these changes.
No real GPU packet was submitted and no physical acceleration or Vulkan
conformance is claimed. Keep all existing fallback paths active.


## Offline completion framing and firmware envelope inspection — 2027-01-01

The copy-only checkpoint `95268492e6021b5b413e5c0bd269c0a50eb64211`
passed [AGX Vulkan integration](https://github.com/Chindunga/ANL/actions/runs/53181854810):
60 AGX Rust tests and three headless/offscreen Vulkan scenes, 30,720
matching pixels on lavapipe. No physical GPU was exercised.

The new `native::diagnostic` wrapper registers a private writeback page
against the same budget and alias rules, accepting only a single
in-flight transfer. It requires a zeroed initial word, never reuses a
32-bit sequence within an epoch, preserves pending work on the prior
word and accepts only the exact next word as completion. Unexpected
writeback permanently closes the queue and retains mapping metadata.
The trusted driver must observe the actual private coherent memory;
the wrapper itself never writes or reads MMIO, DMA, or device memory.
A fault, timeout or uncertain dispatch must close the queue. A fresh
epoch requires proven device quiescence and revocation of old mappings.

| Profile | Offline completion description | Remaining platform requirement |
| --- | --- | --- |
| AMD SDMA 5.2 | 7 copy + 5 global GCR + 4 uncached fence dwords | Exclusive diagnostic VMID 0, proper cache ordering, ring programming, actual fence visibility |
| Intel Gen8 BCS | 10 copy + 4 MI_FLUSH_DW dwords | Private kernel GGTT status page below 4 GiB, distinct PPGTT copy VM, context and ring submission |
| NVIDIA Turing C5B5 | 9 copy + 4 semaphore release method/value pairs | Dedicated CE class/channel, GPFIFO serialization, non-peer virtual status page |
| Moore Threads | No fabricated completion format | Authorized device-specific evidence |

The AMD global GCR request is deliberately not represented as a
per-client cache operation. The Intel wrapper reserves the same numeric
GGTT status range in copy PPGTT metadata conservatively. NVIDIA's
method/value pairs are not a pushbuffer or GPFIFO entry. All profiles
require protected mappings, actual DMA isolation and a device-specific
recovery mechanism before use. This is not a new runtime backend.

`native::amd_firmware::inspect` accepts only an explicitly decoded SDMA
5.2 common firmware header revision 1.0, bounded to 2 MiB, with exact file
length, checked header and aligned payload bounds, and a borrowed payload
slice. Jump-table fields and declared CRC32 are metadata only; they are
not validated loading parameters, nor a verified checksum. No firmware
bytes are bundled or fetched. Other firmware revisions require separate
review, and any actual loader requires authenticated and device-matched
firmware, signature and rollback policy, and a verified loading procedure.

Pinned additional public wire-format references:

- [AMD SDMA v5.2](https://github.com/torvalds/linux/blob/v6.12/drivers/gpu/drm/amd/amdgpu/sdma_v5_2.c):
  `sdma_v5_2_ring_emit_mem_sync` and `sdma_v5_2_ring_emit_fence`.
- [AMD common firmware header](https://github.com/torvalds/linux/blob/v6.12/drivers/gpu/drm/amd/amdgpu/amdgpu_ucode.h).
- [Intel Gen8 GGTT status write](https://github.com/torvalds/linux/blob/v6.12/drivers/gpu/drm/i915/gt/gen8_engine_cs.h),
  `gen8_emit_ggtt_write`.
- [NVIDIA Turing CE semaphore release](https://github.com/NVIDIA/open-gpu-kernel-modules/blob/f6913565e860631c94879f463d0f3e0a7e7da9e2/kernel-open/nvidia-uvm/uvm_turing_ce.c),
  non-peer system flush and one-word release without reduction.

Added exact-word/frame, status state-machine, alias, wrong-initial-word,
firmware truncation, malformed bounds and single-byte mutation tests.
The new tests require CI compilation; the earlier 60-test result pertains
to the earlier commit only. Native hardware acceleration remains gated.


## Native diagnostic transport images — 2027-01-01

The preceding commit `758ffa48ac2b911a75aab7c8ca8bc959b114dfbd` passed
[AGX Vulkan integration](https://github.com/Chindunga/ANL/actions/runs/53182856731):
68 Rust tests, Vulkan 1.3 and 1.4 WSI and Vulkan 1.3 offscreen, with 30,720
matching pixels on lavapipe. No actual native hardware was exercised.

`native::turing::TuringDiagnostic` reserves a private, GPU-read-only pushbuffer
page below 2^40, validates the pre-bound subchannel index, and extends the
C5B5 diagnostic to four fixed C46F incrementing-method headers, 17 total
dwords (68 bytes), and one unconditional main-level GPFIFO entry with SYNC
WAIT. Numeric words and explicit little-endian bytes are available. The
fixed method offsets are verified rather than accepting arbitrary methods.
The pushbuffer page consumes the existing mapping budget and is protected
against duplicate backing IDs and overlapping GPU virtual addresses by the
diagnostic queue. The service must separately own the actual FIFO table and
control page, establish a dedicated channel, confirm C5B5 binding, enforce
real memory permissions, verify the GP_GET/slot and fetch retirement, and
publish the entry and doorbell with device-specific ordering. A semaphore
result alone does not prove FIFO slot retirement. No MMIO or doorbell is
performed here, and no new device permission is granted.

`native::ring::plan` produces an offline little-endian scratch-ring image
layout for the AMD SDMA 5.2 or Intel Gen8 BCS diagnostic frame. It requires
an already empty ring, normalized byte offsets, 4–64 KiB power-of-two
capacity, 64-byte AMD or 8-byte Intel alignment and a 64-byte software
guard. A frame cannot straddle the end; an Intel wrap emits standalone
zero NOP padding. AMD frames are already 64 bytes and aligned. The image
writer validates exact size before modifying only the planned ranges.
This does not implement a ring scheduler, register encoding, hardware
engine stop/start, context, IB, execlist, or tail publication. Hardware
head equality alone is not a proof of quiescence. Do not write a live
device mapping with the scratch-image function.

Additional pinned references (MIT, notices retained):

- [NVIDIA Turing C46F channel class](https://github.com/NVIDIA/open-gpu-kernel-modules/blob/f6913565e860631c94879f463d0f3e0a7e7da9e2/src/common/sdk/nvidia/inc/class/clc46f.h) and
  [Turing host GPFIFO encoding](https://github.com/NVIDIA/open-gpu-kernel-modules/blob/f6913565e860631c94879f463d0f3e0a7e7da9e2/kernel-open/nvidia-uvm/uvm_turing_host.c).
- [AMD SDMA 5.2 NOP and ring alignment](https://github.com/torvalds/linux/blob/v6.12/drivers/gpu/drm/amd/amdgpu/sdma_v5_2.c).
- [Intel ring wrap and qword alignment](https://github.com/torvalds/linux/blob/v6.12/drivers/gpu/drm/i915/gt/intel_ring.c).

New regression cases cover exact pushbuffer words and serialized entry,
private page alias and budget checks, malformed method layouts, high VA
limits, lost queues, ring wrap padding, rejection atomicity, and every
aligned offset for three ring sizes. CI must compile and execute these
new tests. MTT remains unsupported beyond discovery: no verified packet
or transport format has been obtained. No native Vulkan ICD or GPU
acceleration is enabled.


## Moore Threads memory metadata research — 2027-01-01

The preceding native transport commit `3db7b2f1b9a62a7456dd36ff54fbcafbd4826814`
passed [AGX Vulkan integration](https://github.com/Chindunga/ANL/actions/runs/53183554076):
76 Rust tests and all 30,720 reference pixel comparisons on lavapipe.

The vendor publishes [mtgdrcopy](https://github.com/MooreThreads/mtgdrcopy/tree/9dab4e08c01ea2314ce696522a5195cea3dbdd4a),
a CPU-driven mapped GPU-memory copy library, not command processor
documentation. Its [P2P header](https://github.com/MooreThreads/mtgdrcopy/blob/9dab4e08c01ea2314ce696522a5195cea3dbdd4a/src/gdrdrv/mtgpu_p2p.h)
defines version 1.0, a device page size, CPU physical address list and
count, plus pin/release calls. Its [driver](https://github.com/MooreThreads/mtgdrcopy/blob/9dab4e08c01ea2314ce696522a5195cea3dbdd4a/src/gdrdrv/mtgdrdrv.c)
accepts 4 KiB, 16 KiB, 64 KiB, 256 KiB and 2 MiB device page sizes.
These are accepted interface values, not proof of support on any
particular MTT card.

The new `native::mtt_memory::inspect` is a strict offline validator for a
normalized whole-page, already pinned v1.0 snapshot supplied by a trusted
host adapter. It verifies version, page size, virtual alignment, exact
page count, bounded length (256 MiB), CPU address alignment, the caller's
independently established authorized aperture, and non-overlapping physical
intervals using a bounded fallible scratch allocation. It reports only
page size/count, total bytes and contiguous run count, not physical
addresses. Its 47-bit virtual limit, 52-bit CPU encoding cap and exact
whole-page restriction are conservative Aurora policies, not MTT hardware
limits. A real adapter must normalize rounded requests, prove ownership,
pin lifetime, cache policy and IOMMU isolation separately. In particular
the vendor header describes the DMA map/unmap calls as dummy operations;
they cannot provide evidence of DMA isolation.

No binary driver, decompiled proprietary core, firmware or raw memory
contents have been imported. This is not a native MTT memory manager, DMA
engine, driver or renderer. The MTT packet/queue/firmware gates remain
closed. New tests cover all five page sizes, counts, overflow, overlapping
physical regions and aperture escape; CI verification of this checkpoint
remains pending.


## IOMMU domain confirmation hardening — 2027-01-01

The preceding MTT metadata checkpoint `b3c827eea707e12a66455b9bd0932461ca638598`
passed [AGX Vulkan integration](https://github.com/Chindunga/ANL/actions/runs/53183872248)
(79 tests and 30,720 software-rendered reference pixels) and
[host tests](https://github.com/Chindunga/ANL/actions/runs/53183872141).

The actual kernel IOMMU lifecycle now distinguishes a confirmed active
domain from a temporarily held domain and an uncertain retained allocation.
The driver ABI's confinement flag reports only the confirmed active state.
A failed install, mapping or transition does not regain this state through
a later successful range invalidation; no fresh DMA mapping is granted
until the full domain is blocked, invalidated, destroyed and recreated.
Existing range-revocation attempts remain available to clean partial installs,
but a previously uncertain route cannot authorize releasing backing pages;
full teardown confirmation is required.
The driver startup failure path uses allocation presence rather than a
confinement assertion to schedule cleanup.

A covered PCI function without a recorded private domain is no longer
assumed blocked: it may still be in the firmware display OPEN route.
Explicit blocking now installs a blocked context and waits for invalidation.
Switching to a private domain invalidates the old OPEN tag rather than the
fresh DID; cleanup of an uncertain domain confirms both its own and old
OPEN translations are gone before freeing its tables or reusing its ID.
No new native GPU grants, scanout takeover, firmware execution or device
submission are enabled. The existing display passthrough policy at boot
has not changed. Host state-transition tests cover failed installation,
hold/restore, failed invalidation and sticky uncertainty; kernel build
and QEMU IOMMU regression results must be checked for this revision.


## Common native copy diagnostic broker — 2027-01-01

The preceding IOMMU hardening revision `945b26c44c6df2e104cc873522c0ba47c2879379`
passed the [hardened UEFI compile and kernel Clippy jobs](https://github.com/Chindunga/ANL/actions/runs/53186802219).
Other host and QEMU tests must be checked separately.

The new `native::probe::Broker` wires the validated AMD SDMA 5.2 and Intel
Gen8 ring layouts and NVIDIA Turing C46F pushbuffer descriptions into one
privileged, fixed, one-page copy protocol. It takes no app addresses,
command words or data. A future device-matched backend must prepare four
distinct, private pinned pages (source, destination, status, command
storage) with exact access roles, plus its own protected control memory.
Every prepared description is checked by the existing bounded queues and
ring/GPFIFO framing before install or submit. The source page receives a
varying epoch-generated pattern, and the destination begins with its
complement. No firmware or device-specific activation is provided here.

A successful result requires the exact private semaphore/fence sequence,
independent hardware retirement, a full-page readback of both source
and destination matching the original pattern, and confirmed teardown.
A stagnant or wrong word, regressed status, partial submission, readback
failure, corruption or elapsed poll budget cannot produce success.
The broker has a finite 100,000-poll limit plus the caller's deadline.
Once preparation succeeds, every exit calls finish; an unconfirmed
finish permanently quarantines the broker and retains the logical queue.
The unsafe backend contract requires retaining actual memory and device
ownership until independent recovery; the logical ledger alone is not a
memory pin. Each epoch must use fresh/zeroed private writeback storage
or independently prove old DMA has been quiesced and revoked. The initial
copy is a fixed diagnostic, not a rendering or compute workload.

The only shipped implementation is `Disabled` (uninhabited lease,
never arms hardware). The broker is not wired to a new syscall, render
capability, MMIO grant, device ownership path, or compositor dispatch.
No MTT hardware transport is guessed: its memory validator stays separate.
A real backend must implement the unsafe contract using the confirmed
kernel IOMMU policy plus device VM, firmware, reset and cache rules, then
pass physical tests. Software models cover all three transport paths,
bad binding, failed install/submit, stale/regressed status, deadline and
poll bound, source/destination mismatch, teardown failure and sticky
quarantine. CI compilation and execution of these tests remains pending.


### Independent copy preflight

The broker checkpoint `92be199d99e1320fac935d850338fb14e25d1cf0`
passed [AGX integration](https://github.com/Chindunga/ANL/actions/runs/53187144352)
(85 Rust tests and all 30,720 reference pixels on lavapipe).

The follow-up requires actual full-page synchronized readback *before*
publication too: the source must match the epoch pattern and the destination
must be its bitwise complement. Both output arrays are prefilled with
the inverse of their expected contents before each read. A short or
unchanged readback therefore cannot inadvertently pass due to stale bytes
in the output arrays. A failed preflight never submits, and the lease is
torn down through the same reset/revoke path. Tests cover pre-existing
expected destination, read errors and partial initial/final readback.
New tests are pending CI. No real hardware has been enabled.


## GPU virtual-memory leaf images — 2027-01-01

The preceding preflight revision `ded70680f493f5bc69c2ab8f08dcaf41e530dd4d`
passed [AGX integration](https://github.com/Chindunga/ANL/actions/runs/53187402258)
(86 tests and all 30,720 reference pixels on lavapipe) and
[host tests](https://github.com/Chindunga/ANL/actions/runs/53187402281).

`native::gpu_vm` now builds sparse, offline 4 KiB leaf-table images within
one 2 MiB-aligned GPU virtual window. The exact vendor format must be
selected from verified engine/MMU evidence, not PCI vendor alone.
It accepts only the fixed diagnostic roles and requester-specific DMA
addresses established by a future trusted backend; these are not CPU
physical addresses or app inputs. It rejects missing/duplicate roles,
unaligned/out-of-window addresses, duplicate backing identities and DMA
addresses, and values beyond conservative 48-bit DMA / 47-bit virtual
limits (32-bit for Intel legacy). Unmapped words are zero. The byte writer
requires an exact 4 KiB output and emits little-endian words.

| Format | Leaf roles and encoding |
| --- | --- |
| AMD GMC10 system memory | Source, destination, virtual fence; system+snooped+UC, read or write, no execute/TMZ |
| Intel Gen8 legacy 32-bit PPGTT | Source and destination; present, PPAT index 3 uncached, read-only or read/write |
| NVIDIA Turing MMU v2 | Source, destination, virtual semaphore and pushbuffer; coherent system aperture, volatile, generic kind, atomics disabled, read-only or read/write |

Intel/NVIDIA writable leaves are natively read/write, not write-only;
the backend must establish suitable requester permissions and prove
actual non-aliasing through the IOMMU. The new `from_prepared` helper
ties the page descriptions to the broker's four private bindings,
including omitted direct-ring and GGTT status reservations. It rejects
duplicate backing/VA/DMA identity and rejects a mismatched transport.
The Intel helper builds four legacy register-resident PDP root addresses
and four zero-filled directory images, exactly one present uncached
directory pointer to the supplied leaf. It treats all table pages as
separate DMA addresses and detects alias with included or reserved probe
pages. The selected PPAT must be independently verified/programmed, and
the engine's actual legacy PPGTT mode, context, GGTT, ring/status access,
fault/scratch-page policy and invalidation must be established before use.
AMD/NVIDIA upper page-directory formats and actual root activation are
not represented by this checkpoint. No page tables are installed, no
memory is mapped and the only shipped broker backend remains disabled.

Pinned public format references (MIT):

- [Intel Gen8 PPGTT encoding](https://github.com/torvalds/linux/blob/v6.12/drivers/gpu/drm/i915/gt/gen8_ppgtt.c)
  and [legacy layout and PPAT bits](https://github.com/torvalds/linux/blob/v6.12/drivers/gpu/drm/i915/gt/intel_gtt.h).
- [AMD GPUVM flags](https://github.com/torvalds/linux/blob/v6.12/drivers/gpu/drm/amd/amdgpu/amdgpu_vm.h),
  [GMC10](https://github.com/torvalds/linux/blob/v6.12/drivers/gpu/drm/amd/amdgpu/gmc_v10_0.c),
  and [Navi10 MTYPE](https://github.com/torvalds/linux/blob/v6.12/drivers/gpu/drm/amd/include/navi10_enum.h).
- [NVIDIA Turing MMU v2 fields](https://github.com/NVIDIA/open-gpu-doc/blob/9fdf5c4062007929d9f4e6cbad9c9771fe61b880/manuals/turing/tu104/dev_mmu.ref.txt)
  and [system-memory PTE encoding](https://github.com/NVIDIA/open-gpu-kernel-modules/blob/f6913565e860631c94879f463d0f3e0a7e7da9e2/kernel-open/nvidia-uvm/uvm_turing_mmu.c).

New tests cover exact leaf words, sparse entries, serialization and
rejection atomicity, role/range/alias checks, omitted page reservation,
and the Intel high-PDP/last-directory-entry case. CI for this checkpoint
is pending; physical GPU execution is not claimed. MTT memory metadata
remains separate, with its command and MMU formats unverified.


### AMD and NVIDIA upper directory images

The leaf/directory checkpoint `3a0c3e73e9a075978d826f0d51892bc8325909cc`
passed [AGX integration](https://github.com/Chindunga/ANL/actions/runs/53190757341):
90 AGX tests and all 30,720 Vulkan reference pixel comparisons on lavapipe.

The follow-up extends the validated leaf to sparse upper directory images:
AMD GMC10 conventional 48-bit four-level system-memory geometry (PDB2,
PDB1 and PDB0, then the leaf), explicitly requiring translate-further
disabled; and NVIDIA Turing MMU v2 4 KiB mode (PDE3, PDE2, PDE1 and
the 16-byte dual PDE0). Both construct exactly one chain. The Turing
dual entry leaves the lower/big half invalid and encodes the small half
only in its high dword pair. The root page has just four hardware index
slots, of which only index zero is reachable under the conservative
47-bit Aurora VA restriction. Each page is a separate, validated
requester DMA address, checked against the leaf and reserved diagnostic
resources; unused words remain zero. Serialization is explicit LE.

Additional evidence: AMD
[GPU directory address and flags](https://github.com/torvalds/linux/blob/v6.12/drivers/gpu/drm/amd/amdgpu/amdgpu_gmc.c)
and [system TT directory flags](https://github.com/torvalds/linux/blob/v6.12/drivers/gpu/drm/amd/amdgpu/amdgpu_ttm.c);
NVIDIA
[Turing directory geometry and small-half encoding](https://github.com/NVIDIA/open-gpu-kernel-modules/blob/f6913565e860631c94879f463d0f3e0a7e7da9e2/kernel-open/nvidia-uvm/uvm_turing_mmu.c).
The AMD image is *not* a VMID0 GART configuration and cannot be treated
as one; the existing SDMA diagnostic's VMID0 cache sync still requires
a compatible real backend and verified context policy. Other AMD geometry,
incl. translate-further, is intentionally rejected. GPU root/context
registers, TLB invalidation, ATS policy, engine initialization, firmware
and live publication remain open. No hardware operation is performed.
The hierarchy tests passed in AGX run 53191045980.


## Paired offline diagnostic images

`probe::image::build` stages a single fixed copy from a Prepared snapshot,
four requester DMA addresses and five pinned table identities. It checks
backing identity across all nine pages, including the private ring and
GGTT status page on Intel. The resulting object serializes four directories
(indices 0 through 3), the leaf (4), and a zero-initialized command page.
Intel returns four PDP addresses and a normalized byte tail. Turing returns
one root and a separate little-endian GPFIFO entry. The same broker staging
code validates the transport and generates the command stream.

Use host scratch memory only. This offline object does not retain pins or
own a live queue. Intel GGTT, NVIDIA channel state, coherency, IOMMU setup
and retirement still need a device backend. AMD is rejected because of
the VMID0 mismatch above. MTT has no verified command format here.

## Diagnostic wire and snapshot verification

The broker checks the first ticket and fixed command words against the
original lease before installation. AMD and Intel checks cover direct ring
placement, wrap and tail. Turing checks include the channel, GPFIFO address
and pushbuffer method sequence. This check does not activate AMD VMID0.

For Intel and Turing, call `Image::verify` on the final host descriptor,
command page and five table pages in `tables()` order. The verifier computes
expected sparse directory and leaf slots from the lease, checks permissions
and DMA addresses and rejects nonzero unused entries or command padding.
A mismatch identifies the descriptor, commands, directory index or leaf.
Matching bytes cannot establish pin lifetime, IOMMU state or hardware execution.

The gpu_native fuzz target reads MTT metadata from the first 44 bytes and
up to 32 little-endian page addresses from the remaining bytes. The mtt-v1
seed exercises two adjacent pages inside one aperture.

## CPU diagnostic replay

Run `cargo run --locked -p aurora-gfx --example agx_copy_replay` to check
64 page patterns per supported command profile. The AGX host workflow also
runs this example. The runner needs no GPU, Vulkan loader or driver access.

`probe::software::copy` stages one fixed copy with synthetic addresses.
`Image::replay` accepts host snapshots for Intel and Turing. It verifies
the serialized data, decodes the packet operands and walks the supplied
directory and leaf bytes using the descriptor roots. DMA values identify
host pages and are never dereferenced. Intel uses a separate simulated
GGTT status slot. Turing checks pushbuffer and semaphore translations.
AMD decodes the direct SDMA frame against flat synthetic addresses with
no GART simulation. MTT has no supported packet profile.

The caller supplies one source page, one destination page and a zeroed
status word. Errors leave the outputs unchanged. A successful CPU copy
sets the simulated fence to one. This synchronous model does not simulate
timing, cache effects, interrupts, device faults or GPU retirement.
It cannot register as a native driver or enable acceleration.
