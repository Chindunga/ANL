# Application capability model

This document says what an installed app may do, which part of the system decides, and what happens when a
permission is inherited or taken away. It covers app packages (`.aap`, see [APP-PACKAGES.md](APP-PACKAGES.md)).
Built-in programs and system services are not apps: they run with fixed rights and are described in
[ARCHITECTURE.md](ARCHITECTURE.md).

## Terms

- **Declared**: the permissions in the app's signed manifest (`permissions=`). Nothing outside this set is ever
  granted, by a person or by the administrator.
- **Granted**: what the signed-in user allowed (Always allow, `permit`, the Settings switches), stored in
  `/etc/aura/grants/<uid>`, plus what the administrator allows for everyone in `/etc/aura/policy`.
- **Blocked**: what the administrator blocked for everyone. Blocking wins over any grant.
- **Effective**: declared ∩ (granted ∪ allowed for everyone ∪ allowed this time) minus blocked
  (`apppkg::effective` in `apppkg/src/lib.rs`).
- **Sandbox**: the `sandbox=` profile, which adds a system-call filter (`restrict` groups, `abi/syscall.rs`) and
  path limits (a locked veil) before the app's first instruction.

## Capability classes

Each class has one boundary that decides. A call is refused at the first boundary that says no; a refusal
before the permission check is never offered as a prompt.

| Class | What it covers | Permission or grant | Where it is enforced |
|---|---|---|---|
| Files | Reading, creating, changing and sharing files outside the app's own data folders | `files.read`, `files.write`, `files.share`; `search` for the index | The file service in the kernel's call layer: path limits first, then `apppkg::check` (`kernel/src/calls.rs`, `serve`). `mmap` of a file and `spawn` of a path go through the same checks. The app's own `~/Library/Application Support/<app>` and `~/Library/Preferences/<app>` are always open to it; other apps' folders, `~/Library` and system folders never are |
| Network | Opening connections and listening | `network` | `CALL_NET_OPEN` checks the permission and the `ALLOW_NET` filter group; sending, receiving and closing are allowed only on a connection the same process opened (`kernel/src/calls.rs`) |
| Devices | Driving hardware: PCI configuration, registers, ports, interrupts, DMA | None: an app can never hold one | Driver calls need a device grant the kernel gives only to its built-in drivers (`kernel/src/udrv.rs`); the app sandbox also removes the `ALLOW_DRIVER` group. The `hostile-driver` suite checks the grant boundary |
| Input | Keys and clicks | None needed for its own windows | Input reaches a program only as messages from pid 0 for its own focused surface (`kernel/src/surface.rs`). No call reads another program's input or the keyboard directly |
| Display | Drawing | None for its own windows; `desktop` to open, close or list other windows and to change the appearance | Its own surfaces through `CALL_SURFACE`, checked by the kernel (sizes, format, the submitting process); `open`, `shut`, `wins` and `theme` through the permission check |
| System information | Hardware, memory, logs, devices, drivers, installed programs | `system.info` | The permission check on the shell calls listed in APP-PACKAGES.md |
| Processes | Starting and ending programs through the shell (`run`, `tasks`, `end`) | `processes` | The permission check. Starting a child with `spawn` needs no permission, because the child runs as the app (see Inheritance) |
| Privileged | Accounts, PINs, power, restart, volumes, package installation, permissions, policy, admin rights, `diag` | Never available to apps, even if declared | `apppkg::need` returns `Never` for these calls; an app's request for admin rights is refused before a prompt (`kernel/src/console.rs`). The app sandbox also removes service reports and signals to other processes |

## Inheritance

A process an app starts runs on the app's behalf (`kernel/src/proc.rs`, the spawn path and `set_declared`):

- It carries the app's identity: grants, policy, data folders and prompts are looked up under the app's name,
  not the child program's. A prompt caused by a child names both ("asked by escapekid, which it started").
- Its declared set is the app's. If the child is itself an app package, its declared set is the intersection
  of both, so starting another app never adds a permission.
- It keeps the app's system-call filter and path limits; both can only shrink.
- An app that replaces itself with `exec` stays the same app with the same declared set and limits.
- "Allow this time" is not inherited: it belongs to the process that was asked. A child asks again.

The `apps` suite checks the escape routes (`sandboxapp` and `escapekid`): a child and an `exec` keep the path
limits, the filter and the app's exact declared set.

## Revocation

Effective permissions are worked out again on every call, so a change applies from the next call:

| Change | Takes effect | Notes |
|---|---|---|
| The user switches a permission off in Settings, Permissions | Next call of every process of that app | Also ends "Allow this time" grants the app's processes hold for that permission |
| `revoke <app> <permission>` in the shell | Next call | Changes the stored choice. An "Allow this time" grant still lasts until that process exits; switch the permission off in Settings, or end the program, to end it at once |
| The administrator blocks a permission (`policy ... block`) | Next call, for every user | Wins over stored grants and over "Allow this time" |
| An app update declares fewer permissions | The next start of the app | Running processes keep the declared set they started with |
| The app or its developer certificate is revoked by a signed revocation list | The next start: it is refused | Running processes are not ended |
| Nobody answers a prompt | After 120 s | The held call is refused. A prompt for a user who is not at the screen waits for them (fast user switching) and times out the same way |

A request can wait across the change: a lock request (`flock`) waits until the holder lets go. Its permission is
checked again when its turn comes, and it is refused (`Acces`) if the app may no longer read the file. Otherwise the
app would get a lock that also keeps the user from changing the file. The `app-permissions` suite does this with
`appdemo`.

What revocation does not take back:

- Locks the app already holds, until it unlocks or ends.
- Files the app opened before the change stay open until it closes them. File numbers are checked against the
  process on every read and write, but not against the permission.
- Network connections it opened stay open until closed.
- Data it already read, or copied into its own folders.

This matches what other desktop systems do with open file descriptors. To take everything back at once, end
the app's processes.

## Prompts

When a call needs a permission the app declared but nobody has allowed, the call is held and the desktop asks
the person signed in (APP-PACKAGES.md, Graphical prompts). The dialog names:

- the app (the app's name, also when a child program asked);
- what the permission allows, in words ("read your files");
- what exactly was asked: the first file the call names, as an absolute path, or the shell call (hidden characters
  show as `?`, and of a path over 72 characters the start and the end are shown);
- the program that asked, when it is not the app itself.

The serial log records the same text (`prompt: <app> asks to ... (pid N; <detail>)`).

## Not covered

- An app installed with `sandbox=none` keeps every system-call group (including signals to its user's other
  processes); only the permission checks apply to it. Use `sandbox=app` for apps from outside the build.
- An app whose manifest has no `hosts` list may connect to any host with `network`. The list limits names, not the
  addresses their DNS gives, and the person cannot narrow it.
- No per-file grants other than a file dropped on the app's window (read once).
- Not verified on physical hardware.
