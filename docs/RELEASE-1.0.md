# AuroraOS 1.0 release checklist

Status: **development preview**. Do not use a passing QEMU run as evidence
of a physical boot or as approval to tag a stable 1.0 release.

| Gate | Status and remaining evidence |
| --- | --- |
| Kernel and storage input validation | Physical block wrappers reject out-of-range requests and short or misaligned buffers. AuraFS validates volume layout and journal destinations before replay. Ethernet rejects erroneous, oversized, or incomplete receive frames. These changes do not constitute an independent audit. |
| Account provisioning | [One-time enrollment and setup-code reset](ENROLLMENT.md) passed host and QEMU regression checks. The public password is retired; previously changed passwords are preserved. Enrolled-account recovery, secure migration of old keys, and physical validation remain open. |
| Boot and updates | Preview A/B selector requires Secure Boot and a provisioned TPM 2.0 NV counter. It verifies signed EFI bytes and prevents rollback below the counter even if UEFI variables are replayed. Verified in QEMU/OVMF with `swtpm`. A trial that runs healthily confirms itself at the next start; otherwise C confirms it. Physical provisioning and boot, production keys and revocation, and an on-device slot writer remain open. See [Boot and recovery](BOOT-RECOVERY.md). |
| Kernel and DMA isolation | Boot validates 4 KiB PE image permissions with supervisor write protection; the second CPU checks its own NX and write protection at entry. The ELF loader enforces user virtual W^X and limits program pages and page tables. Console and service syscalls validate complete user buffers before dispatch. The AP and S3 trampoline pages are explicit exceptions. Supervisor aliases of user code, native DMA containment, and moving Player's decoder out of ring 0 remain open. |
| Power loss and data protection | AuraFS v2/v3 writes and flushes replacement extents before journaling metadata. New v3 volumes have an immutable recovery superblock and optional LZ4/Zstd compression. Offline tools support checked v4 snapshot restore and authenticated encrypted image backups. Physical power-loss durability, live volume encryption, enrolled-admin recovery, and old-key migration remain open. |
| Advanced storage | Opt-in [AuraFS v4](AURAFS.md) supports read-only snapshots and whole-file reflinks with a journaled extent reference-count B+ tree. The preview gate checks v4 on a QEMU root disk and the offline tools on the resulting image. No in-place migration, encrypted reflinks, or physical crash-consistency evidence. Zoned hot/cold placement is not enabled: the driver and the journal require conventional random writes. |
| Desktop accessibility | Shelf, menus, windows and every control in the system's windows work with the keyboard alone, and the screen reader names them ([ACCESSIBILITY.md](ACCESSIBILITY.md)). A screen magnifier (Super+=, Super+-, Super+0) enlarges the screen around the pointer or the keyboard focus. Open: moving and sizing windows by keyboard, speech in languages other than English, braille, and a test with people who depend on them. |
| App compatibility | [Native console ABI 1.0](NATIVE-CONSOLE-ABI.md) adds version discovery without renumbering existing syscalls; the unreleased kernel ABI is 1.9, with per-call versions (`abi_query`), a [generated reference](SYSCALLS.md) and a conformance program (`abiconf`). Third-party developers can sign their own packages under a certificate from the build key ([App packages](APP-PACKAGES.md#third-party-developers)). Retained signed binaries across releases, a graphical app SDK, and foreign app compatibility remain open. |
| App bundles, package manager and permissions | [Apps are `.app` folders](APP-PACKAGES.md) in `/Applications`, `~/Applications`, sealed `/System/Applications` and `/opt/aura`, with data in `~/Library`. A package manager (`pkg`, Software app) resolves dependencies from signed catalogs. Permissions are per app, per user, with admin system policy, managed in Settings, Permissions, and asked for in a graphical dialog. /System is sealed at the call layer for everyone including the admin. Third-party developers sign with keys the build key certifies; syscalls other than `call` are not filtered; no sandbox beyond address spaces; emulation only. |
| Supported 1.0 scope | Defined below as a candidate only. The preview suite is a regression gate, not release approval or evidence for unsupported configurations. |
| Physical hardware and independent verification | Open. Boot independent x86-64 UEFI systems and capture firmware, CPU, storage, USB and display evidence. GPU busy counters need a verified hardware provider. Obtain independent security review. |

## Prism 0.11.0 milestone

Kernel ABI 1.1 adds six calls with errno results, covered by host tests and a QEMU run of the `sysprobe` program. The Appearance page, wallpapers and accents were exercised in QEMU. The strict text-only terminal is covered by host tests only. Emulation only; see [Kernel reference](KERNEL.md).

## App packages and permissions milestone

Host tests cover manifest limits, signature binding, tampering, downgrade
refusal, per-user grants, the call policy, the shell restart window and the
install workflow. A QEMU boot installed the signed sample package as admin,
refused installation by a normal user, and refused to run an uninstalled
package. The app made six calls under four grant states; the kernel allowed or
refused each as expected, kept bob's grants separate from alice's, applied a
revoke at the app's next call, and refused writes to `/etc` even with file-write
permission. This is an emulated, targeted run. It is not a full release-gate
run, a sandbox escape review, or physical hardware evidence.

## Keyboard accessibility and native console ABI milestone

The focused regression passed 123 host workspace tests and three standalone
console ABI tests. In separate QEMU boots, emulated USB HID and PS/2 keyboards
both navigated the shelf, opened Find and Settings, cycled forward through
three windows, switched backward, and maximized, restored, and closed a window.
Guest framebuffer captures confirmed that the shelf outline appeared on
focus and disappeared after Escape. Desktop shortcuts had no effect before
sign-in. On both boots, the signed `hello` program ran in ring 3, reported ABI
1.0, and exited cleanly; signed `ticker` used existing calls without a version
query. This was a targeted test, not a full release-gate run, physical keyboard
validation, or a cross-release binary compatibility test.

## TPM-backed A/B rollback milestone

The [TPM rollback revision](https://github.com/storm-trooper21/auroraos/commit/0297a1f376627b133644fddaf66fd413b699f0be)
passed `AURORA_GATE_DISPOSABLE=1 bash scripts/test-ab.sh` in QEMU with
OVMF Secure Boot and `swtpm`. An unconfirmed trial left the floor at
generation 1 and fell back to the confirmed slot. Manual confirmation
advanced it to generation 2. Replaying generation-1 UEFI variables
recovered the signed generation-2 slot when present and refused boot
when only generation 1 remained. The test also refused a missing or
unprovisioned TPM and rejected a modified payload.

This is a software-TPM result, not physical TPM or firmware validation.
Deployment needs a provisioned counter, rising signed generations,
and a Secure Boot policy that blocks older selectors and direct boot
bypasses. TPM measurement and key sealing are separate work.

## AuraFS v4 snapshot and reflink milestone

The full preview regression gate passed on 2026-11-30 for
[the AuraFS v4 code revision](https://github.com/storm-trooper21/auroraos/commit/45421b24dc363c31bf27b83f304c8a8bf567ca29).
The run used a clean checkout with offline Rust dependencies and no host
network access.

- **Host:** 121 workspace tests passed, including 27 AuraFS tests, plus two
  PE loader tests. Offline recovery preserved the original disk image, and
  signed update verification rejected a modified payload.
- **QEMU:** The kernel mounted a v4 root volume and recorded a live write.
  Offline checks then confirmed that the snapshot and reflink retained their
  data and that snapshot reclamation left the clone readable. The security
  smoke, authenticated enrollment and setup-code reset, and OVMF Secure Boot
  checks also passed.
- **Release limits:** v4 remains opt-in, and the default installer still
  creates v3 volumes. In-place migration, encrypted reflinks, snapshot
  restore, and physical boot and power-loss durability are not verified or
  delivered by this gate.

## Kernel and data protection milestone

The full preview gate passed on 2026-11-30: 123 workspace tests (28
AuraFS), two PE loader tests, and the QEMU security, enrollment/reset,
and OVMF Secure Boot checks. The boot smoke checked user virtual W^X and
complete user-buffer validation. AuraFS host tests checked interrupted
snapshot restore and both possible committed states. The offline tools
restored a snapshot from the QEMU-written v4 image, preserved its
pre-restore state, and authenticated a backup before reopening it.
Tampered input was refused without emitting plaintext. The source image
remained unchanged. This run does not establish physical durability.

## Remaining kernel and data protection work

| Area | Preview capability and remaining gap |
| --- | --- |
| Trusted boot and recovery | The A/B selector uses a TPM NV generation floor; only a software TPM has been verified. TPM measurements and sealing, production key rotation and revocation, a verified independent recovery environment, and an on-device update writer remain open. |
| Memory isolation | User virtual W^X is not physical-alias W^X. Supervisor direct-map aliases and the AP/S3 trampoline lifecycle still need work. The boot smoke is not a syscall concurrency or scheduler stress test. |
| DMA and drivers | Do not enable native USB4 tunnels or Intel media submission without installed and validated hardware DMA domains. Safe reset, invalidation, revocation, and live rebinding need a complete device lifecycle, not just signed packages. |
| Storage and keys | The offline envelope is not live volume protection; snapshot restore includes historical credentials. Full-volume encryption, old-key rotation, full filesystem repair, and power-cut validation remain open. Foreign format write/repair coverage was not expanded. |
| Resource pressure | Per-program image/stack and page-table limits are not per-account or per-service quotas. Fair-share scheduling, system-wide reclaim and OOM policy, mixed-load stress, and a verified GPU busy provider remain open. |

## Copy-on-write and signed update milestone

- **AuraFS:** Host tests replace a file larger than the journal, interrupt
  each of the five flush phases in turn, and check both the visible data after
  remount and that the former extents were not overwritten. Further tests
  cover space exhaustion, oversized metadata, and an inconsistent bitmap.
- **Update policy:** Host tests cover signature and payload binding, fallback
  when a trial is not confirmed, and version-floor advancement only after
  confirmation. Reboot is modeled in the host test; the policy does not yet
  control the boot loader.

## First 1.0 hardening milestone

- **Host:** 106 workspace tests and two PE-layout tests passed. The
  write-back storage test failed each journal barrier in turn, verified
  that later commits were refused until remount, and confirmed recovery
  to the expected old or new state.
- **Offline recovery:** A scratch volume passed `check`, its recovered
  copy passed the same check, and a recovery attempt to the original path
  was refused. The original image's SHA-256 stayed unchanged.
- **QEMU:** The normal boot checked the kernel-image page protections and
  brought a second CPU online. The no-NX and no-entropy cases did not
  modify the root disk. With Secure Boot enforced in OVMF, the unsigned
  kernel was refused and the lab-signed kernel presented its first frame.
  The rebuilt normal installer also passed setup-code reset, enrollment,
  and separate sign-in.
- **Not established:** Physical-device durability, removing the AP and
  wake trampoline exceptions, production release keys, update and rollback,
  and authenticated recovery for an enrolled administrator.

## Setup-code reset verification

Verified at [private GitHub commit `b3f3a4a`](https://github.com/storm-trooper21/auroraos/commit/b3f3a4ae4a5826482fd4f2e1303453b9de93cebc).

- **Host regression:** All 105 tests passed. The reset tests covered the
  shared attempt limit, repeated rotation while enrollment is pending, and
  rejection of resets on older pending disks without a recovery verifier
  and on disks with an enrolled administrator.
- **Production UEFI and QEMU:** The installer built successfully. A valid
  recovery code wrote a new verifier to disk before displaying the
  replacement. After reboot, the old setup code was rejected, the
  replacement completed enrollment, and the new administrator password
  worked at a separate sign-in. No setup code, recovery code, or password
  appeared in the guest serial trace. The production security smoke test
  also passed.
- **Still open:** These checks do not establish physical UEFI or storage
  behavior, including a power interruption during reset. Setup-code reset
  does not recover an enrolled account or unlock a pending disk that was
  never provisioned with a recovery code.

## Reproduce the regression checks

For the A/B rollback gate, also run `AURORA_GATE_DISPOSABLE=1 bash scripts/test-ab.sh`
with `swtpm` in an isolated disposable checkout. The QEMU test boots a
trial without moving the floor, advances it on manual confirmation or on a
valid health proof from a healthy trial (and refuses a forged proof),
recovers generation 2 from replayed generation-1 firmware variables, and
refuses to boot when only generation 1 remains. It also checks missing or
unprovisioned TPM refusal and altered payload rejection.

### Candidate scope and gate

Target a narrow x86-64 UEFI release: one AuraFS system volume on a documented
storage configuration, one display and keyboard/mouse, local accounts and
private/public file isolation, Files and Find, supported wired networking,
and a boot/update/recovery path that preserves user data. Define the supported
physical devices once validated. Treat accelerated/native GPUs, native USB4,
Wi-Fi, heterogeneous storage repair, and unverified external filesystem write
paths as experimental rather than claiming them as part of 1.0.

In a clean, disposable Git checkout with cached Rust dependencies, QEMU/OVMF (including
the lab signing fixture), OpenSSL, `sbsign`, `sbverify`, and the account
smoke-test tools:

```sh
AURORA_GATE_DISPOSABLE=1 bash scripts/release-gate.sh
```

The gate rejects tracked changes and non-ignored untracked files before running
checks and prints the full Git revision at startup and on success. Record that
revision with the gate output. Isolate the process from the host network. This
command writes test media and
dummy credentials under that checkout's `target/`; do not distribute them.
It also signs the built EFI payload with a public test seed, verifies the
manifest with a separate public key file, and checks rejection of a modified
payload. This is an offline manifest check, not a boot-slot integration test.
Passing it does not approve updates, crash safety on physical storage, or a
stable release. The stable gate additionally needs a verified install/update/
rollback/restore cycle, documented hardware coverage, and an independent review.

### Targeted regressions

```sh
cargo test --locked --offline
TEST_SERIAL=1 bash scripts/build-media.sh
ONLY=accessibility RUN_BUILD=0 bash scripts/qemu-test.sh
ONLY=app-permissions RUN_BUILD=0 bash scripts/qemu-test.sh
ONLY=task-manager RUN_BUILD=0 BOOT=media bash scripts/qemu-test.sh
PERFORMANCE_LIVE=1 bash scripts/build-media.sh
ONLY=performance-live RUN_BUILD=0 bash scripts/qemu-test.sh
bash scripts/build-media.sh
ONLY=accounts RUN_BUILD=0 bash scripts/qemu-test.sh  # ImageMagick and Tesseract required
ONLY=security-smoke RUN_BUILD=0 bash scripts/qemu-test.sh
```

Run diagnostic QEMU in an isolated network namespace. The normal installer
and the diagnostic builds use separate paths and must not be interchanged.
For physical CPU/RAM evidence, use the [RAM-only procedure](TASK-MANAGER.md#validate-cpu-and-ram-on-a-physical-pc).
Use only dedicated test systems and disposable media.
