# Security review and fuzzing

This is the project's own review, not an independent one. It covers the code that reads input an
attacker can control: disks and files, packages, media, TPM replies, program images, shell lines,
network requests, and system calls from programs.

## Fuzzing the parsers

The `fuzz/` crate holds [libFuzzer](https://llvm.org/docs/LibFuzzer.html) targets, built with
[cargo-fuzz](https://github.com/rust-fuzz/cargo-fuzz) and AddressSanitizer. Each target runs the same code
the kernel runs; nothing is copied into a test double.

| Target | What it reads | Why it matters |
|---|---|---|
| `fs_image` | Partition tables (MBR, GPT) and every mountable file system: FAT12/16/32, exFAT, ext2/3/4, NTFS, ISO 9660, APFS and AuraFS. Each image is mounted, walked, read, checked and written to. | Any USB stick or disk image is mounted. Since the parsers moved to `fsd`, a failure ends that volume's process; AuraFS images are still parsed by the kernel. |
| `media` | Probing and opening WAV, MP3, JPEG, BMP, AVI (MJPEG), MP4 and H.264/HEVC streams, plus the first frames of video. | The player and previews decode in the kernel. |
| `packages` | App manifests and packages, developer certificates and developer-signed packages, package deltas (also with the base hash forced to match, so the copy and insert operations are reached), revocation lists, driver package manifests, service unit files, program signatures. | These come from files and downloads. |
| `tpm2` | Every reply the kernel reads from a TPM, and the attestation structure. | A broken or hostile TPM must not stop the kernel. |
| `elf` | The kernel's ELF loader (`abi/elf.rs`, shared with the kernel), loading into a model address space. | It loads every program. |
| `shell` | Lines typed at the shell, run as an account and as the admin on a fixture disk. | The shell runs inside the kernel. |

Run it (nightly toolchain, from the repository root):

```
cargo install cargo-fuzz
bash fuzz/seeds.sh                      # seed corpora from real images, programs, media and tests
cd fuzz && cargo +nightly fuzz run -O fs_image corpus/fs_image -- -max_len=4300000
```

`seeds.sh` makes the seeds from `mkfs.fat`, `mke2fs`, `sfdisk`, the dfVFS test images in
`vfs/testdata`, signed programs and packages from a media build, `ffmpeg` output and shell lines from
the tests.

### Scheduled and manual campaign

The default-branch workflow [Scheduled and manual fuzzing](../.github/workflows/fuzz-schedule.yml)
is configured for Sunday at 01:23 UTC. It resolves the current `main`, `claude` and `GPT` heads
once, then plans and checks out those immutable commit SHAs. Manual runs may select one branch or
all three and set `seconds` per target (default 480; accepted 1–1800):

```sh
gh workflow run fuzz-schedule.yml --ref main -f branch=all -f seconds=60
```

Each selected snapshot supplies its own fuzz manifest, seeds and campaign harness. At the time of
this change, main declares 11 parser targets and Claude/GPT each declare 27; these are observed
counts, not permanent guarantees or evidence that every campaign passed. The worker rejects
invalid or missing target paths, partitions all declared targets into groups with at most 7200
seconds of requested fuzz time, and retains isolated branch/group corpora and trend records.
This is scheduled parser fuzzing, not continuous coverage or a substitute for QEMU system-call
tests or independent review. Claude/GPT's short push-triggered fuzz workflows remain separate.

## Fuzzing the system calls

`sysfuzz` starts 160 `sysfuzzkid` children, four at a time. Each child makes 3,000 system calls:
- **Calls:** nine in ten are known calls, the rest are numbers from 0 to 255.
- **Arguments:** a mix of:
  - small numbers, edge values and powers of two;
  - addresses inside the child's own memory, unaligned or running past its end;
  - kernel addresses, non-canonical addresses and random values.
- **Limits:** a child that still runs after 3 seconds is killed, which also tests ending a process blocked in any call. Children start their own session and never signal their parent; `end` is skipped.

The QEMU `sysfuzz` test (`ONLY=sysfuzz`) passes when there is no kernel panic and, afterwards, the
shell still answers, programs still start and files can still be written. Last run: 160 children in
110 s; 20 finished, 17 ended by a fault or signal, 123 were killed while blocked; no kernel panic.

## Review by hand

Checked by reading the code:
- **System calls:**
  - Buffer checks (`Space::user_buffer`) on every call that takes a pointer.
  - Length limits on every copy.
  - The `sigreturn` frame: only user addresses come back, the segment selectors stay the kernel's, flags are masked, and MXCSR is masked to supported bits.
  - `set_tls`: only user addresses.
  - Signals and process groups cannot reach another session.
- **Network:**
  - The HTTP server's request size limit, path decoding and confinement to `/public`.
  - Its access checks against accounts and labels.
- **Programs and services:**
  - The ELF loader's bounds and overflow checks.
  - The order of signature, revocation and sandbox checks when a program or package starts.
- **Packages and updates (December 2026):**
  - Developer certificates: parsing, signature by the build key, the `<id>-` name rule, the permission cap, the sandbox rule and revocation by id.
  - Deltas: every bound in `apply`, the hash of the package it applies to and of the result, and the signature check of the result.
  - Removing an app clears its grants and policy, so a later package of the same name starts with none.
- **Sessions and credentials (December 2026):**
  - Fast user switching: whose prompts are shown, which file keys stay loaded, and what `sessions end` stops.
  - Where typed credentials can end up: Terminal echo, history, the serial trace and freed memory.

## Findings and fixes

| # | Where | Problem | Effect | Fix |
|---|---|---|---|---|
| 1 | `vfs/src/part.rs` (GPT) | The entry size in a GPT header was not bounded. | A crafted disk made the kernel try to allocate up to 4 TiB, which stops the kernel. | Entry sizes must be a power of two from 128 to 1024 bytes; end sectors are checked. Found by `fs_image`. |
| 2 | `vfs/src/ntfs.rs` | A resident attribute shorter than its value header was read past its end. | Out-of-bounds read on a crafted NTFS volume, which stops the kernel. | Length checks, and all on-disk field readers (`le16/le32/le64`) now read a field past the end of its buffer as zero. Found by `fs_image`. |
| 3 | `vfs/src/lib.rs` (`Partition`) | Sector arithmetic could overflow with a crafted partition table. | Reads outside the partition. | Checked sums. |
| 4 | `media/vendor/rust_h264` | The decoder's `no_std` `OnceLock` never freed its value. | Every decoded H.264 picture leaked memory in the kernel during playback. | Vendored copy with a `Drop`. Found by `media` (LeakSanitizer). |
| 5 | `media/src/jpeg.rs` | Some JPEG sampling layouts hit an assertion inside zune-jpeg 0.4. | A crafted JPEG stopped the kernel. | Only layouts the decoder handles are accepted (one component, or 4:4:4, 4:2:2, 4:4:0, 4:2:0, with factors of 1 or 2; since 2026-12-23 counted relative to each other, so every component at 1x2 is 4:4:4). Found twice by `media`. |
| 6 | `kernel/src/paging.rs` (`user_buffer`) | A buffer in the mapping area was filled in page by page up to the length asked for, even after a page failed, while the scheduler lock was held. | One call with a huge length could hold every CPU for a long time. | It stops at the first page that cannot be filled. Found by review. |
| 7 | `kernel/src/main.rs` (HTTP server) | Files under `/public` were served without checking their sensitivity label. | A file labelled confidential under `/public` was readable from the network. | Visitors have public clearance: labelled paths answer 404 and are left out of listings. Found by review. |
| 8 | `abi/elf.rs` | Loadable segments had no total size limit within the program range. | A signed program could ask for 128 GiB of page mappings at load. | A 256 MiB limit. Found by review. |
| 9 | `aush/src/lib.rs`, `kernel/src/main.rs` (trace) | The diagnostic serial trace of `TEST_SERIAL` builds logged each Terminal line in full, PINs and passphrases included (`become admin 0000`, `volumes unlock ...`). | Anyone with the test serial log learned the credentials typed during the run. | Private commands are traced as their first word and `[arguments hidden]`; `backup to` and `volumes unlock/encrypt/keys add/remove` became private commands (also hidden from echo and history). Found by review (December 2026). |
| 10 | `gfx/src/sysui.rs` (admin rights prompt) | The PIN typed into the admin rights dialog was held in an ordinary `String`. | The PIN stayed in freed kernel heap after the answer. | A zeroizing field of fixed capacity, as on the sign-in screen. Found by review. |
| 11 | `apppkg/src/developer.rs` | Any well-formed id could be certified, including `aurora` or `system`. | A developer could ship `aurora-...` packages that pass for the system's own. | Reserved ids are refused when a certificate is made or opened. Found by review. |
| 12 | `kernel/src/main.rs` (fast user switching) | With low heap or 4 sessions running, signing in as someone with a parked session gave them the current shell instead of their own; a parked session whose shell had ended stayed listed and kept its file key. | Two shells for one person, a stale entry that could hide the live one on a later switch, and a file key left in memory. | Returning to a parked session always swaps; ended sessions are dropped at the next sign-in and their keys locked. Found by review. |
| 13 | `kernel/src/proc.rs` (`syscall_inner`) | A process ended from another CPU while it ran user code (`end`, a signal to its group, the out-of-memory policy, a filter kill of a sibling thread) could still enter a system call; the call set a new state over `Dead`, and the process ran on when the call completed. | An ended process, including a driver, kept running; the kernel then neither freed nor restarted it. Found by the QEMU `boot10` driver restart check, which failed about one run in three. | A dead task that enters a system call is switched away at once. |

Since this review, more of these code paths left ring 0. A failure in the FAT, exFAT, ext, NTFS, ISO 9660 or
APFS parsers (as in finding 2) now ends that volume's `fsd` process, smoltcp runs in `netd`, and JPEG decoding
(finding 5) runs in `mediad`. The partition table scan (`vfs::part`, finding 1) and the partition bounds
(finding 3) are still the kernel's; the bounds are what keeps each `fsd` inside its own partition.
The sleep policy runs in `powerd`; the kernel enforces its own deadline on every sleep notice, so a stuck or
hostile `powerd` can delay a sleep by 25 s at most and cannot keep the machine awake against a request, and the
`power` call stamps each request with the caller's pid so one process cannot release another's assertion or
answer its notices. The power port's ring records are not fuzzed yet.

## Limits

- **Not an independent review:** the same project wrote and reviewed this code.
- **Fuzzing time:** each target ran for minutes to about half an hour in a container with 4 CPUs. Long campaigns (days, with coverage reports) have not been run.
- **Not fuzzed:**
  - ACPI tables (from firmware).
  - USB descriptors and the USB class drivers (now in the ring-3 USB drivers).
  - smoltcp's own packet parsing (an upstream crate; it now runs in the ring-3 `netd` service).
  - AAC and HEVC beyond what the `media` seeds reach.
  - Font files.
- **System-call fuzzing limits:** it is random, without coverage feedback. Most children end up blocked in a waiting call and are killed after 3 seconds.
