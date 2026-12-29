# Risk register and issue classification

Roadmap Phase 0 deliverable. Use this page to classify bugs and security
issues. The register below lists the risks known on 2026-12-16. Priorities
P0 to P3 follow [ROADMAP.md](ROADMAP.md) §4.

## Bug severity

| Severity | Meaning | Examples | Release effect |
|---|---|---|---|
| **S1 — Critical** | Data loss or corruption, an unbootable system, a kernel panic in normal use, or a security hole of class C1/C2 | Journal replay loses committed files; update leaves no bootable entry | Blocks every gate |
| **S2 — Major** | A core function fails with no workaround, or the system hangs and needs a reset | Desktop freezes; a driver restart loop; sleep never wakes | Blocks Gate B and later |
| **S3 — Moderate** | A function fails and a workaround exists, or a test fails intermittently | Player A/V skew over limit on one boot; one file system format refuses a valid image | Must be triaged and documented before a gate |
| **S4 — Minor** | Cosmetic issues, wording, or a performance regression under 2× | A misaligned label; a stale count in docs | No gate effect |

An intermittent failure takes the severity of its worst outcome. It is not
lowered for being rare. A flaky test whose cause is not known is at least S3.

## Security classification

| Class | Meaning |
|---|---|
| **C1 — Kernel compromise** | Ring 3 or a device gains ring-0 code execution or arbitrary kernel memory access (including DMA outside the IOMMU) |
| **C2 — Boundary bypass** | A user reads or writes another user's data, an app escapes its manifest, unveil or MAC limits, or an unsigned driver/program runs |
| **C3 — Secret exposure** | A key, PIN, passphrase or private file content reaches a log, a dump, swap without encryption, or another process |
| **C4 — Denial of service** | Unprivileged code can hang, panic or exhaust the kernel or a system service |
| **C5 — Hardening gap** | A mitigation is missing or weaker than documented, with no known exploit |

Report security issues privately to the maintainer, not in public issues.
Record a fix with a test that fails before it. C1–C3 count as S1 for release
purposes.

## Risk register

Status labels follow ROADMAP.md §4. "Likelihood" and "Impact" are H/M/L.

| ID | Risk | Pri | L | I | Class | Current mitigation | Next action |
|---|---|---|---|---|---|---|---|
| R-01 | No physical hardware validation: real timing, firmware quirks and errata never exercised | P0 | H | H | — | QEMU suites only; [HARDWARE-MATRIX.md](HARDWARE-MATRIX.md) says so | Phase 3 bring-up on one reference PC |
| R-02 | Image build was not reproducible (two builds of one commit differed) | P0 | L | M | — | `SOURCE_DATE_EPOCH` fixes GPT GUIDs, FAT serials and timestamps; three test-image builds now match, also after recompiling the kernel and userland ([evidence](evidence/2026-12-16/reproducible-build.txt)) | Verify on a second machine and a different checkout path; production images keep random enrollment verifiers by design |
| R-03 | Kernel memory and SMP correctness: few concurrency stress tests, `proc.rs` and `main.rs` split 2026-12-24 | P0 | M | H | C1/C4 | Hardened heap, red zones, overflow-check audit build, sysfuzz; audit started ([KERNEL-INVARIANTS.md](KERNEL-INVARIANTS.md)), shootdown race fixed; lock order checked at run time in test images (against SCHED, and circles of any locks) and in the source (which locks may be taken under a leaf), a possible deadlock of asynchronous calls fixed 2026-12-26; address spaces borrowed through the scheduler guard (R-16); GPT hardening tags limbo pages by shootdown epoch, defers heap shrink, checks exiting peers before exec/unmap and bounds VMA splits | SMP overflow-check gate passed; IPC receive, delayed spawn and two-stage W^X transitions hardened; acknowledgement-failure regression added; mount cache isolation, deferred writeback retry, and native pathname-incarnation binding added; foreign listing names and tree traversal now reject path escape and unbounded depth; implement alias-aware foreign volume identities and continue physical stress tests |
| R-04 | DMA isolation only with Intel VT-d or AMD-Vi; without an IOMMU a ring-3 driver's device can DMA anywhere | P0 | M | H | C1 | VT-d and AMD-Vi confinement, devices without a driver blocked and off the bus; drivers are signed | A try on Intel and AMD hardware ([DMA-POSTURE.md](DMA-POSTURE.md)) |
| R-05 | Storage durability under physical power loss remains unverified | P0 | M | H | — | AuraFS journal and checksummed inodes; host write-back/torn-write tests; GPT propagates USB/ATA flush errors, validates storage spans, refuses suspend after failed sync, adds power-cut overflow CI, and retains failed mapped-file writebacks for retry | Verify CI power-cut gate and perform physical forced-power-loss recovery |
| R-06 | Update rollback tested only in QEMU; no A/B boot on hardware | P0 | M | H | — | Signed packages, deltas, exact image readback, per-boot ESP binding, continuous trial-health checks and explicit interrupted TPM confirmation authorization (QEMU) | Boot-recovery tests on hardware |
| R-07 | Driver crash or hang under load can stall the kernel's broker paths | P0 | M | M | C4 | Driver restart, actual-ready startup watchdog, independent broker deadlines, audio and legacy-mode containment, storage identity check | Driver-recovery gate passed on Phase 5; test hung devices and physical hardware |
| R-08 | Intermittent test failures: Player A/V skew on boot 1, FAT16/mtools vfs test | P1 | M | L | — | Retried runs; documented | Root-cause after Sprint 2 (#42) |
| R-09 | Physical S3 resume and AP parking timing remain unverified | P1 | H | M | — | `[limit]` recorded; `S3_STRICT=1` option; GPT refuses S3 for incomplete driver handshakes, unresolved DMA containment or missing online AP acknowledgements | Verify suspend-cancellation CI and test physical S3 resume |
| R-10 | No independent security review; findings are self-review only | P1 | H | H | all | [SECURITY-REVIEW.md](SECURITY-REVIEW.md), fuzzing | External review before Gate D |
| R-11 | Documentation drift: counts and claims fall behind code | P1 | H | L | — | [BASELINE.md](BASELINE.md) is the measured source | Check counts at each baseline |
| R-12 | Single maintainer: no second reviewer for any subsystem | P1 | H | M | — | — | Name owner roles ([ARCHITECTURE-MAP.md](ARCHITECTURE-MAP.md)) |
| R-13 | Overflow checks off in release builds; an arithmetic wrap is silent | P1 | M | M | C4/C5 | Opt-in `OVERFLOW_CHECKS=1` audit build ran 12 suites clean; CI runs the uaccess, process, services, iommu, fde, hostile-driver, smp-memory, driver-recovery and power-cut suites on that build at every push on GPT (`qemu-smoke.yml`, job `overflow-checks`) | Run the audit build with the other suites each baseline |
| R-14 | Kernel is identity mapped: a leaked kernel pointer reveals the KASLR physical base | P2 | M | M | C5 | KASLR, SMEP/SMAP, UMIP | Higher-half kernel mapping |
| R-16 | Closed 2026-12-24. `Space` was reached through raw-pointer `&'static` references; exclusion by the SCHED lock only, not checked by the compiler | P1 | L | H | C1 | Spaces live in a table in the scheduler's state, named by slot and generation, and are borrowed through the SCHED guard ([KERNEL-INVARIANTS.md](KERNEL-INVARIANTS.md) §3) | None |
| R-17 | One user holding many live channels could reach the system-wide limit (256) and block IPC for others | P3 | L | M | C3 | Unreachable channels are collected (KERNEL-INVARIANTS.md §8); 64 handles per process; since 2026-12-16 each account (uid ≥ 1000) may hold at most 128 channels, so 128 stay for the admin and services | Multi-process quota regression in `chantest` passed both normal and overflow QEMU process checks at `2e6257f` (run 52234659267); continue stress testing |
| R-18 | Closed 2026-12-24. Under memory pressure a program spent 17 to 75 s of CPU refaulting its pages for a 4 s loop (sync-reclaim suite): the fault handler returned at once while the page was still on disk, so the program faulted in a loop, and each fault unpacked a whole swap cluster for one page | P2 | M | M | — | A task waits asleep for its page; a cluster is unpacked once and up to 16 neighbours come with it. Worst program 4.0 s of CPU; the suite fails above 9 s | None |
| R-19 | The time a server on the network says is not signed: who controls the network can set the clock wrong, and with it the dates that certificates, files and the logs are judged by | P3 | L | M | — | Off until an administrator switches it on; 64 random bits that the answer must repeat; only 2026 to 2099; changes of a minute or more are in the audit log | Signed time (NTS, RFC 8915) |
| R-20 | Whoever holds the key of an update server's list, or controls that server, can hold updates back until the list is over, or offer old packages to who does not have them yet | P3 | L | M | C1 | Signed catalogue generation and digest are persisted before publication; cached artifacts must match the signed offer; announced revocations precede updates; package signatures and expiry are checked; auto-install is administrator opt-in; no server is asked until an administrator names one | Several signatures for a list; a minimum version per package |
| R-21 | Closed 2026-12-25. A power cut while an ext4 volume was written could lose a file that was being renamed, or leave the volume unreadable: Aurora wrote it without its journal and in no fixed order | P1 | M | H | — | Written through ext4's own journal, which is replayed at the mount; tests cut the power after every write ([FILESYSTEMS.md](FILESYSTEMS.md)) | None |
| R-15 | Graphics work could displace assurance work | P2 | M | M | — | Roadmap rule 8; staged plan in [GRAPHICS.md](GRAPHICS.md) | Keep graphics a parallel stream |
