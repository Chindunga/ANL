# Engineering baseline, 2026-12-16

Roadmap Phase 0 deliverable: the measured state of AuroraOS before Sprint 2
changes. Every number here comes from a log under
[`docs/evidence/2026-12-16/`](evidence/2026-12-16/). Claim levels follow
[RELEASE-EVIDENCE.md](RELEASE-EVIDENCE.md).

## Source

| | |
|---|---|
| Branch | `claude/hopeful-davinci-68plwu` |
| Commit | `420eca0` (merge of `main`; code identical to `675281b`, graphics stage 1) |
| Divergence from `main` | 0 behind, 83 ahead: `main` can fast-forward. `main`'s only extra commit (`4eea60c`, powerd crate) was byte-identical to a branch commit. |
| Toolchain | rustc 1.102.0-nightly (2026-12-12), cargo 1.102.0-nightly; QEMU 8.2.2, OVMF 2024.02, no KVM (`toolchain.txt`) |

## Host tests

`cargo test --locked` at the root: **305 passed, 0 failed**, over 18 crates
(`host-tests-root.log`, `host-tests-by-crate.txt`): initd 58, aush 53,
aurafs 43, aurora-vfs 32, apppkg 20, aurora-gfx 19, powerd 13,
aurora-media 12, aurora-abidoc 10, aurora-crypto 9, wgproto 8, udsp 7,
netproto 7, coredump 4, aurora-usb4-linux 4, aurora-drvpack 4,
aurora-tpm2 1, aurafs-tool 1.

The kernel crate has no host tests; it is covered only by QEMU.

## QEMU tests

### Main ten-boot suite (`qemu-main/`)

Passed except one check: `player: avc.mp4 … excessive skew (62 ms)` (limit
50 ms). Recorded limits: S3 resume (the firmware cold-boots on QEMU 8; checks
skipped) and DNS (the host cannot resolve names). The damage-tracking and
CPU-0 checks passed. Boot 1 showed 295 frames, 185 of them partial, and 35 s
of programs running on CPU 0.

### Named suites (`qemu-suites/`, 36 run)

**31 passed:** process, prism, sysfuzz, memory, swap-partition, kaslr,
entropy, hardening, elevation, sandbox, audit, attest, acl, fde, storage,
hotswap, backup, aurafs-data, app-permissions, accessibility, sessions,
task-manager, icons, services, firewall, vpn, nic-vendors, display, radeon,
iommu, pcie-links.

**5 failed:**

| Suite | Failure | Cause | Class | Action |
|---|---|---|---|---|
| sync-reclaim | `synctest`: 2 of 3 `synchog`s finished in time | One `synchog` needed 70 s (61 s on CPU) for a 4 s loop. Its data was intact (0 mismatches). The host was loaded by builds I ran in parallel. | S3, timing | Rerun on an idle host; then look at fault-retry CPU use under memory pressure |
| acpi | Unclaimed `igb` NIC not put in D3hot | **Regression**: every NIC is marked "pending" before runtime PM runs, so one without a driver package was never suspended | S3 | Fixed: `start_net` now runs the suspend step on it |
| player | A/V clips drop 4–8 of 18 frames; skew 67 ms; HD Audio waveform SNR 6.8 dB | One `mediad` step of 410–460 ms at the start of every clip with sound. The main run shows the same pattern. Video-only clips drop nothing. | S3, recurring | Tracked under #42 (start-up latency of the A/V path) |
| accounts | `mtype` cannot read `target/aurora-install.img` | Runner configuration: `RUN_BUILD=0` skips the production image this suite needs | — | Rerun with its build step |
| security-smoke | QEMU cannot open `target/aurora-install.img` | Same as accounts | — | Rerun with its build step |

Not run in this batch: `power-cut` and the new `threadmem` checks (written
after this image was built), and the local-DNS suite (needs `LOCAL_DNS=1`).

## Reruns after fixes (same day)

Image built from `ce904d4` (shootdown generations, DMA quarantine, acpi
fix, wait exit records):

| Suite | Result | Notes |
|---|---|---|
| power-cut | Passed | 3 power cuts: files whole or absent each time (1/1, 4/0, 4/1 whole/absent); no journal replay needed; ahci restarted mid-burst, all 4 writes complete |
| acpi | Passed | Unclaimed `igb` in D3hot again |
| memory | Passed | `threadmem`: 183 shootdowns, 60 swap-outs, reused frames intact, no increment lost |
| sync-reclaim | Passed after a fix | Root cause of the earlier failure was **not** timing. A child that had ended was reaped 30 s after death while its parent was waiting for another child. The parent's later `wait` for it returned `Srch`. Exit records now keep the code until the parent collects it or ends. Rerun: 3 of 3 `synchog`s intact. The slow refault remained (R-18) until 2026-12-24: the slowest `synchog` then used 17.5 s of CPU, and 4.0 s after the fix (18 s and 5 s from start to end). |
| storage, iommu, nic-vendors | Passed | |
| process, services, sessions, sandbox, hardening | Passed | |
| task-manager | Failed once | Performance graph screenshot check; host was busy with type checks; rerun pending |
| main (10 boots) | Failed: player only | `hevc-aac.mp4` dropped 8 of 18 frames after one 460 ms `mediad` step: the known A/V start-up stall (#42). TLB shootdown check passed (0 unanswered). |

Later images (same day: object-audit fixes, lock check, powerd start, clipped composition, fsd bound):

| Suite | Result | Notes |
|---|---|---|
| process | Passed | Includes 300 self-carrying channels collected |
| memory, display | Passed | |
| security-smoke | Passed after a test fix | The suite still expected a halt on CPUs without RDRAND/RDSEED; since the entropy-pool change (94a28c6) the kernel boots on pool-only seeding with a warning. The suite now checks that warning and ≥ 4096 jitter samples. |
| accounts | Passed | Needed `tesseract` (installed in this container; not part of the environment setup) |
| task-manager | Failed twice | Performance graph screenshot: the CPU trace never reached the lower band in the sampled columns. CPU readings match the passing baseline (≈96% during `spin`, ≈36–40% after). Treated as a flaky screenshot check (#42); not proven. |
| main (10 boots) | Failed: player only | `avc.mp4` skew 67 ms (baseline: 62 ms) and `hevc-aac.mp4` start-up stall, both #42. Lock check 0 violations; clipped composition on 13 frames, none differing from a full composition. |


## Reproducibility

Two builds of one tree gave different image hashes
(`image-sha256-build1.txt` `401e14bf…`, `image-sha256-build2.txt`
`c6f77c07…`). **The build was not reproducible** (risk R-02). Sources of
difference found: random GPT disk and partition GUIDs, FAT volume serials and
timestamps. Fix in progress: `SOURCE_DATE_EPOCH` set from the commit time
gives fixed GUIDs, `mkfs.fat --invariant` and fixed mtools timestamps.
**Update (same day):** with that change, three test-image builds of one tree
(the third after forcing the kernel and userland crates to recompile) gave the
same hash, `7032c9b7…` (`reproducible-build.txt`). This was checked on one
machine and one checkout path only.
Production images also embed per-build random enrollment verifiers by
design, so only the test image can be bit-for-bit reproducible.

## Documentation discrepancies found and fixed

| Where | Was | Now |
|---|---|---|
| README "Last checked" | 253 host tests | 305 (2026-12-16), with a link here |
| README test list | "`cargo test` passes (75 tests …)" | wording without a stale count |
| README feature list | "Kernel interface (ABI 1.2 to 1.9)" | ABI 1.2 to 1.14 (`abi/syscall.rs` `ABI_MINOR = 14`) |
| GAPS.md header | ABI 1.2 to 1.9, as of 2026-12-14 | ABI 1.2 to 1.14, as of 2026-12-16 |
| ROADMAP.md | "253 passing host tests" | kept as the roadmap's own quote; this page is the current figure |
| SYSCALLS.md | — | regenerated with `aurora-abidoc`: identical, current |

Still open: the README mixes claim levels in places ("works" next to
"QEMU only").
