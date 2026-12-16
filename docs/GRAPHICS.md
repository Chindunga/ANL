# Graphics pipeline

How a change on the desktop reaches the screen, and the plan for the graphics stack.

## Today

1. `desktopd` (ring 3) owns the desktop: the window manager, the built-in apps and all drawing
   (`gfx/src/desktop.rs`). Each window draws its body into its own canvas; `under` holds the wallpaper, the
   windows in stacking order, the shelf and the bar; `back` is `under` plus the Find panel, prompts, notes
   and the pointer.
2. The kernel sends input and timer steps as commands (`gfx/src/remote.rs`, `abi/deskipc.rs`) and asks for a
   frame (`Render`) when one reports a redraw.
3. The kernel copies the changed parts of `back` from `desktopd`'s memory into its own copy and presents them
   to the framebuffer (`kernel/src/udesk.rs`, `kernel/src/video.rs`).
4. With a RAM screen (virtio-gpu, the RV100 driver) a ring-3 display driver asks the kernel what changed and
   sends that to the device (`screen` call, `userland/src/bin/virtio-gpu.rs`).

Pointer moves and Player pictures already took a short path: the desktop redraws only the pixels involved and
reports one rectangle, which the kernel presents.

## Damage (stage 1)

`gfx/src/damage.rs` keeps what changed as at most 16 rectangles, clipped to the screen, or the whole screen.
It never reports less than was added. A rectangle that does not fit merges the pair whose union adds the
least area. Once the rectangles cover 70% of the screen, the whole screen is presented, since one copy is
cheaper than many.

Rules in the desktop:

- **The default is the whole screen.** Every change that marks the desktop for recomposition without
  saying where (`dirty_all`) damages the whole screen. A full redraw from an entry point (`handle`, `tick`)
  that recorded no damage of its own also damages the whole screen (`settle`). So does a render with nothing
  recorded. A change that forgets to record its damage is still drawn in full, never lost.
- **Confined changes say where.** The clock damages only the bar. Process output and a new prompt damage only
  Terminal's window. Typing and editing in Terminal, moving the selection in Files and scrolling Notes damage
  only that window (`mark_content`). The pointer's old and new spots join any partial damage.
- **Some states are always drawn whole:** the sign-in screen, the magnifier and a theme change.

The render outcome carries the rectangles to the kernel (deskipc version 2). The kernel copies only those
rows from `desktopd` and presents only them (`Framebuffer::present_rects`). It copies the whole picture when
its copy is new: the first frame, a new size, or a `desktopd` started after a failure. It also copies the
whole picture when the outcome holds no rectangles or more than 16.

For display drivers, the kernel keeps both interfaces:

- `screen` op 1 (the first interface): one rectangle around everything that changed. The RV100 driver
  still uses it.
- `screen` op 3: the same areas as separate rectangles, one per call, 0 when none are left. virtio-gpu uses
  it, so a frame that changed a corner and the clock sends two small updates instead of one large one.

Reset semantics are unchanged: after a wake from sleep, either op first reports a reset, and the driver sets
up the device and redraws everything.

**How damage is checked:**

- Test images set `verify_damage` in `desktopd`. Before each render with partial damage, the desktop keeps
  the previous picture. Afterwards it counts pixels that changed outside the reported rectangles. Any such
  pixel is logged (`damage: N pixels changed outside ...`) and the frame falls back to the whole screen.
  The QEMU main test fails on that line. It also fails if no frame presented less than the whole screen.
- `cargo run -p aurora-preview -- damage` drives the real desktop on the host: process output, the clock,
  pointer moves, typing, the Find panel, a window drag, a theme change and the lock screen. After each step
  it presents only the reported damage into a simulated screen and compares it with the desktop's picture,
  failing on any difference.

## Plan

1. **Damage tracking**: done as described above. Precise damage also comes from window moves (old plus
   new rectangle), toasts (their area when they appear or go, and again when a change under their glass
   touches them) and typing in the Find panel (the panel's area). Opening and closing Find still damage the
   whole screen, because the bar changes as well.
2. **Explicit surfaces**: window bodies become retained surfaces with their own damage. The software
   renderer stays the reference. *Started 2026-12-16:* window bodies were already retained canvases redrawn
   only when marked. Composition of the desktop layer (`compose_under`) is now limited to the bounds of
   the damage: `Canvas::set_clip` bounds every drawing operation, and a clipped operation gives the same
   pixels inside the clip as an unclipped one (host test in `canvas.rs`). The shelf blurs what lies under
   it, so a clip that touches it grows to cover it. The clip is skipped when it would cover 3/4 of the
   screen or more. Test images compare every 4th clipped composition with a full one and log any
   difference; the main QEMU run fails on one. Per-window damage inside a body: a content-only change
   (`mark_content`: Terminal output and prompt, Task Manager samples and previews, Files selection, Settings
   and Software navigation) no longer damages the whole window. Before the frame, the body is drawn again
   and compared row by row with its previous pixels, and only the bounds of what differs are damaged. A
   redraw that changes nothing composes and presents nothing. The test images' damage check (every changed
   pixel must lie in a reported region) covers it, and the main QEMU run requires one such change.
3. **Compositor and window manager split inside `desktopd`.** The compositor handles composition,
   clipping, damage and layer order. The window manager handles focus, placement, stacking policy and
   decorations. Composition then redraws only the damaged rectangles instead of the whole layer.
4. **Presentation boundary**: no needless full-buffer copies between `desktopd`, the kernel and the
   driver; precise damage at each step; device-specific work stays in the display driver.
5. **Application surfaces**: shared buffers with commit and release semantics and validation (in the
   spirit of Wayland), once the internal model is stable.
6. **Advanced output**: extended displays, frame pacing, animation scheduling, optional GPU
   acceleration, and effects that can each be turned off.
