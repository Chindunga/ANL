# Services: initd on AuroraOS

`initd` is the unified init and service manager. The supervisor core is the
`initd` crate (`no_std` + `alloc`, host-tested); `initd/src/aurora.rs` runs it
on kernel ABI 1.4, and `userland/src/bin/initd.rs` is the program in `/bin`.

## Boot

The kernel starts initd as the first service process, pid 1, right after the file
system is mounted and before the packaged user-mode drivers, the shell and sign-in (the
built-in storage driver starts earlier, because the file system is behind it, but pid 1
is kept for initd). It
runs in ring 3 under the system account (`system`, uid 901), and so do the
services it starts. The boot log shows:

    [ ok ] initd: service manager started as pid 1 (user system, uid 901)

- Nobody can end it: `kill` returns `Perm` for pid 1 (the admin too), `end 1`
  and the Task Manager refuse, and the out-of-memory policy never picks it.
- Only the kernel starts it: `run initd` and `spawn("initd")` are refused.
- If it ends anyway, the kernel ends every process of the system account (its
  services) and starts initd again, at most 3 times a minute, then leaves the
  services stopped. The new initd gets a new pid. `services` shows the restarts.
- Output of initd and its services goes to the kernel log (serial and the boot
  log), never to the terminal of whoever is signed in.
- `services` in the terminal lists initd and the processes it started.
- Users (uid 1000 and up) cannot message the system account, so they cannot
  reach services or control initd; the admin (uid 0) can message anyone.
- The native-probe and performance-live diagnostic images do not start it.

![services in the terminal: initd as pid 1 and echod started by it](screenshots/qemu-services.png)

## What it does

- Reads unit files (the strict TOML subset in [`initd/README.md`](../initd/README.md)),
  checks them, and starts services in dependency order: `requires` (hard),
  `wants` (soft), `after` (ordering only). Oneshots gate their dependents until
  they exit cleanly.
- Restarts by policy (`never`, `on-failure`, `always`) with fixed or
  exponential backoff and a budget; staying up for `stable_ms` resets it. A crash
  does not cascade: dependents keep running while a dependency is in backoff.
  Only a spent budget marks the unit `failed`; its hard dependents are then
  stopped and marked `blocked`, and they come back when it does.
- `ready = "notify"` units count as up only after they tell init `ready`.
- On-demand units stay `idle` until a client asks for one of their endpoints.
- Timed jobs: a oneshot unit with a `[timer]` section (`first_s`, `every_s`, at most
  30 days each) waits `first_s` seconds once it may run, then runs again `every_s`
  seconds after each start (`every_s = 0`: once). It is `waiting (next run at N ms)`
  between runs. A run still going when the next falls due is not started twice; the
  next starts as soon as it ends. A failed run does not stop the schedule (the log
  has its exit code) and does not count against health. `services start <unit>`
  runs a waiting job at once and `services stop <unit>` ends its schedule. A timed
  job never counts as finished for a `requires`, so nothing should require one.
- Calendar jobs: `[timer] at = "HH:MM"` (or `"HH:MM:SS"`) instead of `first_s` and
  `every_s` runs the oneshot unit every day at that wall-clock time (UTC, the
  kernel's clock). After a run the next one is the same time the next day (at least
  a minute later). Without a wall clock the job runs a day after it may first run. A
  run missed while the machine was off is not caught up.
- Logs every state change to the console with the uptime, for example
  `initd: [14390 ms] flaky: running (pid 11) -> failed`.

## How it maps onto the kernel

| initd needs | Aurora ABI 1.4 | Consequence |
|---|---|---|
| start a process | `spawn(name)`: a signed program from `/bin`, as a child | `exec` is a program name (`"echod"` or `"/bin/echod"`). No arguments: units with `args` are refused at load |
| at most 24 children | `INIT_MAX_CHILDREN` (other processes: `MAX_CHILDREN`, 8) | one more start fails and counts as a failed start under the restart policy |
| learn about exits | `wait` flag `WNOTIFY` (ABI 1.5): the kernel sends `exit <pid>` from pid 0 when a child ends; `wait(0, WNOHANG)` collects it | no polling; a 1 s safety wake-up in case a notice was dropped (full queue) |
| publish state | `svc_report` (0x98, ABI 1.5, initd only): the unit table, at most 2048 bytes | `services` shows it |
| messages with a trusted sender | `msg_send`/`msg_recv`; the kernel stamps the sender pid | a service cannot report `ready` or ask for a connection as another process |
| hardware capabilities (`mem:`, `irq:`, `io:`) | none at spawn | refused at load; user-mode drivers stay with the kernel's driver host (`kernel/src/udrv.rs`), which already restarts them |
| channels for endpoints | none | a grant is an introduction (below) |

The kernel's own draft trait in `initd/src/kernel.rs` (channel pairs, handle
tables) is kept as the target for a future kernel; nothing uses it on Aurora yet.

## Message protocol (text, at most 120 bytes)

From a supervised service to init (its parent, `parent()`):

| Message | Meaning |
|---|---|
| `ready` | a `ready = "notify"` unit is up |
| `connect <endpoint>` | ask for an endpoint |

From init:

| Message | To | Meaning |
|---|---|---|
| `client <endpoint> <pid>` | owner | init admitted this client; sent first |
| `granted <endpoint> <pid>` | client | talk to this pid |
| `refused <endpoint> <reason>` | client | `no-such-endpoint`, `unknown-client`, `not-permitted`, `unavailable` or `busy` |

A client needs `ipc:<endpoint>` or `ipc:<owner unit>` in `[caps] grant`.
Requests wait (up to 64 per endpoint) while the owner is idle, starting or
restarting, and are refused only when it has failed, is blocked or was stopped.

The kernel lets any process of a user message any other process of that user,
so the capability decides whom init introduces; the owner enforces it by
serving only announced clients, as `echod` does.

Processes init does not supervise may send `status`, `start <unit>`,
`stop <unit>`, `restart <unit>` and `activate <endpoint>`. A service that
sends one is refused and logged. Only the kernel (pid 0) may send `shutdown`
and `exit <pid>`.

## Control, logs and shutdown

As the admin, in the terminal:

| Command | What happens |
|---|---|
| `services` | initd, its processes, and initd's own unit table with health |
| `services stop <unit>` | the kernel passes `stop <unit>` to initd (from pid 0); the unit ends and stays `stopped` |
| `services start <unit>` | a stopped, failed, done or blocked unit is started again (an on-demand unit goes back to `idle`) |
| `services restart <unit>` | stop, then start once the old process is gone |
| `services reload` | the kernel ends initd and its services and starts initd again; this does not count against the restart limit |

Other users get "only the admin can control services".

Every line from initd and its services, and the kernel's own initd lines,
also goes to `/var/log/services.log` with the local time. Beyond 64 KiB the
file moves to `services.log.1`.

`power off` and `restart` first send initd `shutdown`. initd marks every
unit without a process stopped, then stops running units whose dependents
have all stopped (dependents first, following `requires`, `wants` and
`after`), and exits when nothing is left. The kernel waits up to 5 s for that,
writes the log, syncs the disks, and then turns the machine off or restarts it.

## The units

`userland/units/` is built into the program. At each start initd also reads
the `.toml` files in `/Library/LaunchDaemons` (sorted by name, at most 32
files of 16 KiB each). The kernel lets initd, and no other process, list and read
that one folder with an administrator's rights; it cannot write there or read
anywhere else. A file that does not parse, reuses a unit name, names a program
that is not in `/bin`, or breaks the dependency graph is skipped with a note in
the log, and the other units still start. Before setup there is no
administrator and the folder reads as empty. Strings may be TOML literal
strings (`'...'`) as well as basic ones. Every image starts `setup`, `echod`, `echoc` and the daemon tree (`notifyd`, `logd`, `configd`); test images
(`TEST_SERIAL=1`, cargo feature `test-units`) add the failure cases in
`userland/units/test/`:

| Unit | Program | Shows |
|---|---|---|
| `setup` | `hello` | oneshot that gates `echod` |
| `echod` | `echod` | on-demand, `ready = "notify"`, owns `echo`, answers only admitted clients |
| `echoc` | `echoc` | has `ipc:echo`: activates `echod`, is introduced, gets `echo: hello` |
| `nosy` | `echoc` | same program without the capability: refused `not-permitted`, ends `failed` |
| `flaky` | `crash` | faults on every start: two restarts 300 ms apart, then `failed` |
| `waiter` | `msgwait` | requires `flaky`: keeps running through the restarts, `blocked` after |
| `tick` | `hello` | timed job: first run 2 s after boot, then every 4 s |
| `notifyd` | `notifyd` | owns `notify`: named notifications (`watch`, `post`, `get`); restarted always |
| `logd` | `logd` | owns `log`: the system log (`log <text>`, `show [n]`), newest 128 lines, copied to the kernel log |
| `configd` | `configd` | owns `config`: key/value store (`get`, `set`, `keys`); requires `notifyd`, wants `logd`, has `ipc:notify` and `ipc:log`, posts `config.<key>` and logs each change |
| `daemonc` | `daemonc` | test client with all three grants: watches `config.hostname`, changes it, expects the note from notifyd and the line in logd |

## The daemon tree

Modelled on the macOS daemons under launchd, with initd in launchd's place. Some of the system's daemons
are started by the kernel instead, because they hold a kernel capability and the kernel restarts them
itself: `netd` (networking, the role of configd's network half and mDNSResponder), `fsd` (foreign volumes),
`mediad` (media decoding, the role of mediaserverd) and `powerd` (sleep and wake, as on macOS). initd runs
the rest as uid 901:

| Daemon | macOS counterpart | Endpoint | Protocol |
|---|---|---|---|
| `notifyd` | notifyd | `notify` | `watch <name>`, `unwatch <name>`, `post <name> [state]` (watchers get `note <name> <state> <poster pid>`), `get <name>`; at most 64 names, 16 watchers each |
| `logd` | logd / syslogd | `log` | `log <text>` (the kernel stamps the sender), `show [n]` (answers `line <ms> <pid> <text>` ... `end <kept> <dropped>`) |
| `configd` | configd | `config` | `get <key>`, `set <key> <value>`, `keys`; every change posted as `config.<key>` and logged |

A daemon answers only the clients init introduced to it (`[caps] grant = ["ipc:<endpoint>"]`); everything
else is dropped. They share the helpers in `aurora_userland::svc` (readiness, `connect`, the admitted
clients). Users still cannot message the system account, so these serve services and the admin only.

## Tests

    cargo test -p initd                           # supervisor and Aurora adapter (fake kernel)
    ONLY=services python3 scripts/qemu-test.py    # pid 1 at boot, all units, run/end refused, `services`,
                                                  # stop/start, the timed job and its period, reload (new pid),
                                                  # the log file, orderly power off

## Not done

- The kernel still starts the drivers, the shell and the desktop itself; initd
  supervises system services only.
- `services reload` exercises the kernel's restart of initd; an unexpected
  crash of initd takes the same path but has no test of its own.
- A per-user manager, capability grants at spawn. Units on disk are read only
  when initd starts (`services reload` picks up changes); initd reads them
  with a blocking call, so its own start waits for the kernel's call service.
- The daemon tree is small: configd keeps its store in memory (no file access yet),
  logd keeps 128 lines and writes no file of its own, and users' programs cannot
  reach any of them (no per-endpoint rule letting another account in).
- Timers count from initd's start (uptime), not wall-clock times or calendar
  expressions; a run missed while the machine was asleep or off is not caught up.
- Emulation only, not physical hardware.
