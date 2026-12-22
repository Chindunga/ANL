# Daemons and the domains they own

The rule: **every daemon runs under initd, and every domain has exactly one authority.** initd (pid 1) is the
core service and process manager: it starts each daemon from a unit, restarts it by that unit's policy,
stops it in order at shutdown, and shows it in `services`. A daemon is the only place where decisions about
its domain are made, the way powerd alone decides when the machine sleeps and what power state each device
is in. The kernel keeps mechanism, not policy: it carries out what the authority decided, and it keeps a
fallback only for when the authority is absent (not installed, or out of restarts).

This page is the audit behind that rule: which domains have one owner under initd today, and which are still
shared, duplicated, or held by the kernel. [ARCHITECTURE-MAP.md](ARCHITECTURE-MAP.md) is the map of the code;
[SERVICES.md](SERVICES.md) describes initd itself.

## Port daemons: how a daemon with a kernel port runs under initd

Some daemons serve a domain the kernel exposes through a port: a control block in the daemon's memory that
the kernel reads and writes (`pwrport.rs` for powerd). They run under their own account and sandbox, which
only the kernel can give. Under initd they start like this:

1. initd starts the unit (`exec = "powerd"`), as for any service.
2. The kernel sees that the program is a port daemon (`proc::INIT_PORTS`). It creates the process held, under
   the daemon's own account (powerd: `power`, uid 905), with its sandbox (console, memory, messages) and
   memory limit, and makes initd its parent. Nothing else may start it: `run powerd`, a spawn by any other
   process, a start by path and an `exec` into it are all refused (`[deny] run powerd: only initd starts it`).
3. On its next pass the kernel's main loop hands it the start message and its control block, and logs
   `power: powerd (pid N, uid 905, ...) started by initd`.
4. When it ends, initd hears it (it is the parent) and applies the unit's restart policy. The kernel no longer
   restarts it on its own.
5. If initd itself ends, the kernel ends initd's uid-901 services and starts initd again. A port daemon keeps
   running through that, and the new initd takes over the running one (`initd took over the running powerd`)
   instead of starting a second copy. There is never more than one.

Images without initd (the native-probe and performance-live diagnostics) keep the old path: the kernel starts
the port daemons itself.

## Domains

| Domain | Authority | Supervised by | The kernel keeps | State |
|---|---|---|---|---|
| Services and processes | initd (pid 1) | the kernel (restarts initd, at most 3 a minute) | spawn, exit notices, limits | One authority |
| A person's own services | agentd, one per person | that person's shell (`aush`) | — | Started by the shell, not by initd (per-user, as macOS launchd's per-user domain) |
| Power: sleep, wake, policy, device runtime power | powerd | **initd** (unit `powerd`) | ACPI S3 and the RTC alarm, the providers that carry out powerd's requests, the fallback policy while powerd is absent | **One authority under initd** |
| Notifications between services | notifyd | initd | — | One authority |
| Configuration store | configd | initd | — | Shared: see below |
| System log | logd | initd | the kernel log (serial and boot log), `/var/log/services.log` | Shared: see below |
| Networking: stack, DHCP, DNS, HTTP server, WireGuard | netd | the kernel (at most 5 restarts) | the adapter and the frame relay | Next stage: under initd |
| Firewall policy and rules | the kernel (`drivers/stack.rs`, `netproto::filter`) | — | everything | Held by the kernel |
| Battery, AC, lid and thermal readings (AML) | acpid | the kernel (at most 3 restarts) | the tables it hands over | Next stages: under initd |
| Desktop and window management | desktopd | the kernel (at most 3 restarts, then its own desktop) | the screen, input, presentation | Next stages: under initd; the kernel's fallback desktop duplicates the domain |
| Foreign volumes | fsd, one per mounted volume | the kernel's mount code (at most 3 restarts each) | the mount table, the block devices | A worker bound to a volume, not a daemon |
| Media decoding | mediad, one per clip | the kernel's player | the sound card, the clock | A worker bound to a clip |
| Devices | one ring-3 driver per device | the kernel's driver supervisor (`udrv`, at most 3 restarts) | BARs, DMA, interrupts (brokers) | Workers bound to devices; a device daemon under initd would own matching and restarts |

### Shared and duplicated domains found

- **Configuration.** configd's store starts with `hostname`, `locale` and `timezone`, but nothing reads the
  system's settings from it. The locale the system uses is the session's (`locale`), the time zone is a
  kernel constant (UTC+2), and the power settings (`/etc/aura/pmset`), the static address
  (`/System/Library/network.conf`) and the firewall rules (`/System/Library/firewall.conf`) are files the
  kernel writes itself. configd's keys are shadow copies until those settings are read from it.
- **Logging.** Four stores: the kernel log (serial and the boot log), `/var/log/services.log` (written by the
  kernel for initd), logd's 128 lines in memory, and app logs in `~/Library/Logs` (written by the shell's
  `applog`). logd should own the system log and the files behind it; the kernel log stays as the record of
  last resort.
- **Firewall.** The rules and the connection tracking run in the kernel, beside netd's stack, so the
  network's policy is split between ring 0 and netd.
- **Desktop.** When desktopd fails three times the kernel draws the desktop itself: two implementations of
  one domain.
- **Device supervision.** The kernel's driver supervisor restarts drivers with its own budget, separate from
  initd's restart policies.

## Stages

1. **powerd under initd** (done): the port-daemon path above, the `powerd` unit, `run powerd` refused, the
   kernel's own restarts removed where initd runs. Tested in the main suite (boot 4: started by initd,
   refused to the admin, ended and started again by initd, the new one holds the port) and the services
   suite (the restarted initd takes over the running powerd).
2. **netd under initd**: netd starts from its unit and waits for the kernel to hand it an adapter; the
   kernel's five restarts go.
3. **acpid under initd**: with no AML tables the kernel tells it so and it exits cleanly.
4. **desktopd under initd**, and the kernel's fallback desktop kept only for images without initd.
5. **Domains with one authority**: settings read from configd (locale, time zone, host name); logd owns the
   log files; firewall policy in netd; a device daemon for driver matching and restarts.
