# 0011. Long work goes on in steps in the kernel's main loop, and backups keep long files in pieces

Status: Accepted
Date: 2026-12-26

## Context
Copies between volumes, backups, restoring and checking them ran from start to end inside the call that asked for them.
The main loop also draws the desktop, takes in keys and answers every other program, so all of that stood still
meanwhile: some seconds for a long file, longer for a first backup.

A backup read each file whole. One over 32 MiB, or over 24 MiB when the backup disk was another system's, did not fit
into what may be kept in memory. Labels, tags and access lists were not in a backup at all.

## Decision
- **A long call is a job** (`aush/src/jobs.rs`). The call does the first 20 ms of the work. If that was not all, it answers
  "later", and the main loop does 20 ms of all jobs in turns on each pass (`Console::jobs_step`). The caller waits in its
  `call` as before and sees no difference. When the caller ends or no longer waits, the job stops, and what it had
  written of the unfinished file is removed. Ctrl-C does the same for a call of the Terminal's shell.
- **The state of the work is a value, not a stack** (`vfs::Copying`, `vfs::backup::steps`). One step is a folder, a small file or a
  piece of a long one. There is no second kernel thread: the file system has one owner and needs no locks.
- **A file over 1 MiB is kept in pieces of 1 MiB,** each an object of the store, with one more object that lists them. Of a long
  file that changed, only the pieces that differ are stored.
- **A snapshot has a line `A` for each item with an access list or tags** (labels are tags). Versions before this one refuse
  such a snapshot as damaged. They would otherwise take the pieces for objects nobody needs, and delete them.
- **A full backup disk** first loses what is due to go anyway, then the oldest snapshots, one by one. Before that the rest of the
  backup is gone through without writing, so that nothing old goes for a backup that would not fit in the end.

## Alternatives
- **A kernel thread for copies.** The file system would need a lock that is held for as long as a disk takes, and every
  other call would wait at it.
- **A copy program in ring 3.** Right for the Terminal's copies, but it cannot keep labels, owners and spheres without rights
  that a program should not have. A backup needs to read everybody's files.
- **Pieces cut by content** (so that a byte put in at the front does not move all of them). Saves more for a few kinds of files,
  and shows in the sizes of the objects which files are similar.

## Consequences
- The desktop and other programs go on during a copy or backup. Each pass can take 20 ms longer, plus the length of one step.
- A file that changes while a backup is made is in this one or the next.
- One step is not split: reading a file of the kind before parts (compressed, up to 32 MiB) or an `add` of 24 MiB to a disk of
  another system still takes as long as it takes.
- A backup from this version cannot be read by an earlier one if it has a long file, a label, a tag or an access list.

## Revisit when
The file system has more than one owner, or a copy should go on after the program that asked for it has ended.
