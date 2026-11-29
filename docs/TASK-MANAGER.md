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
  to it. Tab toggles between Windows and Processes. Page Up and Page Down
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
- **Metrics**: Worker CPU averages the scheduler's samples for secondary
  cores; it excludes the desktop and kernel core and is unavailable if
  there are no worker cores. History holds up to 60 samples. The heap gauge
  shows kernel heap usage and capacity, not the machine's total RAM. Mapped
  pages are not a full memory-usage estimate. No GPU or disk utilization is
  reported.

## Verify in QEMU

Build diagnostic media and run the focused smoke test:

```sh
TEST_SERIAL=1 bash scripts/build-media.sh
ONLY=task-manager RUN_BUILD=0 BOOT=media bash scripts/qemu-test.sh
```

The test uses a fresh diagnostic disk rather than your installed system.
It checks launch, live thumbnail changes, window restore, process control,
and account scoping. QEMU captures are written to `target/shots/`.

See QEMU screenshots of the [Windows view](screenshots/task-manager-windows.png)
and the [Processes view](screenshots/task-manager-processes.png).
