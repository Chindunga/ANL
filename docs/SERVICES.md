# Services: initd on AuroraOS

`initd` is the unified init and service manager. The supervisor core is the
`initd` crate (`no_std` + `alloc`, host-tested); `initd/src/aurora.rs` runs it
on kernel ABI 1.4, and `userland/src/bin/initd.rs` is the program in `/bin`.

    alice@aurora ~ $ run initd

![initd in the terminal: restarts, a failed unit, a blocked dependent](screenshots/qemu-services.png)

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
- Logs every state change to the console with the uptime, for example
  `initd: [14390 ms] flaky: running (pid 11) -> failed`.

## How it maps onto the kernel

| initd needs | Aurora ABI 1.4 | Consequence |
|---|---|---|
| start a process | `spawn(name)`: a signed program from `/bin`, as a child | `exec` is a program name (`"echod"` or `"/bin/echod"`). No arguments: units with `args` are refused at load |
| at most 8 children | `MAX_CHILDREN` | a ninth start fails and counts as a failed start under the restart policy |
| learn about exits | `wait(0, WNOHANG)` | exits are polled, at most every 100 ms |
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
`stop <unit>` and `activate <endpoint>`. A service that sends one is refused
and logged.

## The demo units

`userland/units/` is built into the program (there is no unit directory on
disk yet):

| Unit | Program | Shows |
|---|---|---|
| `setup` | `hello` | oneshot that gates `echod` |
| `echod` | `echod` | on-demand, `ready = "notify"`, owns `echo`, answers only admitted clients |
| `echoc` | `echoc` | has `ipc:echo`: activates `echod`, is introduced, gets `echo: hello` |
| `nosy` | `echoc` | same program without the capability: refused `not-permitted`, ends `failed` |
| `flaky` | `crash` | faults on every start: two restarts 300 ms apart, then `failed` |
| `waiter` | `msgwait` | requires `flaky`: keeps running through the restarts, `blocked` after |

## Tests

    cargo test -p initd                           # supervisor and Aurora adapter (fake kernel)
    ONLY=services python3 scripts/qemu-test.py    # the demo units on a real boot

## Not done

- initd is an ordinary program started from the terminal, not the first
  process: the kernel still starts the shell and desktop itself. Running it at
  boot needs the kernel to start it and hand it the session.
- Unit files from disk (`/etc/aura/units`), a control tool for `status`,
  `start` and `stop`, a per-user manager, shutdown ordering, and log files.
- Exit notices as messages instead of polling; capability grants at spawn.
- Emulation only, not physical hardware.
