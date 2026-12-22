# Flaky tests

Roadmap §14.1: flaky tests are tracked here, apart from product failures. A test is listed when the same build
has both passed and failed it. Severity follows [RISKS.md](RISKS.md): an intermittent failure with an unknown
cause is at least S3, and it is not lowered for being rare.

A failure that matches an entry here is still a failure. It is reported, rerun once, and noted in the entry
with the date and the numbers. A failure that matches no entry is treated as a product failure until shown
otherwise.

| Test | What fails | Seen | Suspected cause | Status |
|---|---|---|---|---|
| Main suite, boot 1, player | `avc.mp4` A/V skew over the 50 ms limit (55 to 67 ms seen); `hevc-aac.mp4` start-up stall drops frames | Several runs since 2026-12-16 ([BASELINE.md](BASELINE.md)); passed 2026-12-22 on QEMU 8.2. On QEMU 11.2 (2026-12-22): `hevc-aac.mp4` 11 shown, 7 dropped (one `mediad` step of 650 ms) in boot 9, then `avc.mp4` skew 55 ms on the rerun | One `mediad` step of 410 to 460 ms at the start of a clip with sound, under emulation | Open, R-08, task #42 |
| vfs host test with FAT16 images made by mtools | The image check fails on some runs | Before Sprint 2 | mtools timestamps and layout; builds now use fixed timestamps and `mkfs.fat --invariant` | Open, R-08, task #42 |
| task-manager, performance graph shot | The CPU trace never reaches the lower band in the sampled columns | Twice on 2026-12-16 | Sampling window against emulator timing; CPU readings themselves match the baseline | Open |
| process, `schedbench` nice share | Nice 0 gets 74% against nice 10 (limit 75%) | Twice on 2026-12-22; 78 to 81% in passing runs | The weights give 90%. Emulated vCPU timer ticks drift against the shared clock (more ticks charged than the wall time allows), and the first ticks after start-up are uneven | Open |
| process, `schedbench` scale 16 or 32 | Fairness 787/1000 at scale 16 (one spinner got 2 ticks, another 13); 835/1000 at scale 32 (2 to 10 ticks each) | Once each on 2026-12-22; the rerun gave 987/1000 | Same as above | Open |

## How to check whether a failure is flaky

1. Rerun the one suite: `ONLY=<suite> RUN_BUILD=0 python3 scripts/qemu-test.py`.
2. Compare the failing numbers with the entry above and with earlier serial logs (`target/serial-<suite>.log`).
3. Add the date and numbers to the entry, or add a new row.

CI keeps the serial logs of every QEMU run (`qemu-smoke` workflow, 14 days), so a CI failure can be compared
the same way.
