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
  `every_s` runs the oneshot unit every day at that time in the machine's time zone
  (configd's `timezone`). `days = ["mon", "thu"]` (three-letter names) keeps it to those
  weekdays, `day = 31` to one day of each month (a shorter month has its last day
  instead); a unit has one of the two at most. The clock decides, also when it is
  set while the job waits; after a sleep past the time the job runs at wake-up.
  When the time zone changes, a waiting job gets its time in the new one, and nothing
  counts as missed for it. When the clocks go back after the summer, a job that ran in
  the hour that comes twice does not run again; one due in the hour that is left out in
  spring runs an hour later by the clock. At the start of the machine calendar jobs wait until
  configd has said the zone; after a minute without it they go by UTC.
  Without a wall clock the job runs a day after it may first run.
- `catch_up = true` makes up for a run missed because the machine was off (for a
  person's own units: because nobody was signed in) or because the run before took
  too long: once, 30 s after the job may run, however many were missed. A job seen
  for the first time, or started again after `services stop`, has missed nothing. A
  run counts from its start, so one that a power cut ends is not repeated. initd
  keeps these times in `/etc/aura/timers`, agentd in `~/.aura-timers`.
  `services status <unit>` shows the calendar and the next run.
- Logs every state change to the console with the uptime, for example
  `initd: [14390 ms] flaky: running (pid 11) -> failed`.

## How it maps onto the kernel

| initd needs | Aurora ABI 1.4 | Consequence |
|---|---|---|
| start a process | `spawn(name)`: a signed program from `/bin`, as a child; `SPAWN_ARGS` (ABI 1.13) for `args` | `exec` is a program name (`"echod"` or `"/bin/echod"`); `args` (non-empty strings, 1024 bytes in all) reach the program's `args` block |
| limits before the first instruction | `SPAWN_STOPPED` and `limit(pid, kind, value)` (ABI 1.19), then `SIGCONT` | `[limits]`: CPU seconds, memory (heap and mappings), the system-call groups kept; a limit only goes down |
| unit details | `svc_report` kind `SVC_DETAIL` (ABI 1.19, at most 16 KiB) | `services status <unit>` |
| at most 24 children | `INIT_MAX_CHILDREN` (other processes: `MAX_CHILDREN`, 8) | one more start fails and counts as a failed start under the restart policy |
| learn about exits | `wait` flag `WNOTIFY` (ABI 1.5): the kernel sends `exit <pid>` from pid 0 when a child ends; `wait(0, WNOHANG)` collects it | no polling; a 1 s safety wake-up in case a notice was dropped (full queue) |
| publish state | `svc_report` (0x98, ABI 1.5, initd, and agentd for its person's units): the unit table, at most 2048 bytes | `services` shows it |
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
| `pong` | the answer to init's `ping` (units with `[health]`) |
| `stash <key> [value]` | save (no value: delete) an entry of its restart-safe state |
| `restore <n>` | ask for entry `n` of its saved state |

From init:

| Message | To | Meaning |
|---|---|---|
| `client <endpoint> <pid>` | owner | init admitted this client; sent first |
| `granted <endpoint> <pid>` | client | talk to this pid |
| `refused <endpoint> <reason>` | client | `no-such-endpoint`, `unknown-client`, `not-permitted`, `unavailable` or `busy` |
| `ping` | service | a health check: answer `pong` within the unit's `timeout_ms` |
| `stop` | service | finish and exit within the unit's `[stop] grace_ms` |
| `stash <n> <key> <value>` / `stash-end <count>` | service | the answer to `restore <n>` |
| `stash-refused <key> <reason>` | service | `bad-key`, `value-too-long` or `full` |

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
| `services` | initd, its processes, and initd's own unit table with health (restart counts, the last failure, `restart loop`) |
| `services status <unit>` | anyone: the unit's state, starts and restarts, restart policy, dependencies, health check, limits, endpoints, saved state and its last 8 exits with the reason for each |
| `services stop <unit>` | the kernel passes `stop <unit>` to initd (from pid 0); the unit ends and stays `stopped` |
| `services start <unit>` | a stopped, failed, done or blocked unit is started again (an on-demand unit goes back to `idle`) |
| `services restart <unit>` | stop, then start once the old process is gone |
| `services reload` | the kernel ends initd and its services and starts initd again; this does not count against the restart limit |

Other users get "only the admin can control services".

Every line from initd and its services, and the kernel's own initd lines,
also goes to `/var/log/services.log` with the local time it was logged. logd
owns the file: the kernel hands it the lines (in messages from pid 0) and logd
appends them, moving a full file (64 KiB) to `services.log.1`. Lines logged
before logd is up, or while it restarts, wait in the kernel (up to 1024) and
reach it when it is back. The file service lets initd's logd, and nothing else
under the service account, open those two files; logd's own path limits allow
nothing more. At power off, after initd has stopped logd, the kernel writes the
last lines itself, and images without initd have the kernel write the file.

`power off` and `restart` first send initd `shutdown`. initd marks every
unit without a process stopped, then stops running units whose dependents
have all stopped (dependents first, following `requires`, `wants` and
`after`), and exits when nothing is left. A unit with `[stop]` is asked first (below). The kernel waits up to 5 s for that,
writes the log, syncs the disks, and then turns the machine off or restarts it.

## Supervision

- **Health checks.** `[health] interval_s = N, timeout_ms = M`: init sends a running unit `ping` every N
  seconds and expects `pong` within M ms. A missed answer ends the process and counts as a failure under the
  restart policy (`missed a health check` in its history). Services built on `aurora_userland::svc` answer
  with `svc::answer_ping`. Only long-running units can have one.
- **A grace before the end.** `[stop] grace_ms = N` (at most 2000): when init stops a running unit, whether at power
  off, for `services stop` or `restart`, or because a hard dependency broke, it sends `stop` and ends the process
  only N ms later, if it is still there. Services check with `aurora_userland::svc::asked_to_stop`. A second stop does
  not wait. Units without the section end at once. `netd` uses it to give its DHCPv6 address back and to leave a
  Wi-Fi network.
- **Restart loops.** Besides the budget (`max` failures in a row, reset by `stable_ms` of uptime), init counts
  the restarts within `loop_window_s` (default 300). More than `loop_max` (default 10) marks the unit
  `failed (restart loop)`, even when every run lasted past `stable_ms` so the budget never ran out. Its hard
  dependents are then stopped and blocked, as for any failure, and come back with it. `services start <unit>`
  clears the record.
- **Limits.** `[limits] cpu_s`, `memory_mb`, `calls`: init starts the program stopped, sets each limit with
  `limit`, and only then lets it run, so no instruction runs without them. `cpu_s` is CPU time per start (the
  process ends with code -24 when it is used up); `memory_mb` caps the heap and mappings together (growing
  past it fails with `NoMem`); `calls` keeps only those system-call groups (`console`, `memory`, `files`,
  `proc`, `signal`, `ipc`, `socket`, `net`; `ipc` is required, as services talk to init by message). A limit
  can be lowered later, never raised. notifyd, logd and configd run with 16 MiB and `console`, `memory`, `ipc`
  (logd also `files`, for the services log).
- **Crash history.** Each unit keeps its last 8 exits (when, how long it ran, the code and what it means:
  exited cleanly, exited with a code, crashed or was killed, never reported ready, not ready in time, missed
  a health check, could not be started) and its start and restart counts. `services` shows the restart count
  and the last failure; `services status <unit>` all of it; `/var/log/services.log` every state change.
- **Restart-safe state.** A service keeps what it must not lose in a restart with init: `stash <key> <value>`
  (up to 16 entries, keys up to 32 characters, values up to 72) and reads it back at start with `restore`
  (`svc::stash`, `svc::restore`). The entries live in init, outside the service, so a crash cannot corrupt
  them half-written. configd stashes every changed key and gets the changes back after a restart; clients
  keep their introductions, since init owns the endpoints. initd hands the kernel a copy of
  all entries after each change (`svc_report` kind 2), and a new initd (after `services reload`, or when the old
  one ended) reads it back, so the entries last until the next boot. Only initd can store or read that copy, and
  entries of units that are gone are dropped. agentd's entries last as long as agentd runs.

The rule for dependants: a crashed service's dependents keep running while it is in backoff (init owns the
endpoints, so their requests wait); a service that has failed (budget spent, restart loop, or never ready)
stops its hard dependents, which are marked `blocked`, never left half-connected, and start again once it
is back.

The Task Manager's Services tab shows the same table and refreshes it every second, with the person's own services
(below) first, marked "yours". Details shows what `services status` says about the selected one. Restart and Stop work
when pressed twice, to confirm, and Start at once: for the system's services the admin's only, for their own anyone's.
The kernel checks both again. The keys are Enter (restart), S (stop or start) and Space (details).

## Per-user services (agentd)

initd starts `agentd`, the per-user service manager, for each person who signs in, as that person. It runs the
units in `~/Library/LaunchAgents` (16 at most) with the same supervisor core as initd: dependencies,
readiness, health checks, restart policies and loop detection, limits, crash history and saved state.
Its services are ordinary processes of that person: they can do nothing the person could not. Units
there are user units whatever their `scope` says; initd refuses `scope = "user"` units and agentd system ones.

The kernel knows the sessions and tells initd of them (`session <uid>`, `session-end <uid>`). initd has no
rights to act for people: it asks for `agentd-<uid>`, which the kernel starts under that account, and only while
the person has a session. An agentd that crashes is started again after 0.5 s, then 1, 2 and 4 s; at the fifth
failure within a minute it is left stopped until the next sign-in, and after `run agents quit` too. Its services
end with it. It goes on through a `services reload`; the new initd takes over when it ends. When the session ends,
the kernel ends agentd and what it started.

There is one agentd per person: it listens on the private name `agentd.<uid>`, which only that person and
the admin can reach, and a second copy finds the name taken and ends. agentd publishes its units with `svc_report` as initd does, kept apart for each session, and takes requests from the
kernel, which passes on what the person asks in the Task Manager. The kernel lets agentd, a system
program, read that one folder of the person's Library (programs are otherwise kept out of `~/Library`) and keep
`~/.aura-timers`; until 2026-12-26 it was refused that file, so a person's own jobs never made up for a missed run.
`agents` talks to it:

| Command | What happens |
|---|---|
| `run agents` | the units and their state, health |
| `run agents status <unit>` | the unit's details, as `services status` shows them |
| `run agents start\|stop\|restart <unit>` | control one unit |
| `run agents log` | agentd's own log (kept in memory, 64 lines, so it never fills the terminal) |
| `run agents reload` | stop every unit, read the folder again, start again |
| `run agents quit` | stop every unit and end |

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
| `logd` | `logd` | owns `log`: the system log (`log <text>`, `show [n]`, `file`), newest 128 lines, copied to the kernel log; owns `/var/log/services.log` |
| `devd` | `devd` | decides whether a driver started after boot is restarted when it ends (the kernel asks it; storage drivers built into the kernel stay with the kernel) |
| `configd` | `configd` | owns `config`: key/value store (`get`, `set`, `keys`); requires `notifyd`, wants `logd`, has `ipc:notify` and `ipc:log`, posts `config.<key>` and logs each change; the authority for `hostname`, `locale` and `timezone`, which the system applies from it; keeps them in `/etc/aura/settings` |
| `daemonc` | `daemonc` | test client with all three grants: watches `config.hostname`, changes it, expects the note from notifyd and the line in logd |
| `silent` | `svctest silent` | never answers its health check (every 1 s, 500 ms): ended and restarted twice, then failed |
| `looper` | `crash` | `stable_ms = 0`, so the budget never runs out: restart-loop detection fails it after 3 restarts in 60 s |
| `limited` | `svctest limits` | 8 MiB, `console memory ipc`: checks that a big mapping, starting a program and raising a limit are refused; stays up, healthy |
| `cpuhog` | `svctest cpu` | `cpu_s = 1`: spins until the limit ends it (code -24); not restarted |
| `stasher` | `svctest stash` | counts its runs in its saved state; fails on runs 1 and 2, stays up from run 3 |

## The daemon tree

Modelled on the macOS daemons under launchd, with initd in launchd's place. The rule is that every daemon
runs under initd and is the sole authority for its domain; [DAEMONS.md](DAEMONS.md) has the audit and the
stages. Eight are port daemons: `powerd` (sleep, wake and device power, as on macOS), `netd` (networking,
the role of configd's network half and mDNSResponder), `acpid` (the firmware's AML: battery, lid and
thermal readings), `soundd` (mixes what programs play, the role of coreaudiod), `speechd` (the screen reader's voice, the role of the speech synthesis server), `printd` (network
printers, the role of cupsd), `timed` (the time of day, as on macOS) and `updaterd` (new versions of programs and of the system from a
server, the role of softwareupdated). initd starts and restarts them from their units; the kernel gives each its own account,
sandbox and port, and starts them for nobody else. `desktopd` (one per signed-in session), `fsd` (one per
foreign volume) and `mediad` (one per clip, the role of mediaserverd) are workers bound to a resource. initd
runs the rest as uid 901:

| Daemon | macOS counterpart | Endpoint | Protocol |
|---|---|---|---|
| `notifyd` | notifyd | `notify` | `watch <name>`, `unwatch <name>`, `post <name> [state]` (watchers get `note <name> <state> <poster pid>`), `get <name>`; at most 64 names, 16 watchers each |
| `logd` | logd / syslogd | `log` | `log <text>` (the kernel stamps the sender), `show [n]` (answers `line <ms> <pid> <text>` ... `end <kept> <dropped>`), `file` (answers `file <path> <bytes> <lines written> <times moved>`); writes `/var/log/services.log` |
| `configd` | configd | `config` | `get <key>`, `set <key> <value>`, `keys`; every change posted as `config.<key>` and logged. `hostname`, `locale` and `timezone` are checked and applied by the system (`configd: apply <key> <value>`); the shell's `config set` and `locale` reach it through the kernel. What is not at its default is kept in `/etc/aura/settings`, across restarts of the machine; while that cannot be written (before the first account is made) configd tries again every 5 s |

A daemon answers only the clients init introduced to it (`[caps] grant = ["ipc:<endpoint>"]`); everything
else is dropped. They share the helpers in `aurora_userland::svc` (readiness, `connect`, the admitted
clients). Users still cannot message the system account, so these serve services and the admin only.

## Tests

    cargo test -p initd                           # supervisor and Aurora adapter (fake kernel)
    ONLY=services python3 scripts/qemu-test.py    # pid 1 at boot, all units, run/end refused, `services`, limits,
                                                  # health checks, restart loops, saved state, `services status`,
                                                  # agentd and `agents` for a person's own units,
                                                  # stop/start, the timed job and its period, reload (new pid),
                                                  # the log file, orderly power off

## Not done

- The kernel still starts the drivers, the shell and the desktop itself; initd
  supervises system services only.
- `services reload` exercises the kernel's restart of initd; an unexpected
  crash of initd takes the same path but has no test of its own.
- Capability grants at spawn. Units on disk are read only
  when initd starts (`services reload` picks up changes); initd reads them
  with a blocking call, so its own start waits for the kernel's call service.
- The daemon tree is small: logd keeps 128 lines
  of its clients in memory (the services log is its only file), and users'
  programs cannot reach any of them (no per-endpoint rule letting another account in).
- `first_s` and `every_s` count from initd's start (uptime) and are not kept across restarts.
- Saved state lives in initd (or agentd) memory only: a `services reload`, a crash of initd or signing out
  loses it.
- Health checks are a ping over the mailbox, so they show that the service's message loop runs, not that it
  does its work correctly.
- Emulation only, not physical hardware.
