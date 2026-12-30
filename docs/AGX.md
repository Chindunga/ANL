# Aurora Graphics (AGX) — Architecture and development record

Status: experimental 0.2.0. Working branch: GPT. This record distinguishes
committed source, verified behavior, and proposed work. It is not a release
certification.

## Architecture decisions

- Rust and no_std remain the core implementation. Keep the current Canvas and
  compositor operational as the software fallback.
- C-compatible fixed-width ABI for future external consumers; no Rust pointers,
  enum layouts or ownership are exposed as stable foreign interfaces.
- Selectively integrate C/C++ hardware/compiler components only when dependencies,
  licensing, memory ownership and error boundaries are reviewed.
- Slang is the intended shader authoring language, SPIR-V the initial shader IR.
  Neither compiler nor shader execution is integrated yet.
- Adopt Vulkan explicit resource/queue concepts, Metal layer/pipeline concepts
  and Direct3D 12 resource-state/heap concepts without claiming compatibility.
- Retain Aurora's native theme, AppKit, accessibility and event-driven damage.
  Motion is native spring physics inspired by Android, not copied Android code.
- Powerd owns policy; the graphics subsystem should implement verified policy
  inputs. Do not fabricate battery telemetry.

## Commit ledger (2026-12-27)

| Commit | Change |
| --- | --- |
| d867021 | Align AppKit theme colors |
| 09d3a73 | Share theme palette and choose accent foreground by luminance |
| f14fa14 | Record design integration principles |
| 4244299 | Refine menu bar, search glyph and dock |
| 47b7522 | Refine window chrome |
| 7916f5f | Exact rounded 8-bit blending |
| 9d6d907 | Expressive Wi-Fi glyph and motion helper |
| 8c2c174 | Connect Wi-Fi glyph to menu bar |
| 8930cc0 | Animated bar rendering entry point |
| 1e7a129 | Schedule Wi-Fi animation frames |
| db8b79f | Analytic critically damped status spring |
| 1da82d4 | Integrate spring with Wi-Fi state |
| 6a612c1 | Six motion profiles and underdamped solutions |
| eda581c | Gentle spring notification transitions |
| 88b1691 | Correct Wi-Fi icon bounds |
| 56211b2 | AGX version encoding and image descriptors |
| 9152be7 | Export AGX module |
| f26a351 | Show unknown battery status rather than fixed 82% |
| 22e840e | Bounded software command buffers |
| b2e4d91 | Adapter limits and synchronous software queue |
| e60c55e | Budgeted image allocation and generation-checked handles |
| 21d5188 | Pool-scoped handles |
| 315f033 | C-compatible descriptor validation |
| f593178 | Matching C/C++ header |

## Current interfaces and limitations

- `gfx::agx::ApiVersion`: checked bit packing, AGX 0.2.0 (the raw number stands in `agx.h` too).
- `ImageDesc`, `Capabilities`: checked 4 bytes/pixel resource sizing,
  provisional maximum image dimension 16384.
- `resources::ImagePool`: CPU-backed zeroed bytes, aggregate logical payload
  budget (not allocator overhead), maximum 4096 slots, pool identity and
  generation checks. Not a VRAM allocator or interprocess authorization layer.
- `commands::Encoder`: at most 16384 clear/rectangle commands, checked
  coordinates, allocation failure handling. Software execution respects Canvas
  clipping. No programmable pipeline.
- `SoftwareQueue`: synchronous completion serial, not asynchronous GPU fence.
- `abi::ImageDescV1`: 20 bytes, alignment 4, fixed-width format identifiers.
  Size, colour bits and format validated before conversion; converted
  dimensions must still pass resource validation.
- `gfx/include/agx.h`: experimental C/C++ layout contract, no exported functions.
- `MotionProfile`: Precise, Responsive, Expressive, Elastic, Spatial, Gentle.
  Wi-Fi and notifications are integrated; dock and window physics are pending.
  Notification exits reverse the entrance curve.

## Provenance and licensing

Version bit encoding is adapted from Khronos Vulkan-Headers v1.3.290,
include/vulkan/vulkan_core.h (copyright 2015-2024 The Khronos Group Inc.,
Apache-2.0). The upstream notice stands in `gfx/src/agx.rs`, the licence's text
in `gfx/licenses/Apache-2.0.txt`, and README lists it. No full Vulkan implementation, proprietary Apple or
Microsoft source, or Android source has been imported by these changes.
Future third-party imports require a pinned revision, license, notices,
modification record and security review.

## Verification ledger

- b2e4d91: GitHub Actions host run 52159244600 and QEMU run 52159244581 were
  initially cancelled; reruns accepted. Kernel UEFI compile, Clippy correctness,
  documentation references and dependency advisories were observed successful.
  Host workspace tests and ten QEMU jobs were observed in progress.
  No final pass result is recorded here.
- 21d5188: host run 52161586560 and QEMU run 52161586493 observed queued.
- Later changes: no passing build or runtime result recorded yet.
- Do not use historical main-branch verification as evidence for GPT.

## Repeatable verification steps

From the repository root with its pinned Rust toolchain and README dependencies:

1. Run cargo test -p aurora-gfx and cargo test -p appkit (verify package names
   against Cargo.toml; use cargo test for full workspace coverage).
2. Run cargo test and the existing correctness lint and UEFI build workflows.
3. `cargo test -p aurora-gfx --test agx_header` builds a C11 and a C++11 program
   that include gfx/include/agx.h, every warning an error, and compares sizes,
   places and constants with Rust, right and wrong descriptors too. It needs
   `cc` and `c++`; under CI their absence is a failure.
4. Run cargo run --release -p aurora-preview and inspect actual rendered output.
5. Run bash scripts/build-media.sh and ONLY=security-smoke ./scripts/qemu-test.sh,
   then ./scripts/qemu-test.sh for full headless runtime verification.
6. Verify narrow/wide displays, light/dark/high contrast, reduced motion,
   Wi-Fi retargeting, notifications, dock, window controls, and damage vs full
   redraw equivalence. Record screenshots and logs with the tested commit.
7. Inspect test results and fix failures before calling a milestone complete.

## Next implementation gates

1. Resource upload/readback with checked ranges and explicit pixel formats.
2. Backend/device abstraction, non-forgeable ownership across process boundaries,
   resource states, validated transitions and asynchronous timeline semantics.
3. Render pass and immutable pipeline descriptions; software conformance tests.
4. SPIR-V validation using reviewed tooling; Slang build integration with
   reproducible compiler versions and shader caching.
5. Hardware backend using supported drivers; advertise only real capabilities.
6. Surface presentation, GPU/CPU synchronization, compositor damage integration.
7. Layer transactions, text, materials, window/dock/control-centre spring motion.
8. Powerd telemetry and power-aware rendering; accessibility and performance.
9. C ABI callable bindings with version negotiation, error codes and ownership.
10. CI, QEMU and real-device performance/security gates before release.

For every subsequent change, append the commit, rationale, affected interfaces,
tests written/run, verification result, assumptions and remaining defects.

## Incremental implementation record

| Commit | Rationale and implementation | Verification |
| --- | --- | --- |
| 25cb111 | Add pixel-aligned CPU image upload/readback, checked bounds, overflow handling and atomic rejection of invalid ranges. | Tests written; execution unconfirmed. |
| cccb1e2 | Define explicit image states and logical barrier validation; reject mismatches and unsupported compute/presentation. | Tests written; execution unconfirmed. |
| ecfc68a | Enforce TransferDst for upload and TransferSrc for readback/byte access. New resources begin Undefined; pool validates handle and state. | Updated transfer, zeroing and stale-handle regression tests; execution unconfirmed. |
| c0032f8 | Introduce CanvasBackend and SoftwareDevice plus bounded monotonic Timeline accounting. | Software device rendering and timeline regression tests written; execution unconfirmed. |

### Implementation notes

- CPU images are zero initialized. Undefined denotes the logical access state,
  not uninitialized CPU memory. Transitioning to TransferDst permits uploads;
  transitioning from there to TransferSrc permits reading zero-filled or
  uploaded bytes.
- The software image pool rejects Storage and Present transitions. ColorAttachment
  and ShaderRead are logical states only: rendering and sampling integration
  are not yet implemented.
- CanvasBackend currently accepts CPU Canvas targets. This interface is not
  sufficient for asynchronous GPU execution or device-local image ownership.
- Timeline is an independent bookkeeping primitive; it is not yet wired into
  SoftwareQueue or a driver. Drivers must not report completion before work
  actually finishes.
- No new third-party dependencies were introduced.
- Next: unify software completion accounting with Timeline, validate target
  invariants on every public execution path, introduce render-pass validation,
  then add pipeline and shader interfaces. Do not advertise compute or Vulkan
  capabilities without real backend support.

### Execution core consolidation — 7c35530

- SoftwareQueue now owns the shared Timeline; submitted and completed counters are no longer duplicated.
- Both queue submission and direct command execution validate Canvas dimensions, pixel-buffer length and clip bounds before drawing.
- Invalid targets must not consume submission serials or modify pixels. Regression test added.
- API changes: execute_software returns Result; SoftwareQueue is no longer Copy. This is an experimental API.
- CI: host run 52164685622 documentation references passed; kernel compile, Clippy, workspace tests and dependency checks cancelled. QEMU run 52164685596 cancelled all ten jobs. No successful compilation or runtime result for this commit is established.
- Next: typed render-pass recording using existing Canvas clipping and blending; preserve the legacy command encoder and caller damage clip.

### Atomic API maintenance and verification — 67f0e7c

- Replaced deprecated AtomicU64::fetch_update with try_update, following the
  diagnostic from the pinned nightly-2026-12-20 compiler. Retained relaxed
  ordering, checked addition and exhaustion behavior.
- 5289c25: host run 52165067672 passed kernel UEFI compilation, documentation
  references and dependency advisories; workspace tests and Clippy cancelled.
  QEMU run 52165067653 cancelled all ten jobs. The main QEMU log explicitly
  reports cancellation during compilation, then skipped runtime suites and
  a failed aggregate result step. No boot failure was demonstrated.
- 67f0e7c: host run 52167103803 and QEMU run 52167103807 completed with
  cancellation of all fifteen jobs. The atomic API fix remains unverified.
- Repeated cancellations are confirmed, but their initiating cause remains
  unconfirmed. Inspect workflow concurrency and branch activity before changing
  CI policy. Avoid additional pushes while the new verification runs are active.
- Next gate: obtain successful host compilation/tests and QEMU results for a
  known source revision, then implement render-pass and pipeline state.

### Verified integration checkpoint — d12cc2e

- The AGX atomic fix from 67f0e7c is an ancestor of d12cc2e. On that
  exact GPT revision, [Host tests](https://github.com/Chindunga/ANL/actions/runs/52193254800)
  passed, including the host workspace and hardened UEFI kernel compile.
  [QEMU smoke](https://github.com/Chindunga/ANL/actions/runs/52193254763)
  also passed. The opt-in Main suite was skipped; neither run establishes
  physical Apple GPU support or proves that every AGX path ran in QEMU.
- Both workflows group runs by ref with `cancel-in-progress: true`.
  A newer run on the same ref can cancel its predecessor, consistent with
  the observed cancellations. This does not identify the initiator of each
  historical cancellation. No workflow policy was changed.

### Typed software render pass

- `render::PassEncoder` records one CPU Canvas color pass, with checked bounds
  and an explicit preserve or clear load operation. The existing command
  encoder remains available. Rectangle commands use target coordinates.
- `SoftwareQueue::submit_pass` validates the target and area before reserving
  a serial. It intersects the area with the caller's damage clip and restores
  the clip afterward. Empty intersections are successful no-ops. Invalid
  targets or out-of-bounds areas do not consume a serial or modify pixels.
- Regression tests cover clear-then-draw ordering, preserve, disjoint damage,
  clip restoration, overflowing extents and rejection before submission.
  No C ABI, dependencies or advertised GPU capabilities changed.
- This stage targets CPU Canvas only. Image-pool attachments, explicit
  immutable pipeline state and shader integration remain next.
- Local verification: `cargo +nightly-2026-12-20 test -p aurora-gfx -p appkit`
  passed, including all three new pass tests. The existing AGX header also
  passed C11 and C++11 syntax checks with warnings treated as errors.
  The new pass has not yet been verified in QEMU or on physical hardware.

### Solid-fill software pipeline state

- On GPT checkpoint 45a3cff, [host and UEFI compilation checks](https://github.com/Chindunga/ANL/actions/runs/52204824331)
  and [QEMU smoke](https://github.com/Chindunga/ANL/actions/runs/52204824339)
  passed. The full Main suite was skipped. This is integration evidence,
  not a hardware test or evidence of exercising every render-pass path.
- The CPU Canvas pass now accepts immutable `render::SolidPipeline` state.
  `OPAQUE` replaces covered RGB pixels and `source_over(alpha)` blends
  solid RGB into the existing opaque target. The command buffer snapshots
  opacity per draw, preserving order and sharing the existing rectangle
  validation, command limit and damage clipping. Legacy fills and clears
  remain opaque; no C ABI or hardware capability changes.
- A regression checks overlapping and clipped draws, intermediate alpha,
  zero alpha and legacy opaque fills. Image attachments and shader state are
  still out of scope; the next step is validated image-pool color attachments.
- Local verification: `cargo +nightly-2026-12-20 test -p aurora-gfx -p appkit`
  passed, including the new solid-fill conformance test. The new pipeline
  has not yet been verified in QEMU or on physical hardware.

### Software image-pool color attachments

- Integrated GPT checkpoint 2d84a1c passed [host/UEFI checks](https://github.com/Chindunga/ANL/actions/runs/52212216210)
  and [QEMU smoke](https://github.com/Chindunga/ANL/actions/runs/52212216203).
  The QEMU Main suite was skipped. These results are not hardware validation.
- `SoftwareQueue::submit_image_pass` renders directly into already allocated
  pool image bytes, using the existing guarded handle lookup and requiring
  `ColorAttachment` state. It validates bounds before reserving a timeline
  serial and keeps state transitions explicit. A caller must transition to
  `TransferSrc` to read the result.
- The render area clips draws, clears are opaque, and source-over uses
  straight-alpha math in the image's declared RGBA8 or BGRA8 channel order.
  Newly allocated CPU image bytes are zero-filled, so preserving an untouched
  region retains transparent black. Canvas rendering and the C ABI are
  unchanged. This implements neither texture sampling nor a GPU backend.
- Regression coverage: both byte orders, clipped writes, mixed translucent
  colors, opaque clear, transfer restriction, foreign handles, and atomic
  rejection of invalid image state or bounds.
- Local verification: `cargo +nightly-2026-12-20 test -p aurora-gfx -p appkit`
  passed, including both new attachment tests. QEMU and physical results
  for this revision are not yet established.

### Validated one-to-one software image blits

- GPT checkpoint 8ebc322 passed [Host tests](https://github.com/Chindunga/ANL/actions/runs/52219537834)
  and [QEMU smoke](https://github.com/Chindunga/ANL/actions/runs/52219537812).
  The full Main suite was skipped; these runs are not hardware validation.
- `SoftwareQueue::blit_image` copies an unscaled rectangular region between
  distinct live images in the same pool. Source and target must be in
  `ShaderRead` and `ColorAttachment`, respectively. The checked rectangles
  must fit entirely in both images. An invalid submission leaves pixels,
  resource states and queue serials unchanged.
- Blits replace destination pixels, preserve straight alpha, and swap
  red and blue only when converting between RGBA8 and BGRA8. The queue
  copies directly between disjoint image buffers without allocating a
  staging image. There is no blending, filtering, shader execution, GPU
  support, or new C ABI.
- Tests cover differing row strides, both allocation orders, channel
  conversion, alpha retention, unchanged surrounding pixels, same-format
  copy, aliased handles, wrong state and out-of-bounds requests.
- Local verification: `cargo +nightly-2026-12-20 test -p aurora-gfx -p appkit`
  passed, including both new blit tests. QEMU and hardware results for
  this change are not yet established.

### QEMU workflow continuity — b6a89dd

- Changed QEMU per-ref concurrency to cancel-in-progress: false so newer
  pushes do not interrupt active runs. Pending runs can still be superseded.
- Skip the aggregate Result step on cancellation; genuine suite failures
  remain failures. No test coverage was removed.
- Workflow 52231598339 was observed in progress before texture development.
  Confirmation of completion and cancellation-policy effectiveness is pending.

### Scaled software texture sampling — f23a16a

- Added SoftwareQueue::sample_image, reusing ImagePool::blit_views to
  validate live same-pool non-aliasing handles and ShaderRead/ColorAttachment
  states. Both source and destination areas must fit before reserving a serial.
- Nearest-neighbor pixel-center mapping supports scaling in both directions,
  with u128 arithmetic to avoid intermediate overflow. RGBA8/BGRA8 conversion
  preserves straight alpha. TextureBlend supports replacement and source-over
  with global opacity.
- Consolidated solid-fill and texture source-over arithmetic in blend_pixel.
  Retained the fast existing one-to-one blit path and its exact-copy semantics.
- Regression test covers upscaling, channel order, alpha composition,
  out-of-bounds rejection, unchanged surrounding pixels and completion serials.
  Test written; compilation and execution of this revision are unconfirmed.
- Limitations: CPU-only, nearest-neighbor filtering, no programmable shader,
  no GPU synchronization, no live compositor integration. Blending occurs
  in encoded byte space, not linear-light color space.
- Next: bilinear filtering with premultiplied-alpha interpolation, explicit
  color-space contracts, and integration with layer composition after tests.

### Deterministic bilinear texture sampling — 87f8a17

- Added render::Filter::{Nearest, Linear} and SoftwareQueue::sample_image_filtered.
  Existing sample_image retains its nearest-neighbor behavior.
- Linear sampling uses clamped texel-center coordinates and 16-bit fixed-point
  fractions; four samples are interpolated in premultiplied-alpha form and
  returned to straight alpha. Fully transparent output is canonical transparent
  black, avoiding color fringes from hidden RGB. Existing resource, state, bounds,
  channel-order, blend and timeline checks are reused.
- Regression coverage checks source-region edge clamping, 1-pixel dimensions,
  transparent RGB rejection, and midpoint interpolation. Tests written; CI
  results for this commit not yet established.
- Encoded-byte color interpolation is retained; no linear-light conversion,
  GPU execution, or new external dependency is introduced.

### Explicit sRGB sampling and composition — 5371441

- Added SamplingOptions and ColorSpace::{Encoded, Srgb}. Existing sampling
  entry points preserve their encoded-byte behavior.
- Opt-in Srgb decodes RGB through a 256-entry 16-bit linear-light lookup
  table, performs alpha-weighted interpolation and source-over in linear
  light, then encodes by nearest table entry. Alpha remains linear.
- The caller must supply sRGB-encoded source and destination; no image
  metadata, ICC conversion, wide-gamut or HDR support is implied.
  The intermediate sampled texture is still quantized to eight-bit RGBA
  before composition. Solid passes retain their original encoded policy.
- Added exhaustive 256-value transfer roundtrip and midpoint/transparent
  alpha regression tests. No external dependency. CI execution unconfirmed.
- At inspection, previous checkpoint 1b5e984 host run 52232268176 was queued
  and QEMU run 52232268197 pending; neither was reported as passed.

## On the claude branch (from 2026-12-29)

- **Per-draw scissor.** `PassEncoder::set_scissor(Some((x, y, w, h)))` keeps the
  draws after it inside that rectangle of the target, as well as inside the
  render area and the caller's damage clip; `None` ends it. An empty rectangle
  or one outside the target draws nothing and is no error; a negative size or
  one past `i32` is refused. `Load::Clear` always covers the whole render area.
  A screen and a pool image go through the same clipping code. The test compares
  seven scissors with the same draws on `Canvas` clipped by hand.
- **Buffers** (`gfx/src/agx/buffers.rs`). `BufferPool` hands out zeroed buffers
  with a limit for all together, 64 MiB for one and 4096 in number; offsets
  and lengths are multiples of 4. A buffer is made for uses (`TRANSFER_SRC`,
  `TRANSFER_DST`, `INSTANCES`) and refuses all others. `map` gives the bytes
  as a borrow of the pool, so the compiler sees to it that nothing uses or ends
  a mapped buffer. The queue copies rows between a buffer and an image
  (`copy_buffer_to_image`, `copy_image_to_buffer`; the image in `TransferDst`
  or `TransferSrc`), with bytes between the rows left alone.
- **Rectangles from a buffer.** `PassEncoder::draw_rects` reads typed instances
  (`RectInstance`: x, y, w, h, colour; 20 bytes, little-endian). They are read
  when recorded, so the buffer may change or end afterwards. One that is not
  valid refuses the whole draw and leaves the pass as it was.
- A refused copy or draw changes no pixel and takes no serial (tested).
- **Texture draws in a pass.** `PassEncoder::draw_texture` draws a part of an
  image over a rectangle of the target, in order with the pass's rectangles and
  under the same scissor and render area. The rectangle may reach out of the
  target: the pixels seen are those of the whole draw (tested against it). The
  image is named by its handle and looked at when the pass is submitted: it must
  be in the target's pool, in `ShaderRead`, and not be the target. On a screen
  (`Canvas`) such a pass goes with the pool its images are from
  (`submit_screen_pass`); `submit_pass` has none and refuses it
  (`SubmitError::NoImages`). A canvas counts as an opaque sRGB image. One that is
  turned round, for a language from the right, takes no textures.
- **Recorded work** (`gfx/src/agx/work.rs`). A `Recorder` takes barriers, passes,
  blits, samples and copies between images and buffers, up to 4096 steps;
  `SoftwareQueue::submit_work` runs them as one submission. Every step is checked
  first, in the states the steps before it leave the images in. Refused work
  changes no pixel, byte or state and takes no serial, and the error names the
  step. Work holds handles, not images: what was destroyed meanwhile refuses it.
  60,000 random pieces of work are compared with the same steps done one by one.
- **Layers** (`gfx/src/agx/scene.rs`). A `Scene` holds up to 256 layers from the
  lowest to the uppermost: a part of an image, its place and size on the target, a
  clip, an opacity, a filter and what it mixes in. They change in transactions:
  `Scene::change` collects additions, removals, a new order and new properties,
  and `commit` checks all of it and does all of it, or nothing. The scene knows
  what must be drawn again (where a layer was and where it is) and leaves out what
  an opaque layer hides. Images belong to their pool; one that is destroyed under a
  layer is refused when the scene is drawn, and nothing is drawn. Some 3,500
  changes of random scenes show that drawing again only what the scene names gives
  the picture that all layers drawn one by one give.
- **Compared with the compositor.** The desktop's windows, with shadows and round
  corners, put together from layers are what `Compositor` draws, within 2 of 255
  (`layers_look_as_the_compositor_draws_them`): a window and its shadow are one
  image there and are mixed once more. The desktop itself is still put together by
  the compositor, which needs no second copy of every window. Layers draw the
  windows that open, close and go to the shelf (docs/GRAPHICS.md).
- **Speed.** One frame of 1280 by 800 on the build machine: copy 0.3 ms, half
  clear over opaque 3.2 ms (was 6.3), the same in linear light 6.2 (20.6),
  scaled up twice with the linear filter 8.0 (25.4), in linear light 10.5 (40.2).
  The gain is from shorter ways for opaque pixels and a table for the way back
  to sRGB. The full formulas are kept in the tests, which hold both to be equal:
  all 65,536 light values, and blending and mixing in both colour spaces.
  Since then (2026-12-30) rows are drawn in runs: where the pixels to mix have
  one colour in each row, as most of a window and the shadow above and below it,
  one answer serves sixteen; one colour that only covers more or less, as at the
  sides of a shadow, needs no division; and what goes over the screen does so
  four pixels at a time (`rows::over`). With the settings of the image a step of
  a window that opens at 1280 by 800 took 16 ms and takes 8, pixel for pixel the same.
- **What an image's numbers mean** (`gfx/src/agx/colors.rs`, AGX 0.2.0). Every
  `ImageDesc` carries a `ColorInfo`: how the colours are encoded (`Srgb`, the
  default, or `Linear`: the numbers are the light) and what the fourth byte is
  (`Straight` alpha, or `Opaque`). An opaque image's fourth byte is 255 whatever
  is drawn, copied or written to it. `ImageDesc::new(..).with(ColorInfo::..)`.
- **One policy for all draws.** Each draw says in what it mixes: the numbers as
  they are (`ColorSpace::Encoded`) or linear light (`ColorSpace::Srgb`); solid
  fills have it too now (`SolidPipeline::source_over(a).in_light()`), on images
  and on a `Canvas`. A draw in light converts between the encodings of the two
  images. One of numbers, or a copy, between images encoded differently is
  refused (`SubmitError::Colors`) before anything is drawn. The colour of a fill
  is always given in sRGB. Until now sampling "in sRGB" believed the caller that
  both images were.
- **Precision.** Eight bits for each number; light is mixed with sixteen and
  rounded to the nearest code. What a filter mixed is rounded to eight bits before
  it is blended, and a linear image has few steps in dark shades: it is meant for
  coverage and light that is added up. `Capabilities::color` says so, and that
  there are neither primaries beyond sRGB nor HDR.
- **Tests.** 4,000 random draws and 3,000 fills between all kinds of images,
  orders of colours, filters and blends are compared with the same arithmetic in
  floating point: alpha within 1.1 of 255, colours, weighted by what covers,
  within 2.6. The C descriptor's last field, which had to be 0, is `color` now;
  0 means the same as before.

## GPT graphics and desktop integration — 2026-12-29

Baseline: Claude commit `ae5f7922a59af8c2adf0d7f3cdcb851afe7036e8`
(fast-forwarded into GPT, no history rewritten). Claude's [Host tests
515](https://github.com/Chindunga/ANL/actions/runs/52567866047) and
[installer build 221](https://github.com/Chindunga/ANL/actions/runs/52567866142)
passed. [QEMU smoke 361](https://github.com/Chindunga/ANL/actions/runs/52570936186)
had passed its image build, process, services, virgl GPU composition, Wi-Fi,
EC and USB steps at inspection; the overall run was not finished.
The independent backup jobs in both smoke runs failed before boot on missing
`target/nvme-fat.img` (a clean RUN_BUILD=0 job does not run the script that
creates that disk). The backup and picture suites now construct independent,
fresh GPT/FAT32 test images via `make_nvme_fixture`.

### Implemented and bounded

- **Shader module ingestion:** `agx::spirv::Module` accepts aligned binaries
  in either byte order, checks the SPIR-V 1.0–1.6 header, word-count framing,
  ID-bound limits and entry-point names/interface IDs. At most 1 MiB of
  code, 1,048,576 IDs, 128 entry points and 256 bytes per entry name.
  It owns immutable normalized words. It is deliberately NOT a full
  SPIR-V validator or execution environment. Unsupported execution models
  are retained only for inspection; no Vulkan device or API is exposed.
  A separate fuzz target exercises endian round trips and parser bounds.
- **Rasterization:** native `PassEncoder::draw_triangle` adds solid,
  single-sample triangle drawing for both Canvas and image targets. The
  integer half-plane span rasterizer normalizes winding, uses pixel centres
  and a top-left edge rule, clips to the pass, scissor and damage, and shares
  encoded/linear-light solid pipeline blending. Coordinates are bounded and
  degenerate geometry is a no-op. No vertex/fragment programs, depth,
  clipping in homogeneous space, multisampling or GPU geometry path yet.
- **GPU transport:** the existing ring-3 virtio-gpu virgl backend now requests
  and verifies completion fences for 3D submits and transfers (also the 2D
  upload feeding the 3D path). It checks used-ring advancement, descriptor
  identity, response size and echoed fence before consuming replies. After an
  invalid or timed-out chain nothing more is sent until the device has been
  reset, so in-flight DMA memory is never reused; the driver then goes on
  without 3D (since 2026-12-29, [GRAPHICS.md](GRAPHICS.md), stage 5). Bounds
  protect the one-page command stream. A QEMU assertion checks that actual completion
  fences were verified. The driver probes at most 64 capset-info entries;
  Venus, resource blobs and context-init are discovery only, not enabled.
  Mirrored hotplug outputs select the composed resource when GPU composition
  is active. Existing copy/blend boot self-tests and fallback stay in place.
- **Desktop:** one dock item per known application package identity, with
  one-to-four dots, then the exact number. Counts cover all live windows
  including minimized windows and other desks; bare anonymous surfaces remain
  separate because their titles are not safe app identities. Keyboard cycling,
  per-window menu items, running/starting state and pinning remain available.
  Screen-reader value includes the count when there are multiple windows.
  Circular, name-coloured profile icons preserve the administrator badge.
  Wi-Fi, battery, speaker, search and workspace marks use a compact original
  rounded/filled visual language inspired by mobile status iconography.
  Window entry and dock relocation share a finite critically damped settling
  curve, with existing animation, reduced-motion and power gates intact.

### Checkpoint verification

- 443 graphics/AppKit host tests, two GPU queue protocol tests, targeted
  Clippy, the ring-3 GPU release build and the compile-only hardened UEFI
  kernel check passed on the pinned nightly. Host rendering previews were
  inspected for the running-window indicators and circular profile.
- A local AddressSanitizer SPIR-V campaign completed 2,050,706 inputs with
  zero findings. LeakSanitizer could not run under this environment's
  process-tracing restrictions, so leak detection was disabled on the
  successful rerun; the GitHub campaign retains its normal sanitizer policy.
- Full-workspace testing exposed a host fixture issue on FFmpeg 7.1:
  the 18th VFR MP4 packet is assigned zero duration, which the checked MP4
  sample table correctly rejects. The fixture now encodes a lookahead frame
  50 ms after the last required frame, then remuxes exactly the first 18;
  it preserves their intended timestamps, dimensions and tested duration.
  No production media-validation checks were relaxed.
- [Host checks for the graphics commit](https://github.com/Chindunga/ANL/actions/runs/52577348259),
  [fuzzing](https://github.com/Chindunga/ANL/actions/runs/52577348165), and
  [QEMU smoke](https://github.com/Chindunga/ANL/actions/runs/52577348122)
  are independently tracked. QEMU uses the existing queued-run policy;
  the newer code is not marked runtime-verified until it boots and passes.
  Neither a virgl boot self-test nor successful SPIR-V framing certifies
  Vulkan or physical-GPU acceleration.

### Vulkan compatibility programme (acceptance gates)

Full Vulkan support is an explicit goal, not the current feature level.
Follow [the Vulkan specification](https://registry.khronos.org/vulkan/),
[the SPIR-V specification](https://registry.khronos.org/SPIR-V/),
[the Virtio GPU transport specification](https://docs.oasis-open.org/virtio/virtio/v1.3/virtio-v1.3.html),
and [Mesa Venus requirements](https://docs.mesa3d.org/drivers/venus.html).
No third-party code or graphics assets were imported for this checkpoint.
Initial Vulkan target is core 1.3; then 1.4 and supported extensions, gated
by the current version of the Khronos conformance suite, actual backend
features, and platform-specific WSI support. Update the target after
reviewing the current registry and toolchain, not by changing a version constant.

| Stage | Deliverable | Exit evidence |
| --- | --- | --- |
| 1 | AGX command validation, resources, color, triangles, shader binary intake | Host tests, fuzzing, deterministic software reference |
| 2 | Kernel-mediated GPU grants, device loss, bounded async queues, fenced transfers; virtio Venus blob/mapping and context transport | QEMU on a Venus-capable host, negative DMA tests, reset and completion tests |
| 3 | Native Vulkan loader/ICD ABI and dispatch table; instance, physical devices, device, queues and capability enumeration | Khronos header/layout tests; no unsupported capability advertised |
| 4 | Device memory, buffers, images, image views, samplers, descriptor sets, pipeline layouts, full SPIR-V validation/compilation | Allocation, lifetime, isolation and shader corpus tests |
| 5 | Render/compute pipelines, command pools/buffers, indexed/instanced draw, depth/stencil, barriers, timestamps, semaphores/fences and timeline synchronization | Reference comparisons and Vulkan CTS on the implemented version |
| 6 | Aurora WSI: surface/swapchain, images, acquire/present, resizing, multi-monitor, present timing and compositor integration | GPU screenshots, damage equivalence, resize and device-loss recovery |
| 7 | Native hardware driver matrix (Intel/AMD first; other vendors only with supported drivers), power policy, performance and accessibility | Real hardware results and CTS; no QEMU host-software renderer counted as physical acceleration |
| 8 | Vulkan 1.4 core and extensions supported by each backend | Version-specific CTS and documented extension coverage |

Porting Venus or a Mesa backend requires a license/dependency review and an
Aurora adaptation for memory sharing, device operations, threading and WSI.
The existing virgl compositor cannot be relabelled as a Vulkan implementation.
Keep software fallback stable, separate app GPU resources from privileged
desktop resources, run shader validation in a bounded unprivileged service,
and publish performance measurements before enabling more expensive effects.

## Indexed presentation and Vulkan host integration · 2026-12-29

### Native AGX

The no_std library accepts indexed triangle lists. Use a buffer with
`Usage::VERTEX` for little-endian signed 32-bit x/y pairs in target pixels,
and one with `Usage::INDEX` for little-endian unsigned 32-bit indices.
`PassEncoder::draw_indexed` takes a half-open range in index units, checks
buffer identity, usage, offsets, length, triangle count and each vertex,
then snapshots the geometry. A failed draw rolls back to the previously
recorded commands. The existing scissor, damage and blend rules apply.

`surface::Surface` owns two or three software images and an ordered queue.
Acquisition borrows the surface exclusively. Dropping a frame cancels it.
A successful present publishes a complete image for a read-only borrow.
The next frame begins with cleared pixels, including outside the pass.
The previous front survives a failed submission or resize. A resize needs
space for both image sets until the new allocation succeeds. The surface
uses a closed pool for solid draws. For compositing an external completed
frame, `surface::import_frame` validates its exact byte length and uploads
a copy to a caller-owned pool as a ShaderRead image. The caller destroys
the image once the scene has released it.

### Executable Vulkan reference

The Linux host tool in `tools/agx-vulkan` uses the system loader and ICD.
Build dependencies are C++17, Vulkan 1.4 headers, glslang, SPIRV-Tools,
vulkaninfo, Khronos validation layers, Rust and a headless-capable ICD.
Run from the repository root with the repository CI toolchain.

```sh
bash scripts/test-agx-vulkan.sh 1.3 cpu
bash scripts/test-agx-vulkan.sh 1.4 cpu
```

To select hardware, use `intel` or `amd` in place of `cpu` with the relevant
ICD visible to the loader. The selection requires the requested vendor and
an integrated or discrete GPU, a graphics/compute/present queue, dynamic
rendering, maintenance4 and headless swapchain support with readback.
Version 1.4 also requires maintenance5 and binds the precise 24-byte index
range with vkCmdBindIndexBuffer2. The 1.3 run uses vkCmdBindIndexBuffer.
The explicit hardware modes fail when only a CPU device is present.

The test compiles three local GLSL stages, validates their SPIR-V against
the shared 1.3 environment, rejects a truncated module, and checks the entry
points through AGX. A compute dispatch writes four colors to a device-local
RGBA8 storage image. A barrier makes them visible to a fragment sampler.
The graphics pipeline draws two indexed triangles on an acquired headless
swapchain image. Semaphore waits, a submission fence and transfer-to-host
visibility precede readback inspection. The tool presents at 64×64 and
recreates the swapchain at 96×64. It compares every pixel with independent
AGX scissored solid fills, then imports the result through the AGX scene
compositor for a second comparison. Only trusted build artifacts are used.
Logs and readbacks are under `target/agx-vulkan/`.

Local verification used Mesa llvmpipe 25.0.7 on the CPU. Both profiles
matched all 10,240 pixels each, with no reported validation errors.
A changed reference pixel and a bad index were rejected. All 446 graphics
and AppKit tests passed, including 51 AGX tests. The parent revision's
[QEMU GPU suite](https://github.com/Chindunga/ANL/actions/runs/52579842888)
passed with the virtio completion checks. That result covers virgl only.

### CTS and remaining integration

With a built [Khronos Vulkan CTS](https://github.com/KhronosGroup/VK-GL-CTS/tree/main/external/vulkancts)
and its matching runtime data, run the following commands.

```sh
python3 tools/agx-vulkan/cts.py 1.3 /path/to/deqp-vk
python3 tools/agx-vulkan/cts.py 1.4 /path/to/deqp-vk
```

These select six API smoke cases and two additional maintenance5 cases
for the 1.4 selection. The flag selects cases only. The installed device
determines the actual API level. Use `--device` for a one-based CTS index.
The QPA reader rejects missing, duplicate, skipped or failed results.
Only the selection names and report parser were checked locally because
the CTS binary was unavailable. Full mustpass testing remains open.

The software surface and indexed encoder run in the portable AGX library.
The Linux loader, host shader tools, headless WSI and test file exchange
are outside AuroraOS. Native driver dispatch, protected GPU memory sharing,
asynchronous device recovery, live desktop presentation, Intel/AMD device
drivers, physical measurements and full Vulkan conformance remain open.

## Shaders and pipelines of a program's own · 2026-12-29

`agx::shader` runs a checked subset of SPIR-V on the processor, and `agx::pipeline` draws and computes with it. A GPU follows
the same rules (below), so what a program draws can be compared pixel by pixel, and there is something to fall back on where
there is no device. Programs use it through `gpud`; the desktop does not draw with it yet.

### Profile 1

`Shader::new(&Module, Stage, name)` takes a module that `spirv::Module` has framed and goes through everything the entry point
can reach. It answers `Error::Unsupported { word, op }` for valid SPIR-V outside the profile and `Error::Invalid { word, op }`
for what is no valid SPIR-V, with the place in both cases. Nothing is skipped.

| | In profile 1 |
| --- | --- |
| Stages | vertex, fragment (origin at the upper left), compute; `Logical` addressing, `GLSL450` memory model |
| Capabilities | `Matrix`, `Shader`, `ImageQuery`, `DerivativeControl`, `StorageImageReadWithoutFormat`, `StorageImageWriteWithoutFormat`, `DrawParameters` (`gl_BaseVertex`, `gl_BaseInstance`) |
| Values | 32-bit floats and whole numbers, booleans, vectors, matrices, arrays, structures |
| Resources | uniform buffers, storage buffers (with an open array at the end), push constants, 2D textures in one or several sizes, samplers, both together, storage images, shared memory with atomics |
| Slopes | `dFdx`, `dFdy`, `fwidth`, fine and coarse, in fragment shaders |
| Flow | all structured control flow, functions (32 deep, none that calls itself), `discard`, barriers |
| Functions | GLSL.std.450 but for the matrix functions and most of the packed ones |
| Between stages | 32 locations, smooth, `flat` and `noperspective` |

Matrices may lie in buffers column by column or row by row (`row_major`). What lies in a buffer may not lie on something else: the rows or columns
of a matrix, the things in an array, the members of a structure; no device says what it would make of that.

Not in it: 8, 16 and 64-bit numbers, `gl_DrawID`, `textureQueryLod` and what keeps a sampler off some sizes (`MinLod`), arrays of textures, geometry
and tessellation, pointers kept in variables, subgroups.

Limits, so that no module costs much more than its size: 65536 identifiers and registers, 131072 steps, 4096 words for one
value, 32 resources, 256 bytes of push constants, 1024 invocations in a workgroup, 32 KiB shared, and a bound on the work of
the checks themselves. A checked shader cannot leave its registers or its buffers: a place beyond a buffer reads as nothing and
is not written. Loops may be endless, so every submission has a number of steps (2^32, or what `SoftwareQueue::limit_steps`
says) and every invocation 2^22 of them.

### Pipelines, groups and passes

- `Layout` names the resources by set and binding; `Layout::of` makes just the one that some shaders want. A `Group` holds
  the resources of one set.
- `RenderPipeline::new` and `ComputePipeline::new` check everything that does not change from draw to draw: stages, resources
  and their kinds and sizes, vertex formats, the values between the stages, push constants. A vertex shader may not write to
  memory.
- `Pass` holds draws with viewport, scissor, indices (16 or 32 bits), copies, depth, marks and blending. `Dispatch` holds one compute
  job. Both are checked again with the images and buffers of the moment, before anything is done.
- **Marks** (a stencil buffer) are 8 bits beside each depth, in a `DepthImage::with_marks`. A `Stencil` in the pipeline says for each side
  a triangle can show how the draw's `mark` compares with the one that is there, and what becomes of that one when it does not, when
  only the depth does not, and when both do; and which bits are compared and changed. A shader for pixels that may discard them, gives
  their depth or writes to memory is asked first, as Vulkan has it. On a device such an image is `D32_SFLOAT_S8_UINT`; without that format (every known desktop
  driver has it) such images are refused as unsupported, and everything else works.
- **Four samples for each pixel** (`Drawing::samples`) make edges smooth. The triangles are looked at in four places of a pixel, at 2, 6, 10
  and 14 sixteenths across and down, as Vulkan's standard places are; the shader for pixels runs once, for the middle, and its colour goes to the
  places that are covered. A pass of such pipelines has colours, depths and marks of its own, four for each pixel; they begin with
  what `Load::Clear` says, there is no depth image, and all its pipelines have four. At the end each pixel gets the mean of its four colours: of
  their light where the pass's `space` is `Srgb`, else of the numbers. For the time of the pass a pixel takes 16 bytes more, 32 with depths
  and 48 with marks on a device (32 here); without room for them the pass is refused with `Limit`. A device keeps them for the next pass of that size
  until an image needs the room, and does not write them to memory if it can do without. The mean may differ by one between devices.
- **Several images at once** (`Drawing::others`, `Pass::others`): what a shader for pixels gives at location 1, 2 and 3 goes to as many more images
  beside the first, four in all. They are of one size and each is another one; each has its own format, its own space, for what it gives and for
  what it is cleared to, and with four samples its own mean. Blending, the area and the depth image are the same for all of them. An image that the shader has no colour
  for stays as it was, and a colour for a place that the pipeline does not have is an error when the pipeline is made (`Output`). On a device that needs
  `independentBlend`, which every known one has; without it, only pipelines that leave some image alone are refused as unsupported.
- **Images of floats** (`Format::Rgba16F`, half floats, 8 bytes for each pixel) are for what comes before a picture: light brighter than white and the
  finest shades of what is dark, added up without loss. Shaders draw on them, sample them and, where they say `rgba16f`, write them; nothing is cut off, not when
  a pass clears, blends or takes the mean of four samples, and all three are in the numbers as they are: such an image holds light, `Srgb` or not. A last pass
  draws from it on one of 8 bits. `agx::halves` turns numbers into halves, to the nearest one; Vulkan lets a device cut the rest off instead, so results
  may differ by a thousandth of what they are, and what is beyond 65504 may be the largest number or infinite. An image that a shader writes has to be of the format it
  says (`Binding` when the group is made). The older ways to draw (rectangles, surfaces, layers) and the screen take images of bytes only, and say `Format` else.
- **From image to image** colours go with `Worker::copy`: a part of one image, or of one of the sizes of a texture, to a place in another one of the same
  format (`vkCmdCopyImage` on a device). So the smaller sizes of a texture are drawn by the program itself, each from the one before, on an image of
  that size; a texture in several sizes is not drawn on directly. An image is not copied onto itself (`Aliased`), and depths stay where they are (`Target`).
- **Counts out of a buffer** (`Draw::counts`, `Worker::run_counted`): a shader says how much the next pass draws, or how many workgroups run, in the words Vulkan
  has for it (`VkDrawIndirectCommand` and the others). They are read before the pass begins, checked like any other numbers and then said in the draw. A
  device never takes them from the buffer itself: with `vkCmdDrawIndirect` a wrong number could name an index beyond its buffer, which Vulkan does not
  define unless `robustBufferAccess2` is there. It costs reading twenty bytes, and what a shader writes there during the pass counts for the next one.
  One draw may stand for many (what Vulkan calls `multiDrawIndirect`): their words follow each other, at most 4096 draws in a pass, and one without
  corners or copies draws nothing. So a shader that looks which of many things are in sight writes a zero for the others.
- **Slopes** say how a value changes from one pixel to the next: a line can be as wide far away as it is near. The pixels of such a shader
  are drawn four at a time, two next to two from an even place on, as Vulkan has it; those of the four that are not drawn run for the others to
  compare with, and neither write to memory nor count. All slopes are the finest there are: from the pixel beside, and from the one above or below.
  Vulkan leaves open what a slope is towards a pixel that was discarded or goes another way in the shader; the processor says 0. Shaders without
  slopes run once for each pixel, as before; those with them run more often, the more so the smaller the triangles are.
- **Textures in several sizes** (mip levels) neither flicker nor blur where they are seen from far away. `ImagePool::create_with_levels`, `Worker::texture` and the
  SDK's `gpu::Queue::texture` make one of up to 15 sizes, each half as large as the one before, down to a single pixel; shaders only read it. `agx::levels` makes the
  smaller ones from the first: of colours the light is mixed (`ColorSpace::Srgb`), of anything else the numbers, and what is clear does not colour what is beside it;
  `Queue::texture_of` does all that for a program. As it is done before anything goes to the worker, a device and the processor have the same bytes.
  `texture()` takes the size of which one pixel is about one of the picture: the logarithm of how much of the first size is in a pixel, of the longer of its two sides, with
  the shader's bias. The four pixels that go together take the same, by the first of them; Vulkan leaves that open, and a device may take it for each. Between two sizes
  a sampler takes the nearer or mixes them (`Sampler::between`). `textureLod`, `textureGrad`, `texelFetch`, `textureSize` and `textureQueryLevels` name a size themselves.
  A shader for pixels is only drawn four at a time for it if a texture that it samples this way has more than one size. A device that can only share
  images of one size with this side (all its memory is visible, and its driver says so) refuses such a texture with `Limit`.
- **All or nothing:** shaders write to copies, which take the places of the images and buffers when the whole submission is
  done. After a fault (`Fault::Fuel`, `Unreachable`, `Barrier`) or a refusal everything is as it was.
- A buffer bound at two places of a submission is one and the same. Vertices and indices may not come from a buffer that the
  pass writes to.
- The conventions are those of Vulkan: depth from 0 to 1, y downwards, a height below 0 turns the picture over, 8 bits of
  a pixel's fraction, the top-left rule, the first corner gives what is `flat`.

### How it is checked

`scripts/test-agx-shaders.sh` runs 32 jobs, each with the shaders as `glslang` or Slang makes them and after `spirv-opt -O`, on the
interpreter and on the machine's Vulkan 1.3 device through `tools/agx-vulkan/shade.cpp`, with the validation layers, and
compares numbers, pixels, light, depths and marks. `--keep` writes what the device made to `gfx/shaders/expected`, which the host test
`shaders` compares with where there is no Vulkan. `--compile` makes the SPIR-V anew. With lavapipe (Mesa 25.2.8) all agree.

lavapipe takes shortcuts when it chooses a texture's size. The script turns off those that can be (`GALLIVM_PERF`); its logarithm stays a rough one, up to a
twentieth of a size off, so the job `levels` allows as much, and the host test `pipelines` compares with exact values.

Where a triangle reaches behind the viewer, lavapipe's values for `noperspective` inputs are off the screen, some of them
infinite. AGX follows the formula of the specification; the host test `pipelines` checks that every pixel still has its own
place. That term is left out of the one job where it matters.

A picture drawn as four passes on parts of it is the one that a single pass leaves (`parts_of_a_picture_are_the_same_as_in_the_whole_one`), wherever the
parts meet.

The host test `short` has a memory that refuses one piece after the other, at every place where a submission, a pool, a surface or a scene asks
for some. AGX says so each time (`Allocation`), images, depths, buffers and layers are as they were, and the same work
leaves the right pixels when it is done again. What takes layers away (`Scene::clear`) needs no memory.

The host tests `pipelines` and `shader_rules` have the rules of drawing and of what is refused. `a_module_with_wrong_words_does_no_harm`
and the fuzz target `spirv` change words of these shaders and run what still passes the checks.

### Shaders in Slang

`scripts/slang.py file.slang` makes the SPIR-V: every shader of the file a module of its own with the entry point `main`, beside it, `lit.slang` for example
`lit.vert.spv` and `lit.frag.spv`. `--whole` makes one module in which the shaders keep their names. Without a file it goes through `gfx/shaders`; `--check`
writes nothing and says what is not as the sources give it, which CI asks after every change to AGX.

- **One compiler.** The version (2026.12) and the SHA-256 of what is fetched are in the script. It comes from the Slang project's own Python package on
  PyPI (`slangpy`), which carries the compiler as a library with its headers, for Linux on x86-64 and ARM; `tools/slang/slangc.cpp` is the small
  program around it. Everything is in `target/slang`. Slang is under the Apache licence 2.0 with the LLVM exception. Nothing of it is in the image, and
  building the image does not need it, because the modules are in the repository like those from GLSL.
- **The same words everywhere.** The options are the same for every file (SPIR-V 1.3, `-O2`, no names of files or folders), and the
  same source gives the same bytes in another folder.
- **What is wrong is shown** as Slang writes it, with the line and the place; warnings are errors.
- **Only what changed is made again.** What a file gave is kept by the compiler, the options and the SHA-256 of the file and of every file it reads.

What Slang writes needed two things that the profile had not: it numbers copies from the first of the draw (`SV_InstanceID` is `gl_InstanceIndex` less
`gl_BaseInstance`), and its matrices lie row by row in the words of SPIR-V, which are the other way round than its own. For a program nothing changes:
`mul(m, v)` in Slang takes the same sixteen numbers as `m * v` in GLSL. A device has to have `shaderDrawParameters` for the first; it is asked for
(`vkGetPhysicalDeviceFeatures2`), `Abilities::draw_places` tells programs, and without it such shaders are refused as unsupported
(`SV_VulkanInstanceID` and `SV_VulkanVertexID` need nothing). The jobs `blur`, `tent`, `lit` and `lit_slopes` are in Slang: a function for any kind of weight, both
stages in one file, loops, `switch` and slopes. `rows`, `places` and `places_listed` have the two things by themselves.

### What is open here

- Samples that a shader reads, or that are kept between passes.
- Speed. The interpreter is for comparing and for small pictures; the desktop's own drawing does not go through it.

## A Vulkan device behind messages (Venus) · 2026-12-29

`gfx/src/agx/venus.rs` is the first part of AGX that makes a real Vulkan device work. It is meant for virtual machines, whose
host offers its GPU through virtio-gpu, and it needs no Vulkan loader or driver in AuroraOS: each Vulkan call is written into
a stream, and the host makes it. The format is Venus (the one Mesa's `venus` driver and virglrenderer share). AuroraOS has an
encoder of its own; from virglrenderer's sources (MIT) only the layout of the words was learned.

| File | What it does |
| --- | --- |
| `venus/wire.rs` | Words of a stream, with a limit; what does not fit is never sent in part. Reads answers, trusting none of them. |
| `venus/call.rs`, `venus/call/draw.rs` | The 69 calls AGX makes, those for pictures in the second. Nothing else can be written, and objects have types. |
| `venus/device.rs` | `Device`: chooses an adapter, shares buffers with it, builds compute pipelines, runs them and waits. How messages travel is a `Host`'s business. |
| `venus/device/draw.rs` | Images, samplers, pipelines that draw, and passes. |
| `venus/proof.rs` | A shader with loops, branches, switches and functions, done by the device and by the interpreter; both must leave the same bits. |

What holds:

- Only a shader that passed AGX's own checks (Profile 1) goes to a device, and `robustBufferAccess` is on: one that reads past
  its buffer gets nothing of anybody else's.
- Memory, objects and the length of a message are limited for each `Device`. New buffers are cleared before anybody sees them.
- Everything a caller holds is counted; the device lets go of it when nobody holds it any more, never while work runs.
- Images are in memory of the device's own where it has such, and are cleared before anybody sees them; pixels go through a kept
  buffer of up to 8 MiB (4 MiB where there is no room for that). Pipelines that draw pass the checks of `RenderPipeline::new` first, passes those of `Device::pass`: formats, sizes, ranges,
  and that no image is used in two ways. The device then does a pass as one render pass, or as several with barriers between
  them where a draw reads what one before it wrote, or where the encoding of colours changes.
- An answer that is missing, garbled or says `VK_ERROR_DEVICE_LOST` makes the device *lost*: every call after that returns
  `Lost` at once and nothing more is sent. The caller opens a new one or goes on with the software queue.
- The end of the calls is seen in shared memory (a last call whose answer is the mark), without a fence. Only finished GPU
  work is waited for with a fence of the queue's own timeline.

How it is checked:

- `scripts/test-agx-venus.sh` talks to the real other side, virglrenderer with its render server and lavapipe behind it, with
  Vulkan's validation and synchronization layers on. All 15 jobs of `gfx/tests/shaders/jobs.rs`, plain and optimized,
  leave what the interpreter leaves, and the rules in `gfx/tests/compute/rules.rs` (clearing, depths, marks with every comparison and operation, four samples, several images, textures, shaders that write, some 75 refusals)
  get the answers they get from the processor in the host test `compute`; nonsense in the stream loses the device within its time limit. The layers found three
  faults the results had not shown: a command buffer begun again without a pool that allows it, and buffers, then images, that were not
  declared shareable. The workflow `agx-vulkan.yml` runs it.
- `gfx/tests/venus.rs` runs without another side. It repeats a recorded conversation (`gfx/tests/venus/talk.bin`, written by
  the script with `--keep`) and checks every byte sent; then the other side falls silent at each message, and answers are
  changed or cut short at each word: no panic, no memory beyond the limit, no window left open, and silence after the loss.

## Programs compute and draw on the GPU · 2026-12-29

The way from a program to the device ([ADR 0015](adr/0015-programs-and-the-gpu.md) has the reasons):

```
 program ── abi/gpuipc.rs ──> gpud (one for each program) ── abi/gpubox.rs ──> virtio-gpu (driver) ──> host: a process for each context
            channel, 1 MiB      checks shaders, holds          box: one message      SUBMIT_3D, blobs,
            shared memory,      buffers, writes Vulkan calls   at a time             contexts; no data
            more for pictures
                                └───────────── window: 64 MiB of the device's memory ─────────────────> the GPU
```

| Part | What it does |
| --- | --- |
| `appkit/src/gpu.rs`, `userland/sdk/src/gpu.rs` | What an app uses ([SDK](SDK.md#computing-and-drawing-with-shaders)): a queue of requests that never waits. The first of the two is tested on the host. |
| `userland/src/gpu.rs` | `Line`, the bare way to a worker, and `Gpu`, whose calls each wait for their answer, for tests and tools. |
| `gfx/src/agx/compute/wire.rs` | How pipelines, groups and passes are written in the shared memory, for both sides. Reading takes whatever comes. |
| `gfx/src/agx/compute/serve.rs` | What a request does. `gpud`, the host tests and the fuzz target `gpu` (a program that asks for anything, a worker that answers anything) use the same. |
| `userland/src/bin/gpud.rs` | The worker. `venus::device` on a `Host` that goes through box and window, or the interpreter, both behind `gfx/src/agx/compute.rs` (`Worker`; its images and passes are in `compute/draw.rs`). A device that can only compute is not used. |
| `kernel/src/helperport.rs` | Starts a worker, locked in, and ends one that outlives its program. The same code serves `pdfd`. |
| `kernel/src/gpuport.rs` | Gives out the driver's four places; knows of no message. |
| `userland/src/bin/virtio-gpu/vulkan.rs` | A context for each worker, its device memory in its window, its messages on descriptors apart from the display's. |

A finished picture goes to the program at once. The program has the kernel make more memory between itself and its worker
(`helper_open(HELPER_MORE)`), lends it to the worker by its number (`LEND`), and the worker writes the picture there (`SHOW`). The app then
draws from that memory straight into its window: `Queue::frame` gives a `Frame`, `Ui::set_frame` shows it. For 1920 x 1080 that is one request
and one submission to the GPU instead of eight, and two copies less: `gputest` measured 30 ms at once and 110 ms in pieces (once, in QEMU with lavapipe on the host). `Queue` keeps at most three such pieces and writes into one again when no
`Frame` looks at it any more. The worker only writes there and depends on nothing in it, so a program that changes it meanwhile harms only its own
picture. A worker has at most four pieces, of 32 MiB each, 64 MiB together and a sixteenth of the machine's memory; where there is none to be had, the picture comes in
pieces through the first memory, and the app sees no difference.

Limits: 48 MiB of buffers and 96 MiB of images in a program's worker (3/8 and 1/4 of its heap without a GPU, so 24 and 16 MiB on a small computer), 256 things, 256 KiB a message and so a
shader, 5 s for one piece of work on a device and 2^30 steps on the processor. Two workers a program, four a person, six in all, four
of them on the GPU; whoever comes later computes on the processor.

`run gputest` compares results and pictures with the interpreter in its own process, sends broken shaders and wrong numbers, goes beyond the
limits, and runs a shader that never ends. It runs without a GPU in the `hardening` suite. `ONLY=gpu-vulkan` (QEMU with `venus=on`; the host needs virglrenderer with Venus, `virgl_render_server` and a Vulkan driver) runs it
on the device, looks at the apps `apps/fractals` and `apps/models` there, then ends the driver under a computing program, and then has the device reset.

What a program can ask for it learns first (`ABOUT` with `OF_ABILITIES`, `gfx/src/agx/abilities.rs`): the number of the shader profile, the newest SPIR-V, the largest image, buffer, push constants
and workgroups, how many things a pipeline may have, and the abilities that only some devices have. It is the lesser of what AGX lets through and what the device says, so that nothing is promised that is refused afterwards;
`gfx/tests/compute/rules.rs` and `gputest` ask for as much as is said, and for one more. `Abilities::BASE` is what every place can do: a device that says it can do less than that is not used.
The name of the device is not among it: a program has no need of it, and could tell computers apart by it.

Where a device differs from the processor: an index beyond the vertices gives a corner of zeros instead of a refusal; a shader for pixels
that never ends loses the device, not only the pass; edges and mixed colours may differ in the last bit; and shaders for corners or
pixels that write need `fragmentStoresAndAtomics` (they are refused as unsupported without it).

Open: pictures that the display takes straight from the device's memory, without the processor, and the desktop's own drawing through a pipeline.
