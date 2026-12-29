# Cross-volume asynchronous move/cleanup data-loss audit

Base: Chindunga/ANL GPT @ 3f2f0ca4423b5d091c3f6180d0d8c62fcdd64fbd.
Status (2026-12-28): guarded transfer implementation staged, with regression tests integrated into the normal suites. Runtime verification is pending CI (Rust toolchain absent locally). Original evidence is retained below.
The [regression patch](vfs-move-regression.patch) is an opt-in reproduction against the audited source; it is not applied to production code or the passing CI suite. The historical patch is for the original audited base only; do not apply it to the new implementation.

## Evidence

- `aush/src/jobs.rs`: Work::Copy is intentionally resumed in SLICE_MS=20 slices; `job_once` removes/reinserts a job and `jobs_pass` allows other requests/jobs to proceed. The VFS is serialized only within one operation (FILESYSTEMS.md, Concurrent access), not over the lifetime of a move.
- `vfs/src/copying.rs`: after `left.pop()` is exhausted, `part()` sets `copied` and pushes the source root into the recursive removal queue (rather than the objects actually copied). `remove_one()` lists the current directory and removes its children regardless of whether they were copied. `fail()` likewise pushes the destination root into recursive cleanup, so unrelated destination additions may be lost. `write_file()` and `finish()` replace files; a destination path becoming occupied after initial existence checking can be overwritten. The path is not revalidated against a successful copy before source removal.
- `aush/src/jobs.rs:copy_step()` MAC checks `k.next()` and `k.removes()`; `Copying::removes()` returns a path only when `only` is true, so move cleanup's later recursive deletion does not have the same per-entry authorization as the copied entries.
- `kernel/src/fslock.rs`: locks are exact-path, per-process, explicitly acquired/sometimes mandatory through the file service, not automatically acquired over subtree by move jobs. They do not protect direct volume or mapped-memory mutation, nor detect aliases.
- `vfs/src/changes.rs`: root and foreign watch logs work only while a watcher is enabled; `take_changes()` destructively drains both, logs can overflow, `changed_unseen()` merely marks loss while tracking, and changes are post-operation notices. `kernel/src/calls.rs:track_as_needed()` enables/disables these logs based on desktop or watcher activity. They cannot be a stable revision guard.
- `vfs/src/lib.rs:stat()` foreign metadata exposes inode=0 and ctime/mtime from coarse mtime. Native binding origin includes inode and ctime but is only a pathname-incarnation token for mappings, not a content revision. Foreign pathname aliases cannot be distinguished by normalize or case-fold alone.
- `aurafs/src/lib.rs:commit()` bumps journal_seq for any committed write. It can provide a coarse native root snapshot change signal, not a subtree revision; unrelated logs/updates can bump it. It does not detect unsynced shared mapped-page writes. Foreign volumes do not expose an equivalent mandatory mutation generation.
- `vfs/src/lib.rs` exposes `pub root`, `pub mounts`, `pub Mount::vol`, and direct volume writes (`write_boot_setting`, `write_slot`). `aush/src/backup.rs` passes mutable volume references directly into backup making, restoring, and other operations. A counter added only to VFS write/remove/rename or note() therefore misses relevant changes. Direct volume repair, fsd restart, and failures after partial metadata publication need fail-closed invalidation too.
- Current mount numbers differentiate a mount from an earlier volume under the same path, but do not distinguish mutations within a mount. The counter is not a content-generation token. Holding a file provides a read-only snapshot, not assurance that the live path is still that version.

## Implemented authorization safeguard

The subsequent narrow patch exposes pending source traversal/deletion from a completed move to the existing aush MAC check. Permission denial or cancellation stops further source removal while preserving the completed destination copy, including when an earlier source entry has already been removed. It does **not** establish file-version or destination ownership, so the four race regressions below remain outstanding. Rust execution of the three new safeguard tests is still awaiting CI.

## Reproduction cases

On a scratch checkout of the recorded base, use `git apply docs/vfs-move-regression.patch` (or apply the four tests manually if the audit document is not present on that snapshot) and run the vfs host tests. The patch is intentionally not applied to regular CI. Existing behavior can delete a newly added source child, a source version written after copying, the only original after a destination is independently removed, or an unrelated destination child during cancellation cleanup. These tests expressed desired safe behavior on the old base; equivalent regressions are now part of the normal VFS suite.

1. Start a move of a native tree to FAT, step until `j.copied` is true, create another source child, finish. The old code enumerates/deletes it although destination never received a copy.
2. Move a file, step until copied, overwrite source at the same path, finish. The second traversal removes the new source version.
3. Move a file, step until copied, remove the new destination while still in the copy job. The source is then deleted despite there being no remaining copy.
4. Start a recursive copy until its destination folder exists, create a second writer's file under that folder, cancel. Cleanup traverses and removes a file the job never created.

Re-run using both native and FAT/exFAT directions, long held files, mount eject/replacement, path aliases, and actual kernel job interleavings.

## Required fail-closed design contract

1. Maintain a bounded manifest of objects actually copied, created, and durably published. Include source/destination object type, canonical stable identity and mount incarnation, content revision, and job-owned destination publication identity; not merely a string path. Cap entry count and aggregate memory (e.g. 16 MiB total, explicit try_reserve); do not hold every snapshot indefinitely.
2. Provide a mandatory, non-reused mutation/version guard at actual filesystem mutation boundaries. Native root direct/deref operations and every foreign mutation (including backup/restore, repairs, fsd failure/restart, failed operations that could have published metadata) must pass that boundary. Foreign identity must account for aliases such as FAT short/long/case names; if identity cannot be established, fail safely instead of guessing. A coarse per-mount mutation epoch can be a conservative fallback only when all actual mutation entry points are observed, with each job advancing its own expected epoch for its own operations.
3. Before any create/finish, atomically recheck destination absence/ownership to avoid overwriting concurrent creators. Recheck the source snapshot validity during long copies. Publication and identity capture must occur in the same serialized step.
4. Before deletion, require source and durable destination versions still correspond to the manifest. Never recursively enumerate a live source a second time: process the manifest in postorder; remove directories only when empty, leaving late children untouched. Keep the corresponding valid destination copy whenever any source entry has been removed. A mismatch, authorization change, unknown mutation, or unplug must return an error and preserve files; never report successful move.
5. Failure/cancellation cleanup must remove only job-owned destination instances, never fresh occupants or descendants. Keep the unidentifiable entries.
6. Dirty/shared mapped pages can be modified asynchronously by application CPUs. A move should refuse or synchronize mapping-held source/destination trees before enabling destructive removal, and preserve the guard until deletion. VFS's `mapped_tree` could be part of that check but a single check is not a lock against later mappings.
7. Every delete still needs DAC/MAC and mandatory-lock checks. Do not treat the copy phase permission check as permanently valid.
8. Preserve sliced execution. Synchronously re-hashing a potentially enormous file under the BSP/VFS lock would stall other requests for an unbounded time. Use immutable snapshot/guard identity for long files, or bounded streaming comparisons plus a mandatory generation check at final removal. Merely matching size/mtime, inode or a digest from an earlier step is insufficient.

A removal manifest by path alone could mitigate the first repro but still deletes a same-path replacement or source whose destination is gone; it would create a misleadingly incomplete fix. Existing watch logs cannot safely replace the version/ownership layer. Implementing the architecture requires coordinated VFS, AuraFS, foreign volume/FSD, page-cache/locks, and job changes with integration tests. Avoid landing a partial mitigation that is described as a full data-loss fix, or globally disabling long working moves pending this design.


## Guarded-transfer implementation (GPT, 2026-12-28)

- Every transfer captures native/mounted storage incarnations and checked mutation revisions, plus a mapping-binding revision; every slice revalidates them before touching paths. Native revisions originate inside AuraFS, including direct root edits, fresh writes, repair and key changes. Foreign mounts are wrapped at mount time, so direct users of Mount.vol are covered too.
- The manifest records only successfully created destination objects. It is bounded to 65,536 entries and 16 MiB of path bytes with fallible vector reservation. Destination absence is checked at creation and again before publishing streamed writes. Missing listed source children are errors, not silently skipped.
- Cross-volume move flushes the target before source deletion. Removal is in reverse publication order, checks both objects and storage continuity, and never enumerates the live source anew. Error and cancellation cleanup can remove only recorded destination entries; uncertainty preserves the destination and returns Busy. Once deletion begins the complete destination is never rolled back.
- The remote filesystem daemon exposes its restart epoch and cannot silently reconnect during a guarded slice. Backend replacement changes the wrapper incarnation. Failed synchronization or uncertain I/O poisons ownership proofs until remount.
- Existing page-cache/writeback bindings on either tree cause refusal. New bindings, even if transient between slices, advance the mapping revision. MAC/DAC checks remain in place; shell reports a distinct conflict rather than the self-move message.
- Normal unit suites include source additions/removals and same-path replacement, destination replacement/insertion/removal, competing copies, mount replacement, long-file races, partial deletion and cancellation, transient mappings, and direct native/foreign mutation tests.

### Residual constraints

This is a guard, not a transaction across two devices. (Since the merge into `claude`, unrelated edits do not cause a Busy any more: see "What a change was about" below.) Partial or complete destination data may remain intentionally. The caller should inspect retained copies before retrying. There is no automatic merge or overwrite policy. A successful destination flush relies on the device/backend honoring its durability contract. Independently writable hardware/device aliases (including malformed overlapping partitions), malicious media and physical removal after deletion are outside that contract. Mandatory file-lock integration across shell jobs and kernel callers, case/alias-specific identity checks for more permissive concurrency, and destructive power-loss and real-device tests remain additional work. Do not equate the new in-tree tests with verified hardware or runtime results.

### CI follow-up: foreign link payload size

The host suite at 94fd333 passed all new guarded-copy/move regressions, but failed the pre-existing `tests_parts::long_files_go_from_disk_to_disk` regression: an ext4 symbolic link's metadata size is the link text length, while `read`/`hold` return its referenced file. A non-destructive foreign copy now records the actual payload length (including for rollback) and can stream the referenced file as before. A destructive move still refuses a mismatched size: the generic Volume interface cannot distinguish a symbolic link from a short/corrupt read. Native sizes must still agree. Added an independent mock-backend regression for both whole-file and streamed payloads, verifying that no unproven source can be deleted. Full CI is pending this follow-up.

### Mandatory file-service locks and additional fault injection

Sliced copy/move/removal now exposes the actual mutation to the file service's exclusive-lock policy before each write, publication, deletion and cleanup. The first synchronous slice and same-volume directory renames are checked against the effective mutation subtree; resumed jobs use their calling process identity (or no user lock ownership for abandoned jobs). Because foreign path aliases cannot yet be proved, lock admission, waiting fairness and mandatory writes conservatively use the named mount as one lock domain. Explicit recursive removal is terminal on error. New tests cover locks acquired during copy/deletion/cleanup, alias fairness, stale backend epochs and failed destination flushes. Direct/non-file-service writers and mapped writeback still require further policy integration; see FILESYSTEMS.md.


### Partition alias boundary

Partition discovery now rejects an entire MBR or GPT table if any occupied extents overlap, are empty, wrap or exceed valid device/metadata bounds. Adjacent extents and original partition numbering remain valid. Unknown and extended-container regions participate in validation, and kernel swap allocation and mounting share a single checked partition table. The image-inspection tool also refuses malformed tables instead of trying a whole-disk fallback. Damaged GPT signatures cannot designate blank media, and automatic root selection additionally samples the tail block. The latter is a conservative sample, not proof that every sector is blank.

Added synthetic MBR/GPT overlap, adjacency, geometry and missing-protective-entry regressions. This closes table-defined overlapping views, not hardware multipath aliases, external disk writers or GPT CRC/backup-table consistency. Full validation of the new code is pending CI.


### Desktop file operations

The Files provider now preflights source and destination mutation subtrees for its synchronous operations and first job slice, with no inherited process lock ownership. Trash and Put Back check the actual collision-suffixed path and any directories to create before tagging or moving an object. Modified trash-origin metadata cannot start an untracked cross-volume restore job. The resumed job policy also applies to desktop work. Added four regressions; mapped memory and internal maintenance/backup writers still require separate integration.


### Writable mappings and lock admission

On the GPT branch, host tests, fuzzing and QEMU smoke passed at `81f0c65` before this follow-up.
The lock table now rejects exclusive admission or conversion while a live writable shared mapping,
explicit writeback binding or pending shared writeback overlaps its domain. An exclusive waiter bars
new writable mapping admission, but existing writeback can drain; the grant rechecks mapping state
and access. Held exclusive locks block writable mapping admission even for the same PID. A defensive
check in periodic, suspend and shutdown writeback retains dirty data if a conflict nevertheless exists.
The same named foreign mount is one case-insensitive lock domain. A native lock query conservatively
includes descendants; shared objects retain their writer marker until the last reference disappears.

Added host regressions for lock conversion, waiting/withdrawal/timeout, alias domains, binding lifetime
and writable cache state. The locktest QEMU program now exercises both admission directions, read-only
and private maps, dirty implicit writeback, explicit sync ahead of a waiting lock and final grant.
The changes require fresh host and QEMU verification; the baseline's successful runs do not prove
the new code. Direct internal kernel and backup writers remain a separate mutation-policy gap.


### Lock admission follow-up

The hardened kernel compiled at `adcc3f7`, but Clippy rejected an explicit drop of a non-Drop
reference wrapper; the session borrows now end at a lexical scope. Independent of that lint,
read-only shared mappings could prolong a writer-sticky cache object or reattach a pending dirty
object while an exclusive waiter was queued. New read-only admissions now refuse that combination
with Again; read-only mapping under an otherwise uncontested exclusive lock is still permitted.
Housekeeping expires finite waits at their deadline, even if it first observes the mapping drained
after that deadline. Initial locks check MAC clearance and queued grants check effective identity,
path limits, current DAC, clearance and app permissions. Unlocking one's own exact-path lock remains
available after read permission is narrowed. Added host and QEMU regressions for the additional
conditions. Fresh verification is required.

### Backup, restore and maintenance boundaries

The backup setup/configuration, manual and scheduled backup, restore, online repair, salvage and
checksum-upgrade write paths now respect exclusive locks at first entry and, where sliced, before
each later mutation. Desktop/scheduled work uses no user lock ownership. Backup jobs use the whole
named destination mount and configuration record for checks, postponing scheduled starts on
conflict. Restore checks the intended native subtree; a new lock or an intervening native
volume revision discards unpublished work without deleting an unproved partial pathname.
Salvage and checksum upgrade also validate the non-reused native revision before publishing
a staged inode. Recursive ownership, label and inherited access changes check affected trees. Native restore now validates
the requesting user’s destination creation permissions, rejects protected /System and mounted /media
paths, and refuses existing directories instead of changing their attributes.
(The coarse restore and salvage revision checks stopped work on unrelated filesystem edits; they no longer do.) Checksum upgrade instead discards stale staging, re-examines the
current inode, and restarts it only if it still needs sums. A concurrent checksummed write is kept.
Progress and transient handle numbers are bound to one mount; an unrelated mount cannot resume
or cancel another mount's staging. Repeated edits may postpone conversion of an old file. Added host regressions for backup postponement, mid-job locks, restore replacement
and cancel, salvage ABA, checksum upgrade concurrent target and unrelated mutations, and cross-mount
handle ownership. The existing power-cut fixture uses a read-only device reference to count remaining
writes, so observing that count no longer invalidates the native revision. Direct kernel/system writers,
hardware aliases and out-of-band modifications still need separate policy work. These changes
require a new verification run.

### Delayed writes and event visibility

Checksum conversion now safely releases and retries stale native staging, and uses a
mount-local incarnation rather than the numeric handle alone. Backup reads, restore
writes and salvage handles likewise belong to the mount that opened them; another
mount must not consume or release colliding handles. Restore reports an existing
destination only when it is visible to the caller; creation still requires ordinary DAC.

File watches snapshot mutation-time inherited labels and traversal authorization,
then recheck the live account, credential, channel group, path veil, app permissions,
MAC clearance and DAC before notification. Removal and move-away notices for absent
paths require a readable surviving ancestor and do not bypass unreadable replacements.
Historical ACL reader snapshots are capped and fail closed if the cap is exceeded.
The global overflow signal and move-cookie timing can still expose coarse activity;
cross-core process permission changes are not yet atomically coupled to delivery.

Background microphone recordings check exclusive locks and writable mappings before
admission and final publication. The kernel writer never owns any process's lock. Existing recordings are not
truncated on admission or deleted when microphone initialization fails; only a
newly created placeholder may be removed on that immediate failure. A delayed
recording does not yet hold a destination identity reservation across unrelated
filesystem operations. Application logs check the generated active file and rotated destination, including
when a damaged tail requires rotation; refusal leaves the protected output intact.
Kernel-internal service fallback logs, crash retention, persistent network configuration
and raw device or hardware aliases need explicit separate mutation policy.

### What a change was about (merge into `claude`, 2026-12-29)

The storage-wide guard ended nearly every long transfer on a computer in use: each line in a log on the system disk was
a change between two slices. The revision stays as it was, and with it every place that counts one. New is a bounded
record of what the newest changes were about (`aurafs/src/touched.rs`, 512 entries, 64 KiB of paths), kept by AuraFS
itself, by the wrapper around each mounted volume and for mapping bindings.

- When the revision is another one at the start of a slice, the transfer goes on only if every change since then is in the
  record, without a gap, and none was at its source or destination, below them or above them.
- Whatever does not say what it is about leaves a gap, and so ends the transfer as before: repairs, checks, raw device
  access, key rotation, a restarted file server, quota changes, failed writes, a record that ran over.
- Staging that is not published, unlocking a key and starting the disk again after sleep change no path.
- On FAT and exFAT names are compared without regard to capitals, and a name with `~` counts as any name. Ext volumes
  have links, so there every change still ends the transfer.
- Salvage and the checksum upgrade compare the inode, with its list of blocks, with the one they hold. Held blocks are never
  given to other contents, so an equal inode is the same file with the same contents.
