# System-call ABI: compatibility and deprecation policy

Roadmap Phase 1 §6.3. This page states what a program built for AuroraOS may rely on when the kernel
changes. The canonical definition of every call is `abi/syscall.rs`, and [SYSCALLS.md](SYSCALLS.md) is
generated from it. Tests enforce each rule below; the last column names the test.

## Versions

The ABI is `1.N`. `abi` (0x6a) returns major 1 in the high 32 bits and the minor in the low 32 bits.
`abi_query(nr)` (ABI 1.7) returns the minor that added call `nr`, or `NoSys`.

- **The minor grows** when calls, flags, fields or error codes are added. Nothing that worked before
  stops working.
- **The major changes only for a break** (removing a call's meaning, changing a structure's layout in
  place). None has happened. A major change would ship with a compatibility layer for major-1 programs, or
  that layer's absence would be a release blocker.
- **Feature tests, not version tests.** Programs should use `abi_query` to find a call. A kernel never
  reports an older minor than the calls it has.

## Rules

| Rule | Detail | Enforced by |
|---|---|---|
| Numbers are never reused | A call that goes away keeps its number and answers `NoSys` (or `u64::MAX` in the 1.0 range) | `since()` in `abi/syscall.rs`; `abiconf` checks every other number is refused |
| A call keeps its meaning | Arguments, result and side effects of a call do not change. New behaviour comes through new flags or new calls | `abiconf` (documented results), `abiold` (frozen 1.0/1.1 behaviour) |
| Filter groups are stable | The group a call needs (`needs()`) does not get stricter for existing uses | `abiconf` compares `abi_query` against the table |
| 1.0 failure value | Calls 0x42..0x6a and the 0x80 driver range fail with `u64::MAX`, as they always have | `abiold`, `abiconf` |
| 1.1+ failure value | Newer calls fail with a negative errno (`-1..-4095`). Errno numbers are the POSIX ones and never change | `abiold`, `abiconf`, `Errno::from_ret` host tests |
| Unknown flags | Flags a call does not know are refused with `Inval`, so a flag can later be given a meaning safely (`mmap`, `spawn`/`exec`, `wait` since 2026-12-16, signal masks) | `abiconf` (`wait` with an unknown flag), `sysfuzz` (random flags) |
| Bad pointers | A pointer outside the caller's mapped user memory, or a length past it, fails with `Fault` (`u64::MAX` for 1.0 calls). It never ends the caller or touches kernel memory | `sysfuzz` (160 children of random calls), `abiold` (kernel and unmapped addresses) |

## Extensible structures

A structure passed through a call either carries its own version or size, or is fixed for good:

- **Versioned in place:** the clock page (`timepage::MAGIC` and `VERSION`), service replies with a version
  byte, the desktop control block (`deskipc` version 2). A reader checks the version and ignores fields
  it does not know. A writer adds fields only at the end and only with a new version.
- **Sized by the caller:** buffers are passed as `(ptr, cap)`. The kernel writes at most `cap` bytes and
  returns the length. A longer record in a later minor is truncated for an old caller, never overflowed.
- **Fixed:** `TraceRecord` and the message header (sender pid, 4 bytes). A change means a new call or a
  new record kind, not a new layout.

## Deprecation

1. **Announce:** the call's row in `abi/syscall.rs` says "deprecated since 1.N; use X", and
   SYSCALLS.md shows it.
2. **Keep it working** for at least two minor versions and one release.
3. **Retire it:** it answers `NoSys` (`u64::MAX` in the 1.0 range). Its number stays reserved, and
   `abiconf` is updated in the same change.

No call is deprecated today.

## Old clients

`abiold` is a program written against ABI 1.0 and 1.1 with those numbers and meanings hard-coded (it
does not use the current `sysabi` table). It runs in the QEMU `sysfuzz` suite on every kernel. A failure
means a change broke programs built for an older minor. Its start-up code comes from the current
runtime; a program binary built by an older toolchain is not yet kept and run (gap).
