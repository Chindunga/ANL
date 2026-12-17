# Release evidence requirements

Roadmap Phase 0 deliverable. A release decision rests on recorded evidence,
not on the presence of a feature. Keep each item below under
`docs/evidence/<date>/` and link it from the release notes.

## Claim levels

Every capability in README, CHANGELOG and release notes carries one of these
labels:

| Label | Evidence required |
|---|---|
| Implemented | Code merged; no test yet |
| Host tested | A `cargo test` test exercises it, and the log is archived |
| QEMU tested | A named suite in `scripts/qemu-test.py` checks it, and the serial log is archived |
| Hardware validated | A run on named physical hardware (vendor, model, firmware, PCI IDs), with image hash and serial log |
| Independently reviewed | A review by someone other than the implementer, with findings and their resolution |

Do not word an "Implemented" or "QEMU tested" capability as working on
hardware in general.

## Checklist for every release candidate

1. **Source:** the exact commit hash and its divergence from `main` (`git
   rev-list --left-right --count`).
2. **Toolchain:** `rustc -Vv`, `cargo -V`, the nightly date from
   `rust-toolchain.toml`, and QEMU/OVMF versions (`toolchain.txt`).
3. **Reproducibility:** SHA-256 of the image and of every signed EFI binary
   from two independent builds of that commit. They must match. Build with
   `REPRODUCIBLE=1` (or `TEST_SERIAL=1`), which sets `SOURCE_DATE_EPOCH` to the
   commit time.
4. **Host tests:** the full `cargo test --locked` log with per-crate counts.
   It must have zero failures.
5. **QEMU tests:** the main ten-boot suite and every named suite. Keep the
   suite log and serial log of each, compressed. Every failure is either fixed
   or recorded in [RISKS.md](RISKS.md) with a severity.
6. **Overflow audit:** the `OVERFLOW_CHECKS=1` build has run the process,
   memory, storage, fde and services suites with no overflow panic.
7. **Fuzzing:** the fuzz targets in `fuzz/` have run, with each run's duration
   and any crashes.
8. **Security:** open C1–C3 issues are zero; C4/C5 issues are listed.
9. **Hardware:** an updated [HARDWARE-MATRIX.md](HARDWARE-MATRIX.md). From
   Gate B on, add physical-run logs for every "supported" row.
10. **Documentation:** counts and versions in README, KERNEL.md and
    INTERFACES.md match the evidence (test counts, ABI version, syscall
    count).
11. **Secrets:** grep the archived logs for keys, PINs, passphrases and disk
    serials before you commit them. Logs must contain none.

## Gate mapping

| Gate (ROADMAP.md §15) | Items required |
|---|---|
| A — Development preview | 1–6, 8, 10, 11 |
| B — Hardware preview | A + 9 with physical logs, recovery procedures |
| C — Stable release candidate | B + 7, stress and fault-injection logs, rollback tests |
| D — General availability | C + independent review, physical coverage of the declared matrix |

## Baselines recorded

| Date | Commit | Report |
|---|---|---|
| 2026-12-16 | see [BASELINE.md](BASELINE.md) | `docs/evidence/2026-12-16/` |
