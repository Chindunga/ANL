# AuroraOS — GPT development handover

> **Merged into `claude` on 2026-12-29** (a merge of both histories at GPT a58b099; nothing was rewritten or squashed). Development goes on
> there; what follows is the record as it was handed over. Where both branches had changed the same thing, this was kept:
>
> | Area | What stands now |
> |---|---|
> | Player, screen reader, sound | `claude`'s way: `mediad` and `speechd` hand their sound to `soundd`, which mixes it, so the checks of the kernel's own sound rings (speech protocol 2, the Player's ring and `sink_op`) have nothing left to check. GPT's checks of picture sizes, states, addresses and log lines are in. |
> | Printing | Both: documents up to 512 MiB in parts, options and USB printers from `claude`; the exact checks of every request, jobs kept by account and the time limits from GPT (protocol 7). |
> | Memory calls | Both: `claude`'s slices (a large change does not hold up the scheduler) with GPT's two stages for new rights (no processor keeps a right that was taken back). |
> | Channels | GPT's tickets for a new program's end of a channel; for `pdfd` and printer drivers `chan::between`, which makes a channel between two programs in one step. |
> | Bar at the top | GPT's look and motion; the battery sign shows what the battery says, and there is none on a computer without one. |
> | Encrypted disks | The same code: `claude` had taken it over before the merge. |

Date: 2026-12-28. Intended successor: Claude.
Integration branch: GPT. Original base: e82311b50a5f61f18e6d1727a0f4f62ee013a1f0.
Observed integrated checkpoint before handover: 4755e09a246ec0443f0262f9a690e82ef9878186.
GitHub comparison against original base: 84 commits ahead, zero behind, including both graphics and parallel security development. Do not attribute every commit to one agent.

## Resume safely

Fetch GPT and inspect its current head (it may advance after this record). Continue from the integrated branch, or merge it into the designated successor branch with conflict review. Do not reset, force-push, or replace it with an older Claude branch. Preserve all existing commits. Use non-force updates and expected-head leases for shared work. Read AGX.md and GPT-PARALLEL.md before editing. This handover does not change source, merge into main, or declare a release.

## Source inventory and completed implementation

| Area | Files | Implemented |
| --- | --- | --- |
| AGX | gfx/src/agx.rs, gfx/src/lib.rs | Experimental 0.1.0 Rust/no_std API, checked image descriptors and capabilities, bounded commands, software queue, timeline, HAL, logical barriers, pool-scoped generational handles, budgeted CPU images, upload/readback |
| Render | gfx/src/agx.rs | Typed preserve/clear color passes, solid opacity pipeline, damage clip intersection/restoration, RGBA8/BGRA8 attachments, straight-alpha source-over, one-to-one blits, scaled sampling, nearest/bilinear filters, opt-in sRGB linear-light filtering and composition |
| ABI | gfx/include/agx.h, gfx/src/agx.rs | 20-byte fixed-width image descriptor; size/reserved/format validation, layout tests; no callable foreign interface |
| Desktop | gfx/src/canvas.rs, gfx/src/chrome.rs, gfx/src/desktop.rs, gfx/src/icons.rs, appkit/src/theme.rs | Shared theme, accessible accent foreground, menu/dock/window chrome improvements, exact 8-bit blending, original Wi-Fi glyph, spring profiles and Wi-Fi/notification animation, unknown battery instead of invented percentage |
| CI | .github/workflows/qemu-smoke.yml | Preserve active QEMU jobs against newer pushes; skip aggregate result on cancellation |
| Kernel/security | kernel/src, abi, aurafs, vfs, aush, boot-selector, crypto, drvpack, powerd, userland, fuzz, scripts | Parallel stream changes cover scheduler/memory/shared mappings, channel tickets, driver/DMA isolation and recovery, storage encryption and mount incarnation, boot and update authentication, IPC/service broker validation and tests. See GPT-PARALLEL.md for evidence and detailed limitations. |

## Graphics implementation checkpoints

- d867021 through eda581c: theme, chrome, blending, spring motions and notification integration; exact ledger in AGX.md.
- 56211b2 / 22e840e / b2e4d91: API foundations, commands, software queue.
- e60c55e / 21d5188 / 315f033 / f593178: resource allocation, isolation, C layout.
- 25cb111 / cccb1e2 / ecfc68a / c0032f8 / 7c35530: transfers, resource states, HAL and unified submission timeline.
- 67f0e7c: replace deprecated atomic fetch_update with try_update for pinned nightly.
- d12cc2e, 45a3cff, 2d84a1c, 8ebc322: integrated verification checkpoints through render passes, solid pipeline, image attachments and one-to-one blits (see AGX.md for exact scope).
- b6a89dd: QEMU concurrency fix.
- f23a16a: scaled texture sampling and shared alpha blending.
- 87f8a17: alpha-weighted fixed-point bilinear filtering.
- 5371441: opt-in sRGB linear-light sampling/composition.
- 27e5046: documentation of the latest graphics implementation.

## Verification record and unresolved defects

- Host run 52167275642 on 083b297: all five jobs passed.
- AGX.md records successful integrated host/QEMU checkpoints d12cc2e (52193254800/52193254763), 45a3cff (52204824331/52204824339), 2d84a1c (52212216210/52212216203), 8ebc322 (52219537834/52219537812). Full opt-in Main suite skipped. These historical records do not certify the latest source or every AGX path.
- Latest graphics documentation checkpoint 27e5046: host run 52232804140 completed with successful UEFI compile, documentation and advisory checks; workspace tests and Clippy cancelled. QEMU run 52232804142 cancelled. Texture scaling, linear filtering and sRGB regression tests were written but no completed run for these changes was established here.
- Integrated checkpoint 4755e09: host 52233052670 and QEMU 52233052668 observed in progress; do not mark passed without fetching outcomes.
- QEMU per-ref cancel-in-progress is now false. Pending runs may still be replaced, external cancellations remain possible, and the old cancelled run logs cannot identify every initiator. Use a stable GPT-verify snapshot for uninterrupted release verification. Inspect host workflow policy too.
- No physical GPU, full main suite, independent security audit or performance certification established.
- AGX is CPU software rendering, not a Vulkan driver or Metal/Direct3D equivalent. No shader execution, compute, GPU resource lifetime, asynchronous fences, surface presentation or live AGX compositor integration.
- Resource budget accounts payload, not allocator overhead. Pool handles are not an interprocess authorization boundary. Storage/Present states remain unsupported. C ABI is descriptor only.
- sRGB policy is caller-selected for both images; no profile metadata, HDR or gamut conversion. Eight-bit intermediate sampling quantizes before blend. Solid passes still use encoded-byte blending.
- Verify integer arithmetic, allocation failure, stale/foreign handles, command limits, alpha rounding, aliasing, damage clipping, and end-to-end sampled image operations before extending hardware support.
- Preserve third-party provenance: Vulkan-Headers v1.3.290 version encoding, Apache-2.0 notice; package license before distribution. No full Vulkan, proprietary Apple/Microsoft, or Android source imported by AGX work.

## Reproduction

From checkout using repository dependencies and pinned nightly-2026-12-20:

```sh
git fetch origin
git switch GPT
git pull --ff-only origin GPT
cargo +nightly-2026-12-20 test -p aurora-gfx -p appkit
cargo +nightly-2026-12-20 test --workspace
cargo run --release -p aurora-preview
TEST_SERIAL=1 bash scripts/build-media.sh
ONLY=gpu-compose RUN_BUILD=0 python3 scripts/qemu-test.py
```

Use existing host-tests and QEMU workflow commands for UEFI and correctness lint, overflow suites, and full Main dispatch. Check scripts and package names against current checkout. Compile gfx/include/agx.h in C11 and C++11 with warnings as errors. Save serial logs/screenshots, tested SHA, commands, outcomes and failure details. Do not assume a newer commit inherits a passing test.

## References

- [AGX architecture, commit ledger and incremental notes](AGX.md)
- [Parallel security and kernel development](GPT-PARALLEL.md)
- [Design](DESIGN.md), [Power](POWER.md), [Drivers](DRIVERS.md)
- [Kernel invariants](KERNEL-INVARIANTS.md), [Security review](SECURITY-REVIEW.md), [Risks](RISKS.md)
- [Release gate](RELEASE-1.0.md)
- [Prioritized continuation roadmap](GPT-DEVELOPMENT-ROADMAP.md)

Handover boundary: preserve the existing source; no new implementation is claimed by these notes.
