# Power daemon (`powerd`)

Status: running. The `powerd` program (`userland/src/bin/powerd.rs`) owns the sleep and wake policy on AuroraOS, with this crate as its engine; the kernel keeps ACPI S3 entry and resume and the devices. Emulation and host tests only.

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

## On AuroraOS

The kernel starts `powerd` at boot as uid 905 (`power`), with the system-call filter console + memory + messages
and the server scheduling class, and restarts it up to 3 times. It talks to it through the power port
(`kernel/src/pwrport.rs`; layout and rules in `abi/poweripc.rs`): a control block in `powerd`'s memory with an
event ring (kernel to `powerd`), an answer ring and a status text. Only the process the kernel started can be
the port: the kernel finds the block from that process's first line, so another program has nothing to claim.

Neither side trusts the ring. The kernel reads `powerd`'s orders in one place (`Order::read`), which checks every field.
It carries out at most 16 changes to devices and processors a second and logs 2 notes; what is more is answered "busy",
and `powerd` asks again a second later. The control block and three buffers must have disjoint user-space
ranges and fixed addresses. Kernel-owned cursors must agree with the kernel's copies; each ring is bounded
to 64 entries. Client death notices stay ordered behind earlier requests. A full 512-event kernel backlog,
invalid cursor, failed copy or unanswered ticket (60 seconds) is a transport failure: the kernel ends the
daemon rather than silently losing state, completes outstanding tickets with `Srch`, and uses its fallback
policy until supervision restarts powerd. Assertions and subscriptions must then be re-established by clients.
The fuzz target `power` runs `powerd` itself against a model of the kernel's side.

Sleep, from request to S3:

1. A request arrives: `power sleep`, the lock screen's Sleep button, `pmset sleepnow`, or `power(POWER_SLEEP)`
   from an admin process. `powerd` also asks on its own: at the daily schedule's minute (unless an assertion
   holds idle sleep off), and after `pmset sleep` minutes without keyboard or pointer input.
2. `powerd` answers `OUT_SLEEP`. The kernel hands it an ack token with `EV_WILL_SLEEP`.
3. `PowerCore` tells every registered client (`Notify(WillSleep, seq)` becomes a message from pid 0) and waits
   for their acknowledgements, or for its hook deadline (`pmset hookdeadline`, 20 s at most). Then it allows the
   token.
4. The kernel sleeps when the token is allowed, or when its own deadline (25 s) passes without an answer, so
   a stuck `powerd` cannot keep the machine awake or hold the sleep up. A token answered late is ignored.
5. After the wake the kernel sends `EV_WILL_POWER_ON` and `EV_HAS_POWERED_ON`; clients get the matching notices.

Clients use the `power` system call (ABI 1.10, see [SYSCALLS.md](SYSCALLS.md)). The kernel stamps each request
with the caller's pid, which the caller cannot choose, and returns a ticket; the answer is collected with
`POWER_RESULT`. At most 16 outstanding or uncollected tickets per process, 512 system-wide, and 256 queued requests (including those being drained) are retained. Acknowledgements do not consume reply slots; uncollected replies expire after 60 seconds. Assertions and hooks belong to the
process and go when it ends (the kernel tells `powerd`). The user library wraps it: `power_assert`,
`power_release`, `power_hook`, `power_ack`, `power_status`.

`pmset` (a shell command) shows `powerd`'s state, settings, schedule, hooks and assertions, and as the admin
changes a setting: `sleep` (idle minutes, 0 for never), `idlewake` (seconds until the RTC alarm ends an idle
sleep, 0 for none), `hookdeadline` (seconds), `assertionmax` (seconds before a client's assertion is released by
force, 0 for never). The kernel checks each value against the table in `abi/poweripc.rs`, and the shell keeps
them in `/etc/aura/pmset`, which the kernel reads when it starts `powerd`.

Without `powerd` (not installed, or ended more often than it is restarted) the kernel sleeps directly and checks
the schedule itself, as it did before.

Tested in QEMU (the S3 part of the main test): a client holds and releases an assertion, the admin-only calls
are refused to a user, one client acknowledges the sleep notice and one does not, and the sleep goes ahead at
the 3 s hook deadline. Since 2026-12-22 the suites run on QEMU 11.2.0 (`scripts/build-qemu.sh`), where the
machine resumes from S3: devices go back to active, the display mode and the second CPU come back, and the
drivers answer the resume. Ubuntu 24.04's QEMU 8.2 cold-boots on resume instead.

## The power-state machine (roadmap 10.4)

The kernel keeps one machine-wide state (`drvpack/src/sleep.rs`, host-tested):

```
running -> preparing -> quiescing -> suspended -> resuming -> running
              |  (cancelled)  |  (S3 refused) ----^
              v               v
           running         resuming
```

- **preparing.** powerd tells its clients (`WillSleep`) and waits for them or for its hook deadline. Without
  powerd there are no clients, and the kernel moves on at once.
- **quiescing.** A successful disk flush is required before entering this phase. Every driver on the power
  contract must acknowledge suspension within 3 s. The kernel refuses S3 on a missed acknowledgement,
  an untracked member, a pending DMA-driver exit or unconfirmed DMA containment. Then every online AP
  must acknowledge an interrupt-disabled idle rendezvous. Failures roll back through resuming to running;
  no S3 control register is written. Drivers without the contract still use the existing kernel quiesce path.
- **suspended.** The machine is in S3, or tried to enter it.
- **resuming.** The kernel restores CPU tables, interrupts, DMA remapping, PCI configuration and the
  processors. The contract drivers are then asked to resume, and have 3 s to answer, before the disks are
  restarted. After that powerd and its clients get `WillPowerOn` and `HasPoweredOn`.

So services go down first and come up last, and devices sit in between. Every move is logged
(`power: state a -> b`); a move the table does not allow is made anyway and flagged. `power status` shows the
state and the last 8 cycles, with each step's answers and restart requests. A requested termination does not
prove that hardware DMA stopped.

## The driver power contract

The protocol is in [DRIVERS.md](DRIVERS.md) ("Suspend and resume") and `abi/syscall.rs` (`SYS_DRV_PM`). How
failures are handled:
- A driver that misses its suspend deadline, or reports that its device failed, causes S3 to be cancelled.
  The kernel requests termination, resumes the other drivers, and the supervisor restarts the failed driver
  only after its old task and device have gone through the normal cleanup and containment path.
- A driver that misses its resume deadline is stopped and started again at once. The normal restart budget
  (3) applies, so a driver that keeps failing ends up `failed`, and the rest of the system carries on.
- Neither case holds up the machine for longer than the deadline.

`power check` (admin) runs a suspend round and a resume round with the machine running, and reports and
contains failures the same way. It tests the contract on real hardware without risking a resume. Test
images can drop a request on purpose: `kselftest fault pmlate 1 1 <driver>`. `sleepdma`, `sleeppark`
and `sleepflush` inject failures of the three additional preflight barriers.

## Thermal policy

`powerd` decides; see [POWER-POLICY.md](POWER-POLICY.md) for the curve, the hysteresis and the emergency steps.
`acpid` only reports the zones' temperatures and trip points, and the kernel's `kernel-cpu` provider applies
the CPU cap `powerd` asks for.
- **Passive cooling.** Above the passive point (`_PSV`), applications lose between 2 and 4 of every 8 scheduler
  ticks: 75% of the CPU at the passive point, down to 50% at the critical point.
- **What is not throttled.** System servers (drivers, file systems, power, desktop), real-time and high-class
  tasks and the kernel keep running, so a hot machine stays responsive and its I/O keeps going.
- **Critical.** A zone at its critical point (`_CRT`) gets a 25% cap and a notice at once. It gets an ordered
  power-off after 5 s if it is still critical. The kernel powers off by itself after 15 s if `powerd` does not
  act.
- **Fans and active cooling.** `_ACx` and fan power resources need hardware access that acpid does not have.
  Fans are reported, not driven, and the fan mechanism shows as unsupported.

`power status` shows the requested policy (with its generation), each mechanism's applied or unsupported state,
the providers, the telemetry with its age, and the emergency state. A general-purpose event
(GPE) makes acpid run the firmware's method and read the devices again at once (below).

## Batteries, AC adapters, lids, fans and thermal zones (`acpid`)

The firmware describes these devices in AML, which has to be run to get a reading. The kernel has no AML
interpreter and does not get one. `acpid` (`userland/src/bin/acpid.rs`, the `acpidev` crate) runs the
interpreter (`acpidev/src/aml.rs`) in ring 3, under uid 907, with console, memory and messages only. The kernel
copies the DSDT and SSDTs into it at boot and reads back text lines (protocol: `abi/acpiipc.rs`). The
interpreter refuses every port, memory and PCI access except reads of the embedded controller, and a refusal ends
the method. That reading is marked "needs hardware acpid may not use (not read)" rather than shown with made-up
values; the other devices still read. Work, nesting, object sizes and memory are bounded, so a method that never returns fails on its
own. A mistake inside a device or scope of a table loses that block, not the table, and is listed as a
`problem` line. An acpid that does not answer within 10 s is
ended. It is restarted up to 3 times, a refresh period apart.

**The embedded controller (EC).** On most laptops the battery and lid sit behind this small processor, reached
through ports 0x62 and 0x66. When the tables describe one there, the kernel lets acpid use those two ports with
the `pio` call and nothing else. It passes on two commands only, "read a register" and "which event waits", so
neither the firmware's code nor a taken-over acpid can change anything in the controller. Firmware whose methods
write to it first (some select a battery that way) still shows as not read. A controller that needs the global
lock (`_GLK`), or that sits at other ports, is not used. One that stops answering is left alone until the next
reading.

**Events.** At start acpid names the GPEs the firmware has methods for (`_Lxx`, `_Exx` and the EC's), without
those that only wake the machine (`_PRW`). The kernel enables them and polls them. One that fires is disabled and
passed to acpid, which runs its method, or for the EC asks which event waits and runs `_Qxx`. The devices `Notify`
named go to the log, the readings are taken again at once, and the kernel enables the event again. An event whose
method needs refused hardware, or that comes more than 100 times in 10 s, stays disabled; then the 30 s poll finds
the change.

A power or sleep button the firmware reports this way is passed on too. The power button shuts down in order, as the
chipset's own does, without powerd. For the sleep button, the chipset's own too, powerd asks for sleep.

`power status` shows the readings:

```
  acpi     battery BAT0 75% discharging, 9.0 W, 33750/45000 mWh (design 48000), 11.4 V, about 3 h 45 min left
  acpi     ac ADP0 offline
  acpi     lid LID0 open
  acpi     fan FAN0 present
  acpi     thermal TZ00 40.0 C (passive 85.0 C, critical 100.0 C)
  acpi     summary 1 battery, 1 AC adapter, 1 lid, 1 fan, 1 thermal zone, 1 button
```

The bar shows how full the battery is and whether it is being charged (of several, the one with the least); a machine without one
has no battery there. The battery's model, serial number and OEM strings are never printed. The readings are refreshed every
30 s and right after a wake. With them acpid prints one telemetry record per device (`acpid: tele ...`, the
`Telemetry` layout in `abi/poweripc.rs`) and a counted end record. The kernel validates the set and passes it to
`powerd`, which decides:
- the lid closing asks for sleep;
- a battery at the low level gives a warning, and at the critical level while discharging asks for sleep;
- a change of power source switches the policy between the AC and battery modes.

acpid makes no decisions; an old acpid's `action` lines are ignored and counted as refused. Sleep requests go
through `powerd` like any other request. The RTC alarm is set 12 hours ahead, and the
power button wakes the machine sooner.

QEMU's q35 declares none of these devices, so the test images add an SSDT (`scripts/mk-power-ssdt.py`,
passed with `-acpitable`) with one of each and fixed readings. The `acpi` suite checks every reading, and
the main suite's `hwcheck` run requires the power category to pass. The `ec` suite adds an embedded
controller (`scripts/qemu-patches/0003-aurora-ec.patch`, `acpidev/testdata/ec.asl`): a battery and lid behind it,
their events, a method that tries to write, and a lid that closes and puts the machine to sleep. The host tests in
`acpidev` cover the controller's protocol, its events, a method that polls hardware forever, malformed tables and
random AML, the
telemetry records (unreadable devices flagged, not invented) and mAh batteries.

## What wakes an idle machine

A processor that halts saves power until something wakes it. `power wakes` in the Terminal shows what did, over the last ten
seconds: each processor, and each program that came out of a wait. An administrator sees every program; others see
their own, and the rest as one line.

Measured in QEMU with three processors, the desktop at rest with a Terminal open, a USB keyboard and an EHCI and a UHCI controller
with nothing plugged in (2026-12-26; host use is of one of its processors, two runs each):

| | Before | Now |
|---|---|---|
| All programs, wake-ups a second | 386 | 67 |
| Processors 1 and 2, each | 170 | 70 |
| Processor 0 (its clock is 100 of them) | 99 | 99 |
| What QEMU uses of a host processor | 32 to 35 % | 22 % |

What changed:

- **Processors without work have no timer** ([KERNEL.md](KERNEL.md#idle-processors)).
- **Drivers whose device is at rest.** A driver looks at its device often until it has seen the interrupt work, since on some machines it
  never comes. A controller with nothing plugged in, or a keyboard nobody touches, never proved it, so EHCI, UHCI and PS/2 looked 50 to 100 times a
  second for good. After two seconds without news a driver now looks ten times a second (`drv::Rest`). If the
  interrupt does not work, the first key after a pause is up to 0.1 s late; if it does, nothing is.
- **Drivers the kernel wakes anyway** (sound, the printer port, the display, the second serial port) sleep half a second instead of 20 to 100 ms.
- **`netd`** looks twice a second when nothing has moved for five seconds and neither a radio nor a VPN is on; a frame or a request wakes it at once.
- **`agentd`** waits for a message or a connection instead of looking for one.

The QEMU `process` suite fails if an idle machine goes back above 100 wake-ups a second for all programs, 15 for one, or 120 for a processor
other than the first.

Still to come: the first processor's clock (100 ticks a second), an open app's `tick` (ten times a second), and the disk drivers and
`initd` (once or twice a second).

## Not done

- Driver contracts for EHCI, UHCI, PS/2, the legacy ports and the display drivers: these are still quiesced and
  restarted by the kernel around S3.
- Fan control and active cooling, P-states and C-states deeper than C1: these need ACPI methods with hardware
  access (the embedded controller). The fan mechanism is reported as unsupported.
- `CanSleep` queries are unused: every idle sleep starts in powerd. Dark wakes are powerd's judgement of an RTC
  wake from its own maintenance alarm (host-tested, not exercised in QEMU). The wake source comes from the PM1
  status: RTC, power button, input, or unknown.
- The power-domain graph is filled from the kernel's PCI topology. Since protocol 3, powerd decides each
  device's runtime power state, and the kernel applies it ([POWER-POLICY.md](POWER-POLICY.md#devices-protocol-3)).
  The S3 sleep order is still the kernel's.
- Display sleep clears the screen buffer; there is no panel power control (DPMS or backlight) on the current
  display drivers, and the status says so.
- Batteries and lids whose methods write to the embedded controller, or use other hardware, are flagged unreadable
  and nothing is decided from them.
- Hibernate (see [GAPS.md](GAPS.md) section 6).
- Physical hardware testing. Resume is the risky part and emulation says little about it.
