# 0008. Open files are held in the file system and read in parts

Status: Accepted
Date: 2026-12-25 (see [AURAFS.md](../AURAFS.md), "Files held open")

## Context
Opening a file for reading copied all of it into kernel memory, so that it stayed the same while it was read. A few
bytes from a long file cost reading, checking and storing the whole, and no file over 32 MiB could be opened.
Since [0007](0007-aurafs-sealed-by-block.md) each block of an encrypted file can be opened by itself.

## Decision
- **Holding.** Opening a file holds the version it has now: its inode and list of blocks are copied, and those
  blocks are not used again until it is released. Changes go to new blocks as they always do.
- **In memory only.** The disk does not know about holds. A crash ends them, and the blocks are free.
- **Reading.** A read opens the blocks it needs. The chain of tags is checked from the block before the first one.
- **When not.** Files under 256 KiB and files under one seal are read whole, as before. (Files on other file systems were
  too, until [0010](0010-foreign-files-in-parts.md).)

## Alternatives
- **Reading by path each time.** No blocks to keep, but a file changed between two reads gives half of each version.
- **A copy on the disk (reflink).** Only v4 volumes have them, and a crash would leave copies behind.
- **Checking the whole chain at open.** Keeps the full guarantee, but costs what this is meant to save.

## Consequences
- Memory for an open file no longer depends on its length.
- A long encrypted file read in parts proves less. Somebody who can write to the disk could put the beginning of one
  version before the end of another. That shows only in the block where they meet, so a reader who never reads that
  block does not find out. Reading all of the file still finds it.
- A program can keep the blocks of a removed file from being used. They count towards the quota of the file's owner,
  and a process has at most 8 files open and 24 mappings.
- Private mappings hold their file as well (2026-12-25), so its pages are read when they are touched. A page that
  can no longer be read ends the program, where the whole file used to be read or refused when it was mapped.
- The Player still keeps whole files in memory. It could use the same holds.

## Revisit when
A program needs the whole-file guarantee for parts of long files.
