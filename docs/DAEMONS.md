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
the kernel reads and writes (`pwrport.rs` for powerd, `drivers/stack.rs` for netd, `acpisvc.rs` for acpid, `printport.rs` for printd). updaterd's (`updateport.rs`) also has a place for the file it hands over.
timed and speechd have a port of messages and lines instead (`timeport.rs`, `speechport.rs`): a time is all the one says, and
text all the other is given. soundd asks for the state of its port by a system call (`soundport.rs`). A fresh number of the
settings goes with every request to timed and comes back with every time or report, so that an answer to settings that no
longer hold (another server, or none) sets no clock. A time set by hand is asked for once, for exactly that moment, and holds
for 30 seconds; it needs the network time to be off. timed refuses answers in which the server's own times contradict each
other, and those that may be more than 1.5 s off. The time from the network is **not authenticated**: neither the number in
the request nor two answers of one server that agree protect against somebody on the way or a malicious server. Large steps
of the clock are in the audit log.
They run under their own account and sandbox, which only the kernel can give. Under initd they start like
this:

1. initd starts the unit (`exec = "powerd"`), as for any service.
2. The kernel sees that the program is a port daemon (`proc::INIT_PORTS`). It creates the process held, under
   the daemon's own account (powerd: `power`, uid 905), with its sandbox (console, memory, messages) and
   memory limit, and makes initd its parent. Nothing else may start it: `run powerd`, a spawn by any other
   process, a start by path and an `exec` into it are all refused (`[deny] run powerd: only initd starts it`).
3. On its next pass the kernel's main loop hands it the start message and its control block, and logs
   `power: powerd (pid N, uid 905, ...) started by initd`. A daemon whose resource is not there yet waits for
   it: netd waits for its start message until a network adapter is ready, and acpid is told when the firmware
   has no AML tables and ends cleanly (its unit restarts it only on a failure).
   What a port daemon writes waits for its port (`proc::mark_port`); what any daemon writes is for the log and
   never appears in a Terminal, an administrator's neither.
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
| A person's own services | agentd, one per person | **initd**, for each person signed in | who is signed in; it starts agentd under the person's account when initd asks | **One authority under initd** (per user, as macOS launchd's per-user domain) |
| Power: sleep, wake, policy, device runtime power | powerd | **initd** (unit `powerd`) | ACPI S3 and the RTC alarm, the providers that carry out powerd's requests, the fallback policy while powerd is absent | **One authority under initd** |
| Notifications between services | notifyd | initd | — | One authority |
| System settings: host name, locale, time zone | configd | initd | a copy of what configd last applied (`config`), the defaults until it is up | **One authority under initd** |
| System log and the services log file | logd | initd | the kernel log (serial and boot log, the record of last resort); the lines logd has not taken yet | **One authority under initd** (app logs stay with each person: see below) |
| Networking: stack, DHCP, DNS, HTTP server, WireGuard | netd | **initd** (unit `netd`) | the adapter and the frame relay; the HTTP server's port and the static address, handed to each new netd | **One authority under initd** |
| Firewall policy and rules | the kernel (`drivers/stack.rs`, `netproto::filter`) | — | everything | One authority, in ring 0 by choice (see below) |
| Battery, AC, lid and thermal readings (AML) | acpid | **initd** (unit `acpid`, restarted on failure) | the tables it hands over; ends an acpid whose AML hangs | **One authority under initd** |
| Sound: what the card plays | soundd | **initd** (unit `soundd`, restarted always) | who has a stream and how many; starting and stopping the card, its volume and its power (`usnd.rs`, `runtime_pm.rs`), as soundd asks or a person sets it | **One authority under initd** (2026-12-26): it mixes all that plays; the ring is memory it shares with the driver, so the kernel moves no sound |
| Speech (the screen reader's voice) | speechd | **initd** (unit `speechd`, restarted always) | the text to say (the reader's announcements) | **One authority under initd** (2026-12-23); it plays through soundd |
| Printing to printers on the network and on USB | printd | **initd** (unit `printd`, restarted always) | the printer list and the certificates trusted for `ipps://` printers (`/etc/aura/printers`), the reading of files to print with the asker's rights, the parallel port (LPT1); which printers are on USB, and making the channel between printd and the driver of one's controller; `printd` has no file system | **One authority under initd** (2026-12-24): the queue, the talk with printers (IPP), finding them (multicast DNS, which no other program may ask), TLS to `ipps://` printers, what printers on USB are sent, retries and job results; its account (print, uid 909) makes network calls only |
| The time of day | timed | **initd** (unit `timed`, restarted always) | the clock and the machine's clock chip, set by what timed says between 2026 and 2099; which server may be asked (configd's `network-time` and `time-server`), and only while the network is up | **One authority under initd** (2026-12-25): asks the server (NTP) and takes the time an administrator sets; its account (time, uid 910) makes network calls only |
| New versions of programs and of the system from a server | updaterd | **initd** (unit `updaterd`, restarted always) | which server may be asked (configd's `update-server`, none at first), and only while the network is up; what is installed here; the files that came (`/Library/Updates`, a system in the boot slot that is not in use), after its own check of their signatures; the installing, when a person says so or an administrator allowed it (configd's `auto-update`) | **One authority under initd** (2026-12-25): when the server is asked, whether its list is to be believed, what is fetched; its account (update, uid 911) makes network calls and has no files |
| Desktop and window management | desktopd, one per signed-in session | the kernel (at most 3 restarts, then its own desktop) | the screen, input, presentation | A worker bound to a session (fast user switching parks one per person, and the first frame is drawn before initd starts); the kernel's fallback desktop duplicates the domain |
| Foreign volumes | fsd, one per mounted volume | the kernel's mount code (at most 3 restarts each) | the mount table, the block devices | A worker bound to a volume, not a daemon |
| Media decoding | mediad, one per clip | the kernel's player | the sound card, the clock | A worker bound to a clip |
| Driver restarts; matching of hot-plugged devices | devd | initd (unit `devd`) | the drivers built into its image (storage: the disk the system lives on), their own budget; matching at boot, BARs, DMA, interrupts (brokers); a check of devd's match against the driver's signed identity; its own budget and match when devd is absent or silent for 10 s | **One authority under initd** for drivers started after boot; the drivers themselves are workers bound to devices |

### Shared and duplicated domains found

- **Configuration** (resolved in stage 5). configd's store started with `hostname`, `locale` and `timezone`,
  but nothing read them: the locale was the session's, the time zone a kernel constant (UTC+2), the host name
  written into the prompt. The power settings (`/etc/aura/pmset`, powerd's), the static address
  (`/System/Library/network.conf`) and the firewall rules (`/System/Library/firewall.conf`) are each kept by
  the one party that uses them, so they are not shadowed; they stay where they are.
- **Logging** (resolved in stage 5 for the system's logs). There were four stores: the kernel log, the
  services log (written by the kernel for initd), logd's 128 lines in memory, and app logs in
  `~/Library/Logs`. logd now owns the services log as well as its memory log; the kernel log stays as the
  record of last resort (it is what a crash or a failed boot leaves). App logs are each person's own files,
  written for that person's programs, as macOS keeps `~/Library/Logs`; they are not the system's log.
- **Firewall.** The rules and the connection tracking run in the kernel, in front of netd's stack. Kept there
  on purpose: the filter judges every frame before netd parses it, so a hostile frame the rules drop never
  reaches the parser that a compromise would start from (as pf sits in the kernel under macOS's network
  daemons). It has one owner and no copy; netd never holds a second set of rules.
- **Desktop.** When desktopd fails three times the kernel draws the desktop itself: two implementations of
  one domain.
- **Device supervision** (resolved in stage 5 for drivers started after boot). The kernel's driver supervisor
  restarted every driver with its own budget, apart from initd's policies. devd now decides.

## Stages

1. **powerd under initd** (done): the port-daemon path above, the `powerd` unit, `run powerd` refused, the
   kernel's own restarts removed where initd runs. Tested in the main suite (boot 4: started by initd,
   refused to the admin, ended and started again by initd, the new one holds the port) and the services
   suite (the restarted initd takes over the running powerd).
2. **netd under initd** (done): netd starts from its unit and waits for an adapter; a static address read at
   boot is applied when it arrives. After a wake the running netd stays (only initd starts one): the adapter
   is reset under it and DHCP starts afresh (`net dhcp` now restarts DHCP too, where before it kept the old
   socket). The kernel's five restarts go. Tested in the firewall suite (netd ended, started again by initd,
   the HTTP server back; `run netd` refused; the static address applied at the next boot), the main suite
   (DHCP after S3) and the services suite (taken over after `services reload`).
3. **acpid under initd** (done): restarted on failure (a crash, or the kernel ending a hung AML); with no AML
   tables the kernel tells it so and it ends cleanly. Tested in the acpi suite and the services suite.
4. **desktopd**: not a system daemon but one per session, so it stays with the session code. What remains is
   the kernel's fallback desktop, a second implementation of the domain, to be kept only for images without
   initd.
5. **Domains with one authority**:
   - *Settings from configd* (done). configd checks `hostname` (letters, digits, dashes), `locale` (one the
     system has), `keyboard` (one to four layouts, such as `he,us`) and `timezone` (`UTC`, `UTC+H`, `UTC-H:MM`, from -12:00 to +14:00, or a name such as
     `Europe/Berlin`), `discoverable` and `network-time` (`on` or `off`), `time-server` (a name or address, with a
     port if it is not 123), `update-server` (the web address of a list of updates, or `none`), `auto-update` (what of it installs itself: `off`, `programs`, `all`), `file-check` (how often all files
     of the system disk are read through: `off`, `weekly`, `monthly`) and `program-memory` (what the programs of all
     people may have together: `auto`, or so many MiB, 48 at least), and after it starts and
     after every change it writes `configd: apply <key> <value>`. The kernel takes that line from initd's
     configd only and applies it: the clock's time zone (also powerd's schedule, the services log and the bar
     clock), the locale, the host name in the prompt, with `discoverable on` the name that netd gives the
     network, with `network-time on` the server that timed asks, and the one that updaterd asks. A value that configd refuses is said to who typed it. The shell's `config` shows the settings; `config set
     <key> <value>` (admin), Settings > Region and `locale` hand the change to configd (messages from pid 0, `set` only), so
     configd stores, stashes, announces (`config.<key>`) and logs it like any other change. A restarted
     configd applies its stashed values again. Since 2026-12-25 it also keeps what is not at its default in
     `/etc/aura/settings`, the one file it may use, so settings outlast the machine's restarts. Programs find
     the time zone in the clock page (ABI 1.32), and initd's and agentd's calendar jobs go by it. Tested in the
     services suite: daemonc's host name reaches the prompt, a time zone is applied and a bad one refused,
     `locale` reaches configd, the three changes survive a restart of configd, and the time zone a restart of
     the machine.
   - *logd owns the services log* (done). The kernel hands logd the service lines with their local time;
     logd appends them in bursts and moves a full file to `services.log.1`. The file service lets initd's
     logd open those two files and nothing else (the service account has no person behind it, as for initd's
     unit folder), and logd limits itself to them with `unveil`. Lines wait in the kernel while logd starts or
     restarts; at power off, after initd stopped logd, the kernel writes the last ones. Tested in the
     services suite (the file holds lines from before logd started and from the reload, logd is
     path-limited, no failed write).
   - *Firewall*: stays in ring 0 as the gate in front of netd (above); it already has one owner.
   - *devd decides driver restarts* (done). When a driver started after boot ends (sound, USB, network,
     display, input, the test devices), the kernel tells devd (`ended <slot> <driver> <restarts>`) and leaves
     the device stopped until devd answers with `devd: restart <slot> <n>` or `devd: give-up <slot> <n>`, a
     line it takes from initd's devd only. devd backs off (250 ms, doubling), allows 3 restarts, and starts the
     count again after a driver ran 60 s. Drivers for the boot disk start before the file system and initd, so
     the storage drivers built into the kernel image keep the kernel's budget (3 restarts, at once); so does
     any driver when devd is not running or does not answer within 10 s, so no device waits for ever.
     Tested in the hostile-driver suite (devd's three backed-off restarts and its give-up for a driver that
     keeps crashing) and the services suite.
   - *devd matches hot-plugged devices* (done). When a device arrives in a PCI Express hot-plug slot after boot,
     the kernel sends devd `arrived <slot> <vendor>:<device> <class><subclass><prog-if>` and waits for
     `devd: bind <slot> <driver>` or `devd: none <slot>`. Before it binds, the kernel checks the driver devd
     named against that driver's signed identity: devd chooses, but cannot hand a device to a driver that does
     not fit it (logged `[deny] hotplug: ...`). Without devd, or after 10 s of silence, the kernel uses its own
     match. Matching at boot stays in the kernel with the broker (BARs, DMA, interrupts): it runs before devd
     exists and serves the disk devd itself is read from. Tested in the hot-swap suite (six rounds, each drive
     bound on devd's answer).
   - *devd matches USB devices* (done). While devd runs, the USB controller drivers (xhci, ehci, uhci) ask
     before they set a device up: its port path, vendor and product, and interface class go into the USB
     mailbox (`sysabi::usb::O_ASK_*`), the kernel sends devd `usb <key> <vendor>:<product> <class>`, and devd
     answers `bind <key> hid-keyboard | hid-mouse | usb-storage | usb-printer` or `none`. The kernel checks
     the name against the class (a keyboard driver only for a boot keyboard, storage only for SCSI bulk-only)
     and writes the role back. Devices found at boot, and again after wake from sleep, are matched by the
     driver itself. USB storage mounts on arrival; `eject` syncs and detaches a volume before it is pulled.
     usb-printer sets up the printer's bulk pipes, for `printd` (see [DRIVERS.md](DRIVERS.md); QEMU gets a USB printer
     from a patch, for the `usb-print` suite). Tested in the main suite (boot 8: a stick, a keyboard and a mouse plugged in).
   - *devd matches disks in drive bays* (done). When a SATA port or a SAS target gains a disk after boot,
     the kernel sends devd `disk <name> <bus> <MiB> <model>`, and devd answers `bind <name> sata-disk` or
     `sas-disk` (or `none`). The kernel checks the name against the controller and mounts the disk. See
     DRIVERS.md, "Drive bays". Tested on SAS in the `sasbay` suite; SATA hot plug is untested, because QEMU
     cannot hot-plug AHCI disks.
   - *devd matches controller cards in PCIe slots* (done). devd's hot-plug table also names `ahci` for an
     AHCI card (01:06:01) and `megasas` for an LSI MegaRAID card (01:04, vendor 1000, devices 0060, 0078,
     0079). The card's disks then become a drive bay, matched as above. Tested in the `sasbay` suite.
   - *devd chooses what a newly connected monitor shows* (done). When the display driver sees a monitor
     plugged into one of its outputs (HDMI/DisplayPort hot-plug detect), the kernel sends devd
     `display display<N> <W>x<H>`. devd's display table answers `bind display<N> extend` for a monitor of at
     least 320x200, else `none` (left dark). The kernel accepts only roles it knows (`extend`, `mirror`);
     it mirrors where it cannot extend (an output already extends the desktop). The user's choice for an
     output (`display <n> extend|mirror|dark`, sent as `displayset display<N> <role>`) is kept by devd and
     comes before the table for monitors connected to that output later, except that a monitor too small
     is still left dark. The roles are `extend` (right of the primary output), `extend-left`, `extend-above`,
     `extend-below`, `mirror` and `dark`, and `<extend role>-<n>` (`extend-right-1`, `extend-above-2`)
     beside extended output n (`display 2 right of 1`), either with `-p<pixels>` or `-m<pixels>` when moved along
     the edge (`display 2 right by 200`). Up to three outputs extend the desktop. devd keeps the choices in `/etc/aura/displays`: the kernel's file service lets devd (and only
     it) open that file, and devd path-limits itself to it, as logd does with the services log. Monitors
     found at start-up are offered to devd too. See
     DRIVERS.md, virtio-gpu. Tested in the `monitors` suite.
   - *devd names the role of server parts put in* (done). When the BMC reports a power supply put into its
     bay or a fan put into its slot, the kernel sends devd `part <name> psu|fan <state>`. devd's parts table
     answers `bind <name> psu` or `fan`, and the kernel counts the part toward power redundancy or cooling.
     See DRIVERS.md, IPMI. Tested in the `bmc` suite. SFP/SFP+ transceivers have no driver (DRIVERS.md).
