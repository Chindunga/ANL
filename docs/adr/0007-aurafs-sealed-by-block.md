# 0007. AuraFS seals private files block by block, and appends copy only the last block

Status: Accepted. Supersedes [0003](0003-aurafs-whole-file-units.md) for plain and encrypted files.
Date: 2026-12-24 (see [AURAFS.md](../AURAFS.md))

## Context
0003 made a file's content one unit, so an append rewrote the file and building one by appends cost O(n²). System
logs are written that way, and so are the files programs add to. A chunked format must not give up what one seal
over the whole file gives: nobody with the disk can combine parts of different versions of a file.

## Decision
- **Placement.** An append keeps every block before the last and copies only that one, to a new place, with the
  new data. Nothing committed is overwritten, so the crash guarantees do not change. When a file is in too many
  pieces, one append writes it whole.
- **Seal.** An encrypted file is a run of 4 KiB blocks, each sealed by itself. The associated data of each holds
  the tag of the block before it, and whether it is the last. No index is stored.
- **Compatibility.** A superblock byte turns the new form on. New volumes have it; an existing one gets it when the
  admin asks (`disk upgrade`), because a kernel in the other boot slot may not know the form.

## Alternatives
- **Adding to the last block in place.** Cheaper, and safe on a drive that writes sectors whole. On an `fde`
  volume a torn 4 KiB write turns the whole block into noise, the old data included.
- **An index of tags under one more tag.** Allows changes in the middle, but every append rewrites the index. No
  call changes the middle of a file today.
- **A new volume version.** An older kernel would refuse the whole volume, not only the files it cannot read.

## Consequences
- A short append costs about 10 block writes at any file size, most of them the journal's.
- 40 bytes of every 4096 go to the nonce and the tag.
- A change in the middle of a file still means writing it whole: with the chain, every later block changes too.
- Compressed files, and all files on v4 volumes, are still one unit.

## Revisit when
A call to change part of a file is added, or v4 volumes become the default.
