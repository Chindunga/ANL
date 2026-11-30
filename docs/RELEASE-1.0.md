# AuroraOS 1.0 release checklist

Status: **development preview**. Do not use a passing QEMU run as evidence
of a physical boot or as approval to tag a stable 1.0 release.

| Gate | Status and remaining evidence |
| --- | --- |
| Kernel and storage input validation | Physical block wrappers reject out-of-range requests and short or misaligned buffers. AuraFS validates volume layout and journal destinations before replay. Ethernet rejects erroneous, oversized, or incomplete receive frames. These changes do not constitute an independent audit. |
| Account provisioning | [One-time enrollment and setup-code reset](ENROLLMENT.md) passed host and QEMU regression checks. The public password is retired; previously changed passwords are preserved. Enrolled-account recovery, secure migration of old keys, and physical validation remain open. |
| Boot and updates | The A/B selector requires Secure Boot and a provisioned TPM 2.0 NV counter. It verifies the signed EFI payload and refuses generations below the TPM floor even if UEFI variables are replayed. Physical provisioning and boot, production keys and revocation, unattended health confirmation, and an on-device slot writer remain open. See [Boot and recovery](BOOT-RECOVERY.md). |
| Kernel and DMA isolation | Started. Boot validates 4 KiB PE image permissions with supervisor write protection; the second CPU checks its own NX and write protection at entry. The AP and S3 trampoline pages are explicit exceptions. User program aliases, native DMA containment, and moving Player's decoder out of ring 0 remain open. |
| Power loss and data protection | AuraFS v2/v3 writes and flushes replacement extents before journaling metadata. New v3 volumes have an immutable recovery superblock and optional LZ4/Zstd compression. Physical power-loss durability, whole-volume protection, enrolled-admin recovery, and old-key migration remain open. |
| Advanced storage | Opt-in [AuraFS v4](AURAFS.md) supports read-only snapshots and whole-file reflinks with a journaled extent reference-count B+ tree. The preview gate checks v4 on a QEMU root disk. No in-place migration, encrypted reflinks, or physical crash-consistency evidence. Zoned hot/cold placement is not enabled: the driver and the journal require conventional random writes. |
| Supported 1.0 scope | Defined below as a candidate only. The preview suite is a regression gate, not release approval or evidence for unsupported configurations. |
| Physical hardware and independent verification | Open. Boot independent x86-64 UEFI systems and capture firmware, CPU, storage, USB and display evidence. GPU busy counters need a verified hardware provider. Obtain independent security review. |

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
Deployment needs a provisioned counter, consecutive signed generations,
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

### Candidate scope and gate

Target a narrow x86-64 UEFI release: one AuraFS system volume on a documented
storage configuration, one display and keyboard/mouse, local accounts and
private/public file isolation, Files and Find, supported wired networking,
and a boot/update/recovery path that preserves user data. Define the supported
physical devices once validated. Treat accelerated/native GPUs, native USB4,
Wi-Fi, heterogeneous storage repair, and unverified external filesystem write
paths as experimental rather than claiming them as part of 1.0.

In a disposable checkout with cached Rust dependencies, QEMU/OVMF (including
the lab signing fixture), OpenSSL, `sbsign`, `sbverify`, and the account
smoke-test tools:

```sh
AURORA_GATE_DISPOSABLE=1 bash scripts/release-gate.sh
```

Isolate the process from the host network. This command writes test media and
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
