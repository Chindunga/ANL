# 0006. Serial log lines go out whole under a bounded lock

Status: Accepted
Date: 2026-12-22

## Context
COM1 carries the kernel log, and the QEMU tests match patterns in it. Writes took no lock, so lines written
from two CPUs at once interleaved byte by byte, which split a line and failed an `ipc trace` check.

## Decision
`serial::write_line` takes a per-line lock with interrupts off. The wait is bounded, so a CPU that stopped
while holding the lock (a panic) cannot silence the others.

## Consequences
- Lines are whole. A CPU may spin for one line's transmit time (on hardware at 115200 baud, about 9 ms for
  100 characters) with interrupts off.

## Revisit when
Log volume makes the wait measurable: then a per-CPU buffer drained by one writer.
