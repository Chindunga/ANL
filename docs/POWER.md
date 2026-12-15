# Power daemon (`powerd`)

Status: core crate only. No kernel power port, no ACPI sleep path wiring, no IPC yet. Emulation and host tests only.

## Shape

`powerd` is a pure policy engine (`no_std` + `alloc`). It owns no clock and no I/O. The caller passes a millisecond timestamp with every call and carries out the returned `Action`s. A backend implementing `PowerPlatform` connects it to a real power source.

| Module | Role |
|---|---|
| `machine` | Sleep/wake state machine and policy (`PowerCore`) |
| `assertion` | Assertion table: owner, kind, timeout, age |
| `graph` | Power-domain tree; sleep order children-first, wake order parents-first |
| `platform` | `PowerPlatform` trait and `apply` helper |
| `types` | Events, actions, errors |

## State machine

`Awake` -> `Sleeping` (waiting for client hook acks) -> `Asleep` -> `Waking` -> `Awake` or `DarkWake`.

- `CanSleep` is an idle-sleep query. It is denied while a blocking assertion is held.
- `WillSleep` is never denied. Registered clients get `Notify(WillSleep, seq)` and must `client_ack(seq)`. A client that dies or misses `hook_deadline_ms` (default 20 s) no longer holds up sleep; the platform token is answered anyway. Keep this below the platform's own deadline.
- A dark wake gets `dark_wake_budget_ms` (default 45 s). When it expires with no blocking assertion, the core asks for sleep once. `UserActivity` promotes it to a full wake.
- `PreventSystemSleep` only counts on AC. `PreventUserIdleSystemSleep` blocks idle sleep only; lid close, power button and low battery are not vetoable.
- Assertions belong to a client and vanish with it. An optional watchdog (`assertion_max_age_ms`) force-releases old non-system assertions, and `audit` lists long-held ones for drain reports.
- The platform-level assertion is held only while the union of live kinds is non-empty, and changes are emitted as `SetPlatformAssertion`.

## Not done

- Kernel power port (capability endpoint, ack tokens with kernel-enforced deadlines).
- Driver hooks: moving the ring-3 e1000 driver and the in-kernel drivers onto `WillSleep` / `HasPoweredOn`.
- ACPI S3 entry and resume, device runtime suspend, hibernate (see [GAPS.md](GAPS.md) section 6).
- IPC API and a `pmset`-like CLI.
- Physical hardware testing. Resume is the risky part and emulation says little about it.
