# 0009. Long files are written in parts, and no file is read whole without a limit

Status: Accepted
Date: 2026-12-26 (see [AURAFS.md](../AURAFS.md), "Files written in parts")

## Context
The kernel's heap is 128 MiB, and a request for memory that fails stops the kernel. Reading a file took as much memory
as the file has bytes; showing one with `read` took 24 bytes more for every line. A 6 MiB file of line ends on a USB
stick was enough to stop the computer. Writing, copying and re-encrypting took the file whole as well, some of them twice.
[0008](0008-aurafs-held-files.md) did away with this for programs that read.

## Decision
- **Writing.** The parts of a file go to free blocks as they come. The disk does not know about them until the last step,
  one transaction, gives them to the path.
- **In memory only.** As with holds, the blocks are kept from other use in memory. A crash leaves them free.
- **Everything that moves contents** (copy, publish, give away, encrypt, change the key) reads and writes 1 MiB at a time.
- **A limit elsewhere.** What needs a whole file in memory asks for the memory in a way that can fail, up to 32 MiB.
  What is printed or read as settings has lower limits of its own, and `read` in the Terminal takes a file in parts.

## Alternatives
- **Writing in place, block by block.** No blocks to keep, but a reader or a power cut would find half of a new version.
- **A temporary file that is renamed.** Survives a crash as litter that something has to find and remove, and shows in
  its folder. It is what programs do on other systems.
- **A larger heap.** Moves the limit, and the memory is missing elsewhere.

## Consequences
- The memory for a write no longer depends on its length. The disk needs room for both versions, as before.
- A write to a full disk fails at the part that has no room, not at the end.
- Only one thing is still whole: what a program adds to a file at one time (32 MiB), as it must go to the end that the
  file has when it is closed.
- On other file systems files were still taken whole; [0010](0010-foreign-files-in-parts.md) changes that.

## Revisit when
Programs add more than 32 MiB at a time, or a volume with snapshots (v4) has to take long files.
