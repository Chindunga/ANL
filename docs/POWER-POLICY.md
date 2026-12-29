# Powerd system policy

`powerd` (uid 905) is the only power policy authority. The kernel and `acpid` provide mechanisms and readings.
They apply what `powerd` asks for, read the result back and report it, and keep no competing policy. The one
exception is the kernel's fallback and safety net, described below, for when no `powerd` is deciding.

Status: implemented and tested in QEMU (`acpi` suite) and by host tests (`powerd`, `acpidev`). Not tested on
physical hardware.

## Who does what

| Part | Role | Hardware access |
|---|---|---|
| `acpid` (uid 907) | Runs the firmware's AML and reports batteries, AC adapters, lids, fans and thermal zones as telemetry records. It makes no decisions. | None. The AML interpreter refuses every port, memory and PCI access. |
| Kernel (`acpisvc`) | Checks each telemetry set (record layout, value ranges, count) and passes it to `powerd`. | n/a |
| `powerd` | Keeps telemetry with its age, resolves the policy, sends generation-tagged requests to the providers, tracks their answers, and runs the thermal and battery emergency steps. | None |
| Kernel providers (`pwrprov`) | `kernel-cpu` (CPU cap, thermal shutdown net), `kernel-devices` (runtime PM), `kernel-display` (display timeout, sparing desktop). They apply each request, read it back and acknowledge what they observed. | Kernel |

## Policy model

`powerd::policy` is a deterministic resolver with no I/O. It takes `PolicyConfig` and `PolicyInput` and gives
`PolicyDecision`. Temperatures are integer millidegrees Celsius, durations milliseconds.

| Setting (`pmset`) | Default | Range |
|---|---:|---|
| `acmode` | Balanced (1) | 0 performance, 1 balanced, 2 power-saver |
| `batterymode` | PowerSaver (2) | same |
| `lowbattery` | 20% | 2..50 |
| `criticalbattery` | 8% | 1..40, below `lowbattery` |
| `displaysleep` | 600 s | 0 (never) .. 86400 |
| Warm / hot / critical, without firmware trip points | 80 / 90 / 100 °C | |
| Runtime device power management | on | |

When a thermal zone gives its own trip points (`_PSV`, `_CRT`), they are used: hot starts at the passive point,
warm 5 °C below it, critical at the critical point. Leaving a state needs the temperature 3 °C below its line
(hysteresis), so a zone at the edge does not flap.

CPU cap for applications (system servers, real-time tasks and the kernel are never limited):

| State | Cap |
|---|---|
| Performance / Balanced mode | 100% |
| PowerSaver mode | 75% |
| Warm | 88% at most |
| Hot | 75% at the passive point, falling to 50% at the critical point |
| Critical | 25% |

The kernel applies the cap in steps of 1/8 of the scheduler ticks (12.5%). It picks the nearest step that is
not above the cap: a request for 63% runs at 62%, 3 of 8 ticks withheld. The acknowledgement carries the
observed value, and `power status` shows both.

In PowerSaver mode the desktop also draws sparingly: at most 75 frames a second on faster monitors, and windows, panels and the icons
of the shelf don't move by themselves (`theme effects windows on` keeps the movements; see [GRAPHICS.md](GRAPHICS.md)). `pmset batterymode 1`
keeps the balanced mode on battery.

## Precedence

1. A critical temperature, or a critical battery while discharging, overrides any requested mode.
2. Hot and warm cap the CPU as in the table, whatever the mode.
3. A low battery stops Performance mode.
4. Otherwise the requested mode applies, or the AC or battery default.
5. A held `PreventDisplaySleep` assertion sets the display timeout to "never" in the decision.

## Telemetry

The kernel forwards each `acpid` set as `EV_TELEMETRY` records (protocol 2). Each record has a kind, a device
index, flags and a 32-byte payload (`abi/poweripc.rs`, `Telemetry`). A set ends with a counted `End` record.

- A record that fails validation is refused, and the set is counted as refused. Validation rejects unknown
  flags, percent > 100, health > 150, passive ≥ critical, rpm > 100000 and temperatures outside −40..200 °C.
- `powerd` accepts whole sets only. A record whose count does not match, an out-of-order set, more than 24
  records, or a set sooner than 200 ms after the last one is refused.
- A reading older than 75 s is stale. A stale reading is shown as `STALE ...; not acted on`. It never starts
  or calls off an emergency, and a stale temperature keeps the last thermal state rather than lifting a
  restriction.
- An unreadable device (its AML needs hardware acpid may not use) is flagged unreadable, not filled with values.
- `power inject` (admin, test builds only) replaces or adds readings for 10 minutes. Injected readings are
  marked as injected in every status line.

## Providers

Each provider registers with its mechanisms (`EV_PROVIDER`). For each decision `powerd` makes a new generation
and sends each provider the values for its mechanisms (`OUT_POLICY`, with a request id that is never reused).

- The provider applies, reads back and answers (`EV_PROVIDER_ACK`): a result (`ok`, `partial`, `unsupported`,
  `busy`, `invalid`, `hardware`, `verify`, `stale`), the applied, unsupported and failed mechanism masks, and
  the observed values.
- An answer for an old generation, an unknown request or provider, or with a bad payload is refused.
- With no answer within 3 s, the request is sent again, up to 3 tries. After that the mechanism is marked
  `failed`.
- A mechanism no provider offers is reported as `unsupported`. The fan is unsupported today: there is no fan
  control provider, and fans stay firmware-managed.
- An absent answer stays `pending` or `unknown`. It is never shown as applied.

## Emergencies

Thermal (a zone at its critical point):
1. At once: the emergency generation (CPU cap 25%, the kernel's shutdown net armed) and a notice.
2. After 5 s, still critical: `powerd` asks for an ordered power-off (`OUT_SHUTDOWN`).
3. If no request comes, the kernel powers off by itself 15 s after the critical reading. A dead or stuck
   `powerd` therefore cannot leave a hot machine running.
4. Cooling below critical before step 2 calls the emergency off, and that is logged.

Battery (at or below the critical level, or flagged critical by the firmware, while discharging):
1. A warning at the low level, once per crossing.
2. At the critical level: a sleep request. An assertion cannot hold this off.
3. Still critical and awake 120 s later, or the sleep could not happen: an ordered power-off.

The reason for an emergency power-off is appended to `/var/log/power-emergency.log` before the power goes, and
the next boot logs it. Notices are sent as codes with a short subject (`NOTE_*`). The kernel writes the sentence
itself, so a notice is never cut short and never free text from a daemon.

## Display

The `kernel-display` provider applies the timeout. After that long without input, the kernel clears the screen
buffer and checks that it reads back black. It reports this honestly as "no panel power control on this display".
Any raw input wakes the display, modifiers included: PS/2 bytes or a USB HID report. Video playback counts as
activity.

## Devices (protocol 3)

`powerd` also decides each device's runtime power state (`powerd/src/devpm.rs`, host-tested).

**What the kernel sends.** Each PCI device goes to `powerd` as `EV_DEVICE`, with:
- its parent;
- `DS_*` flags: PCI PM, wake capability, the driver contract, suspended, bridge;
- `DS_UNCLAIMED` when no driver took the device;
- the PCI class.

**What powerd decides:**

| Device | Decision |
| --- | --- |
| Unclaimed, with PCI PM | Suspend (D3hot) |
| Sound controller (class 0403), with PCI PM and a driver | Suspend after 30 s without sound on AC, 10 s on battery |
| Bridges, displays, host and ISA parts, SMBus | Stay on |
| Anything, when the policy turns runtime device PM off | Unclaimed devices come back to D0; the sound controller is never suspended |

Decisions go out as `OUT_DEVICE` and are sent again only when they change. An unanswered decision is retried
after 3 s, up to 3 times. After that it is marked failed.

**What the kernel does.** The kernel (`runtime_pm::apply`) carries out each decision and checks it first. It
refuses to:
- suspend or resume a device a driver uses;
- touch a bridge, display or host part;
- accept an idle timeout above a day.

It reads the PCI power state back and answers `EV_DEVICE_ACK` with the result and the observed flags. When a
device loses its driver at run time, the kernel announces it again with new flags, and `powerd` decides.

**Fallback.** The kernel's built-in rules (the old behaviour) run only while no protocol-3 `powerd` decides:
- none started within 30 s of boot;
- a protocol 1 or 2 `powerd` adopted the port;
- `powerd` was lost.

`power status` names the decider: "decided by powerd" or "the kernel's fallback rules".

## When powerd is not deciding

At boot before `powerd` adopts the port, after it ends, or with a protocol-1 `powerd`, the kernel runs the same
resolver with the default configuration on its own telemetry copy (the fallback). It applies the CPU cap,
runtime PM and display timeout, and asks for sleep on a critical battery or a closed lid. When a protocol-2
`powerd` adopts the port, the kernel announces its providers, the device tree and the latest telemetry, and
`powerd` takes over.

## Limits and hardening

- Only the process the kernel started can be the power port.
- At most 16 policy requests and 2 notices per second are accepted. Extra requests are answered `busy`, which
  `powerd` retries, and are counted. Extra notices are dropped.
- Every incoming request is checked (provider id, mechanism mask, payload) before anything is applied.
- Generations and request ids are seeded per `powerd` start, so a restarted `powerd` cannot have an old answer
  taken for a new request.
- Host tests include a 20,000-input random fuzz of the telemetry decoder and a mock provider for the retry,
  stale-generation and failure paths.

## Not done

See [POWER.md](POWER.md#not-done). In short: no writes to the embedded controller, no fan
control and no panel power control. Dark wake is decided by powerd for its own maintenance alarms;
`CanSleep` is unused because every idle sleep starts in powerd. Only
the HD Audio controller has an idle tracker, so idle timeouts for other claimed devices are answered
`unsupported`.
