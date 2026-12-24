# 0003. AuraFS stores a file's content as one sealed or compressed unit

Status: Superseded by [0007](0007-aurafs-sealed-by-block.md) for plain and encrypted files; still holds for compressed ones
Date: 2026-12-22 (see [AURAFS.md](../AURAFS.md) and [PERFORMANCE.md](../PERFORMANCE.md))

## Context
Private files are sealed with an AEAD under the owner's key; public files may be compressed. Sealing or
compressing a file as one unit keeps the format and its checks simple.

## Decision
A file's content is one unit: one AEAD seal, or one compressed stream. Reads and changes process the whole
file.

## Consequences
- Appending reads and rewrites the file, so building a file by appends costs O(n²). `perfbase` measures it
  (file.write 239 KB/s for 224 KB written in 32 appends). Kernel logs that grow by appends pay it too.
- Integrity covers the whole file at once.

## Revisit when
Now: a chunked content format (seal and compress per chunk, with a chunk index) would make appends and
random access proportional to the change. It is on the roadmap (§13, filesystem caching and read-ahead).
