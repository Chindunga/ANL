# File systems: capability matrix

What each file system AuroraOS can open will do, which ones it installs to, and how every operation that a
file system cannot do fails. The AuraFS format is in [AURAFS.md](AURAFS.md); the parsers for other formats run
in the ring-3 file-system service (`fsd`) and are in `vfs/src/`.

## Installation and removable media

| Role | File systems | Why |
|---|---|---|
| System volume (installation target) | AuraFS v3 only | Owners, spheres, per-file encryption, journal and the System Integrity rules exist only there. The installer formats v3 |
| Second internal disk | AuraFS v3, AuraFS v4 (snapshots), either inside full-disk encryption (`fde`) | Same reasons; v4 is opt-in, for snapshots and reflinks |
| Removable and foreign media | FAT12/16/32, exFAT, ext4 (read and write); ext2/ext3, NTFS, ISO 9660, APFS (read only) | Exchange with other systems. Mounted under `/media/<name>`, admin-only until shared |
| Recognised but not opened | HFS+, XFS, Btrfs, Linux swap, unknown partition types | Named in `volumes` so the person knows what the disk holds; never mounted |

## Capability matrix

Y = yes, R = read only, – = not supported (the operation fails cleanly, see below).

| | AuraFS v3 | AuraFS v4 | FAT12/16/32 | exFAT | ext4 | ext2, ext3 | NTFS | ISO 9660 | APFS |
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
| Crash consistency of Aurora's writes | Journal, copy-on-write | Journal, copy-on-write | Ordered: new clusters, then the entry, then the old chain freed | Ordered | Ordered, not journaled | – | – | – | – |
| Check (`check`) | Y | Y | Y | Y | Y | Y | Y | Y | Y |
| Repair | Y (`check repair`) | – | Y | – | – | – | – | – | – |
| TRIM of free space (`disk trim`) | Y | – | – | – | – | – | – | – | – |
| Secure removal (`shred`, `disk scrub`) | Y | – | – | – | – | – | – | – | – |
| Largest file through the file service (to read: AuraFS files may be longer) | 32 MiB | 32 MiB | 32 MiB (4 GiB on the format) | 32 MiB | 32 MiB | 32 MiB | 32 MiB | 32 MiB | 32 MiB |

Notes:

- ext4 is writable only with extents and without bigalloc, quotas, meta_bg, encryption, casefolding or inline
  data; a volume with any of these, or whose journal needs recovery, is mounted read-only and `volumes` says why.
- NTFS files that are compressed or encrypted, and APFS files that are compressed, cannot be read; the rest of the
  volume can.
- AuraFS v4 drops access lists, extended attributes and quotas, which v3 has. See AURAFS.md, "Feature interplay".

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
  lock refuses changes to the file through the file service.
- The shell, the file service and Find use the same `Vfs` object: there is no second copy of a file system that
  could go stale. Foreign volumes are opened by the one `fsd` process, which keeps their caches (the FAT, the exFAT
  bitmap) and writes them back on `sync`, eject and shutdown.

Tested: aush `concurrent_file_access_has_defined_results` (all of the above) and
`byte_stream_files_snapshot_reads_store_writes_on_close_and_keep_labels`.

Mapped files (`mmap` with `MAP_FILE`) show the file as it was when it was mapped, also while their pages are still being
read; a mapping made to be written back is stored at `msync`. Two processes see each other's changes only with
`MAP_SHARED` ("Mapped files" in [KERNEL.md](KERNEL.md)).
