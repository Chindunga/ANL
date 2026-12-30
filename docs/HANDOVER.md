# Handover notes

Kept up to date with the work, so that somebody else can take over at any time without two people changing the same thing.
What the system is and how it is built is in [ARCHITECTURE-MAP.md](ARCHITECTURE-MAP.md) and
[CONTRIBUTING.md](../CONTRIBUTING.md); this file does not repeat it.

## Where things are

| Branch | What it holds |
|---|---|
| `claude` | **All work goes on here** (decided by the owner of the project on 2026-12-29). It contains `GPT` up to 7015830. |
| `GPT` | What was begun there (AGX, Vulkan, icons, the desktop's polish) goes on in `claude`. Commits that still land there have to be merged again, so please do not begin anything new on it. |
| `main` | Older. Its commits are all merged into `claude`, so it can be moved to `claude` without conflicts. That is done only when the owner of the project says so. |

Four old branches are neither merged nor in use: `security/dma-fortification-2026-12-20`, and those with `-clean`, `-review` and
`-final`. What they were for (keeping devices from writing to memory) was done on `claude` later in another way, see
[DMA-POSTURE.md](DMA-POSTURE.md). Look into them before they are deleted. The other branches hold nothing that `claude` lacks.

The history was merged, never rewritten: please merge too, and do not force-push `claude`.

## The last pieces of work

| Revision | Area | What to look at |
| --- | --- | --- |
| (the commit with this line) | Shaders in Slang (claude) | AGX.md, "Shaders in Slang": `scripts/slang.py`, `tools/slang/slangc.cpp`, `gfx/shaders/*.slang`; `Lies`, `Mat` and `span` in `gfx/src/agx/shader/check.rs`, `draw_places` in `gfx/src/agx/venus/call/draw.rs`; jobs `rows`, `places*`, `blur`, `tent`, `lit*` |
| `8e29561` | Switches that slide (claude) | GRAPHICS.md, "Switches that slide": `gfx/src/knobs.rs`; test `switches_slide` in `gfx/tests/motion.rs` |
| `7d28c22` | What a graphics card can do (claude) | AGX.md, "Programs compute and draw on the GPU": `gfx/src/agx/abilities.rs`, `OF_ABILITIES` in `abi/gpuipc.rs`, `Queue::abilities` in SDK 1.25; tests in `gfx/tests/compute/rules.rs`, `gputest` |
| `04645b1` | Panels come to their place (claude) | GRAPHICS.md, "Panels that come to their place": `Desktop::coming`, `Canvas::lift`; test `panels_come_to_their_place` |
| `35ced57` | Windows on their way on a GPU layer (claude) | GRAPHICS.md, "Windows on a GPU layer": `abi/gpulayer.rs`, `How` in `gfx/src/desktop/motion.rs`, `Desktop::floating`, `video::layer`, `blend_part` in `virtio-gpu.rs`; tests in `gfx/tests/motion.rs` and `gpu-compose` |
| `e6b397c` | Windows on their way move over the finished desktop (claude) | GRAPHICS.md, "What a frame costs": `Run::over`, `Motion::draw` in `gfx/src/desktop/motion.rs`, `Compositor::drawn_over`, `Desktop::stands_clear` |
| `91a8c65` | AGX pictures at other sizes (claude) | AGX.md, "Speed": `render::sample`, `render::mixed` in `gfx/src/agx.rs`, `rows::{over, is_plain}` |
| `e156b0b` | Faster frames (claude) | GRAPHICS.md, "What a frame costs": `gfx/src/rows.rs` (new loops over pixels belong there, with a test against the plain way), `Compositor::{refresh, drawn_over}` |
| `1f1354b` | Programs behind other windows (claude) | SDK.md, "Focus": `Ui::in_front`, `Theme::palette_behind` in `appkit`; test `behind_another_window_nothing_is_in_colour` |
| `32c08b7` | Many draws from one buffer (claude) | AGX.md, "Pipelines, groups and passes": the third number of `Draw::counts`; `Worker::pass` in `gfx/src/agx/compute/draw.rs`; rule `counted` in `gfx/tests/compute/rules.rs` |
| `83e2161` | Long words, large letters (claude) | DESIGN.md, "Prism": test `gfx/tests/wordy.rs` draws every scene and window in German, French, Arabic and Hebrew with letters of four sizes; what fits is decided with `Fonts::{largest, fit, alike, apart, draw_in}`, not by hand |
| `0167867` | Player (claude) | DESIGN.md, "Player": `player_picture`, `player_controls`, `player_skip` in `gfx/src/apps.rs`; `icons::{note, skip}`; test `the_player_goes_where_it_is_taken`; `aurora-preview player` draws it |
| `b8db679` | Whole pictures at once (claude) | AGX.md, "Programs compute and draw on the GPU": `HELPER_MORE` in `kernel/src/helperport.rs`, `LEND` and `SHOW` in `abi/gpuipc.rs`, `Queue::frame` in `appkit/src/gpu.rs`, `Ui::set_frame` in `appkit/src/picture.rs`; `shown` in `gputest`; Models uses it |
| `e42f21a` | Small windows, empty pages (claude) | DESIGN.md, "Prism": `chrome::miniature`, `chrome::nothing`, `Canvas::picture`; `NotesState::unread`; `icons::{bell, pulse, windows}`; tests `a_small_picture_leaves_nothing_out`, `what_cannot_be_read_is_not_printed`; previews `words` (`tasks-*`, `words-notices*`) |
| `1234f78` | Copies between images, counts out of a buffer (claude) | AGX.md, "Pipelines, groups and passes": `Worker::copy`, `Draw::counts`, `run_counted` in `gfx/src/agx/compute/draw.rs`; `COPY` and `RUN_COUNTED` in `abi/gpuipc.rs`; `Queue::copy` in the SDK; rules `copies` and `counted`, `handed` in `gputest` |
| `b75c5a2` | Images of floats (claude) | AGX.md, "Pipelines, groups and passes": `Format::Rgba16F`, `gfx/src/agx/halves.rs`, `Canvas::halves` in `gfx/src/agx/pipeline/draw.rs`, `HOLDS` in `gfx/src/agx/venus/device/draw.rs`, `HALVES` in `abi/gpuipc.rs`; jobs `bright*` and `halves`, rules `floating`, `gputest` |
| `83ad92c` | Backups in Settings (claude) | KERNEL.md, "Settings > Backups"; `gfx/src/backups.rs` (layout, words), `gfx/src/desktop/backups.rs` (what is done), `backup_state` and `backup_on` in `aush/src/backup.rs`; `wire::Secret`, `wire::wipe` |
| `81d0f06` | Several images of one pass (claude) | AGX.md, "Pipelines, groups and passes": `pipeline::Other`, `Canvas::give` in `gfx/src/agx/pipeline/draw.rs`, `Formats` in `gfx/src/agx/venus/device/draw.rs`; jobs `split*`, rules `targets`, `several` in `gputest` |
| `c11c66c` | Settings with a sidebar (claude) | DESIGN.md, "Prism"; `gfx/src/sysui.rs` (`settings`, `settings_tab`, `settings_page`), `gfx/src/icons/page.rs`, `Canvas::beside`; what is on a page counts from the page, in tests by `settings_page` and in the QEMU scripts by `settings_at`; suites `accessibility`, `app-permissions`, `prism`, `services`, `display`, `backup`, `clock`, `print` and `wifi` click there |
| `41984dd` | The grid in Models (claude) | `apps/models`: `logic/src/grid.rs`, `src/grid.vert`, `src/grid.frag`; test `the_grid_has_round_squares_and_lies_below_the_model`, suite `gpu-vulkan` |
| `c8ead19` | Textures in several sizes (claude) | AGX.md, "Pipelines, groups and passes": `gfx/src/agx/levels.rs`, `Texture::pick` in `gfx/src/agx/pipeline/world.rs`, `Slope::Both` in `gfx/src/agx/shader/run.rs`; jobs `levels*`, `gputest` in the machine |
| `5b1dcd5` | Slopes in shaders (claude) | AGX.md, "Pipelines, groups and passes": `Canvas::fours` in `gfx/src/agx/pipeline/draw.rs`, `Machine::slopes` in `gfx/src/agx/shader/run.rs`; jobs `slopes*` and `edges` |
| `e6fe744` | The window in front (claude) | DESIGN.md, "Windows": `Canvas::away`, `Desktop::settle_front`; test `front`; `aurora-preview front` draws it |
| `096ad83` | Four samples for each pixel (claude) | AGX.md, "Pipelines, groups and passes": `pipeline::Samples`, `Canvas` in `gfx/src/agx/pipeline/draw.rs`, `Ready::own` in `gfx/src/agx/venus/device/draw.rs`; jobs `smoothed*`, rules `samples`; Models uses it |
| `fc2f5d0` | Places in Files (claude) | GRAPHICS.md, "Working with files in Files": `apps::own_place`, `aush::seed::own_folders`; tests `own_places_are_there_when_they_are_needed`, `places_make_room_for_disks` |
| `06f2a1e` | Stencil (claude) | AGX.md, "Pipelines, groups and passes": `pipeline::Stencil`, `Holds::DepthStencil`, `gpuipc` 3; jobs `counted` and `masked`, rules `stencils` |
| `ca50237` | AGX without memory (claude) | AGX.md, "How it is checked"; host test `short`; `Scene::clear`, `gfx/src/desktop/motion.rs` |
| `8733e4f` | Small pictures in Files (claude) | GRAPHICS.md, "Working with files in Files". `gfx/src/desktop/previews.rs`, `filelist::How`, `kernel/src/still.rs`; test `previews`; `aurora-preview cards` draws it |
| `b636c11` | Large text (claude) | ACCESSIBILITY.md, "Text size limits": `Fonts::reading`, `draw_in`, `alike`, `largest` in `gfx/src/text.rs`; test `apart` names what is over each other; `LOOK=150 aurora-preview` draws it |
| `c2e77d1` | Quick look in Files (claude) | GRAPHICS.md, "Working with files in Files"; KERNEL.md, "The media decoder process". `gfx/src/desktop/glance.rs`, `aush/src/look.rs`, `kernel/src/still.rs`, `pictures::cover::whole`; `aurora-preview glance` draws it |
| `1f58734` | Windows on small screens (claude) | They open with all of themselves on the screen: `gfx/src/desktop/place.rs`, tests `place` |
| `9b1bc25` | Files sorted and as a list (claude) | GRAPHICS.md, "Working with files in Files". `gfx/src/filelist.rs`: orders, columns, dates; `aurora-preview list` draws it |
| `e07acf3` | AGX and shell (GPT) | Checked SPIR-V framing, solid triangles, virtio fences and capset discovery, shelf counts, icons, motion |
| `14b1ffc` | Media tests (GPT) | The clip with uneven frame times keeps all 18 samples and its 1.15 s with every FFmpeg |
| `53bfb85` | AGX and Vulkan on the host (GPT) | Indexed draws, `agx::surface`, resize and import, the Vulkan reference renderer, its workflow and the CTS report reader |
| `a1cf569` | Icons (claude) | `gfx/src/icons.rs`, `icons/sign.rs`; `cargo run -p aurora-preview signs` writes a sheet of all of them |
| `266a31d`, `48f27d8` | Display driver, Vulkan (claude) | GRAPHICS.md, "stage 5": one wait for a frame, going on without 3D. AGX.md, "A Vulkan device behind messages (Venus)" |
| `3b902ff`, `9858c1a` | Vulkan for programs (claude) | AGX.md, "Programs compute and draw on the GPU"; ADR 0015: `gpud`, `gpuport.rs`, `virtio-gpu/vulkan.rs`, `gputest`, suite `gpu-vulkan`; `aurora_sdk::gpu`, `apps/fractals` |
| `e333bd1` | High contrast, words that can be read (claude) | `gfx/src/surface.rs` draws panels, cards, buttons and rows for all looks: use it, not `fill_rrect` with a colour of your own. `gfx/tests/legible.rs` names every word that is too faint; `LOOK=contrast aurora-preview` draws the pictures |
| `ac7ba6a` | Models (claude) | `apps/models`: `logic/` reads STL and OBJ (fuzz target `models`), `src/scene.rs` draws; suites `apps` and `gpu-vulkan`. `Queue::images` in SDK 1.25 |
| `40215d1` | Programs draw (claude) | The same place: `venus/call/draw.rs`, `venus/device/draw.rs`, `compute/draw.rs`, `compute/wire.rs`, `gpuipc` 2, SDK 1.25 |
| `655a981` | Shaders and pipelines (claude) | AGX.md, "Shaders and pipelines of a program's own" |
| `4263c7d` | Terminal (claude) | Lines entered right before the screen is locked start behind the lock; this made `sessions` fail now and then |
| `99e9bed`, `3fa54d3`, `7199fbc` | Sessions (claude) | See "Sessions at the screen" below |

## Sessions at the screen (finished)

This was item P5 of [GPT-DEVELOPMENT-ROADMAP.md](GPT-DEVELOPMENT-ROADMAP.md), "review sign-in paths and
session handover": nothing of one person may reach the next one at the same computer. That review is finished:

- Sign Out (`leave`, and in the Go menu), and a fifth session that ends the oldest one after a warning.
- A Terminal in the background can no longer turn the session at the screen into its own person's (`front` in
  `kernel/src/calls.rs`). **This was a security fault in every version with fast user switching, `main` included**, if `main`
  is released before `claude` is merged into it.
- `become` puts the program windows of the person before aside (`gfx/src/desktop/aside.rs`).
- Copies in Files are followed for each person on their own (`aush/src/filework.rs`).

How it works is in [KERNEL.md](KERNEL.md), "Sessions at the screen". The QEMU suite is `sessions`.

## How the graphics code runs today

- Native software rendering lives in `gfx/src/agx.rs` and `gfx/src/agx/`.
  `buffers.rs` validates pool-scoped handles, usage, byte ranges and triangle
  lists. `triangles.rs` applies the top-left rule. `surface.rs` owns two or
  three images, leaves the front intact on errors and charges old plus new
  allocations on resize. A dropped frame cancels presentation. Keep frame
  lifetimes per session and release imported images once no scene refers to them.
- The desktop uses the existing compositor and software fallback. The
  virtio driver in `userland/src/bin/virtio-gpu.rs` submits virgl copy and
  blend operations, one submission and one wait for a frame. After a bad or
  missing reply it resets the device and goes on, at the second time without
  3D (`give_up`, `start`; drill: `kselftest gpu-stall`). Its queue helpers
  are tested independently. Where the host takes Vulkan calls it passes on
  those of programs' workers (`virtio-gpu/vulkan.rs`). The Intel Haswell probe
  is limited to supported diagnostics. No native AMD or Intel rendering was verified.
- The Linux test in `tools/agx-vulkan/` uses an installed Vulkan ICD.
  GLSL is compiled and validated on the host. The compute shader generates
  an RGBA8 texture, the fragment shader samples it and the vertex shader
  transforms the indexed quad. The renderer checks every pixel against
  AGX at two sizes and sends a readback through the AGX scene compositor.
  File exchange is for trusted test artifacts only.
- Shaders of a program's own run on the processor: `gfx/src/agx/shader/check.rs` checks a module and turns it into steps,
  `shader/run.rs` does them, `gfx/src/agx/pipeline.rs` draws and computes with them. `scripts/test-agx-shaders.sh` compares
  that with the machine's Vulkan device. What is in the subset is in [AGX.md](AGX.md), "Profile 1". Whoever adds an operation
  there adds it to a shader in `gfx/shaders`, so that it is compared, and runs the fuzz target `spirv`. Programs send
  shaders: `gpud` checks and runs them, with that program's limits of memory and steps (`gfx/src/agx/compute.rs`,
  `compute/serve.rs`; fuzz target `gpu`). Apps do it with `aurora_sdk::gpu`; `apps/fractals` (computing) and `apps/models` (drawing) are the
  examples.
- A real Vulkan device is spoken to in messages: `gfx/src/agx/venus.rs` writes the calls (Venus) and `venus/device.rs` runs
  shaders with them, for numbers and for pictures (`venus/device/draw.rs`). That works on a Linux host against virglrenderer (`scripts/test-agx-venus.sh`) and in AuroraOS, where the
  display driver carries the messages and a `gpud` for each program holds a device. See
  [AGX.md](AGX.md), "Programs compute and draw on the GPU".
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
bash scripts/test-agx-shaders.sh
```

See [AGX.md](AGX.md) for adapter selection, dependencies, byte layouts,
test outputs, current scope and CTS commands. The host job uses Debian
trixie, Mesa lavapipe, Vulkan 1.4 headers, glslang, SPIRV-Tools and validation
layers. The runner needs headless WSI and a presentable UNORM format with
readback. It records validation logs and pixels in `target/agx-vulkan/`.
Do not treat CPU rendering, virgl or a passing parser test as physical GPU
evidence. A hardware run must identify the actual device, driver, queue and
ICD, reproduce the pixel checks and retain timing and recovery evidence.

## Evidence

Of the graphics work, on `GPT` before it was merged:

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

Of `claude`: the QEMU suites `sessions backup uaccess process services volume apps task-manager accessibility` passed on 13818a6
(before `GPT` was merged), and in CI the host tests, the installer image, the fuzzing and all eleven overflow-check jobs.
[FLAKY-TESTS.md](FLAKY-TESTS.md) has what failed once and passed again. `display`, `accessibility`, `sessions` and `main` run only
by hand, not in CI.

## Where it is going

Graphics, in the order in which one thing needs the other:

1. Done: viewport, vertex formats, resource binding and pipeline checks; what happens without memory (test `short`); that parts drawn
   again give the whole picture (tests `shaders`, `what_is_drawn_again_is_enough`, `damage`); old frames, alpha and colours (`surface.rs`, `colors.rs`).
   Open: see "What is open here" in [AGX.md](AGX.md).
2. The device boundary for virtual machines is chosen: an encoder of our own for
   Venus (`gfx/src/agx/venus.rs`), no port of Mesa. Programs compute and draw through
   it: `gpud`, one for each program, with the display driver as its way to
   the host ([ADR 0015](adr/0015-programs-and-the-gpu.md), suite `gpu-vulkan`).
   Two apps do, with the SDK alone: Fractals and Models. Their pictures come in one piece
   (`Queue::frame`). Next: the desktop's own drawing through a pipeline.
3. Connect native surfaces to the desktop through a lifecycle-aware IPC
   protocol. Test resizing, rotation, hotplug, suspend and protected screens.
   Preserve fallback when the backend or device is unavailable.
4. Validate actual Intel and AMD machines separately. Record PCI identity,
   driver version, output comparison, frame times, memory and power. Run
   version-specific Khronos mustpass suites before advertising conformance.
5. Continue shell work on glyph rendering, panel motion and accessible
   screenshot regressions. Track SDK compatibility and outstanding system
   work in [GPT-DEVELOPMENT-ROADMAP.md](GPT-DEVELOPMENT-ROADMAP.md),
   [GAPS.md](GAPS.md) and [ROADMAP.md](ROADMAP.md).

Besides that:

- **CI for what CI does not run.** An image with `OVERFLOW_CHECKS=1 TEST_SERIAL=1` should pass
  `backup screens accessibility display sessions` first; then add the last three to the matrix in
  `.github/workflows/qemu-smoke.yml` (`backup` and `screens` are in it already).
- **Rest of P5** of the roadmap: the design for files on foreign disks that are reached by two names, or replaced while open,
  before they are written back from mapped memory; hostile drivers and running out of memory in more places; drawing less when
  idle.
- Open items of [GAPS.md](GAPS.md) and [ROADMAP.md](ROADMAP.md). Those left in ROADMAP.md mostly need real hardware.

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
  1.46, SDK 1.25, `deskipc` 34, `printipc` 7, `mediaipc` 6, `poweripc` 3, `pdfipc` 1, `gpuipc` 3.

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
