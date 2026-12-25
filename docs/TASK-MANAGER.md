# AuroraOS Task Manager

Open Task Manager with `Ctrl+Shift+Esc`, search for **Task Manager** in Find,
or run `open Task Manager` in Terminal. The Windows view opens first.

## Windows

Each card shows the app's own window surface, including windows covered by
another app or minimized. Click a card to switch to the app or restore it.
Previews refresh roughly every 400 ms while the Windows view is visible,
subject to the VM's or machine's rendering speed. Terminal previews are
hidden while there is unsent input.

- **Keyboard**: Use the arrow keys to select a window and Enter to switch
  to it. Tab cycles through Windows, Processes, Performance, and Services. Page Up and Page Down
  change pages when there are more items than fit.
- **Lock and account changes**: Task Manager closes on lock and does not
  preserve its thumbnails, process rows, or confirmations across accounts.
  Switching users also clears the previous account's Terminal view and
  closes Notes and Player.

## Processes

The list refreshes about once a second. It shows the process name, PID,
owner, scheduler state, cumulative measured CPU time in milliseconds, and
mapped pages. A narrower window hides the owner and pages columns. Desktop
windows and scheduled processes are separate views: not every window has
its own process.

- **End a process**: Select its row, then choose **End process**, followed by
  **Confirm end**. You can also select with Up or Down and press Enter twice.
  Escape cancels a pending confirmation. Ending a process is immediate and
  may discard unsaved work.
- **Permissions**: Standard accounts see their own processes and a protected
  kernel row. The administrator can inspect other accounts' process rows.
  The kernel, the active shell, and user-mode drivers are protected from the
  desktop End action. The kernel rechecks permissions when the request is
  confirmed.

## Performance

Click **Performance** for CPU, RAM, storage activity, storage throughput, GPU,
and detected hardware. The charts show the last 60 seconds, sampled about once a second
while Task Manager is open and not minimized. Missing samples are not plotted
as zero. Closing Task Manager or locking the screen clears the history.

- **CPU (teal)**: Average utilization across online logical CPUs. The
  desktop CPU uses measured time outside its idle halt; secondary CPUs use
  scheduler tick estimates from their latest completed windows. One saturated
  CPU in a two-CPU guest contributes about 50%.
- **RAM (purple)**: Used bytes out of physical RAM identified by the UEFI
  memory map. Includes fixed firmware and kernel reservations in those RAM
  ranges and occupied allocator bytes, including page frames, without
  counting unused heap capacity as used. This is not a DIMM inventory or an
  estimate of capacity the current allocator can allocate.
- **Disk (amber)**: Time spent servicing synchronous block I/O across the
  instrumented ATA, AHCI, NVMe, and USB storage paths. It excludes the RAM
  disk and is not throughput, capacity, or a per-drive controller counter.
- **Disk throughput (blue and pink)**: Completed read and write bytes per
  second, as measured against the kernel timer. Both series use the same
  automatically scaled axis. The rates are aggregated across instrumented
  physical disks. Cache hits that never issue a block request, RAM disks,
  unsuccessful transfers, and flush-only requests contribute no bytes.
- **Hardware**: CPU model, PCI function and USB device counts, audio output
  readiness, and, when available, Ethernet link speed and packet counts. These
  are typed, read-only snapshots. Task Manager does not receive kernel memory,
  raw register access, credentials, or another account's private process rows.
- **GPU**: Currently **Unavailable**. GOP, the virtio display path, and the
  Radeon scanout driver do not report GPU engine busy time, and the Intel
  bring-up path does not yet provide a verified native engine backend.
  Display refreshes and compositor work are not substitutes for GPU load.

## Services

The person's own services (units in `~/Library/LaunchAgents`, run by their
`agentd`), marked "yours", and below them the system's, as initd reports them:
name, state, process, restarts, and why each last ended. The list refreshes
about once a second. One that should run and does not is tinted red.

- **Details**: Shows the selected service's program, dependencies, limits,
  health check, and last exits in place of the list. Space does the same;
  Escape goes back. The wheel and the arrow keys scroll.
- **Stop, Start, and Restart**: Stopping and restarting ask for confirmation;
  Escape cancels. S stops or starts, Enter restarts.
- **Permissions**: Everyone controls their own services and sees the system's.
  Only the administrator controls those. The kernel rechecks this for each
  request. See [Services](SERVICES.md).

## Verify in QEMU

Build diagnostic media and run the focused smoke test:

```sh
TEST_SERIAL=1 bash scripts/build-media.sh
ONLY=task-manager RUN_BUILD=0 BOOT=media bash scripts/qemu-test.sh
```

The test uses a fresh diagnostic disk rather than your installed system.
It checks launch, live thumbnail changes, window restore, process control,
account scoping, and actual resource graph pixels. It checks positive read
and write rates after guest file I/O and verifies GPU busy time is reported as
unavailable. An administrator restarts a system service. The `services` suite
stops and starts a service of a person's own. QEMU captures are written to
`target/shots/`.

See QEMU screenshots of the [Windows view](screenshots/task-manager-windows.png)
the [Processes view](screenshots/task-manager-processes.png), and the
[Performance view](screenshots/task-manager-performance.png).

## Validate CPU and RAM on a physical PC

Build the separate image with `PERFORMANCE_LIVE=1 bash scripts/build-media.sh`.
Extract `aurora-performance-live.img` if compressed and write it to a
disposable USB stick with an image writer, verifying the destination; writing
an image erases that stick. Boot the stick from the one-time UEFI boot menu
on a dedicated test PC with a linear UEFI GOP framebuffer and a usable
hardware RNG. The image is unsigned and is not a Secure Boot release image.
Do not change boot-security settings or use a machine holding sensitive data
just to run the test. Disconnect internal disks if practical.

The dedicated image opens Performance automatically, but does not bind
storage, network, USB, or third-party display drivers. It uses a disposable
RAM root and emits only aggregate CPU/RAM samples with `performance-live:`
on COM1 at 115200 8N1. Disk throughput is intentionally unavailable in this
boot. Record CPU model, CPU percentage and online core count, used/total RAM
in bytes, and whether the samples update. Save a photo or serial capture of
that boot. Do not substitute QEMU readings or host OS readings. Without a
supported COM1 port, record the on-screen readings. The physical test is
pending; `ONLY=performance-live bash scripts/qemu-test.sh` verifies this
boot path in QEMU and checks that an attached scratch disk remains unchanged.
