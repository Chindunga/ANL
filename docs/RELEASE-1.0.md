# AuroraOS 1.0 release checklist

Status: **development preview**. Do not use a passing QEMU run as evidence
of a physical boot or as approval to tag a stable 1.0 release.

| Gate | Status and remaining evidence |
| --- | --- |
| Kernel and storage input validation | Physical block wrappers reject out-of-range requests and short or misaligned buffers. AuraFS validates volume layout and journal destinations before replay. Ethernet rejects erroneous, oversized, or incomplete receive frames. These changes do not constitute an independent audit. |
| Account provisioning | [One-time enrollment and setup-code reset](ENROLLMENT.md) passed host and QEMU regression checks. The public password is retired; previously changed passwords are preserved. Enrolled-account recovery, secure migration of old keys, and physical validation remain open. |
| Boot and updates | Open. Build and verify the UEFI signing chain, measured boot and key sealing, signed updates, rollback protection, and recovery. No private signing keys belong in a repository. |
| Kernel and DMA isolation | Open. Verify effective physical aliases and page permissions, isolation on secondary CPUs, and native DMA isolation on actual controllers before enabling more bus mastering. |
| Power loss and data protection | Open. Unit tests cover journal replay and simulated write interruptions. Oversized transactions can still fall back to in-place writes. Whole-volume protection, crash durability on physical devices and recovery/migration still require implementation or verification. |
| Physical hardware and independent verification | Open. Boot independent x86-64 UEFI systems and capture firmware, CPU, storage, USB and display evidence. GPU busy counters need a verified hardware provider. Obtain independent security review. |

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
