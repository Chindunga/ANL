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
`POWER_RESULT`. At most 16 requests per process are on their way at once. Assertions and hooks belong to the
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
the 3 s hook deadline. QEMU 8's firmware cold-boots on resume, so the wake notices are only reached on newer
QEMU builds.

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
- **quiescing.** The disks are synced. Every driver on the power contract is asked to suspend and has 3 s to
  answer. The others are marked suspended and left to the kernel's own quiesce.
- **suspended.** The machine is in S3, or tried to enter it.
- **resuming.** The kernel restores CPU tables, interrupts, DMA remapping, PCI configuration and the
  processors. The contract drivers are then asked to resume, and have 3 s to answer, before the disks are
  restarted. After that powerd and its clients get `WillPowerOn` and `HasPoweredOn`.

So services go down first and come up last, and devices sit in between. Every move is logged
(`power: state a -> b`); a move the table does not allow is made anyway and flagged. `power status` shows the
state and the last 8 cycles, with each step's answers and how many drivers were contained.

## The driver power contract

The protocol is in [DRIVERS.md](DRIVERS.md) ("Suspend and resume") and `abi/syscall.rs` (`SYS_DRV_PM`). How
failures are handled:
- A driver that misses its suspend deadline, or reports that its device failed, is stopped before the sleep, so
  it cannot run DMA while the machine is down. The driver supervisor starts it again after the wake.
- A driver that misses its resume deadline is stopped and started again at once. The normal restart budget
  (3) applies, so a driver that keeps failing ends up `failed`, and the rest of the system carries on.
- Neither case holds up the machine for longer than the deadline.

`power check` (admin) runs a suspend round and a resume round with the machine running, and reports and
contains failures the same way. It tests the contract on real hardware without risking a resume. Test
images can drop a request on purpose: `kselftest fault pmlate 1 1 <driver>`.

## Thermal policy

The policy is acpid's and runs outside the kernel. The kernel only bounds the level and applies it.
- **Passive cooling.** When a zone is above its passive point (`_PSV`), applications lose 1 to 6 of every 8
  scheduler ticks. The level is in proportion to how far the zone is towards its critical point, or 15 C above
  passive when the zone gives no critical point. It comes off only once the zone is 3 C below passive.
- **What is not throttled.** System servers (drivers, file systems, power, desktop), real-time and high-class
  tasks and the kernel keep running, so a hot machine stays responsive and its I/O keeps going.
- **Critical.** A zone at its critical point (`_CRT`) powers the machine off in order.
- **Fans and active cooling.** `_ACx` and fan power resources need hardware access that acpid does not have,
  so fans are reported, not driven.

`power status` shows the policy line from acpid and the throttle the kernel applies. A kernel GPE notification
currently kicks acpid to refresh its device readings early. This is only a refresh hint: the kernel disables the
unhandled GPE, and acpid does not yet execute the corresponding AML `_Lxx`/`_Exx` event method. Firmware
changes not noticed through this kick are still found by the 30 s poll.

## Batteries, AC adapters, lids, fans and thermal zones (`acpid`)

The firmware describes these devices in AML, which has to be run to get a reading. The kernel has no AML
interpreter and does not get one. `acpid` (`userland/src/bin/acpid.rs`, the `acpidev` crate on rust-osdev's
`aml`) runs the interpreter in ring 3, under uid 907, with console, memory and messages only. The kernel
copies the DSDT and SSDTs into it at boot and reads back text lines (protocol: `abi/acpiipc.rs`). The
interpreter's hardware handler refuses every port, memory and PCI access. A reading whose methods tried one
is marked "needs the embedded controller (not read)" rather than shown with made-up values. A method that
keeps polling hardware ends acpid after 100,000 attempts. An acpid that does not answer within 10 s is
ended. It is restarted up to 3 times, a refresh period apart.

`power status` shows the readings:

```
  acpi     battery BAT0 75% discharging, 9.0 W, 33750/45000 mWh (design 48000), 11.4 V, about 3 h 45 min left
  acpi     ac ADP0 offline
  acpi     lid LID0 open
  acpi     fan FAN0 present
  acpi     thermal TZ00 40.0 C (passive 85.0 C, critical 100.0 C)
  acpi     summary 1 battery, 1 AC adapter, 1 lid, 1 fan, 1 thermal zone, 1 button
```

The battery's model, serial number and OEM strings are never printed. The readings are refreshed every
30 s and right after a wake. acpid compares each reading with the previous one:
- the lid closing asks for sleep;
- a battery becoming critical while not charging asks for sleep;
- a change of power source is logged.

Sleep requests go through `powerd` like any other request. The RTC alarm is set 12 hours ahead, and the
power button wakes the machine sooner.

QEMU's q35 declares none of these devices, so the test images add an SSDT (`scripts/mk-power-ssdt.py`,
passed with `-acpitable`) with one of each and fixed readings. The `acpi` suite checks every reading, and
the main suite's `hwcheck` run requires the power category to pass. The host tests in `acpidev` cover the
embedded-controller case, a method that polls hardware forever, malformed tables and random AML, the
lid/critical-battery actions and mAh batteries.

## Not done

- Driver contracts for EHCI, UHCI, PS/2, the legacy ports and the display drivers: these are still quiesced and
  restarted by the kernel around S3.
- Fans and active cooling, P-states and C-states deeper than C1: these need ACPI methods with hardware access.
- Dark wakes and `CanSleep` queries from the platform are in the crate but are not wired to a platform wake
  source/query path. The power-domain graph is also standalone: devices are not yet modelled as a tree.
- Display sleep (`PreventDisplaySleep` is kept and reported, but nothing turns the screen off).
- Batteries and lids: `acpid` reads them (see below), but only when the firmware's AML answers without
  hardware. On most laptops `_BST` and `_LID` read the embedded controller, which acpid cannot reach yet,
  so those readings show as "needs the embedded controller". Lid and battery changes are polled every 30 s.
  A GPE can trigger an early refresh, but AML GPE event methods are not executed yet.
- Device runtime suspend beyond the kernel's own policy, and hibernate (see [GAPS.md](GAPS.md) section 6).
- Physical hardware testing. Resume is the risky part and emulation says little about it.
