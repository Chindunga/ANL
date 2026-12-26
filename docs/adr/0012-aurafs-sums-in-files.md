# 0012. Every block of a plain file on AuraFS ends in checksums, in a volume format of its own

Status: Accepted
Date: 2026-12-26 (see [AURAFS.md](../AURAFS.md))

## Context
AuraFS had checksums for its tables, folders and lists, and a seal on private files, but nothing on what is in other files.
A disk that gave back wrong bytes, lost a write or wrote to the wrong place went unnoticed there: a program or a
picture was wrong, and the next backup took the wrong version for the file.

## Decision
- **Where.** The last 8 bytes of each 4096-byte block of a plain or packed file are its sums; 4088 are the file's
  (`aurafs/src/checked.rs`). A block and its sums are written and read together, so nothing can come between them in a
  power cut, and reading a part of a file reads no block more than before.
- **What.** Two CRC-32C, over the even and the odd words of 8 bytes. Both begin with the inode number, the block's number in
  the file and a stamp that every writing of the whole file changes. So a good block of another file, another place or an earlier
  version is refused as well. The stamp, and the sums of the last block, are in the inode, which has a checksum of its own.
- **One wrong bit** is put right, on the disk too: one sum tells which bit it was, the other one holds. Anything more is an error
  (`Corrupt`) for whoever reads that block. The rest of the file can be read.
- **A format of its own,** version 5. Everything else in it is as in version 3. New volumes have it. An older one gets it when the
  administrator says so (`disk upgrade`); its files get their sums then, in steps beside other work, or when they are next written.
- **Private files stay as they are:** their seal already proves more.

## Alternatives
- **A table of sums beside the files,** as other file systems have it. It takes the journal for each write or a second tree for
  each file, and a read of one block becomes two.
- **A sum for the whole file in the inode.** Reading a part would have to read all of it, and an append too.
- **One CRC-32C.** The processor does 8 bytes in 3 clocks if each step waits for the one before; two at once take half the time, and give
  64 bits.
- **A feature flag in version 3.** An older kernel ignores flags it does not know. It would read the sums as contents, and since it repairs
  the system disk at the start, it would take the new files for damaged and remove them. A number it does not know keeps it away.
- **A cryptographic hash.** Slower, and without a key it proves no more against people. See [STORAGE-CRYPTO.md](../STORAGE-CRYPTO.md).

## Consequences
- A damaged file is noticed when it is read, copied or backed up, and a backup keeps the last good version. `check files` reads
  all files and names those that are damaged; the system disk is read through once a month by itself. `check salvage` makes one readable again, with zeros in the place of what is lost.
- The blocks say whose they are, so a repair can tell which of two files is the owner of a block, and can restore a damaged
  inode's length and form from them.
- Files take 0.2 % more room, and a file whose length is a multiple of 4096 takes one block more.
- Blocks of a file are no longer the pages of a program that maps it: each page is put together from two blocks.
- An older system does not open a disk of version 5. If the other boot slot has one, it starts with an empty volume in memory and
  leaves the disk alone.
- Nothing can be added to a file whose last block is damaged. The system's own logs give that block up and go on.

## Revisit when
Version 4 (snapshots) is to have them too, or the format gets extents with sums for direct input and output.
