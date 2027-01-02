# Task Manager GPU monitor

Open Task Manager → Performance. Select the GPU card or press G. Press G,
Esc or the Performance tab to return. The overview shows desktop frames/s
when GPU busy time is unavailable. The detail view samples once a second
and keeps up to 60 seconds of history. Each graph scales independently.

| Graph | Source |
| --- | --- |
| 3D submits | Successful virtio SUBMIT_3D requests/s |
| Transfers | Successful 2D uploads and 3D uploads/downloads per second |
| Desktop | Desktop frames rendered/s, independent of refresh rate |
| Present | Bytes/s copied into the screen |
| To device | Damaged bytes/s handed to the active display driver |
| Layers | Bytes/s copied into the compositor layer buffer |

The header reports the screen buffer footprint (stride × height × 4).
This excludes other surfaces and is not VRAM usage. Engine busy time
requires an actual engine counter. A dash denotes missing data, including
the first interval after a driver change. Zero is a measured value.
No process attribution, dedicated GPU memory totals or native engine timers
are available from these drivers.

The virtio driver batches successful responses at the 250 ms hotplug check.
Screen operation 12 accepts two 32-bit counts from the granted screen owner.
These advisory counts never affect scheduling or access decisions.
Rebuild kernel and desktopd together because the task snapshot wire record
changed. When testing, move a window, stop moving it, then check the traffic
and layer plots. A software-only desktop should still show frame and
presentation activity while unsupported driver counters remain blank.

Run `cargo test --locked -p aurora-gfx --lib task_manager` and
`cargo test --locked -p aurora-gfx --lib wire` for host checks.

## Guest memory and driver wait time

Guest backing counts the union of successful single-segment resource
attachments in the virtio driver. It includes the screen, so do not add the
framebuffer figure. Multiple resources can share self-test storage. Only
the aggregate byte count crosses the driver boundary. The fixed 16-range
ledger reports unknown on overflow or invalid ranges and restarts at device
setup. This driver currently releases attachments by resetting the device.
Any future detach or unref path must update the ledger before enabling it.

The two queue captions report driver wait milliseconds per second for
successful 3D submissions and transfers. The driver samples uptime just
before notifying the queue and after validating the reply. Scheduling
delays are included and sub-tick waits can round to zero. Unfenced 2D
responses measure acceptance. These are neither engine utilization nor
individual application GPU time. Batched reports may cross sample windows.

Screen op 13 stages two 24-bit millisecond totals in bits 8–31 and 32–55,
plus the byte total in the value argument (all ones means unknown).
Op 12 commits the batch under the owner lock and remains compatible with
count-only reporters. The kernel drops reports older than one second and
breaks rate calculations across display driver generations. Rebuild the
kernel, desktopd and virtio-gpu together.

## Per-process graphics

In Processes, select G · Graphics or press G. Esc returns to standard
columns. PID selection and pagination stay in place. Switching columns
cancels any pending end-process confirmation.

Buffers counts the current packed desktop pixel footprint of each app's
surfaces, including scale changes. Updates/s counts accepted surface
commits. Copied/s measures bytes copied from the app for those commits,
including partial rectangles. Only visible process rows are sampled.
The kernel charges the creating thread's process leader and removes the
live footprint when a window goes away. A process keeps its cumulative
traffic after closing windows. Rates use elapsed time and require two
samples of the same PID between 500 and 2000 ms apart.

These counters cover the app surface API. Built-in desktop windows and
driver submissions are outside this accounting. The pixels reside in
desktop memory. They must not be added to GPU backing or interpreted as
physical VRAM, engine utilization or frames actually displayed.
