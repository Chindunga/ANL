# Handover to the team

Written 2026-12-29, when development by Claude on the branch `claude` paused. It says where the work stopped, where it was
going and what to be careful with, so that work can go on in the same direction without two people changing the same thing.
What the system is and how it is built is in [ARCHITECTURE-MAP.md](ARCHITECTURE-MAP.md) and
[CONTRIBUTING.md](../CONTRIBUTING.md); this file does not repeat it.

## Where things are

| Branch | What it holds |
|---|---|
| `claude` | All current work. It contains `GPT` (merged at a58b099) and the backports that were made on `claude` by hand. Start here. |
| `GPT` | Finished: everything in it is in `claude`. Do not develop on it any more, or it has to be merged again. |
| `main` | Older. Its commits are all merged into `claude`, so it can be moved to `claude` without conflicts. That is done only when the owner of the project says so. |

Four old branches are neither merged nor in use: `security/dma-fortification-2026-12-20`, and those with `-clean`, `-review` and
`-final`. What they were for (keeping devices from writing to memory) was done on `claude` later in another way, see
[DMA-POSTURE.md](DMA-POSTURE.md). Look into them before they are deleted. The other branches hold nothing that `claude` lacks.

The history was merged, never rewritten: please merge too, and do not force-push `claude`.

## Where it stopped

The last piece of work was item P5 of [GPT-DEVELOPMENT-ROADMAP.md](GPT-DEVELOPMENT-ROADMAP.md), "review sign-in paths and
session handover": nothing of one person may reach the next one at the same computer. That review is finished:

- Sign Out (`leave`, and in the Go menu), and a fifth session that ends the oldest one after a warning.
- A Terminal in the background can no longer turn the session at the screen into its own person's (`front` in
  `kernel/src/calls.rs`). **This was a security fault in every version with fast user switching, `main` included**, if `main`
  is released before `claude` is merged into it.
- `become` puts the program windows of the person before aside (`gfx/src/desktop/aside.rs`).
- Copies in Files are followed for each person on their own (`aush/src/filework.rs`).

How it works is in [KERNEL.md](KERNEL.md), "Sessions at the screen". The QEMU suite is `sessions`.

### What was tested, and what was not

| What | State |
|---|---|
| Host tests (debug, as CI runs them) of `aush`, `gfx`, `archive-logic`; Clippy for the kernel, `desktopd`, `aush`; `doc-check`, `lock-check` | pass |
| QEMU `sessions` | the security fix and Sign Out pass; the last step (`become` there and back) was corrected after that run and has to be run again |
| QEMU, all other suites | passed on earlier commits of 2026-12-29, not yet on this one. Run first: `backup uaccess process services volume apps task-manager accessibility display`, then `main` |
| CI | ae5f792: host tests, installer and fuzzing pass; the QEMU overflow job `backup` failed because it had no data disk, which is corrected here |

## Where it was going

In this order. Each line is a piece that can be taken by one person.

1. **CI for what CI does not run.** `display`, `accessibility`, `sessions` and the full `main` suite run only by hand. An image
   with `OVERFLOW_CHECKS=1 TEST_SERIAL=1` should pass `backup screens accessibility display sessions` first; then add the last
   three to the matrix in `.github/workflows/qemu-smoke.yml` (`backup` and `screens` are in it already).
2. **Rest of P4 (desktop):** text and glyphs drawn through AGX, springs for the menus and the control centre, a set of
   screenshots at several sizes, light, dark and high contrast. Files: `gfx/src/desktop/{motion,fade,shelfslide}.rs`,
   `gfx/src/agx/`.
3. **Rest of P5:** the design for files on foreign disks that are reached by two names, or replaced while open, before they are
   written back from mapped memory; hostile drivers and running out of memory in more places; drawing less when idle.
4. **P1, P2, P3 and P6** (vertex input, shaders, a real GPU, a C interface). P1 waits for a pipeline that reads vertices. None of
   P2 or P3 is begun.
5. Open items of [GAPS.md](GAPS.md) and [ROADMAP.md](ROADMAP.md). Those left in ROADMAP.md mostly need real hardware.

Small things that are known and not done:

- `dup` refuses to copy a file *out of* `/System`, because it counts its source among the paths it changes
  (`apppkg::mutated_paths`, used in `aush/src/lib.rs`, `dispatch`).
- One display scale for all screens, and all of them follow the first one's pace, though EDID tells both for each.
- The sign-in field says "password" and its messages say "PIN".
- A session in the background whose shell has died keeps the memory of its desktop until that person signs in again.
- A window's title light is lost in the Player once pictures are drawn past the composition.
- A small register window that shares its page with another device's is refused, with a warning in the log.
- `release` images: the suite `accounts` is the only one that boots one, and it has not run since the merge of `GPT`.
- Fuzzing after the merge was short. `fs_image`, `updates`, `usbbus`, `stack`, `text`, `hevc` and `acpi` (which reads EDID now)
  deserve long runs.

## Not tried on real hardware

Everything here was tested in QEMU and with host tests only. No real monitor (EDID, modes), printer (network or USB), sound
card, Wi-Fi adapter, battery or TPM has been tried with it. The first starts on a real computer should follow
[HARDWARE-BRINGUP.md](HARDWARE-BRINGUP.md). If a screen stays dark after the change to its own mode, `mode=firmware` in
`aurora/display.conf` on the boot partition keeps the firmware's (`display mode firmware` writes it).

The German, French, Arabic and Hebrew texts have not been read by native speakers.

## Places where two people would clash

These files are touched by nearly every change. Agree who has them, and keep changes there short:

- `gfx/src/desktop.rs` and `gfx/src/desktop/*`: put new behaviour into a file of its own beside the others.
- `kernel/src/calls.rs`, `kernel/src/console.rs`, `kernel/src/evloop.rs`.
- `aush/src/lib.rs`, and `aush/src/calls.rs` (its tables are sorted, and a test checks that).
- `scripts/qemu-test.py` and `scripts/qemu-test-isolated.py`: several suites are in both, and a change goes into both.
- `intl/src/words.rs`, `system.rs`, `menus.rs`: a row holds all five languages.
- Numbers of interfaces: whoever changes a protocol in `abi/*ipc.rs` raises its `VERSION`, and `docs/IPC.md` and
  `docs/INTERFACES.md` with it. Two people who both take the next number will not see a conflict from git. As they stand: ABI
  1.45, SDK 1.23, `deskipc` 30, `printipc` 7, `mediaipc` 5, `poweripc` 3, `pdfipc` 1. `sign_out` (method 78) was added to
  `deskipc` 30 without a new number, so the next change should make it 31.

## What to keep to

- Before a push: `cargo test --locked` (debug, since it checks for overflows), `python3 scripts/doc-check.py`,
  `python3 scripts/lock-check.py`, and the QEMU suites of the area. `doc-check.py --since <commit>` wants a test, or a line
  `No-Test: <why>`, with every commit that says "fix".
- Locks: no lock is taken inside a leaf lock, and none while `SCHED` is wanted. `lock-check.py` knows the exceptions. Code that
  runs when the kernel stops only uses `try_lock` and does not allocate ([KERNEL-INVARIANTS.md](KERNEL-INVARIANTS.md)).
- Whoever a call is made for is `req.uid`. `con.s.me` is the person at the screen, and only `front` may change it.
- Logs hold no PINs, keys, file names of pictures and documents, clipboard, or titles of a person's windows: only counts.
- One QEMU suite at a time on one computer, and no image build or heavy tests beside it: both make suites fail for no reason
  ([FLAKY-TESTS.md](FLAKY-TESTS.md)).
- `python3 scripts/qemu-test.py --help` and `bash scripts/fuzz.sh --help` have no help: they start a run.
- The system image must stay under 32 MiB (`build-media.sh` stops at 30): the boot selector and updates take no more.
- `target/keys/signing.key` is made by the first build on each computer and is not in git. Programs and updates signed on one
  computer are not accepted by an image built on another, unless they share the key by a safe way.
