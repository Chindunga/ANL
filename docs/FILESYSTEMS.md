# File systems: capability matrix

What each file system AuroraOS can open will do, which ones it installs to, and how every operation that a
file system cannot do fails. The AuraFS format is in [AURAFS.md](AURAFS.md); the parsers for other formats run
in the ring-3 file-system service (`fsd`) and are in `vfs/src/`.

## Installation and removable media

| Role | File systems | Why |
|---|---|---|
| System volume (installation target) | AuraFS v5 (v3 on disks from before 2026-12-26, until `disk upgrade`) | Owners, spheres, per-file encryption, journal and the System Integrity rules exist only there. The installer formats v3 |
| Second internal disk | AuraFS v5 or v3, AuraFS v4 (snapshots), either inside full-disk encryption (`fde`) | Same reasons; v4 is opt-in, for snapshots and reflinks |
| Removable and foreign media | FAT12/16/32, exFAT, ext4 (read and write); ext2/ext3, NTFS, ISO 9660, APFS (read only) | Exchange with other systems. Mounted under `/media/<name>`, admin-only until shared |
| Recognised but not opened | HFS+, XFS, Btrfs, Linux swap, unknown partition types | Named in `volumes` so the person knows what the disk holds; never mounted |

## Capability matrix

Y = yes, R = read only, – = not supported (the operation fails cleanly, see below).

| | AuraFS v5, v3 | AuraFS v4 | FAT12/16/32 | exFAT | ext4 | ext2, ext3 | NTFS | ISO 9660 | APFS |
|---|---|---|---|---|---|---|---|---|---|
| Read files and folders | Y | Y | Y | Y | Y | Y | Y | Y | Y |
| Create, change, rename, delete | Y | Y | Y | Y | Y | R | R | R | R |
| Long names | Y | Y | Y (VFAT) | Y | Y | Y | Y | Y (Joliet, Rock Ridge) | Y |
| Owners, spheres (Private, Shared, Public) | Y | Y | – (one rule per mount) | – | – | – | – | – | – |
| Access lists, extended attributes | Y | – | – | – | – | – | – | – | – |
| Quotas | Y | – | – | – | – | – | – | – | – |
| Per-file encryption | Y | Y | – | – | – | – | – | – | – |
| Full-disk encryption around it | Y | Y | – | – | – | – | – | – | – |
| Compression | Y (lz4, zstd) | Y | – | – | – | – | – (compressed files refused) | – | – (compressed files refused) |
| Snapshots, reflinks | – | Y | – | – | – | – | – | – | – |
| Crash consistency of Aurora's writes | Journal, copy-on-write | Journal, copy-on-write | Ordered, with a flush between: new clusters and the FAT, then the entry, then the old chain freed | The same, with the bitmap | Its own journal: each change whole or absent | – | – | – | – |
| Check (`check`) | Y | Y | Y | Y | Y | Y | Y | Y | Y |
| Repair | Y (`check repair`) | – | Y | Y | Y | – | – | – | – |
| TRIM of free space (`disk trim`) | Y | – | – | – | – | – | – | – | – |
| Secure removal (`shred`, `disk scrub`) | Y | – | – | – | – | – | – | – | – |
| Largest file through the file service | As the disk | Read as the disk, written 32 MiB | 4 GiB | As the disk | 16 TiB with 4 KiB blocks | As the format | As the disk | As the disk | As the disk |
| Most that is added to a file at one time | 32 MiB | 32 MiB | 24 MiB | 24 MiB | 24 MiB | – | – | – | – |

Online `check repair` refuses a target with live mappings, queued mapped-file writebacks, held files or in-progress streaming writes.
Root repair conservatively waits for all mappings in the visible tree, including mounted volumes. Close the relevant
applications and let pending writes sync; repairs of individual mounted volumes do not disturb unrelated mounts.
A damaged read-only filesystem may be repaired, but an explicitly read-only mount remains read-only.

Notes:

- ext4 is writable only with extents and without bigalloc, quotas, meta_bg, encryption, casefolding or inline
  data; a volume with any of these is mounted read-only and `volumes` says why.
- ext4's journal: Aurora writes every change to the volume's structures through it as one record (`vfs/src/jbd2.rs`, the
  format of Linux's jbd2): file data first, then the record, then its commit block, each flushed, and only then the
  blocks where they belong. A volume that Linux or Aurora was cut off from is put right at the mount, with the files
  Linux had marked as deleted while still in use. Mounted read-only, or ext3, it is read through the journal and nothing
  is written. What is free is counted from the group descriptors at each mount, as Linux brings the counts in the
  superblock up to date only when it is done. The journal stays open between changes and is closed by `sync`, eject and
  shutdown; a disk taken out without that is recovered by the next system. A journal on another disk, or
  one with fast commits in it, leaves the volume read-only; a damaged one, or a damaged superblock or group list, until `check repair`. Where
  the journal is comes from its inode, which must lead to none of the volume's own blocks and be like the copy in the superblock; otherwise
  either is only read, and nothing is written until the repair has chosen the one that is a journal. An ext4 volume without a journal is written in an order that
  keeps files whole; some space may be lost until a repair.
- When a write to an ext4 volume fails halfway, the volume is read again from the disk before anything else is done
  with it, so the change is there or not, as after a cut.
- FAT and exFAT: after a power cut, or a stick pulled out, each file is the old one or the new one. At worst some space is
  lost until a repair, and right after a rename both names may be there. Tested by cutting the power after every single
  write (`vfs/src/tests_cut.rs`). A drive that says it has flushed and has not is outside this.
- Files of any length are read in parts, and written in parts beyond 1 MiB, on every format (`vfs/src/parts.rs`,
  [ADR 0010](adr/0010-foreign-files-in-parts.md)). A file that is open stays what it was when it was opened, also after
  another program changed or removed it. One that is written shows when all of it is there; until then its clusters or blocks
  count as free on the disk, so after a cut nothing is left of it. The disk needs room for the old file and the new one,
  except on FAT: a short file that would not fit beside the old one takes its place, and a cut just then loses it.
  What cannot be read in parts is limited to 24 MiB: files kept inside ext4 inodes or NTFS records (they are far
  shorter), and what is added to a file at one time.
- NTFS files that are compressed or encrypted, and APFS files that are compressed, cannot be read; the rest of the
  volume can.
- AuraFS v4 drops access lists, extended attributes and quotas, which v3 and v5 have. See AURAFS.md, "Feature interplay".

## Unsupported operations: one rule

Every operation a volume cannot do fails with an error, never silently and never with a partial result:

| Situation | Error (`FsError`) | Shell message | Errno through the file service |
|---|---|---|---|
| A write, rename or delete on a read-only format or read-only mount | `ReadOnly` | "the volume is mounted read-only" | `Acces` |
| An AuraFS-only feature (spheres, access lists, attributes, encryption) on another format, or a v3-only feature on v4 | `Unsupported` | "not supported on this file system" | `Inval` |
| A file the parser cannot decode (NTFS compressed, APFS compressed, ext inline data over 60 bytes) | `Unsupported` | as above | `Inval` |
| A format feature that makes the whole volume unsafe to change | the volume is mounted read-only | `volumes` gives the reason | — |

A move or rename across volumes is not an error: the file service copies (a whole folder tree if need be) and
then removes the original.

The file service maps `ReadOnly` to `Acces` and `Unsupported` to `Inval` (`aush/src/files.rs`, `fs_errno`), so a
program cannot tell a read-only volume from a refused permission by the errno alone; the message says which.

Tested: the vfs host tests check refused writes on read-only mounts and formats (`read_only_mounts_refuse_changes`),
and the aurafs test
`snapshots_reflinks_quotas_and_acls_together` checks the v4 refusals.

## Concurrent access

All file operations go through one file service (the system service in the kernel's call layer), which handles one
request at a time, so no two operations interleave inside a file system. Between operations, these rules hold
(`aush/src/files.rs`):

- A file opened for reading is a snapshot taken at open. Later changes by anyone are not seen through that open
  file; a new open sees them.
- A file opened for writing stores nothing until it is closed, and then stores all its bytes in one operation
  (journaled on AuraFS). Two writers that overlap never mix their bytes: the last to close wins.
- Two appenders both keep their bytes, in the order they close.
- A file removed while open: readers keep their snapshot; a writer's close creates the file again.
- Whole-file locks (`CALL_FLOCK`, shared or exclusive) are the way to coordinate: another process's exclusive
  lock refuses changes to the file through the file service. MOVE, DUP and recursive DROP check the effective
  source/destination mutation subtree before the first slice; resumed jobs check the actual path again before
  each publication, source deletion or partial-destination cleanup. A lock acquired during a move may stop deletion
  and leave both copies; inspect retained files before retrying. A foreign volume can have aliases that cannot
  be resolved to stable identities through the current VFS API. Until identity-aware locking is available there,
  lock admission, waiting order and mandatory writes use the entire named mount as a conservative lock domain
  (unrelated files can conflict). Unlock still names the exact path and owning process.
  The Files desktop provider also checks its effective source/destination trees, including Trash and Put Back,
  without borrowing a user process's ownership of locks. Exclusive locks and writable shared or explicit
  writeback mappings cannot overlap in the same lock domain, even for the lock owner. New writable mappings
  return Again while an exclusive lock is held or waiting; existing mappings can sync and drain before the
  lock is granted. Pending shared writeback blocks exclusive admission until durable persistence or valid
  invalidation. A shared mapping that once had a writer is conservatively considered writable until its last
  reference disappears. Read-only shared mappings and ordinary private copies do not by themselves block
  exclusive admission. A new read-only shared mapping cannot reattach to writable or pending state when
  an exclusive request is waiting, to prevent readers from indefinitely delaying the writeback. Waiting
  lock requests expire before granting when their deadline is reached; the caller's current effective UID,
  path restrictions, account clearance and DAC and app permissions are rechecked at grant. Releasing an
  existing process-owned lock does not require continued file read access. Foreign mount-name domains
  are case-insensitive. If an unexpected exclusive conflict
  is detected during implicit writeback, the dirty copy is retained and shutdown/suspend may be refused.
  Restore and salvage check exclusive locks before their first slice and again before later writes.
  Restore without an explicit destination conservatively checks the source's parent, where the dated
  destination is created. Between two slices of a copy, a move or a restore others may write. The volume counts its
  changes and remembers what the newest were about (`aurafs/src/touched.rs`): one at a path that the job reads or
  writes, below it or above it ends the job, and so does one that nothing is known of (a repair, raw writes, too many
  at once). Logs and other people's files do not. On ext volumes a file can have several names, so there any change
  counts. Salvage and the disk upgrade compare the file itself, whose blocks they hold. If a restore target becomes
  locked or is changed, unpublished staging is
  discarded but a visible partial or replacement pathname is retained for inspection instead of being
  removed or overwritten. Restore destinations must be on the system volume (not under /media), outside the sealed /System
  tree and writable under the restoring caller’s current directory-creation permissions.
  Manual, scheduled and desktop backups preflight the backup configuration and whole named destination mount,
  including thinning, and recheck both during each slice. Scheduled work postpones while locked. A backup that
  encounters a new lock after publishing a snapshot reports the retained snapshot. Recursive ownership and
  inherited label/access changes check the affected subtree. Online repair and disk format upgrade check the
  entire visible tree for conflicting locks, while checksum upgrade also checks mapped state and requires
  non-reused revision continuity for each partially staged file. Unrelated edits may require retrying.
  Other direct internal kernel writers are not yet governed by this lock table.
- Watch registration and delivery enforce the current account, clearance, file read permission and path veil.
  Change notices retain the effective mutation-time label and DAC path readers (including ancestors); delivery checks current MAC and
  DAC as well. A vanished pathname is reported only as removal or move-away when its nearest surviving ancestor is readable.
  Revoked access suppresses notices queued under the old rule; watch registration does not hold the old admin bit.
  Native events with too many distinct historical ACL readers fail closed for non-admin watchers.
  Foreign mount events inherit the native /media directory's label. Overflow remains a generic rescan signal.
- The shell, the file service and Find use the same `Vfs` object: there is no second copy of a file system that
  could go stale. Foreign volumes are opened by the one `fsd` process, which keeps their caches (the FAT, the exFAT
  bitmap) and writes them back on `sync`, eject and shutdown.

Tested: aush `concurrent_file_access_has_defined_results` (all of the above) and
`byte_stream_files_snapshot_reads_store_writes_on_close_and_keep_labels`.

Mapped files (`mmap` with `MAP_FILE`) show the file as it was when it was mapped, also while their pages are still being
read; a mapping made to be written back is stored at `msync`. Two processes see each other's changes only with
`MAP_SHARED` ("Mapped files" in [KERNEL.md](KERNEL.md)).
