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
