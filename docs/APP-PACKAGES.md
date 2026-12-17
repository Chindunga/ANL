# App bundles, package manager and permissions

Status: development preview. Verified in QEMU emulation only. This is call
gating for console apps, not a sandbox.

## Folder layout

Every app is one self-contained folder, `<Name>.app`, as on macOS:

```
Name.app/Contents/manifest     signed manifest text
Name.app/Contents/package      the signed .aap (program included)
Name.app/Contents/receipt      who installed it, when, from where
Name.app/Contents/Resources/   bundle resources
```

| Location | What lives there | Who can change it |
|---|---|---|
| `/System/Applications` | Built-in apps: Files, Terminal, Find, Settings, Notes, Task Manager, Player, Software | Nobody while the system runs (System Integrity) |
| `/System/Library/Packages` | Signed catalog shipped with the system (sample app and tool) | Nobody (sealed) |
| `/Applications` | Apps installed for everyone | Admin |
| `~/Applications` | Apps installed for one user | That user |
| `~/Library/Application Support/<app>` and `~/Library/Preferences/<app>` | An app's data and settings | The user; only that app's bundle may reach its own folders |
| `/opt/aura` | Command-line tools and their dependencies | Admin |
| `/Library/Packages` | Extra catalogs added by the admin | Admin |

AuroraOS uses `/opt/aura` where macOS package managers use `/opt/homebrew` or
`/usr/local`. Uninstalling removes the bundle and its grants but keeps the
app's data in `~/Library`.

Find and Files treat `*.app` folders as apps and launch them; they do not
show bundle internals.

## System Integrity

Any shell call that would change something under `/System` is refused for
everybody, including the admin: "sealed by System Integrity". This is enforced
at the call layer of the running system. It does not protect against someone
writing the disk image offline or against physical access.

## Package format

A package is `AAP1`, a 16-bit little-endian manifest length, the manifest and a
static ELF program, signed as one program (Ed25519, `AURASIG1` trailer). The
requested permissions, version and program cannot be changed independently.

```
name=appdemo
version=1.0.0
abi=1
title=App Demo
summary=Sample app that reads and writes files
kind=app            (app or tool; default app)
requires=other,names
permissions=files.read,files.write
sandbox=app         (none, app, compute, filter or server; default none)
```

`name` is 1 to 15 characters of `a-z`, `0-9` and `-`. `abi` must be `1`. The
manifest is at most 1 KiB, with no duplicate or unknown keys.
`aurora-sign <key-dir> <out-dir> app:<manifest>:<elf>` builds a package.

### Sandbox

`sandbox` puts kernel limits on the program before its first instruction. The kernel starts it held, sets the limits, then lets it run.

| Value | System-call groups | Paths |
|---|---|---|
| `none` | all | not limited (the permission checks still apply) |
| `app` | all but drivers, service reports and signals to other processes | the app's own data folders (read and write); the home folder and `/public` read-only with `files.read`, or read and write with `files.write` or `files.share`; the rest of `~/Library` hidden |
| `compute` | console and memory | none |
| `filter` | console, memory and messages, channels and pipes | none |
| `server` | as `filter`, plus local sockets | none |

The paths are locked, so the program cannot widen them. They are the same path limits a program can set on itself with `unveil` (see [Kernel](KERNEL.md#path-limits)). The sample tool `sandboxapp` is packaged with `sandbox=app`.

## Package manager

Apps are installed from the Software app, from a double-clicked `.aap`, or from
Aura Shell.

| Call | Effect |
|---|---|
| `pkg list`, `pkg search <text>`, `pkg info <name>` | Browse the catalogs and what is installed. |
| `pkg install <name> [--system]` | Installs the package and what it requires, dependencies first. |
| `pkg remove <name>` | Removes it; refuses while another installed package needs it. |
| `pkg update [<name>]` | Updates installed packages (admin only), from a delta when one fits. |
| `pkg rollback <name>` | Returns to the version the last update replaced (admin only). |
| `install <file.aap> [--system]` | Installs one package file. |
| `uninstall <app>` | Same as `pkg remove`. |
| `apps` | Installed bundles, what they ask for, what you allowed. |

Any user installs apps for themselves. `--system` (everyone) and tools need the
admin. An older version is refused. A newer version keeps only the grants it
still declares, and new permissions start denied.

## Third-party developers

Packages signed by the AuroraOS build key are trusted as before. A developer
can also sign their own packages, with a key the build key has certified:

    aurora-dev keygen ~/acme-key                     # the developer: developer.key and developer.pub
    aurora-dev certify target/keys acme developer.pub files.read,network acme.cert Acme Software
                                                     # whoever holds the build key
    aurora-dev sign ~/acme-key acme.cert app.manifest app.elf [out.aap] [--root signing.pub]
                                                     # the developer, for each release

The certificate is a short text signed by the build key: the developer id, a
display name, the developer's public key and the most permissions their
packages may declare. It travels inside each package, after the developer's
signature (`package || certificate || length || "AURADEV1"`). Both the kernel,
at every launch, and the package manager check that

- the certificate is signed by the build key and the package by the key it names;
- the package is named `<id>-...`, so a developer cannot ship a package that
  takes the name of a system package or another developer's. Ids are 2 to 8
  of `a-z` and `0-9`; ids that would pass for the system's own (`aurora`,
  `auroraos`, `system`, `sys`, `kernel`, `root`, `admin`, `builtin`, `core`,
  `initd`) are refused, so `aurora-dev certify` will not sign them and a
  certificate that names one does not open;
- it declares no permission beyond the certificate, and declares a sandbox;
- the developer is not on the revocation list (`developer <id>` entries, made
  with `aurora-revoke ... developer:<id>`); a revoked developer's packages no
  longer install or start.

An installed app is only replaced, updated or rolled back by a package from
the same signer. `pkg info` shows who signed a package, and the kernel log
names the signer of every app it starts.

## Updates

`pkg update` compares each installed package with the catalogs. For a newer
version it first looks for a delta, a `.aad` file in a catalog made with

    aurora-delta <old.aap> <new.aap> [out.aad]

A delta names the app, the from and to versions, the SHA-256 of the package it
applies to and of the package it makes, and a list of copy and insert
operations. It is used only if the installed package's hash matches, the result
has the expected length and hash, and the result passes the same signature and
manifest checks as any package, with the expected name and version. Otherwise
the update falls back to the full package from the catalog, or reports that it
has none. Missing requirements are installed first. A small change to a 200 KB
package gave a 220-byte delta.

The replaced package is kept as `Contents/previous`. `pkg rollback <name>` puts
it back and keeps the newer one as previous, so running it again returns to the
update. Rollback skips the downgrade check but not the signature check.

## Permissions

An app's effective permissions are what its signed manifest declares, what the
administrator allows for everyone, and what the signed-in user has allowed,
minus anything the administrator has blocked.

- Per user: `permit` / `revoke`, or the switches in Settings, Permissions.
- Whole system, admin only: `policy <app> <allow|block|ask> <permission|all>`,
  or the Everyone chip in Settings, Permissions. Blocking wins over a user grant.

| Permission | Shell calls |
|---|---|
| none (always allowed) | `calls`, `say`, `here`, `me`, `up`, `time`, `random` |
| `files.read` | `look`, `go`, `read`, `info`, `tree`, `volumes`, `disk`, `sum` |
| `files.write` | `new`, `nest`, `put`, `add`, `drop`, `move`, `dup`, `sync`, `pack`, `unpack` |
| `files.share` | `share`, `seal` |
| `search` | `seek`, `index` |
| `system.info` | `sys`, `mem`, `log`, `cpu`, `devices`, `drives`, `usb`, `drivers`, `trust`, `progs` |
| `processes` | `run`, `tasks`, `end` |
| `network` | `net`, and opening network connections and listening (`CALL_NET_OPEN`, ABI 1.16, listening 1.17; sending, receiving and closing need nothing more, only the process that opened a connection can use it) |
| `desktop` | `open`, `shut`, `wins`, `theme` |

Never available to apps, even if declared: accounts and PINs, power and
restart, volume management, and the apps and package calls. Apps cannot touch
`/System`, `/bin`, `/boot`, `/dev`, `/etc`, `/usr`, `/var`, another app's
bundle, or another app's `~/Library` folders. Grants are stored per user in
`/etc/aura/grants/<uid>`; system policy in `/etc/aura/policy`.

## Graphical prompts

When an installed app of the signed-in user needs a permission it has declared
but nobody has allowed, the kernel holds the call and the desktop shows a
modal dialog: Don't allow, Allow this time, Always allow. Escape means Don't
allow. Always allow stores a per-user grant. Allow this time lasts until the
process exits. Don't allow is remembered for that process. A prompt that
nobody answers is refused after 120 seconds, and prompts for a user are
dropped on sign-out. Calls an app never declared, and calls blocked by the
admin, are refused without a prompt.

## Settings, Permissions

Settings has About and Permissions tabs. The list shows built-in apps (fixed,
sealed), installed apps and tools, and running processes. Selecting an installed
app shows one switch per declared permission for the current user and, for the
admin, an Ask / Allowed / Blocked chip per permission for everyone. Built-in
apps and processes use fixed rights and are shown read-only.

## Software

The Software app has Browse and Installed lists and a detail sheet that shows
the permissions an app asks for, what it needs, and where it comes from, with
Install, Update, Remove and Open. The admin chooses Only for me or For
everyone. Opening an `.aap` file shows the same sheet.

## What this does not do

- Developers are certified by hand with `aurora-dev certify`: there is no
  enrollment service, store or review, and certificates do not expire (they
  end only through the revocation list). One build key is the only root.
- Gating covers the shell call interface. A package without `sandbox` keeps
  every system-call group; one with it is filtered by group and path, not by
  each call's other arguments. Network access has no sandbox of its own yet.
- System Integrity is enforced by the running system's call layer only.
- Software is not on the shelf; open it from Find or `open Software`.
- Screen reader support is not claimed.
- Updates run when the admin asks; there is no background check or
  download from a server. System updates (the EFI slots) have no in-OS writer.
- Not verified on physical hardware.

## Tests

`cargo test` covers manifest limits, signature binding, tampering, downgrade,
grant and policy storage, bundle scopes, dependency order, System Integrity and
the call policy. `ONLY=app-permissions RUN_BUILD=0 bash scripts/qemu-test.sh`
boots QEMU, installs the sample app and tool through the package manager,
answers the permission dialog by clicking each button, flips a switch in
Settings, Permissions, installs from the Software app, and checks that a second
user is asked for himself.
