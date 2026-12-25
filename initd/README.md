# initd — unified init + service manager core

`no_std` + `alloc` Rust library meant to run as PID 1 on a custom OS, plus a
host runner (`hostinit`) for developing and testing on Linux.

## Layers
| Module | Role |
|---|---|
| `unit` | Unit model + strict TOML-subset parser (unknown keys are errors) |
| `graph` | Validation (missing hard deps, duplicates, cycles) and parallel boot waves |
| `policy` | Restart/backoff math (pure functions) |
| `registry` | Endpoint ownership, capability authorization, connection queue |
| `kernel` | Draft kernel ABI (`Kernel` trait) + `KernelPlatform` adapter + `step()` main loop |
| `supervisor` | Event-driven state machine; no threads, no clock of its own |
| `platform` | The only OS seam: `spawn`, `kill`, `now_ms` + `Event` inputs |
| `aurora` | AuroraOS adapter: unit checks, text message protocol, `Platform` over ABI 1.4, the `Init` loop and state-change log |

## Design rules
- Tiny core: init supervises and wires; logging, networking, login, timers are ordinary services.
- `requires` = hard, `wants` = soft, `after` = ordering only. Oneshots gate dependents until a clean exit.
- A crash never cascades: dependents keep running while a dependency is in backoff. Only an exhausted restart budget (`failed`) stops and `blocks` dependents, and they recover automatically when it comes back.
- On-demand units sit `idle` until a client touches an endpoint init owns.
- Readiness: `ready = "notify"` units stay `starting` until they send `Event::Ready`; dependents wait. Missing `ready_timeout_ms`, or exiting first (even with code 0), counts as a failure under the normal restart policy.
- Endpoints: init owns every endpoint name (duplicates rejected at load). A client needs `ipc:<endpoint>` or `ipc:<owner-unit>` in its `caps`. Requests are authorized first, then queued (max 64 per endpoint) while the owner is idle/starting/restarting, granted when it runs, and refused only if the owner is failed/blocked/stopped. A dead client's queued requests are dropped.
- Deterministic: sorted tie-breaking, validated graph, stable-uptime resets the failure counter.
- Health checks (`[health] interval_s`, `timeout_ms`): a running unit is pinged (`Platform::ping`) and must answer (`Event::Pong`) in time; a missed answer kills it and counts a failure (`EXIT_HEALTH`).
- A grace before the end (`[stop] grace_ms`): a running unit is asked first (`Platform::ask_stop`) and killed only when it is still there afterwards. A second stop does not wait.
- Restart loops (`[restart] loop_max`, `loop_window_s`, default 10 per 300 s): more restarts than that in the window marks the unit `failed` (restart loop), even when every run lasted past `stable_ms` and the budget never ran out.
- Crash history: the last 8 exits per unit (time, how long it ran, code and reason), and start/restart counters.
- Restart-safe state: a running service stashes up to 16 small key/value entries with its manager (`Supervisor::stash`); they outlive its process and are read back after a restart (`Supervisor::restore`).
- Limits (`[limits] cpu_s`, `memory_mb`, `calls`): applied by the platform before the first instruction.

## Unit keys added for supervision

    [restart]
    loop_max = 10          # restarts allowed within the window (1..1000)
    loop_window_s = 300    # the window (1..86400)

    [stop]
    grace_ms = 500         # send `stop` first, kill this much later (1..2000); needs kind = "simple"

    [health]
    interval_s = 15        # ping every N s (1..3600); needs kind = "simple"
    timeout_ms = 5000      # answer within (100..60000, default 2000)

    [limits]
    cpu_s = 30             # CPU seconds per start (1..86400)
    memory_mb = 16         # heap and mappings together (1..4096)
    calls = ["console", "memory", "ipc"]   # system-call groups kept; on Aurora "ipc" is required

## Try it
    cargo test
    cargo run --release --bin hostinit -- examples/units --run-secs 5
    # stdin: status | start NAME | stop NAME | activate ENDPOINT | connect CLIENT ENDPOINT
    # notify services signal readiness by creating the file in $INITD_NOTIFY

## Kernel interface (draft)
`Kernel` is what init needs from the microkernel: `process_create(spec)`, `process_kill`,
`channel_pair`, `handle_install(pid, name, handle)`, `handle_close`, `reply_error`,
`recv`, `wait(timeout)`, `now_ms`. `KernelPlatform` turns these into the supervisor's
`Platform`, and `step()` is init's whole main loop:

    loop { initd::kernel::step(&mut sup, &mut plat); }

- Kernel stamps sender pids on `Ready`/`Connect`, so they cannot be forged.
- A connection = a channel pair, one end installed in the client and one in the owner, under the endpoint name.
- `mem:`, `irq:`, `io:` caps go to the kernel in `ProcessSpec.caps`; `ipc:` caps stay init policy.
- `wait` sleeps until a message or the next restart/readiness deadline (`Supervisor::next_wakeup`).

## On AuroraOS
`aurora` runs the supervisor on AuroraOS kernel ABI 1.4 (spawn by program name,
`wait`, `kill`, pid-stamped text messages) without the draft `Kernel` trait.
The kernel starts it at boot as pid 1 under the system account (uid 901).
See [docs/SERVICES.md](../docs/SERVICES.md) for the mapping, the message
protocol, the demo units in `userland/units/`, and the QEMU test.

## Not built yet
1. Implement `Kernel` for a channel-based kernel (and decide how init gets its initial handles and the boot-time unit files, e.g. from a ramdisk).
2. The per-user manager (`scope = "user"`) is built on Aurora as agentd (see docs/SERVICES.md); the host runner has none.
