# 0010. Files on other systems' disks are held and come in parts too

Status: Accepted
Date: 2026-12-26 (see [FILESYSTEMS.md](../FILESYSTEMS.md) and [KERNEL.md](../KERNEL.md))

## Context
A file on a FAT, exFAT, ext, NTFS, ISO 9660 or APFS disk went whole through the memory of its file server (`fsd`, which has
80 MiB) and of the kernel. So 24 MiB was the longest file: no film could be taken off a USB stick or put on one, and a
backup onto such a disk failed at the first longer file. AuraFS files are held and come in parts since
[0008](0008-aurafs-held-files.md) and [0009](0009-aurafs-files-in-parts.md).

## Decision
- **One module for all formats** (`vfs/src/parts.rs`). They all count a disk in units (clusters or blocks). A held file is
  the list of the units it has; a coming file is the list of the units it was given so far. A format says how it finds free units
  and how it reads and writes them, and what makes a file of a list.
- **In memory only,** as on AuraFS. The units of both kinds are kept from being given to anything else, and the disk says
  nothing of it. A coming file becomes one in the same step, and with the same order of writes, as a file that is written
  whole, so the tests that cut the power after every write hold for it too.
- **Adding goes behind the end** on ext4 and exFAT as well: what the file has is not read or written again.
- **The kernel asks `fsd` in pieces** of 256 KiB. The numbers of files carry which `fsd` gave them, so after one ended and
  another was started a number of the first is not taken for a file of the second.

## Alternatives
- **Writing under a temporary name and renaming it.** Works on every format without new code, but leaves litter after a cut,
  on disks that people take to other computers.
- **More memory for `fsd` and the kernel.** Moves the limit.

## Consequences
- The memory for a file no longer depends on its length: less than 8 MiB in the host tests, most of it the test's own.
- A file that is replaced while a program reads it takes its room on the disk until the program closes it.
- A copy kept the kernel's main loop busy until it was done; it goes in steps since [ADR 0011](0011-long-work-in-steps.md). Each `add` of up
  to 24 MiB still does.

## Revisit when
NTFS is written, or files with holes are.
