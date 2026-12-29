# Architecture decision records

Roadmap §14.3. One file per major decision: the context, the decision, what it costs, and what would make
us revisit it. Records are not edited after they are accepted; a later decision supersedes an earlier one
with a new record that links back.

Records 0001 to 0006 were written on 2026-12-22 for decisions made earlier. Their context comes from the
documents and commits named in each record.

| No. | Decision | Status |
|---|---|---|
| [0001](0001-drivers-in-ring-3.md) | Device drivers run as signed ring-3 processes | Accepted |
| [0002](0002-abi-minor-versions.md) | One system-call ABI, grown by minor versions, generated reference | Accepted |
| [0003](0003-aurafs-whole-file-units.md) | AuraFS stores a file's content as one sealed or compressed unit | Superseded by 0007 for plain and encrypted files |
| [0004](0004-kernel-doorbell.md) | Requests to the kernel task ring a doorbell that skips the idle halt | Accepted |
| [0005](0005-qemu-from-source.md) | Tests run on a QEMU built from a pinned upstream release | Accepted |
| [0006](0006-whole-serial-lines.md) | Serial log lines go out whole under a bounded lock | Accepted |
| [0007](0007-aurafs-sealed-by-block.md) | AuraFS seals private files block by block, and appends copy only the last block | Accepted |
| [0008](0008-aurafs-held-files.md) | Open files are held in the file system and read in parts | Accepted |
| [0009](0009-aurafs-files-in-parts.md) | Long files are written in parts, and no file is read whole without a limit | Accepted |
| [0010](0010-foreign-files-in-parts.md) | Files on other systems' disks are held and come in parts too | Accepted |
| [0011](0011-long-work-in-steps.md) | Long work goes on in steps in the kernel's main loop, and backups keep long files in pieces | Accepted |
| [0012](0012-aurafs-sums-in-files.md) | Every block of a plain file on AuraFS ends in checksums, in a volume format of its own | Accepted |
| [0013](0013-sound-mixed-by-a-daemon.md) | Sound is mixed by a daemon of its own, in memory it shares with programs and the card | Accepted |
| [0014](0014-pdf-documents.md) | PDF documents are read in a process of their own for each document, by adopted code that draws with ours | Accepted |
| [0015](0015-programs-and-the-gpu.md) | A program reaches the GPU through a worker of its own, and the worker through the display driver's messages | Accepted |

## Template

```
# NNNN. Title

Status: Proposed | Accepted | Superseded by NNNN
Date: YYYY-MM-DD

## Context
## Decision
## Consequences
## Revisit when
```
