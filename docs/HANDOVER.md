# AuroraOS development handover · GPT · 2026-12-29

## Start here

The working branch for this development stream is `GPT` in `Chindunga/ANL`.
At integration its parents were GPT `53bfb85` and claude `13818a6`. The common
base is `ae5f792`. Both lines of development are retained. No release or
promotion to main is part of this work. Check the remote heads before edits
because a parallel security stream also writes to GPT.

The earlier Claude report below is an archived snapshot. Its branch table,
statement that GPT was finished and list of branches predate this merge.
The active branches observed were main, claude and GPT. Follow the current
project owner's branch instructions. Coordinate edits to session identity,
the compositor, driver IPC and firmware access with the security stream.

## Change trail and maintainers' map

| Revision | Area | What to inspect |
| --- | --- | --- |
| `ae5f792` | Shared baseline | Sign-out and per-user desktop state |
| `e07acf3` | AGX and shell | Checked SPIR-V framing, solid triangles, virtio fences and capset discovery, dock counts, icons, motion and fixture fixes |
| `14b1ffc` | Media tests | VFR lookahead frame and remux keep all 18 target samples and a 1.15 s duration |
| `53bfb85` | Native AGX and host Vulkan | Indexed draws, exclusive software frame acquisition, resize and import, executable differential renderer, validation workflow and CTS report checks |
| `3fa54d3`, `99e9bed`, `7199fbc`, `13818a6` | Claude work integrated here | Separate file jobs, inactive Terminal identity, program windows held aside and restored behind the Terminal, team notes |

The sole textual merge conflict was a comment in `scripts/qemu-test.py`.
Keep one fresh NVMe fixture per backup and photo test, the completion-fence
assertion and the session regressions. The two fuzz seed changes cover
different inputs. Keep the SPIR-V target and the archive-name edge case.
The scheduled workflow came through main via claude.

## Current execution paths

- Native software rendering lives in `gfx/src/agx.rs` and `gfx/src/agx/`.
  `buffers.rs` validates pool-scoped handles, usage, byte ranges and triangle
  lists. `triangles.rs` applies the top-left rule. `surface.rs` owns two or
  three images, leaves the front intact on errors and charges old plus new
  allocations on resize. A dropped frame cancels presentation. Keep frame
  lifetimes per session and release imported images once no scene refers to them.
- The desktop uses the existing compositor and software fallback. The
  virtio driver in `userland/src/bin/virtio-gpu.rs` submits virgl copy and
  blend operations, checks DMA completions and exits on bad replies. Its
  queue helpers are tested independently. Venus discovery does not enable
  resource blobs, context initialization or Vulkan. The Intel Haswell probe
  is limited to supported diagnostics. No native AMD or Intel rendering was verified.
- The Linux test in `tools/agx-vulkan/` uses an installed Vulkan ICD.
  GLSL is compiled and validated on the host. The compute shader generates
  an RGBA8 texture, the fragment shader samples it and the vertex shader
  transforms the indexed quad. The renderer checks every pixel against
  AGX at two sizes and sends a readback through the AGX scene compositor.
  File exchange is for trusted test artifacts only. The shader parser in
  `spirv.rs` checks framing and metadata only. Keep app-provided shaders
  away from privileged execution until validation and isolation are complete.
- The dock groups windows with known identities across desktops, including
  minimized windows. One to four dots become a numeric count above four.
  Anonymous surfaces remain separate. Inspect `desktop/shelf.rs`, `chrome.rs`,
  `icons.rs` and `volume.rs` under `gfx/src/`. The account icon is circular.
  The status artwork is original. Preserve reduced-motion and power gates.
- Session changes are in `gfx/src/desktop/aside.rs`, `kernel/src/calls.rs`,
  `kernel/src/console.rs` and `aush/src/filework.rs`. Regression tests must
  check that parked windows, selection, counts, previews and user data
  are absent from the next user's desktop. Run sessions in QEMU after
  changes to focus or identity. Keep authorization dialogs immediate.

## Reproduce and verify

Use the pinned Rust nightly, rust-src and Clippy. A clean source checkout
is sufficient. The compile-only kernel workflow uses empty payload files
and a placeholder public key. Never ship an image made from these files.
Build signed media with the actual build scripts in a separate clean tree.

```sh
export RUSTUP_TOOLCHAIN=nightly-2026-12-20
cargo test --locked -p aurora-gfx -p appkit -p aush
cargo test --locked --no-fail-fast
cargo check --release --locked -p aurora-gfx --target x86_64-unknown-none
rustc --edition=2021 --test userland/src/bin/virtio-gpu/queue.rs -o /tmp/agx-queue-tests
/tmp/agx-queue-tests
python3 -B scripts/test-qemu-host-fixtures.py
python3 scripts/doc-check.py
python3 scripts/lock-check.py
python3 -B tools/agx-vulkan/test_cts.py
bash scripts/test-agx-vulkan.sh 1.3 cpu
bash scripts/test-agx-vulkan.sh 1.4 cpu
```

See [AGX.md](AGX.md) for adapter selection, dependencies, byte layouts,
test outputs, current scope and CTS commands. The host job uses Debian
trixie, Mesa lavapipe, Vulkan 1.4 headers, glslang, SPIRV-Tools and validation
layers. The runner needs headless WSI and a presentable UNORM format with
readback. It records validation logs and pixels in `target/agx-vulkan/`.
Do not treat CPU rendering, virgl or a passing parser test as physical GPU
evidence. A hardware run must identify the actual device, driver, queue and
ICD, reproduce the pixel checks and retain timing and recovery evidence.

## Evidence before the merge

- [GitHub Vulkan integration on 53bfb85](https://github.com/Chindunga/ANL/actions/runs/52585678676)
  passed, including shader compilation, validation, compute, draw, presentation
  and compositor comparison. Locally 446 graphics/AppKit tests passed, including
  51 AGX tests. Bare-metal library compilation and targeted Clippy passed.
  Three local repetitions per API profile matched all 12 frames. Deliberate
  pixel and index corruption failed as expected. Intel and AMD selectors
  refused the CPU device. No physical GPU was exposed here.
- [QEMU on 14b1ffc](https://github.com/Chindunga/ANL/actions/runs/52579842888)
  passed the GPU-composition step and the standalone backup job. Check the
  full workflow and each newer SHA independently. A pending smoke run may
  be replaced by a newer push. Preserve any running job and avoid empty
  commits to trigger repeated verification.
- The earlier local workspace run passed 1,365 tests. Four OpenSSL tests
  could not create a Unix socket in the sandbox. The corresponding GitHub
  host run passed. The local NVMe fixture test needs sfdisk, mkfs.fat and
  mtools. The earlier SPIR-V sanitizer rerun processed 2,050,706 inputs
  with leak detection disabled due to restricted process tracing.
- No full Khronos CTS campaign has been run. The selector contains six
  shared cases and two maintenance5 cases. Report tests only validate
  handling of missing, failed or duplicated cases. A real deqp-vk build
  with matching data is required to obtain a CTS result.

## Remaining work in dependency order

1. Confirm the merge's host and QEMU results, especially sessions, backup,
   display, accessibility, graphics, restart, sleep and user switching.
   Inspect failures by commit and step before making further workflow changes.
2. Finish typed viewport, additional vertex formats, resource binding and
   pipeline compatibility checks. Exercise low-memory rollback, full and
   partial redraw equivalence, stale frames, alpha and color conversion.
3. Define the native device boundary and reviewed API dispatch. Keep GPU
   grants, quotas, mapping revocation and reset handling per client. Review
   Mesa/Venus licenses, shared memory and threading requirements before
   choosing a port. Implement device-loss and queue recovery tests first.
4. Connect native surfaces to the desktop through a lifecycle-aware IPC
   protocol. Test resizing, rotation, hotplug, suspend and protected screens.
   Preserve fallback when the backend or device is unavailable.
5. Validate actual Intel and AMD machines separately. Record PCI identity,
   driver version, output comparison, frame times, memory and power. Run
   version-specific Khronos mustpass suites before advertising conformance.
6. Continue shell work on glyph rendering, panel motion and accessible
   screenshot regressions. Track SDK compatibility and outstanding system
   work in [GPT-DEVELOPMENT-ROADMAP.md](GPT-DEVELOPMENT-ROADMAP.md),
   [GAPS.md](GAPS.md) and [ROADMAP.md](ROADMAP.md).

---

## Archived Claude team handover at 13818a6


Written 2026-12-29, when development by Claude on the branch `claude` paused. It says where the work stopped, where it was
going and what to be careful with, so that work can go on in the same direction without two people changing the same thing.
What the system is and how it is built is in [ARCHITECTURE-MAP.md](ARCHITECTURE-MAP.md) and
[CONTRIBUTING.md](../CONTRIBUTING.md); this file does not repeat it.

## Where things are

| Branch | What it holds |
|---|---|
| `claude` | All current work. It contains `GPT` (merged at a58b099) and the backports that were made on `claude` by hand. Start here. |
| `GPT` | Finished: everything in it is in `claude`. Do not develop on it any more, or it has to be merged again. |
| `main` | Older. Its commits are all merged into `claude`, so it can be moved to `claude` without conflicts. That is done only when the owner of the project says so. |

Four old branches are neither merged nor in use: `security/dma-fortification-2026-12-20`, and those with `-clean`, `-review` and
`-final`. What they were for (keeping devices from writing to memory) was done on `claude` later in another way, see
[DMA-POSTURE.md](DMA-POSTURE.md). Look into them before they are deleted. The other branches hold nothing that `claude` lacks.

The history was merged, never rewritten: please merge too, and do not force-push `claude`.

## Where it stopped

The last piece of work was item P5 of [GPT-DEVELOPMENT-ROADMAP.md](GPT-DEVELOPMENT-ROADMAP.md), "review sign-in paths and
session handover": nothing of one person may reach the next one at the same computer. That review is finished:

- Sign Out (`leave`, and in the Go menu), and a fifth session that ends the oldest one after a warning.
- A Terminal in the background can no longer turn the session at the screen into its own person's (`front` in
  `kernel/src/calls.rs`). **This was a security fault in every version with fast user switching, `main` included**, if `main`
  is released before `claude` is merged into it.
- `become` puts the program windows of the person before aside (`gfx/src/desktop/aside.rs`).
- Copies in Files are followed for each person on their own (`aush/src/filework.rs`).

How it works is in [KERNEL.md](KERNEL.md), "Sessions at the screen". The QEMU suite is `sessions`.

### What was tested, and what was not

| What | State |
|---|---|
| Host tests (debug, as CI runs them) of `aush`, `gfx`, `archive-logic`; Clippy for the kernel, `desktopd`, `aush`; `doc-check`, `lock-check` | pass |
| QEMU `sessions` | the security fix and Sign Out pass; the last step (`become` there and back) was corrected after that run and has to be run again |
| QEMU, all other suites | passed on earlier commits of 2026-12-29, not yet on this one. Run first: `backup uaccess process services volume apps task-manager accessibility display`, then `main` |
| CI | ae5f792: host tests, installer and fuzzing pass; the QEMU overflow job `backup` failed because it had no data disk, which is corrected here |

## Where it was going

In this order. Each line is a piece that can be taken by one person.

1. **CI for what CI does not run.** `display`, `accessibility`, `sessions` and the full `main` suite run only by hand. An image
   with `OVERFLOW_CHECKS=1 TEST_SERIAL=1` should pass `backup screens accessibility display sessions` first; then add the last
   three to the matrix in `.github/workflows/qemu-smoke.yml` (`backup` and `screens` are in it already).
2. **Rest of P4 (desktop):** text and glyphs drawn through AGX, springs for the menus and the control centre, a set of
   screenshots at several sizes, light, dark and high contrast. Files: `gfx/src/desktop/{motion,fade,shelfslide}.rs`,
   `gfx/src/agx/`.
3. **Rest of P5:** the design for files on foreign disks that are reached by two names, or replaced while open, before they are
   written back from mapped memory; hostile drivers and running out of memory in more places; drawing less when idle.
4. **P1, P2, P3 and P6** (vertex input, shaders, a real GPU, a C interface). P1 waits for a pipeline that reads vertices. None of
   P2 or P3 is begun.
5. Open items of [GAPS.md](GAPS.md) and [ROADMAP.md](ROADMAP.md). Those left in ROADMAP.md mostly need real hardware.

Small things that are known and not done:

- `dup` refuses to copy a file *out of* `/System`, because it counts its source among the paths it changes
  (`apppkg::mutated_paths`, used in `aush/src/lib.rs`, `dispatch`).
- One display scale for all screens, and all of them follow the first one's pace, though EDID tells both for each.
- The sign-in field says "password" and its messages say "PIN".
- A session in the background whose shell has died keeps the memory of its desktop until that person signs in again.
- A window's title light is lost in the Player once pictures are drawn past the composition.
- A small register window that shares its page with another device's is refused, with a warning in the log.
- `release` images: the suite `accounts` is the only one that boots one, and it has not run since the merge of `GPT`.
- Fuzzing after the merge was short. `fs_image`, `updates`, `usbbus`, `stack`, `text`, `hevc` and `acpi` (which reads EDID now)
  deserve long runs.

## Not tried on real hardware

Everything here was tested in QEMU and with host tests only. No real monitor (EDID, modes), printer (network or USB), sound
card, Wi-Fi adapter, battery or TPM has been tried with it. The first starts on a real computer should follow
[HARDWARE-BRINGUP.md](HARDWARE-BRINGUP.md). If a screen stays dark after the change to its own mode, `mode=firmware` in
`aurora/display.conf` on the boot partition keeps the firmware's (`display mode firmware` writes it).

The German, French, Arabic and Hebrew texts have not been read by native speakers.

## Places where two people would clash

These files are touched by nearly every change. Agree who has them, and keep changes there short:

- `gfx/src/desktop.rs` and `gfx/src/desktop/*`: put new behaviour into a file of its own beside the others.
- `kernel/src/calls.rs`, `kernel/src/console.rs`, `kernel/src/evloop.rs`.
- `aush/src/lib.rs`, and `aush/src/calls.rs` (its tables are sorted, and a test checks that).
- `scripts/qemu-test.py` and `scripts/qemu-test-isolated.py`: several suites are in both, and a change goes into both.
- `intl/src/words.rs`, `system.rs`, `menus.rs`: a row holds all five languages.
- Numbers of interfaces: whoever changes a protocol in `abi/*ipc.rs` raises its `VERSION`, and `docs/IPC.md` and
  `docs/INTERFACES.md` with it. Two people who both take the next number will not see a conflict from git. As they stand: ABI
  1.45, SDK 1.23, `deskipc` 30, `printipc` 7, `mediaipc` 5, `poweripc` 3, `pdfipc` 1. `sign_out` (method 78) was added to
  `deskipc` 30 without a new number, so the next change should make it 31.

## What to keep to

- Before a push: `cargo test --locked` (debug, since it checks for overflows), `python3 scripts/doc-check.py`,
  `python3 scripts/lock-check.py`, and the QEMU suites of the area. `doc-check.py --since <commit>` wants a test, or a line
  `No-Test: <why>`, with every commit that says "fix".
- Locks: no lock is taken inside a leaf lock, and none while `SCHED` is wanted. `lock-check.py` knows the exceptions. Code that
  runs when the kernel stops only uses `try_lock` and does not allocate ([KERNEL-INVARIANTS.md](KERNEL-INVARIANTS.md)).
- Whoever a call is made for is `req.uid`. `con.s.me` is the person at the screen, and only `front` may change it.
- Logs hold no PINs, keys, file names of pictures and documents, clipboard, or titles of a person's windows: only counts.
- One QEMU suite at a time on one computer, and no image build or heavy tests beside it: both make suites fail for no reason
  ([FLAKY-TESTS.md](FLAKY-TESTS.md)).
- `python3 scripts/qemu-test.py --help` and `bash scripts/fuzz.sh --help` have no help: they start a run.
- The system image must stay under 32 MiB (`build-media.sh` stops at 30): the boot selector and updates take no more.
- `target/keys/signing.key` is made by the first build on each computer and is not in git. Programs and updates signed on one
  computer are not accepted by an image built on another, unless they share the key by a safe way.
