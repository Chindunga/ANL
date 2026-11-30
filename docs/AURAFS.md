# AuraFS on-disk format (version 2)

AuraFS is AuroraOS's own file system. It is not ext4 or APFS. It is a
simple extent-based design whose key idea is that ownership and visibility are
part of every inode: each node lives in a sphere (Private, Public or System),
and access checks happen in the file system itself, not in a layer above it.
All integers are little-endian. The block size is 4096 bytes.

## Volume layout

| Blocks | Content |
|---|---|
| 0 | Superblock |
| 1 .. 1+B | Allocation bitmap (1 bit per block, B = ceil(total / 32768)) |
| next .. +I | Inode table (128-byte inodes, 32 per block) |
| next .. +J | Journal (v2): one header block + staging blocks, J = total/32 clamped to 16..505 |
| rest | Data: file contents, directory records, overflow extent blocks |

The inode count is about one inode per 8 blocks. Inode 0 is unused, and inode 1
is the root directory `/`.

## Superblock (block 0)

| Offset | Size | Field |
|---|---|---|
| 0 | 8 | magic `AURAFS\0\x01` |
| 8 | 4 | version (2; version 1 volumes still mount, without a journal) |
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
| 508 | 4 | CRC-32 (IEEE) of bytes 0..508 |

`probe()` only checks the magic. `mount()` also verifies the CRC and the block
size, then increments the mount count.

## Inode (128 bytes)

| Offset | Size | Field |
|---|---|---|
| 0 | 1 | kind: 0 free, 1 file, 2 directory, 3 app bundle |
| 1 | 1 | sphere: 0 Private, 1 Public, 2 System |
| 2 | 2 | flags |
| 4 | 4 | owner uid (0 = admin) |
| 8 | 8 | size in bytes |
| 16 / 24 | 8+8 | ctime, mtime |
| 32 | 4 | link count (1) |
| 36 | 4 | number of extents |
| 40 | 48 | 6 direct extents: (start u32, length u32) |
| 88 | 4 | overflow block (0 = none): u32 count + up to 511 more extents |
| 92 | 4 | parent directory inode |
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

## Copy-on-write and journal (version 2)

A file or directory replacement writes fresh extents, including any overflow
extent block. The allocator does not reuse blocks referenced by the committed
version until a later transaction. Mount validates that live extents are
allocated, in range, and not shared between inodes.

1. Replacement data blocks are written to free space and flushed.
2. The new inode, bitmap, and superblock blocks are written to journal blocks
   1..n, then flushed.
3. The journal header (block 0 of the journal) is written and flushed:
   magic `AURAJNL1`, sequence (8 bytes at 8), block count n (at 16),
   committed flag 1 (at 20), CRC-32 of the staged data (at 24), the n home
   block numbers (8 bytes each from 32), and a CRC-32 of the header (at 4092).
4. The metadata blocks are written to their home locations and flushed.
5. The header is rewritten with the committed flag 0 and flushed before
   the journal can be reused.

On mount, a valid committed journal can be replayed (steps 4 and 5). This
preserves the old or new file under the tested whole-block and flush model.
A checksum mismatch is not proof that the crash happened before commit.
File contents do not consume journal slots; if the metadata alone will not
fit, the operation fails before writing. Whole-extent replacement needs
enough free space for the new data while retaining the old data. Renaming
or deleting can also need workspace to replace a directory's contents.
This is not snapshotting, reflinking, or secure erasure. The v1 format still lacks
atomic metadata updates, and a torn primary superblock or a device that
does not honor flushes is outside the tested guarantees.

A device write or flush error during commit blocks later disk commits on the
same mount. Stop using that mount and remount the volume so journal recovery
can run. An error can occur after the commit point: it does not prove the
operation was rolled back.

`check` (call `0x76`, alias `fsck`) verifies every inode CRC, every directory
link, that each extent is in range and used once, and that the allocation
bitmap matches, then prints the journal statistics.
See [offline check and recovery](BOOT-RECOVERY.md#check-or-recover-an-aurafs-image-offline)
for working on a copy without rewriting the source.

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

## Access rules (enforced by `AuraFs` itself)

- **Read** if the caller is the admin, or the node is not Private, or the
  caller owns it.
- **Write** if the caller is the admin, or owns a node that is not System.
- **Create** inside a directory if the caller is the admin, owns that Private
  directory, or the directory is Public.
- `list()` and `walk()` drop entries the caller cannot read, so Find (UDSP)
  and `look` never reveal other users' file names.

## Standard tree (seeded on first boot)

`/bin /boot /dev /etc /etc/aura /usr /usr/share /var /var/log /apps /home
/root /tmp /public` (FHS-style). `/home/<user>` and `/root` are Private to their
owners. `/public` and `/tmp` are Public, and system folders are System.
`/etc/aura/users` holds either the first-boot pending verifier or enrolled
accounts as `uid:name:role:pinhash:home:vault` (older accounts may lack a
vault). See [administrator enrollment](ENROLLMENT.md) for provisioning.
`/var/log/boot.log` gets one line appended on every boot.

## Tools

    cargo run -p aurafs-tool -- mkfs disk.img 32
    cargo run -p aurafs-tool -- tree disk.img /home
    cargo run -p aurafs-tool -- cat  disk.img /var/log/boot.log
    cargo run -p aurafs-tool -- df   disk.img

`mkfs` creates a filesystem fixture, not a bootable enrolled installation.
For a fresh install, boot the normal installer with a blank target disk.
