# GPT parallel development

The shared integration branch is `GPT`. It is based on the original `claude` development history.
Do not rewrite, force-push, or reset this branch: each development stream must preserve the other's commits.

- **Graphics and desktop:** graphics API, compositor, visual design, desktop toolkit, animations and rendering.
- **Kernel and assurance:** process/scheduler, memory isolation, driver recovery, storage, power, boot, updates,
  service brokers, fuzzing and regression tests.
- **Cross-cutting interfaces:** read the current branch head and reconcile any overlapping edits before publishing.
  Use an expected-head lease and a non-force fast-forward. If the head has moved, inspect the diff and rebuild the
  commit on the new head; never revert another stream to recover the lease.
- **Branch policy:** the repository keeps only `main`, `claude` and `GPT`. All GPT development streams
  (including graphics and security) integrate directly into `GPT`. Do not create or recreate temporary
  development or verification branches.
- **Verification:** identify each integrated checkpoint by its immutable commit SHA and Actions run ID.
  Allow active verification jobs to finish; a newer pending run may replace an older pending run.
  If a checkpoint is skipped, verify the latest integrated descendant and record the result.

## Branch consolidation

The six former `GPT-verify/*` snapshots were identical to or ancestors of
`2e6257fe221c13341ea711636751b6a88aaa5482`; they contain no unique commits.
The historical `fix/aurafs-fde-kdf-ci` tip `9ae14e017ed7d359b278bb4ec737f383c927d399`
is joined as a merge parent, retaining its two unique commits. Its KDF regression
and FFmpeg dependency fixes are already in the integrated GPT source; the current
source tree is retained rather than replaying obsolete implementations.
The original Claude development tip is `e82311b50a5f61f18e6d1727a0f4f62ee013a1f0`.

## Checkpoints

- Security checkpoint `f69859672965a5f76fe47cf7b7811e8bff16f66f`: host tests, QEMU smoke, and fuzz workflows
  all completed successfully.
- `39df5d222485f542e7a192341da5580cbf7c1712`: exact cached package authentication rebased onto the parallel
  graphics commits. A later graphics push canceled its branch-specific CI; verify it as part of the next integrated
  snapshot.
- `7d2b8c9`: bounded VFS tree traversal, strict leaf names and filesystem daemon transfer accounting.
  The independent snapshot passed the UEFI compile, Clippy, dependency, documentation, filesystem fuzz and
  eight overflow QEMU suites. Its standalone host runner could not link the filesystem ABI's dependency;
  the harness and workspace coverage were corrected. The hostile-driver suite missed one fault record.
- `3853b4f` and `65080db`: exercise filesystem and update IPC validators from their owning host crates,
  check reconnected filesystem daemon identity, and keep foreign read-only formats read-only.
- `32513ef` and `97ade69`: validate application-surface source and destination ranges before transfer;
  enforce consecutive desktop provider sequences, exact encoded reply lengths, a 120-second absolute
  command deadline, 4096 provider calls per command and authorized picture geometry. Desktop IPC adds
  validation helpers, not a wire-layout change; the desk IPC protocol version stays unchanged.
- `c1ecae5` and `17318f4`: exercise stale DMA before a restarted driver gets new allocations, separate
  denial probes in time and report VT-d fault-record overflow. Serial evidence showed subsequent
  instances denied both the out-of-range and stale addresses; the first missing fault record is not
  proof of access or proof of denial. The independent hostile-driver retest passed on the media snapshot; the integrated `ed1804b` checkpoint also passed.
- `41726e3` and `30e6c4b`: provider calls are denied for detached desktop commands; during a
  fast-user handover the departing desktop may only query the switching state. Keep parked
  surfaces attached to their original daemon, with no background delivery of foreground input.
  Revoke transient drag-and-drop file-read grants on lock, handover or desktop death; surface
  presentation is not reported for a hidden session. A QEMU session regression exercises window
  retention and foreground input routing; it passed in the later integrated `ed1804b` checkpoint.
- Integrated checkpoint `ed1804b405ec914782891b53c83601e91d9330e0`: host workflow 52167785501 and QEMU workflow 52167785521 passed on the separate verification snapshot; the shared-branch host, QEMU and fuzz workflows (52167758028, 52167758015, 52167758016) also passed. This includes the print protocol documentation correction and power/speech transport changes.
- Physical validation, independent security review, alias-aware shared mappings of foreign filesystems and release
  readiness remain open. A passing virtual-machine test is not a substitute for physical hardware testing.

See [RISKS.md](RISKS.md), [KERNEL-INVARIANTS.md](KERNEL-INVARIANTS.md), [SECURITY-REVIEW.md](SECURITY-REVIEW.md)
and [BOOT-RECOVERY.md](BOOT-RECOVERY.md) for subsystem constraints.

The desktop provider is still a privileged broker for the foreground person's session. These changes do not
provide a trusted input path against a malicious sign-in UI; the no-park low-memory sign-in path still needs
separate isolation review. A parked app that exits has its window reaped when its desktop is next shown,
without making provider calls in another person's context.

Display IPC bounds cursor, viewport and lifted-window coordinates before forwarding them to a driver. The
in-kernel fallback validates media picture dimensions and uses fallible allocations, just like the remote
path. The GPU damage calculation independently checks or saturates signed coordinates.

Media IPC requires a stable decoder sound-ring address, whole-page producer positions and known sound
operations. The kernel validates picture extents before publishing every frame; wallpaper bounds are enforced
in both the kernel and decoder, and picture/audio-copy allocations are fallible. Visualizer samples are finite
normalized values. These are validation changes only; the media control block layout and version are unchanged.

The print broker binds queued job visibility and notifications to a trusted caller UID. Normal users see
only their jobs; unknown job ownership fails closed. Job and metadata queues have byte/count caps, and an
unacknowledged request ends the unresponsive daemon after 30 seconds. The print IPC version is now 5:
status publication uses an odd/even generation so the kernel does not settle or expose a half-written row.
The exact post framing and explicit terminal-state parser are covered by host unit tests.

### Power transport follow-up

- Retained replies count against the same per-client and global power ticket budget; queue accounting includes a batch being drained. Keep lifecycle events ordered and restart a wedged or inconsistent powerd instead of silently dropping state. The daemon's shared-memory layout and kernel-owned counters are validated throughout attachment; protocol versions 1–3 remain supported.
- These are bounded failure/restart rules, not proof of crash-safe power delivery. Real ACPI, thermal, battery and suspend/resume hardware validation remains outstanding.

### Accessibility transport follow-up

Speech protocol 2 validates fixed disjoint buffers and page-aligned PCM cursors; the announcement metadata has a sequence counter. Failed sends do not replace the expected announcement. Invalid mappings end the daemon and audio underruns stop the card rather than looping the prior audio. The kernel and speech daemon are shipped together at this protocol version. Test coverage is transport arithmetic plus existing QEMU voice integration; physical audio codec tests are still required.

### Clock transport follow-up

- Time-service configuration generations reject stale network samples and wait reports; exact, daemon-bound manual requests expire after 30 seconds and are invalid when network time is enabled. Failed sends do not create manual authority. NTP validates turnaround and aggregate uncertainty and bounds consensus input. Matching kernel/daemon builds are required for the revised line protocol.
- This is not NTS or a trusted-clock implementation. A hostile on-path server can still make internally consistent unsigned NTP replies. Physical RTC and clock rollback policies need separate validation.

### Shared mapping allocation follow-up

- Shared cache snapshots propagate a fallible copy error instead of substituting stale disk bytes. Pending dirty entries remain in the retry queue if snapshot or mapping-view allocation fails. A file mapping reserves its eventual pending slot at creation, before taking ownership of frames, so the last detach does not need to allocate the queue. Object IDs cannot wrap and alias earlier objects. Host VFS tests distinguish cache OOM from a legitimate cache miss and preserve the underlying permission check.
- These changes do not enable shared mappings of foreign filesystem layouts: their aliases and incarnation identities still require a separate design.

### Native mount incarnation binding

Explicit mapped writeback on native mounted AuraFS now binds the mount generation, inode and creation timestamp (rather than the mount generation alone). A mismatch or missing path revokes the existing binding. Native mapping support is a capability implemented by the native backend, not a filesystem-name string. Encrypted-native regression coverage exercises replacement inside a mount without relying on the VFS invalidation hook; foreign shared/explicit mappings remain deliberately unsupported.

### Online repair barrier

`check repair` now enters the VFS repair barrier instead of reaching directly into filesystem backends. A live binding, shared cache/pending entry, or a native held file blocks repair; the root conservatively checks the whole visible tree. Damaged read-only volumes can still be repaired, except mounts explicitly marked read-only by policy. Host tests cover explicit bindings, held files and pending cache state. Offline repair remains available for an unmounted system image.

The repair barrier is also enforced by AuraFS, FAT, exFAT and ext repair backends. Both open held-file snapshots and incoming streaming files pin units unknown to the on-disk allocation map, including a just-started zero-length upload; repair cannot reclaim them. This also protects direct backend use and fsd-managed foreign volumes. Tests cover the root and FAT-held/incoming paths.

### Account-wide channel quota regression

`chantest` now exercises the 128-channel ordinary-UID quota across four children (mailbox coordination adds no channels). The parent has its own free handle slots; allocation must fail at account capacity and succeed after a worker exits. The QEMU process suite (including its overflow-check variant) requires both results. System/admin UID runs skip this particular regression. Both process-suite checks passed on `2e6257fe221c13341ea711636751b6a88aaa5482` (Actions run 52234659267, jobs 161530117993 and 161530118529); the ordinary run's Process suite step and the overflow process job completed successfully. The broader QEMU run was still in progress when these checks were recorded.
