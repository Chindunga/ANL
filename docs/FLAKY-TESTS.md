# Flaky tests

Roadmap §14.1: flaky tests are tracked here, apart from product failures. A test is listed when the same build
has both passed and failed it. Severity follows [RISKS.md](RISKS.md): an intermittent failure with an unknown
cause is at least S3, and it is not lowered for being rare.

A failure that matches an entry here is still a failure. It is reported, rerun once, and noted in the entry
with the date and the numbers. A failure that matches no entry is treated as a product failure until shown
otherwise.

| Test | What fails | Seen | Suspected cause | Status |
|---|---|---|---|---|
| Main suite, boot 1, player | `avc.mp4` A/V skew over the 50 ms limit (55 to 67 ms seen); `hevc-aac.mp4` start-up stall drops frames | Several runs since 2026-12-16 ([BASELINE.md](BASELINE.md)); passed 2026-12-22 on QEMU 8.2. On QEMU 11.2 (2026-12-22): `hevc-aac.mp4` 11 shown, 7 dropped (one `mediad` step of 650 ms) in boot 9, then `avc.mp4` skew 55 ms on the rerun | One `mediad` step of 410 to 460 ms at the start of a clip with sound, under emulation; and the sound clock: QEMU's HD Audio position moves in steps of about 50 ms, so a picture shown just before a step was up to 50 ms late on top of the step period | Skew: fixed 2026-12-22. The clock now runs on the timer between position steps (at most 50 ms past the last one, never backwards); the worst delay in the next main run was 27 ms, against 55 to 67 ms before. The start-up stall stays open (R-08, task #42) |
| vfs host test with FAT16 images made by mtools | The image check fails on some runs | Before Sprint 2 | mtools timestamps and layout; builds now use fixed timestamps and `mkfs.fat --invariant` | Open, R-08, task #42 |
| task-manager, performance graph shot | The CPU trace never reaches the lower band in the sampled columns | Twice on 2026-12-16 | Sampling window against emulator timing; CPU readings themselves match the baseline | Open |
| process, `schedbench` nice share | Nice 0 gets 74% against nice 10 (limit 75%) | Three times on 2026-12-22; 78 to 81% in passing runs | The weights give 90%. Emulated vCPU timer ticks drift against the shared clock (more ticks charged than the wall time allows), and the first ticks after start-up are uneven | Open |
| process, `rttest` nice share | Nice 5 ran 18 ticks against nice 19's 11 (`nice share BAD`) | Once on 2026-12-23; passed in the next two runs of the same image | Same cause as the `schedbench` entry above: emulated timer ticks are uneven over a run this short | Open |
| process, `schedbench` scale 32 | 32 programs got 93 ticks (62% of a CPU), fairness 638/1000 (`scale 32 uneven`) | Once on 2026-12-23; the next run of the same tree passed | Probably the same emulated-timer unevenness as the nice-share entries; 32 short-lived spinners on one vCPU are the most exposed | Open |
| process, `schedbench` scale 16 or 32 | Fairness 787/1000 at scale 16 (one spinner got 2 ticks, another 13); 835/1000 at scale 32 (2 to 10 ticks each) | Once each on 2026-12-22; the rerun gave 987/1000. Again later on 2026-12-22: 897/1000 at scale 16 (4 to 11 ticks each, 100 ticks = 66% of a CPU in the window) | Same as above | Open |
| process, `schedbench` wake-up latency under load | 99th percentile 80 ms with 4 spinners (limit 50 ms) | Once on 2026-12-22; 0 ms in every other run | Same as above: a vCPU that gets no host time for a while | Open |
| process, `sharetest` low weight | With user 1000 at weight 128, its spinner got 26 and 16 ticks against 35 and 23 for each admin spinner (the check wants at most half) | Twice in a row on 2026-12-22, then passing (14 against 32, 19 against 43), with and without the change under test (an A/B rebuild) | The weights give about 17 against 44. In every run CPU 1 loses 25 to 45% of its ticks during this race (the equal-weight race just before it gets all 150), so the shares are worked out from what is left. Not explained yet | Open |
| firewall, download under 10% loss | The 32 KiB download was cut short (31510 bytes) within its 25 s | Once on 2026-12-22, passing on the rerun and in the runs before and after | QEMU's own TCP is the sender and recovers most losses by its retransmission timer (about 3 s each), so an unlucky run of losses can outlast the time allowed | Mitigated 2026-12-22: `net get` allows 20 s for the connection and 20 s for the answer (was 10 and 10), the test 50 s; passed since. Reopen if it fails again |
| main, player decoder ended mid-file | `kill <decoder>` was typed into Files, not the Terminal, so the decoder ran on and the clip finished | Once on 2026-12-22, passing on the rerun | The Alt-Tab loop stops at the first `wm: focus Terminal`, but a second Alt-Tab already queued moves focus on to Files | Fixed 2026-12-22: the test sends one Alt-Tab at a time and waits for the focus it gives before sending another; passed since |
| task-manager, process rows | `tasks: processes (4 visible)` where the test wants 3 (and 2 for bob); the row clicked to end `spin` moves down one | Every run since agentd (2026-12, roadmap §10.3) | Not flaky: the test predates agentd, the person's own service manager, which every sign-in starts and the person sees in Task Manager. The counts and the row positions need updating | Fixed 2026-12-22: Task Manager lists processes in pid order (they followed the task table's slots), and the test counts agentd and clicks the fourth row for `spin`; passed since |

## How to check whether a failure is flaky

1. Rerun the one suite: `ONLY=<suite> RUN_BUILD=0 python3 scripts/qemu-test.py`.
2. Compare the failing numbers with the entry above and with earlier serial logs (`target/serial-<suite>.log`).
3. Add the date and numbers to the entry, or add a new row.

CI keeps the serial logs of every QEMU run (`qemu-smoke` workflow, 14 days), so a CI failure can be compared
the same way.
