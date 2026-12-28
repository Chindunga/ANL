# AuraFS on-disk format

AuraFS is AuroraOS's own file system. It is not ext4 or APFS. It is a
simple extent-based design whose key idea is that ownership and visibility are
part of every inode: each node lives in a sphere (Private, Public or System),
and access checks happen in the file system itself, not in a layer above it.
All integers are little-endian. The block size is 4096 bytes.

## Volume layout (v1 to v3, v5)

| Blocks | Content |
|---|---|
| 0 | Superblock |
| 1 | Recovery superblock (v3 and newer) |
| 2 .. 1+B | Allocation bitmap (1 bit per block, B = ceil(total / 32768)); v1/v2 start at block 1 |
| next .. +I | Inode table (128-byte inodes, 32 per block) |
| next .. +J | Journal (v2): one header block + staging blocks, J = total/32 clamped to 16..505 |
| rest | Data: file contents, directory records, overflow extent blocks |

The inode count is about one inode per 8 blocks. Inode 0 is unused, and inode 1
is the root directory `/`.

## Superblock (block 0)

| Offset | Size | Field |
|---|---|---|
| 0 | 8 | magic `AURAFS\0\x01` |
| 8 | 4 | version: 5 for new volumes; 3 has no sums in files; 4 has snapshots (opt-in); v2 has a journal, v1 does not |
| 12 | 4 | block size (4096) |
| 16 | 8 | total blocks |
| 24 | 4 | inode count |
| 28 / 32 | 4+4 | bitmap start, bitmap blocks |
| 36 / 40 | 4+4 | inode table start, inode table blocks |
| 44 | 4 | first data block |
| 48 | 4 | root inode (1) |
| 52 / 56 | 4+4 | free blocks, free inodes |
| 60 | 4 | mount count (format counts as mount 1) |
| 64 | 8 | creation time (seconds since 1970) |
| 72 | 32 | volume label (UTF-8, zero padded) |
| 104 | 8 | volume serial |
| 112 | 4 | state (1 = clean) |
| 116 / 120 | 4+4 | journal start, journal blocks (v2) |
| 124 | 8 | journal sequence: transactions committed (v2) |
| 132 | 4 | journal replays performed at mount (v2) |
| 136 | 1 | volume compression: 0 none, 1 LZ4, 2 Zstd (v3) |
| 508 | 4 | CRC-32 (IEEE) of bytes 0..508 |

`probe()` only checks the magic. Version 3 reserves block 1 for a checksummed
copy of the superblock that is written at format time and is never a journal
write destination. If the primary fails validation, mount uses the backup
geometry, replays a valid committed journal, and rewrites the primary. Without
a replayable journal, diagnostic counters can restart from the backup; free
counts are recalculated. This does not repair damage to both copies, or add
a backup to an existing v1/v2 volume. New volumes are v5, and `disk upgrade` makes
a v3 volume one. There is no such way from v1 and v2.

## Inode (128 bytes)

| Offset | Size | Field |
|---|---|---|
| 0 | 1 | kind: 0 free, 1 file, 2 directory, 3 app bundle |
| 1 | 1 | sphere: 0 Private, 1 Public, 2 System |
| 2 | 2 | flags: 1 encrypted, 2 packed, 4 sealed block by block, 8 blocks end in sums (v5) |
| 4 | 4 | owner uid (0 = admin) |
| 8 | 8 | size in bytes |
| 16 / 24 | 8+8 | ctime, mtime |
| 32 | 4 | link count (1) |
| 36 | 4 | number of extents |
| 40 | 48 | 6 direct extents: (start u32, length u32) |
| 88 | 4 | overflow block (0 = none): u32 count + up to 511 more extents; the last 4 bytes are its CRC-32 (0: written before 2026-12-26, not checked) |
| 92 | 4 | parent directory inode. It decides: an entry of another folder for this inode is not followed |
| 96 | 8 | uncompressed file length when it is packed (v3) |
| 108 | 4 | attribute block (0 = none): access list and extended attributes (v3) |
| 112 | 4 | stamp of the last writing of the whole file, when its blocks end in sums (v5) |
| 116 | 8 | sums of its last block (v5) |
| 124 | 4 | CRC-32 of bytes 0..124 |

Files are allocated as runs of contiguous blocks (extents). The allocator
prefers the smallest single run that fits, otherwise it takes larger runs
first to limit fragmentation.

## Directory records

A directory's data is a packed list of records:

| Size | Field |
|---|---|
| 4 | inode number |
| 4 | FNV-1a hash of the name (checked before comparing bytes) |
| 1 | kind (copied from the inode, so listings don't need extra reads) |
| 1 | name length (1..255) |
| n | name (UTF-8, no `/`) |

## Sums of what is in files (version 5)

Every block of a file that is not encrypted ends in 8 bytes of checksums (`aurafs/src/checked.rs`, why:
[ADR 0012](adr/0012-aurafs-sums-in-files.md)):
- A full block has 4088 bytes of the file, then the sums. In the last block they follow what there is. `size` in the inode
  counts them; programs are told the length without them. Of a packed file, the packed bytes are what has sums.
- They are two CRC-32C, one over the even words of 8 bytes, one over the odd ones. Both begin with the inode number, the number
  of the block in the file, and the stamp. The stamp is a new number for each writing of the whole file; an append keeps it.
- The sums of the last block are in the inode as well, since an append writes that block again under the same stamp.

What that shows, whenever a block is read, whole file or part:

| On the disk | A read says |
|---|---|
| one wrong bit | the right data; the block is written once more (`AuraFs::healed` counts them) |
| more wrong bits, a lost sector, noise | `Corrupt`, for that block only |
| a block of another file, or of another place in this one | `Corrupt` |
| an earlier version of the block, because a write was lost | `Corrupt` |

They are against faults. Somebody who writes to the disk can make sums that fit; see [STORAGE-CRYPTO.md](STORAGE-CRYPTO.md).
Encrypted files have none, as their seals show all of this. An empty file has no block and no sums.

**Finding damage.** `check files [folder]` reads every file its caller may read, a part at a time (`vfs::Reading`), and names those that
cannot be read. For an administrator the system disk's cache is emptied first, so it is the disk that is read. It counts the
encrypted files of people who are not signed in, and files without sums.

**Finding it unasked.** Once a month all files of the system disk are read from the disk itself (`AuraFs::round_step`, `aush/src/rounds.rs`),
so that damage in what nobody opens is found while a backup may still have it. `config set file-check weekly|monthly|off` says how often.
- It goes by inode numbers, up to 256 KiB a step, past the block cache, which stays as it is. Sums are checked, and seals where the key
  is there; of other files it is seen only that the disk gives them.
- The main loop does a step when nobody has used the machine for two minutes, no copy, backup or other long call is going on, nothing plays
  and the machine is not on its battery. It then waits nine times as long as the step took.
- Where it is, is kept in `/etc/aura/rounds` every ten minutes and at shutdown, so it goes on after a restart. The file it was at is begun anew.
- At the end each file that did not hold is read once more. Those that still do not are named in `/var/log/repair.log`, and an
  administrator is told after signing in. `disk` and Settings > Status show how many there are, to everybody. If the disk did not give a
  block at all, the notice says that the disk is failing.

**What is left of a file.** `check salvage <file>` (`AuraFs::salvage`) writes a new version with zeros in the places of the
blocks that are lost. It works for encrypted files too, and for packed ones up to the damage. The date stays, so a backup keeps the last good version it
has. `AuraFs::log` does the same for logs of the system, with dots, when a line cannot be added behind a damaged end.

**Volumes from before.** `disk upgrade` (admin, `AuraFs::upgrade`) changes a v3 volume into a v5 one: the recovery superblock first,
then the first one through the journal. A cut in between leaves a volume that opens as one or the other, and both are true. Then each file gets
its sums (`sum_step`), one at a time or in parts of 1 MiB; dates stay, and what is in a file at that moment is taken for right. Until then, and
if there is no room for a second version, it is read as before. `disk` says how many files are left. A file gets them as well whenever it is written.

A kernel from before 2026-12-26 does not open a v5 volume. It has to be one that cannot know it: it repairs its system disk at the
start, and would take the new files for damaged ones.

## Copy-on-write and journal (versions 2, 3 and 5)

A file or directory replacement writes fresh extents, including any overflow
extent block. The allocator does not reuse blocks referenced by the committed
version until a later transaction. Mount validates that live extents are
allocated, in range, and not shared between inodes.

1. Replacement data blocks are written to free space.
2. The new inode, bitmap, and superblock blocks are written to journal blocks
   1..n, then everything so far is flushed. Nothing refers to the new data
   before step 3, so the two need no order between them.
3. The journal header (block 0 of the journal) is written and flushed:
   magic `AURAJNL1`, sequence (8 bytes at 8), block count n (at 16),
   committed flag 1 (at 20), CRC-32 of the staged data (at 24), CRC-32C of the
   same data (at 28; 0 in a header written before 2026-12-25), the n home
   block numbers (8 bytes each from 32), and a CRC-32 of the header (at 4092).
4. The metadata blocks are written to their home locations and flushed.
5. The header is rewritten with the committed flag 0. It has no flush of its
   own (since 2026-12-26): the next one will do, at the latest that of step 2
   of the next change. A cut before it leaves the old header, and what it
   names is written once more, as it already was; or the next change's blocks
   are in the journal by then, and the header's sums do not fit them.

Blocks beside each other go to the disk in one request in steps 1, 2 and 4.
With nothing changed, a commit is only a flush.

On mount, a valid committed journal can be replayed (steps 4 and 5). This
preserves the old or new file under the tested whole-block and flush model.
The second checksum is there because the first is blind to most metadata:
inodes and the superblock end in their own CRC-32, which cancels their content
out of a CRC-32 over the block.
A checksum mismatch is not proof that the crash happened before commit.
File contents do not consume journal slots; if the metadata alone will not
fit, the operation fails before writing. Whole-extent replacement needs
enough free space for the new data while retaining the old data. Renaming
or deleting can also need workspace to replace a directory's contents.
This is not snapshotting, reflinking, or secure erasure. The v1 format still
lacks atomic metadata updates, and devices that do not honor flushes are
outside the tested guarantees.

A device write or flush error during commit blocks later disk commits on the
same mount. Stop using that mount and remount the volume so journal recovery
can run. An error can occur after the commit point: it does not prove the
operation was rolled back.

`check` (call `0x76`, alias `fsck`) verifies every inode CRC, every directory
link, that each extent is in range and used once, and that the allocation
bitmap matches, then prints the journal statistics. `check files` reads the files themselves.
See [offline check and recovery](BOOT-RECOVERY.md#check-or-recover-an-aurafs-image-offline)
for working on a copy without rewriting the source.

## Transparent compression (v3 and v5)

Choose `lz4` or `zstd` when formatting a new volume; ordinary installer
formats default to `none`. An eligible non-private regular file is split
into 4 KiB logical chunks with a possibly shorter final chunk. Each record
has a little-endian `u16` stored length (high bit means raw), a little-endian
CRC-32 of the decoded bytes, and the payload (LZ4 block or single Zstd frame).
Inode flag bit 1 is set only if the result saves at least one allocated block.
Files of one block or less or over 8 MiB are left uncompressed. Directories,
app bundles, and Private files are not compressed. Moving a compressed file
to Private re-encodes it as raw data or ciphertext under the normal vault
rules; it does not securely erase the old extents.

```sh
cargo run --locked -p aurafs-tool -- mkfs new-volume.img 32 zstd
```

Reads and logical sizes do not change; an append writes the whole file again. `check` also
decodes compressed files to check their chunk checksums. A change writes the
whole file; a file held open is read in parts, chunk by chunk ("Files held
open" below).

## Snapshots and reflinks (opt-in v4)

Version 4 retains the bitmap, immutable recovery superblock, compression
setting, and redo journal. Instead of a fixed inode table it stores an
immutable inode tree. Superblock `itable_start` equals `journal_start`;
`itable_blocks` still describes the number of logical inode pages. After
the journal sit the catalog and the extent reference-count B+ tree, then
the allocatable region.

- **Catalog:** One checksummed block stores the live root, next snapshot
  ID, 64 snapshot slots, and a resumable reclamation cursor. Creating a
  read-only snapshot adds a slot and increments one inode-root reference.
  It does not read any inode, directory, or file blocks.
- **Inode tree:** Two 64-way index levels reach immutable 32-inode pages.
  Mutations replace only changed pages and their index paths. Inode offset
  104 points to a checksummed extent map with up to 510 runs. An empty file
  needs no map. A reflink creates a new inode and references the source
  map; neither the source payload nor its extent list is read. Source and
  destination can then diverge by copy-on-write. The shared-pointer work
  is O(1) in the size and fragmentation of the source file; path lookup,
  directory rewrite, free-space search and metadata I/O still cost work.
- **Reference B+ tree:** Fixed fence keys route by physical start block.
  Each reserved leaf page has 340 slots for 12-byte `(count, length, type)`
  records; internal index pages are immutable, and inserts do not split
  pages. Records count incoming edges to inode roots, index pages, inode
  pages, extent-map pages, and data extents. Linking an already referenced
  node never visits its descendants. Mount independently reconstructs
  counts, checks for overlapping allocations, and verifies the bitmap and
  tree against the reachable graph. `check` also traverses snapshot
  directories and validates compressed files.
- **Transactions and reclaim:** Replacement pages and data are flushed
  before publication; catalog, reference leaves and bitmap changes commit
  together through the journal. Deleting an exclusive snapshot removes it
  from listing immediately and puts its root on a retirement queue.
  `snapshot_collect` frees its last references in bounded journal steps that
  resume after remount. Retired snapshots occupy slots until collected.
  An ordinary edit that cannot fit in the existing journal fails atomically
  rather than silently splitting the operation. Rewrites still need free
  space for their new data and metadata.
- **Access:** Snapshot operations are administrator-only and do not bypass
  encryption keys. Snapshots preserve the original inode number and owner.
  Encrypted files cannot be reflinked because their ciphertext is bound to
  that identity. A destination that would require encryption or removal of
  compression also requires a normal copy, not a reflink. Snapshots retain
  historical data even after live deletion or a change in visibility; they
  are not secure erase, backups, or boot rollback.

Create a new v4 volume explicitly. No in-place migration is provided.
The standard installer formats v5, and the
current kernel can mount an existing v4 volume. The v4 APIs are in AuraFS;
the offline tool exposes them without adding desktop or shell controls.
Offline mutations make a new image rather than overwriting their input:

```sh
cargo run --locked -p aurafs-tool -- mkfs base.img 32 lz4 v4
cargo run --locked -p aurafs-tool -- snapshot-create base.img with-snapshot.img
cargo run --locked -p aurafs-tool -- reflink with-snapshot.img cloned.img /public/welcome.txt /public/clone.txt
cargo run --locked -p aurafs-tool -- snapshot-ls cloned.img 1 /public
cargo run --locked -p aurafs-tool -- snapshot-restore cloned.img restored.img 1 --include-historical-accounts
cargo run --locked -p aurafs-tool -- snapshot-delete cloned.img retired.img 1
cargo run --locked -p aurafs-tool -- snapshot-gc retired.img collected.img 1000
cargo run --locked -p aurafs-tool -- check collected.img
```

Snapshot restore is available only through the offline image tool. It swaps
the live inode root in one journal transaction and keeps both the source
snapshot and a new snapshot of the previous live root. The command checks
the input and remounts and checks the result before writing a new file.
It needs a free snapshot slot and does not change the input. The restored
namespace includes historical accounts, old key wrappers, system files, and
permissions. Do not boot or reconnect a restored system image before
reviewing and securing the restored accounts and credentials. This is not
an enrolled-administrator reset or a rollback of UEFI state.

### Authenticated offline image backups

Use an unmounted, quiescent regular image file, at most 256 MiB. The tool
checks the image, then uses XChaCha20-Poly1305 over the full checked image,
including filesystem metadata, public files, and snapshots. Keep the raw
random 32-byte key separate from the backup. No passphrase or TPM interface
is provided. Losing the key makes the backup unrecoverable. Opening a
backup verifies its authentication and filesystem consistency before
creating a new plaintext image; store that output on trusted media.

```sh
cargo run --locked -p aurafs-tool -- backup-keygen backup.key
cargo run --locked -p aurafs-tool -- backup-seal cloned.img cloned.aab backup.key
cargo run --locked -p aurafs-tool -- backup-open cloned.aab reopened.img backup.key
```

Outputs are exclusive-create, owner-only files. If writing is interrupted,
discard any incomplete output; an incomplete encrypted backup cannot pass
authentication. This protects the backup, not the live AuraFS volume, and
does not detect replay of an older intact backup. A backup retains old
inodes and ciphertext; it does not rotate accounts or keys.

## Storage features not enabled

- **NVMe zones:** The current driver and allocator require conventional
  random writes, including journal reuse and fixed home-block writes.
  [Zoned namespaces](https://zonedstorage.io/docs/introduction/zns) require
  sequential writes within zones. Do not put this format directly on a
  ZNS namespace. Hot/cold placement on ZNS needs explicit namespace
  discovery, append-based placement and metadata, and a cleaner that
  resets zones only after their last reference is gone.

### Feature interplay (v4)

Checked by the aurafs test `snapshots_reflinks_quotas_and_acls_together`:

- Access lists, extended attributes and quotas are v3 features. A v4 volume refuses them with `Unsupported`
  rather than ignoring them.
- A reflink shares the data blocks, but each file is charged in full to its owner's usage.
- Blocks a snapshot keeps after the live file is removed are charged to nobody; they come back when the
  snapshot is deleted and collected.
- `snapshot_restore_offline` brings back files with their owners, and their usage is charged again.

## Encryption at rest (0.8)
Inode flag bit 0 (`F_ENCRYPTED`) marks a file whose extent data is
`nonce(24) || ciphertext || tag(16)`: XChaCha20-Poly1305 under the owner's
256-bit file key, with associated data `"aurafs-e" || inode (u32 LE) ||
owner (u32 LE)`. The inode `size` field holds the stored length; listings show
the plaintext length (stored minus 40). Only Private files of accounts that
have a key vault are encrypted; the volume format version is unchanged, and
older volumes are encrypted file by file as each owner signs in. Without the
key, reads and writes return `Locked`. Names, sizes, owners and directory
records are stored in the clear.

### Sealed block by block (flag bit 2, `F_CHUNKED`)
With one seal over the whole file, adding a line means reading, checking and writing all of it. On volumes that
have superblock byte 137 set to 1, an encrypted file is a run of stored blocks instead (`aurafs/src/sealed.rs`):
- Each block is `nonce(24) || ciphertext || tag(16)`: 4056 bytes of plaintext in 4096, and fewer in the last. An
  empty file is one block that holds nothing.
- The associated data is `"aurafs-c" || inode || owner || block number (u32 LE) || last (1 byte) || tag of the block
  before` (zeros for the first).
- The chain of tags keeps what the single seal gave. Blocks cannot be exchanged, repeated, dropped or taken from
  another version of the file, and the file cannot be cut short. Putting back a whole earlier version still goes
  unnoticed, as before (M1 in [STORAGE-CRYPTO.md](STORAGE-CRYPTO.md)).
- An append opens the last block, seals it again with the new data, and leaves the rest alone.

New volumes have it since 2026-12-24. One made earlier keeps the whole-file seal until the admin runs `disk upgrade`. After that
each private file changes over when it is next written, and both forms are always read. v4 volumes keep the whole-file seal.

### Files held open
A program that opens a file for reading holds it (`AuraFs::hold`, `aurafs/src/held.rs`). It then reads any part
(`held_read`) until it lets go (`release`):
- The file stays what it was when it was opened, whatever is done to its path. Changes are written to new blocks
  anyway. The blocks of a held file are kept from being used again, and a TRIM skips them.
- What is kept is remembered in memory only. After a crash the blocks are simply free, as the disk always said.
- Blocks kept for a file that was replaced or removed count towards its owner's quota.
- Only the blocks asked for are read. Of a file sealed by block, each is checked against the one before it. Of a
  compressed file, each chunk is checked by its checksum. Where the chunks begin is looked up as far as it is needed.
- Shredding a file or scrubbing the volume ends the holds on the blocks they clear. Locking an account ends those on
  its encrypted files; a read after that fails. When its key changes, a held file is read with the one it was written with.

Reading a part proves less than reading the whole. The seals show that each block belongs to this file at this
place, after the block before it. They do not show that two distant parts come from the same version of the file,
if somebody with the disk put older blocks back; that shows only in the block where the versions meet. Files under 256 KiB are still read whole and checked when they are
opened, and so are files under one seal ([ADR 0008](adr/0008-aurafs-held-files.md)).

### Files written in parts
A write is one change of the volume, so the whole file used to be in memory first. `AuraFs::begin`, `put` and `finish`
(`aurafs/src/fresh.rs`) take it as it comes:
- The parts go to free blocks, encrypted as they come if the file is to be. No inode names the blocks, so nobody sees the
  file, and after a power cut they are free. In memory they are kept from being used for something else.
- `finish` writes the last block and changes the inode, in one transaction: the path shows the file before or the new
  one. Who may write there, and the quota, are asked again then.
- `abandon`, a full disk or a locked account ends it, and nothing has changed.
- Copying, publishing, giving away, encrypting and re-encrypting a file go through it as well, 1 MiB at a time. A file of
  64 MiB takes less than 6 MiB of memory (`aurafs/tests/fresh.rs`).
- A volume that compresses takes up to 8 MiB whole, to see whether they shrink; longer files it stores as they are.
  Files under one seal (volumes from before) and v4 volumes take files whole.

Where a file still has to be whole in memory (`read_file`: programs, settings, documents to be printed) 32 MiB is the
most, and a file for which there is no memory is refused; a failed request for memory would stop the kernel
([ADR 0009](adr/0009-aurafs-files-in-parts.md)).

Private mappings hold their file the same way and read a page when it is touched ("Mapped files" in
[KERNEL.md](KERNEL.md)).

## What an append costs
A plain file, or one sealed block by block, keeps every block before its last. The last is copied to a new place with
the new data, next to the file if it can be, and published through the journal. That is about 10 block writes for a
short line at any file size, most of them the journal's. Appends can leave a file in pieces; beyond 16 (or a
sixteenth of its blocks, if more) the next append writes it whole and joins them. An append that would
grow a file into the last 8 free blocks fails as `NoSpace`, since deleting a file needs room too. Compressed
files, files under the whole-file seal and files on v4 volumes are written whole each time.

### Rotating a file key, shredding and scrubbing
`vault rotate <pin>` makes a new file key for the signed-in account and
rewrites every encrypted file it owns under it. The power may go at any time:
1. Every file is read first (`AuraFs::rekey_begin`). If one is damaged, or there is no room for a second version of the
   longest, nothing changes.
2. The list of accounts and its copy get both keys, the new one and the one before (and so does the admin's escrow).
3. The files are written again one by one (`rekey_rest`). What is written meanwhile has the new key. Which key a file has
   is seen from its first block: only the right one opens it.
4. When none is left with the old key, the list and its copy get the new key alone, and the old one is forgotten.

After a cut, or if some files could not follow (the disk was full), both keys stay with the account, and the next sign-in
goes on from there. `aush/src/tests.rs` cuts the power at every write, and again while the next sign-in completes it.

`shred <file>` removes a file and writes zeros over the blocks it freed
(`AuraFs::shred`). Earlier copy-on-write copies of the file and freed journal
blocks are not reached by it; `disk scrub` (admin, `AuraFs::scrub_free`)
writes zeros over every free data block and the unused journal. Neither is
available on v4 volumes, where snapshots may still hold the blocks.
An append leaves the old copy of the last block behind in the same way.

### Repair and TRIM
**At the mount** (all but v4) every inode is looked at (`aurafs/src/repair.rs`). What is damaged is set apart, and the rest of
the volume can be used:
- One wrong byte in an inode, in a list of extents or in a block of attributes is put right, as the CRC-32 tells which it is.
- An inode that is damaged beyond that, or whose list of extents or attributes cannot be read, answers `Corrupt`. So do two
  that name the same block. In a folder it is seen by the administrator, and by the owner of a private folder, as private and empty.
- A block that is in use but marked free is marked again, so nothing is written over it.
- A block of the inode table that the disk does not give sets its inodes apart; nothing is written to it.
- Without the superblock (block 0 and its copy in block 1) or the top folder there is no volume, and the mount fails.

**The repair** (`AuraFs::repair`; admin, shell `check repair`) works on a mounted volume:
- An inode keeps its contents if its blocks are in use, belong to nobody else, and can be what it says they are (a folder's
  entries can be read; what is compressed can be unpacked). Of a long file whose list of extents is lost, the first six extents stay.
- Whose it is and who may see it are believed only if they are the same as its folder's, and the inode is the only damaged
  one, so that all blocks nobody else has are its own. Otherwise it goes to the administrator and is private. Encrypted files
  keep their owner, as nobody else has the key.
- What two files claim goes to the administrator, and the second gets a copy of its own. In v5 the sums tell whose the blocks are: that
  file keeps its owner, and only the other one goes to the administrator.
- In v5 the blocks of a plain file also give back how it is stored, its stamp and where it ends, if the inode has lost that.
- Lost attributes: the file gets the label `secret`, as it may have had one. Of the top folder the limits of accounts are gone.
- An entry that names nothing is removed. An inode that no folder names goes back to the folder it says it is in, under its
  old name if that can be told and as `inode-N` if not. Without a folder it goes to `/lost+found`, which is the administrator's and private.
- The bitmap is made anew from what the inodes hold.

A repair that would not fit the journal is written in steps, each of which leaves the volume better than before; one that is
cut off can be run again. `AuraFs::check` is the same code, run in memory, so it finds what a repair would do. A damaged volume
never shows an account something it could not read before; the host tests check this for each file and account after random damage.

`AuraFs::trim_free` (shell `disk trim`) passes every free data
block and the unused journal to `BlockDevice::discard`. Both refuse v4 volumes. See KERNEL.md, "Disk upkeep".

## Full-disk encryption of other disks (`fde`)
A second disk (or partition) can hold a whole encrypted AuraFS volume.
`aurafs::fde::Fde` wraps a block device:

- Block 0 holds the header, the last block a copy; the inner volume sees the
  blocks in between. Header: magic `AURAFDE1`, generation, rotation progress,
  serial, inner size, 8 passphrase slots (Argon2id salt and cost, wrapped
  master key), the current and the next data key wrapped by the master key,
  rotation phase, 64 batch checksums and a CRC.
- Each 4 KiB block is encrypted with a length-preserving wide-block cipher
  (`aurora_crypto::wide`, BEAR built from keyed SHA-256 and XChaCha20) with
  the block number as tweak, so one changed bit changes the whole block and
  equal blocks look different at different places. There is no
  authentication: a block changed on the disk decrypts to noise, which the
  AuraFS checksums then catch where they cover it.
- Key rotation re-encrypts the disk in batches of 64 blocks while it stays
  mounted (256 blocks per main-loop pass). Before a batch is written, the
  checksums of its old contents go into the prepared header; after a crash, `unlock`
  finds the blocks of the interrupted batch that are still under the old key and finishes them.
  A clean boundary is recorded after data is flushed, before ordinary writes resume. A failed
  write or flush during rotation requires reopening the volume. Use only updated kernels/tools
  for an active rotation; see [STORAGE-CRYPTO.md](STORAGE-CRYPTO.md) for upgrade limitations.
- `erase` writes random bytes over both headers, so no passphrase opens the
  disk again.

Shell (admin): `volumes` lists locked and blank disks; `volumes encrypt
<disk> <passphrase> [label]`, `volumes unlock <disk> <passphrase>`,
`volumes lock <name>`, `volumes keys <name> [add|remove <passphrase>]`,
`volumes rekey <name>`, `volumes erase <disk>`. At boot an encrypted disk is
listed as locked and not mounted. The system volume itself is not encrypted
this way: that needs a passphrase prompt before the file system mounts.

## Access rules (enforced by `AuraFs` itself)

- **Read** if the caller is the admin, or the node is not Private, or the
  caller owns it.
- **Write** if the caller is the admin, or owns a node that is not System.
- **Create** inside a directory if the caller is the admin, owns that Private
  directory, or the directory is Public.
- `list()` and `walk()` drop entries the caller cannot read, so Find (UDSP)
  and `look` never reveal other users' file names.
- **Access lists** add named readers and writers on top of the sphere (see
  below). Nothing widens a System node for anyone but the admin.

## Access lists, extended attributes and quotas (v3)

A node may point (inode offset 108) to one attribute block:

| Offset | Size | Field |
|---|---|---|
| 0 | 4 | magic `AXA1` |
| 4 | 2 | access-list entries (at most 32) |
| 6 | 2 | extended attributes |
| 8 | | entries: `uid u32, rights u8` (1 read, 2 write), then `name_len u8, name, value_len u16, value` |
| 4092 | 4 | CRC-32 of bytes 0..4092 |

The block is rewritten copy-on-write and published with the inode in the same
journal transaction; the old block is freed. Attribute blocks are loaded into
memory at mount (like overflow blocks), counted in `check`, and freed with the
node. A copy starts without attributes. v4 (shared) volumes answer
`Unsupported`.

- **Access list:** an entry gives a user read (read a file; walk and list a
  folder) and optionally write (change a file; add entries to a Private
  folder). Only the owner or the admin changes the list. A writer does not
  become the owner, and only the owner removes the node. A node that names the
  caller also opens the Private folders above it for passing through, not
  listing: sharing `~/Shared` lets the grantee reach it without seeing the rest
  of the home. A walk that ends elsewhere under an unreadable folder answers
  "denied", not "not found", so names there do not leak.
- **Encryption:** a shared Private file is still sealed with its owner's key.
  The grantee can read it only while the owner's files are unlocked (the owner
  is signed in); otherwise the read answers "locked". Files the grantee
  creates in a shared folder are their own, sealed with their own key.
- **Extended attributes:** names are 1 to 64 printable characters without
  spaces, values up to 1024 bytes, all of a node's entries in one 4 KiB block.
  Reading needs read access, setting needs write access, and names under
  `system.` are set by the admin only.
- **Quotas:** a per-user limit in blocks, stored as `system.quota.<uid>` on
  the root folder. Usage counts data, overflow and attribute blocks of every
  node the user owns, from the in-memory inode table. Growth past the limit
  fails with "quota used up" (errno `NoSpc` 28 for programs); shrinking and
  removing always work, so a user over the limit can clean up.

Shell: `allow <path> <user> [read|write|none]` (alias `setfacl`), `tag <path>
[name [value|-]]` (alias `xattr`), `quota [user [blocks|off]]` (alias
`edquota`; the admin sets limits, users see their own). `info` lists a node's
access list.

## Standard tree (seeded on first boot)

`/bin /boot /dev /etc /etc/aura /usr /usr/share /var /var/log /apps /home
/root /tmp /public` (FHS-style). `/home/<user>` and `/root` are Private to their
owners. `/public` and `/tmp` are Public, and system folders are System.
`/etc/aura/users` holds either the first-boot pending verifier or enrolled
accounts as `uid:name:role:pinhash:home:vault` (older accounts may lack a
vault). See [administrator enrollment](ENROLLMENT.md) for provisioning.
Enrolled accounts are also in `/etc/aura/users.copy`: a line with the time the list was written and its SHA-256, then the
list. It serves when the list is damaged (`aush/src/mended.rs`). A pending verifier is not copied.
`/var/log/boot.log` gets one line appended on every boot.

## Tools

    cargo run -p aurafs-tool -- mkfs disk.img 32
    cargo run -p aurafs-tool -- tree disk.img /home
    cargo run -p aurafs-tool -- cat  disk.img /var/log/boot.log
    cargo run -p aurafs-tool -- df   disk.img

`mkfs` creates a filesystem fixture, not a bootable enrolled installation.
For a fresh install, boot the normal installer with a blank target disk.
