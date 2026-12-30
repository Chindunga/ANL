# AuroraOS — prioritized development roadmap for Claude

Date: 2026-12-28. Continuation of the integrated GPT branch.
Read [GPT-DEVELOPMENT-NOTES.md](GPT-DEVELOPMENT-NOTES.md), [AGX.md](AGX.md)
and [GPT-PARALLEL.md](GPT-PARALLEL.md). This is a working implementation
checklist, not a release promise. Existing subsystems must be extended rather
than replaced or duplicated unnecessarily. AGX is intended to approach modern
explicit graphics APIs in capability, reliability and performance, not to claim
source/API compatibility with Metal, Vulkan or Direct3D.

## P0 — Preserve baseline and establish reproducible verification

- [x] Preserve original Claude history and all integrated GPT commits.
- [x] Record current implementation and known limitations.
- [x] Prevent new pushes from cancelling active QEMU runs under the QEMU concurrency policy.
- [ ] Fetch current GPT head, inspect changes since handover and reconcile both streams.
- [ ] Establish a stable graphics CI snapshot (e.g. GPT-verify/graphics) separate
  from GPT-verify/security. Do not rewrite the shared branch or move a running
  snapshot. Review host concurrency separately.
- [ ] Run targeted aurora-gfx/appkit tests, workspace tests, Clippy correctness,
  hardened UEFI compilation, documentation checks and dependency audit.
- [x] Verify C11/C++11 descriptor layout against Rust, including malformed inputs.
- [ ] Run GPU composition QEMU suite, overflow-check suites, full Main suite,
  host fuzzing and independent security/driver recovery suites.
- [ ] Diagnose and fix actual failures; record cancellation separately from failure.
  Save exact tested SHA and logs. Do not mistake earlier integration checkpoints
  for verification of the current head.
- [x] Package the required Vulkan-Headers Apache-2.0 license and notices;
  verify all new third-party import provenance.

Gate: reproducible green results for a named integrated revision, with remaining
physical and independent security validation explicitly recorded.

## P1 — Complete robust software graphics and resource contracts

- [x] Checked version, image formats, allocation bounds and pool-local handles.
- [x] Bounded command encoder, synchronous timeline, resource state validation.
- [x] Render areas, preserve/clear, immutable solid fill and alpha blending.
- [x] CPU color attachments, format-aware blits, scaling, nearest and bilinear
  sampling, opt-in sRGB linear-light texture composition.
- [x] (Done 2026-12-29, `gfx/src/agx/pipeline.rs`, see AGX.md, "Pipelines, groups and passes".) Add explicit per-draw scissor, viewport and load/store semantics where
  justified; keep damage clips intact and define empty-region behavior.
- [ ] (Done but for mapping: buffers are read and written by copies. Vertex formats and 16 and 32-bit indices are in `gfx/src/agx/pipeline.rs`.) Add buffer resources with usage flags, checked ranges and alignment,
  map/unmap lifetimes, budget enforcement, typed vertex/index descriptions.
- [ ] Define render/compute/transfer usage, access and ownership model; no
  unsupported capability may be advertised. Avoid public bypasses.
- [x] (Done 2026-12-29, `gfx/src/agx/work.rs`, see AGX.md.) Add command recording for resource barriers, copies and texture draws,
  validated before mutation, with well-defined lifetime retention.
- [x] (Running out of memory: 2026-12-30, host test `short`, which found one place that ended the program instead.) Test both sampling modes end-to-end, color precision and downsampling,
  clipping, wrong state, stale/foreign handles, out-of-bounds and aliased
  resources, OOM and sequence exhaustion. Measure overhead, avoid redundant
  copies, optimize only after profiling.
- [x] (Done 2026-12-29, `gfx/src/agx/colors.rs`, see AGX.md.) Define explicit color metadata, consistent linear-light solid/texture
  policy, precision, alpha representation and HDR/gamut capability reporting.
- [ ] Separate software conformance/reference implementation from device API
  as complexity grows; preserve backward-compatible wrappers where useful.

Gate: deterministic reference outputs and bounded failures without partial
mutation on rejected submissions.

## P2 — Programmable pipeline and shader toolchain

The Linux Vulkan reference now compiles and validates vertex, fragment and
compute shaders. A compute-generated texture is sampled by an indexed quad.
See [AGX.md](AGX.md) for the supported subset and native deployment limits.

- [x] (Done 2026-12-30, on the processor and on a Vulkan device, see AGX.md, "Pipelines, groups and passes".) Define immutable pipeline layouts, bind groups/descriptors, shader stages,
  push constants, vertex input, rasterization, depth/stencil and blend state.
- [x] (Done 2026-12-30: `scripts/slang.py`, see AGX.md, "Shaders in Slang".) Integrate pinned Slang compiler in host build tools, emitting SPIR-V;
  verify license, reproducibility, diagnostics and cache keys.
- [x] (Done 2026-12-29 for profile 1: `gfx/src/agx/shader/check.rs` checks types, dominance, layouts and limits of all that an entry point reaches; the shaders of the repository also pass `spirv-val`.) Use reviewed SPIR-V validation/toolchain components; enforce limits,
  stage/resource compatibility and feature requirements. Structural checks
  alone do not constitute full shader validation.
- [x] (Done on the software backend, which runs the shaders and agrees with lavapipe: `scripts/test-agx-shaders.sh`.) Add minimal supported programmable triangle, textured quad and
  compute dispatch only on a backend that actually executes them.
- [x] (Host tests `shader_rules`, `pipelines`, `shaders`; fuzz target `spirv`.) Test malformed shaders, invalid bindings, incompatible pipelines,
  resource limits and determinism. Fuzz untrusted input boundaries.
- [x] (Done 2026-12-30: `Abilities`, with the number of the shader profile and `Abilities::BASE`, see AGX.md, "Programs compute and draw on the GPU".) Provide capability negotiation and versioned shader artifacts; keep
  optional features separate from the baseline.

Gate: validated real shader execution, known output tests and honest capability
advertising. Do not build a fake shader API that returns success without execution.

## P3 — Real GPU backend and asynchronous device execution

The host integration exercises loader and queue selection, allocations,
synchronization, resize and presentation on a software ICD. Hardware modes
require vendor-matched GPUs. The native path has a synchronous AGX surface
and a tested virgl compositor. Full device-backend work remains open.

- [x] Audit existing GPU driver, virtio-gpu, kernel display, surface and DMA
  interfaces; map what is usable and identify missing transport or device work.
  (GRAPHICS.md; AGX.md, "A Vulkan device behind messages (Venus)".)
- [x] (virtio-gpu with the host's Vulkan (Venus), through an encoder of our own, ADR 0015. No physical GPU has a driver here.) Select a real hardware path appropriate to AuroraOS; assess virtio-gpu
  accelerated transport and reviewed Vulkan/driver components, including
  dependencies on host OS, kernel interfaces, licensing and C/C++ FFI.
  Do not assume a Linux Vulkan loader can run unmodified on AuroraOS.
- [ ] Implement adapter enumeration, device feature negotiation, queue families,
  GPU buffer/image allocation, staging and resource lifetime management.
  (Done for programs, one queue each: `gpud`, `gfx/src/agx/venus`, optional
  features as `Abilities`. Open: more than one queue.)
- [ ] Implement real pipeline creation, command submission, completion fences,
  asynchronous timelines, ordering, resource hazards and device-loss recovery.
  (Pipelines, passes, compute, fences and the loss of the device: done, with the
  processor going on. Open: work that overlaps, timelines.)
- [ ] Implement presentation/swapchain or native surface handoff and scanout,
  resize, display hotplug and suspend/resume. Keep software fallback.
  (The desktop composes on the 3D device and falls back. A program's picture is
  still read back and shown through its window, not handed over.)
- [x] Enforce per-process resource ownership, quotas, checked DMA/IOMMU and
  isolation across users/sessions. No arbitrary GPU address exposure.
  (Each program has a context and a limit of its own in `gpud`, and names things
  by numbers only; suite `gpu-vulkan`, program `gputest`, fuzz target `gpu`.)
- [ ] Demonstrate GPU execution via trace/counters and output verification,
  not API name or software-only test. Benchmark latency, throughput, power
  and memory against comparable workloads, not unsubstantiated parity claims.

Gate: real GPU rendering and compute on supported hardware, with recovery,
synchronization and isolation tests.

## P4 — Compositor and desktop integration

- [x] Integrate AGX with existing gfx compositor and desktop surfaces; start
  with controlled opt-in offscreen composition, then compare against Canvas.
  (Windows on their way are AGX layers in the composed desktop; a whole desktop
  from layers is compared with the compositor in a test.)
- [x] Add scene/layer transactions, z-order, clipping, transforms, opacity,
  damage tracking and surface lifetime. Preserve foreground session isolation.
  (`gfx/src/agx/scene.rs`. Transforms are place and size; nothing turns or
  slants. Locking the screen ends a movement and its image.)
- [ ] Add text/glyph caching, icons, masks, rounded corners and material/effect
  rendering with bounded cost and accessibility fallback. (Icons: every one there
  is, at the sizes it is shown in and on both grounds, is on two sheets that
  `aurora-preview signs` writes. Drawn by Canvas; not yet through AGX.)
- [ ] Connect animation clock and spring profiles to dock, windows, menus,
  control centre, notifications and transitions; support retargeting and
  reduced motion. Avoid needless redraw on static content. (Done: notifications,
  the network sign, windows that open, close and go to the shelf; menus, panels,
  notes, desktops and light/dark fade; panels, sheets and the quick look come to
  their place; the light under an app that starts; icons of the shelf that glide
  to their places; switches in Settings slide. Open: numbers inside of windows.)
- [ ] Refine native desktop with macOS-inspired global menu bar, dock, native
  window controls and Finder/Explorer fusion for Files; Android-inspired
  expressive icon motion; original visual assets only. Preserve Aurora identity.
  (Done in Files: folders as cards or in a list, sorted by any column, dates,
  everything as cards with small pictures, a quick look with the space bar.)
- [ ] Verify screenshots at multiple sizes, light/dark/high contrast, input
  hit-testing, window resize, multi-display, damage/full redraw equivalence
  and accessibility. Test keyboard navigation and screen reader integration.
  (Done on the host: `legible` measures every word in the three looks, from the
  left and from the right, at 100 and 200 %; `turned`, `damage`, `controls`.)

Gate: functional desktop using AGX where supported, without regression in
session boundaries, input, accessibility or fallback rendering.

## P5 — Power, kernel and assurance (parallel work stream)

- [ ] Continue GPT-PARALLEL.md security items and reconcile all changes into
  integrated snapshots. Prioritize memory isolation, driver recovery, IPC,
  storage integrity, secure boot, authenticated updates and release gate.
- [ ] Finish foreign filesystem alias/incarnation design before enabling
  shared/explicit writeback on those volumes.
- [x] Review privileged desktop broker and trusted sign-in paths, including
  no-park low-memory fallback. Verify session handover and surface revocation.
  (The fallback gave the next person the desktop, and so the program windows, of the one before. A shell and a desktop
  now belong to one person; without room a session ends, after a word. Sign Out is new. KERNEL.md, "Sessions at the
  screen"; QEMU `sessions`.)
- [ ] Complete hostile-driver, DMA/IOMMU, race and OOM fault coverage, plus
  physical storage/power-cut tests and independent audit.
- [ ] Keep powerd authoritative for OS-layer power policy. Feed graphics real
  telemetry and policy, not fabricated battery or thermal values.
- [ ] (Refresh rate and real size of a screen: read from its EDID, see GRAPHICS.md, "What a screen says about itself".)
  (Power-aware effects: `powerd` tells the desktop to draw sparingly, see POWER-POLICY.md.)
  Implement refresh/frame pacing, idle rendering, suspend/resume and
  power-aware effects using measured policy inputs. Preserve responsiveness
  and verify physical ACPI/thermal/battery/audio/RTC behaviour.

Gate: security and release gates pass on integrated revision; physical and
independent validation explicitly assessed.

## P6 — SDK, foreign ABI and production readiness

- [ ] Define callable versioned C ABI with opaque handles, explicit ownership,
  struct sizes/reserved fields, fixed-width errors and exception/panic
  boundaries. Add C/C++ consumers and ABI regression tests.
- [ ] Provide Rust-first SDK and C/C++ interoperability; Slang shader tooling,
  sample apps, build tooling and debugging docs. Use existing app packaging.
- [ ] Add validation diagnostics, GPU/CPU profiling, resource tracking,
  frame captures and reproducible performance workloads.
- [ ] Build physical install media, perform full QEMU and real-device matrix,
  security review, stress/endurance, thermal, crash and update/rollback checks.
- [ ] Release only when supported capability and performance claims match
  evidence. Update versioning, license bundle, documentation and risk ledger.

## Implementation discipline

For each completed task, commit code and tests, run relevant checks, record
exact results and limitations in the owning documentation, and mark only
verified gates complete. Keep partial work distinguishable from passing work.
Use non-force fast-forwards, reconcile parallel changes and avoid duplicate
subsystems. Prefer coherent testable changes over frequent isolated commits
that interrupt host CI. Never remove a security gate to obtain a green run.

Priority order: P0, P1, P2/P3 in coordinated increments, P4, P6; P5 continues
in parallel subject to integration and verification dependencies. No timetable
or claim of full Metal/Vulkan/Direct3D parity is implied.
