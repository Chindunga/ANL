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
| `/System/Applications` | Built-in apps: Files, Terminal, Find, Settings, Notes, Task Manager, Player, Software, [Text Editor](TEXT-EDITOR.md), [Pictures](PICTURES.md) and [PDF Viewer](PDF.md) | Nobody while the system runs (System Integrity). The kernel puts the last three there, signed packages in bundles like any other; they ask for their permissions, and cannot be installed over or removed |
| `/System/Library/Packages` | Signed catalog shipped with the system (sample app and tool) | Nobody (sealed) |
| `/Applications` | Apps installed for everyone | Admin |
| `~/Applications` | Apps installed for one user | That user |
| `~/Library/Application Support/<app>` and `~/Library/Preferences/<app>` | An app's data and settings | The user; only that app's bundle may reach its own folders |
| `/opt/aura` | Command-line tools and their dependencies | Admin |
| `/Library/Packages` | Extra catalogs added by the admin | Admin |
| `/Library/Updates` | What `updaterd` fetched from the update server, a catalog like the others | Nobody (the kernel keeps it) |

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

The manifest schema (version 1) is fixed by `apppkg::parse_manifest`:

| Key | Required | Value |
|---|---|---|
| `name` | yes | 1 to 15 of `a-z`, `0-9`, `-`, not starting with `-`. Developer packages: `<id>-...` |
| `version` | yes | `N.N.N`, each part 0 to 65535. Only a higher version replaces an installed one |
| `abi` | yes | `1` |
| `permissions` | yes | comma list of `files.read`, `files.write`, `files.share`, `network`, `search`, ... (`apppkg::Perms::NAMES`) |
| `kind` | no | `app` (default) or `tool` (tools install for everyone, admin only) |
| `title` | no | 1 to 32 printable characters |
| `summary` | no | 1 to 80 printable characters |
| `requires` | no | up to 8 package names, installed first |
| `hosts` | no | the only hosts the app may connect to (below). Needs the `network` permission; without the key, `network` reaches any host |
| `sandbox` | no | `none` (default), `app`, `compute`, `filter`, `server`. Required for developer packages |
| `opens` | no | endings of the files it opens, such as `zip,jar`: 1 to 16, of `a-z` and `0-9`. Not for tools |
| `icon` | no | the app's icon, a small drawing (below): up to 900 characters |

The program's code, data and first stack may take 2 MiB of memory (`apppkg::size`); a larger one is refused when the package is
built, as the kernel would not start it. What it asks for while it runs does not count.

The manifest is at most 2 KiB of UTF-8, one `key=value` per line, with no duplicate or unknown keys. An older
system refuses a package with a key it does not know, instead of ignoring a limit.
`aurora-sign <key-dir> <out-dir> app:<manifest>:<elf>` builds a package.

### The icon

`icon = #91BEFB #435DA7; box 24 20 52 60 9 #FFFFFF; line 34 38 66 38 5 #435DA7` is a small drawing. It is signed with the app, needs no picture decoder, and is
as sharp at every size as the screen is. It shows in the app's windows, on the shelf, in Find, the window switcher, the Task Manager, Software and the system's
questions about the app. An app without one has the general icon.

First come the two colours of the tile, at its top and its bottom; the desktop gives it its round corners, light and shadow, so that all icons belong together. Then
come up to 24 shapes, each drawn over those before it. Places and sizes are whole hundredths of the tile (0 to 100), from its upper left corner. A colour
is `#RRGGBB`, or `#RRGGBBAA` for one that lets through what is under it.

| Shape | |
|---|---|
| `box x y w h r colour` | a box with round corners of radius `r` |
| `frame x y w h r t colour` | only its edge, `t` thick, inside of it |
| `disc x y r colour` | a disc around a point |
| `ring x y r t colour` | only its edge, `t` thick, inside of it |
| `line x y x y t colour` | a line `t` thick with round ends |
| `poly x y x y x y ... colour` | what lies between 3 to 8 corners |

A package whose icon cannot be read is refused, already when it is built. Systems before this version refuse any package with the key, as they do for each key
that they do not know: an app that is meant for them too leaves it out. Host tests in `apppkg/src/icon.rs` and `gfx/tests/shelf.rs`.

### Kinds of file

`opens = zip` says that the app opens files whose names end in `.zip`. Opening one in Files, or with `open <file>`, starts the app with the
file's path as its first argument (`aurora_sdk::args()`), and so does letting one go on the app's icon on the shelf. An app the person installed for themselves comes before one that is there for everybody, and that before
one that came with the system (PDF Viewer for `.pdf`). What
the system opens itself stays with it: packages, pictures, sound and films, and `.txt`. Being started with a file gives no right to
read it: the app needs `files.read`, and the person is asked as for any other file. Host tests `files_are_opened_by_the_app_that_says_so` and
`a_file_is_opened_by_the_app_for_its_kind`; QEMU suite `apps`.

### Hosts

`hosts = example.com:443, *.example.org, 192.0.2.1, [2001:db8::1]:53, listen` (up to 16 entries):

- A name matches itself only; `*.name` matches every name below it, not the name itself. Upper and lower case are the
  same. At least two labels must follow `*.`.
- An address matches the same address written in the usual way. Other spellings (leading zeros, IPv4 inside IPv6) are
  refused, not guessed at.
- `:port` limits an entry to that port. TCP and UDP are treated alike.
- `listen` lets the app take connections from others.

The kernel checks the host as the app names it, before the permission and before any prompt (`apppkg/src/reach.rs`,
`CALL_NET_OPEN`). The list applies from the first instruction and also to threads, programs the app starts and programs that
replace it; where two apps' lists meet, a host must be on both. The shell's `net` call is refused to such an app. `pkg
inspect` shows the list. It limits names, not where a name leads: whoever controls a listed name's DNS chooses the address.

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
| `pkg check` | Says where updates come from, when the server was asked and is asked next, and asks it now (admin). |
| `pkg rollback <name>` | Returns to the version the last update replaced (admin only). |
| `pkg inspect <file.aap>` | Shows a package file without installing it: name, version, size, SHA-256, signer, certificate (allowed permissions, end date), permissions, sandbox, requirements, and whether this system would take it and why not. |
| `pkg history [n]` | The last `n` (default 20) installs, updates, rollbacks and removals, with who did them and why one failed (`/var/log/packages.log`, newest 400 kept). |
| `install <file.aap> [--system]` | Installs one package file. |
| `uninstall <app>` | Same as `pkg remove`. |
| `apps` | Installed bundles, what they ask for, what you allowed. |

An install is all or nothing. Each package is written beside the old bundle and swapped in by renames, so a
power cut leaves the old version or the new one (`recover_installs` finishes or undoes the swap at the next
start). When a package needs others and one of them fails, the ones this install added are taken out again, so
the system is as it was. The history records each step.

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
  longer install or start;
- the key is not revoked (`developer-key <hex>` entries): a lost or replaced key
  stops counting while the developer keeps their id under a new certificate;
- for a new install or update, the certificate has not ended
  (`aurora-dev certify ... --expires YYYY-MM-DD`). Installed apps keep running
  after the end date, so an expiry never breaks a working machine; a rollback
  to the version that was installed is still allowed.

An installed app is only replaced, updated or rolled back by a package from
the same signer. `pkg info` shows who signed a package, and the kernel log
names the signer of every app it starts.

### Signing keys: rotation and revocation

| Key | Rotation | Revocation |
|---|---|---|
| Developer key | `aurora-dev keygen` a new key, get a new certificate for the same id, sign new releases with it. Installed apps update across the change because the signer check compares the developer id, not the key | `developer-key <hex>` (one key), `developer <id>` (every key of that developer) |
| Developer certificate | Issue a new one before the end date | as above; or let it end |
| Build key (the root) | Not supported in place: a new build key means a new system image, whose kernel and package manager trust the new key, installed through the A/B update path ([Boot recovery](BOOT-RECOVERY.md)) | A compromised build key cannot be revoked by a list it signs; the response is a new image with a new key, and an EFI revocation entry for images signed with the old one |

The revocation list is itself signed by the build key and carries a generation that only goes up, so an older
list is refused.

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
nobody answers is refused after 120 seconds; a prompt for a user who is not
at the screen waits for them and times out the same way. The dialog names
the exact file or call, and the program that asked when an app's child did. Of a long path it shows the start and the
end, and characters that do not show (line breaks, direction marks) appear as `?`, so an app cannot write into the dialog.
Inheritance and revocation are in [CAPABILITIES.md](CAPABILITIES.md). Calls an app never declared, and calls blocked by the
admin, are refused without a prompt.

## Settings, Permissions

Settings has About and Permissions tabs. The list shows built-in apps (fixed,
sealed), installed apps and tools, and running processes. Selecting an installed
app shows one switch per declared permission for the current user and, for the
admin, an Ask / Allowed / Blocked chip per permission for everyone. Built-in
apps and processes use fixed rights and are shown read-only.

## Updates from a server

An administrator names a server's list once:

    config set update-server https://updates.example/aurora/list

`none`, the default, means that nobody is asked and nothing runs. From then on
`updaterd`, a daemon under initd, asks once a day (`apppkg::updates::Pace`: up
to an eighth of a day later, so that many computers do not ask together; after
a failure again in 5 minutes, then twice as late each time, up to 6 hours).
`pkg check` and Check now in Software ask at once.

It fetches the newest version of what is installed here, as a delta if the list
has a fitting one, and a newer revocation list, which is put to work at once.
Nothing is installed without a person, unless an administrator allowed it (below): a
notification says that updates are
ready, and `pkg update` or Software installs them. Programs that are only on the
server are in `pkg list`, `pkg search` and Software with the size to
fetch. Installing one fetches it with what it requires, then installs it
for the person who asked, who gets a notification.

**By itself.** An administrator can choose that what comes from the server installs itself:

    config set auto-update off|programs|all

`off` is the default. The Automatic button beside Check now in Software goes through the same three.
With `programs`, what is installed for everyone and for whoever is signed in is renewed while nobody has
used the machine for two minutes, nothing plays and no job runs. A notification then says what was
updated, and `pkg history` has `by itself` where a person's name would be. It stays within these limits
(`aush::updates::install_unasked`):

- Only what the list in force still names. What the server withdrew is not installed, nor is anything from another catalog.
- A program that runs keeps its version until it does not run.
- A version that somebody rolled back from does not come again; the next one after it does.
- Nothing comes along that is not installed yet. If a new version needs something else, a person has to install it.
- Permissions that a new version asks for in addition are not granted; the program asks, as after any update.

With `all`, a new version of the system is put in place too. It starts at the next restart, whenever people
do that, on trial and with the way back as always. If an administrator chose Keep, that version is not put in place again
unless somebody asks.

**The server** is any web server with a folder of files. `aurora-index` (in
`tools/sign`) writes the list:

    aurora-index <key-dir> <folder> [--days <n>] [--deltas]

The folder holds signed packages, deltas and, as `revoked`, a revocation list. A version of the system itself is
`<name>-<x.y.z>.efi`, the image signed for Secure Boot, with `<name>-<x.y.z>.man` beside it, its manifest from
`aurora-update sign` (at most 32 MiB; `build-media.sh` refuses to make a system of more than 30 MiB, and the programs in it are
packed, see `apppkg/src/packed.rs`). Its key is the one built into the boot selector, neither the build key nor the
list's. See [Boot recovery](BOOT-RECOVERY.md#new-versions-from-a-server).
`--deltas` makes the missing deltas from every older version in the folder to the
newest. The list has a number that counts up, the day it was made and the last day it counts
(14 days, or `--days`): it has to be made anew before that, even if nothing
changed. A computer that is shown an older list than before, or one that is over,
says so and does not take it for "nothing new".

**Trust.** The list is signed, with the build key, or with a key of its own that
the build key certified until a day (`aurora-index certify`), so that the build
key need not be where lists are made. That key can offer packages and
hide them, never make one: each file must have the size and SHA-256 the
list says and pass the same signature check as a package from anywhere else.
`updaterd` has its own account (`update`, uid 911), no file system and no other
rights than the network; the kernel checks the signatures again and keeps only
what the list names. With `https` the server's certificate is checked against
the trust store as well, for its name or its address. Plain `http` works too: what is installed is as
safe, but others on the way see what is fetched, and can hold it back. The server learns the
address of the computer and which files it asks for; the request names the system
(`AuroraOS-updaterd/1`) and nothing of the computer.

A transfer that breaks is taken up where it stopped (`Range`), four times; a file that
is not what the list says is dropped. A server can send the asker on to another
place, five times at most and never from `https` to `http`.

`abi/updateipc.rs` has the protocol between daemon and kernel, `apppkg/src/updates.rs` the
list's format. Tests: `apppkg`, `netproto::http` and `aush` host tests, the
`updates` fuzz target, and the QEMU suite `updates` with a server that cuts
transfers, sends altered files, old, expired, unsigned and forged lists, loops and
wrong certificates (`scripts/updateserver.py`), and with programs that renew themselves; `system-update` does the same with the system.

## Software

The Software app has Browse, Installed and History lists and a detail sheet that shows
the permissions an app asks for, what it needs, and where it comes from, with
Install, Update, Remove and Open. The admin chooses Only for me or For
everyone. Opening an `.aap` file shows the same sheet. History shows the
package history newest first, with a red mark and the reason for a failure,
and with it the system updates the boot selector recorded (trials,
confirmations, fall-backs and recoveries; see [Boot recovery](BOOT-RECOVERY.md)).
Tab moves between the three lists; Up and Down scroll them. The sheet
names the signer: the AuroraOS build key, or the developer it certified.

Typing in Browse or Installed searches: the list keeps the packages whose name,
title or summary contain the text (any case); Escape or a click on the field
clears it. The switch beside the field orders the lists A to Z or with updates
first. The Installed tab carries the number of updates waiting; each such row
shows the versions it goes from and to, and Update all updates them in one go,
each where it is installed, and says which failed (host test
`software_lists_search_sort_and_count_updates`; the preview's `perms` pictures;
QEMU `app-permissions` searches and sorts). With an update server, the line at
the bottom of Installed says when it was asked and what went wrong, and Check now asks it. An administrator has a button
beside it that says what installs itself: Automatic: Off, Programs or All.

A computer that starts with the boot selector has the system itself among what is installed, as AuroraOS
(`PkgRow.base`; `system` in `pkg`). It cannot be opened or removed. When a new version is here, an administrator has
Update, then Restart and Keep <version>. Update all takes it last.

An installed app that keeps the version an update replaced (`Contents/previous`)
shows Roll back to <version> on its sheet. It does what `pkg rollback` does, for
the same people (the admin for apps installed for everyone), and is recorded in
the history as a rollback; a second rollback goes forward again. The rows carry
the kept version (`PkgRow.previous`) and the sheet calls `Provider::pkg_rollback`
(desktop call 45). Choosing Browse or Installed reads the lists again, so what was
installed from the Terminal shows. Tested by the host test `package_updates_use_deltas_and_roll_back`
(the rows show the kept version and the call rolls back), the preview's
`software-rollback` picture, and QEMU `app-permissions`: alice installs appdemo
1.1.0 from a file over the catalog's 1.0.0, rolls back from its sheet, and
`pkg history` shows `alice  rollback  appdemo 1.0.0  ok`.

## What this does not do

- Developers are certified by hand with `aurora-dev certify`: there is no
  enrollment service, store or review. One build key is the only root, and it
  cannot be rotated in place.
- Gating covers the shell call interface. A package without `sandbox` keeps
  every system-call group; one with it is filtered by group and path, not by
  each call's other arguments. Network access is limited only by the `hosts` key.
- System Integrity is enforced by the running system's call layer only.
- Software is not on the shelf until somebody keeps it there; open it from Find or `open Software`.
- Screen reader support is not claimed.
- Updates are fetched on their own and installed when a person says so. There are no deltas of the system itself.
- Not verified on physical hardware.

## Tests

`cargo test` covers manifest limits, signature binding, tampering, downgrade,
grant and policy storage, bundle scopes, dependency order, System Integrity and
the call policy. `ONLY=app-permissions RUN_BUILD=0 bash scripts/qemu-test.sh`
boots QEMU, installs the sample app and tool through the package manager,
answers the permission dialog by clicking each button, flips a switch in
Settings, Permissions, installs from the Software app, and checks that a second
user is asked for himself.
