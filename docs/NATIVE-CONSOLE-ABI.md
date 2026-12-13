# AuroraOS native console ABI

This is a versioned preview interface for freestanding x86-64 console
programs. It is not the Linux ELF ABI, POSIX, or a compatibility layer for
Windows or macOS applications. It does not provide a graphical app SDK.

## Build and trust

- **Target:** Use `x86_64-unknown-none` and a static, little-endian ELF64.
  Prefer a static PIE without an interpreter or shared libraries. The
  current loader handles `R_X86_64_RELATIVE` relocations for static PIE;
  segments must not require writable executable pages.
- **Entry:** Provide `_start` as the ELF entry point. The loader does not
  provide `argc`, `argv`, an environment, or an auxiliary vector. The
  `entry!` macro in `aurora_rt` declares `_start`, calls a Rust `fn() -> i32`,
  and exits through the kernel. `userland/src/bin/hello.rs` is a reference
  client, and `userland/.cargo/config.toml` shows the linker options.
- **Signing:** Normal launches check an Aurora program signature that
  binds the name to the image bytes. The project build signs and stages its
  bundled programs. There is no end-user mechanism to trust a publisher or
  install unsigned apps; querying an ABI version grants no privileges.

## Calling convention

Issue `int 0x80` with the syscall number in `RAX`. Arguments go in `RDI`,
`RSI`, `RDX`, then `R10`; the result is in `RAX`. Counts and addresses are
64-bit values. An unsupported number returns `0xffff_ffff_ffff_ffff`.

| Number | Operation | Contract |
| --- | --- | --- |
| `0x6a` | Query console ABI | Returns major in bits 63–32 and minor in bits 31–0. No arguments. Since ABI 1.7 this is the kernel's system-call ABI version (it reported 1.4 before). |
| `0x49` | Write to console | `(buffer, length)`: attempts at most 4096 bytes. Returns accepted bytes, which may be zero or fewer than requested, or all ones for an invalid buffer. |
| `0x42` | Uptime | Returns milliseconds since boot. Not wall-clock time. |
| `0x62` | Exit | `(status)`: exits the calling program with the low 32 bits interpreted as signed. Does not return for a normal app. |
| `0x64` | Process ID | Returns the calling program's PID. |
| `0x65` | Yield | Gives up the current timeslice and returns zero when scheduled again. |
| `0x66` | Sleep | `(milliseconds)`: rounds the requested delay up to scheduler ticks and returns zero on resumption. A zero argument waits at least one tick. |
| `0x67` | Read console line | `(buffer, capacity)`: waits for console input to be delivered. Capacity must be 1–65536 bytes. Returns bytes copied, or all ones for a rejected request. This is not POSIX standard input. |
| `0x69` | Current CPU | Returns the logical CPU index at the time of the call. The app may migrate afterward. |

`0x68` remains available to bundled components but its shell service
payloads are not part of this contract. Driver calls are separate and
require their existing device grants.

## Version negotiation

The initial version is `1.0`, encoded as `0x0000_0001_0000_0000`. Require
the same major and at least the minor your program needs. A future minor
version is for additive changes; incompatible changes require a new
major. A missing version query does not imply `1.0`: only use legacy
behavior if you deliberately support it. The `hello` program falls back
to legacy console output when discovery fails. Neither this policy nor
the preview smoke test is a commitment that arbitrary third-party apps
will run across releases.

Run `ONLY=accessibility bash scripts/qemu-test.sh` in a disposable checkout
for the keyboard-driven smoke test. It checks a signed `hello` reading the
new version at runtime and a signed `ticker` using existing calls without
negotiation. Cross-release testing with retained signed binaries remains
open.

## Version 1.1
Console ABI 1.1 (`0x0000_0001_0000_0001`) adds the calls 0x70 to 0x75 described in `docs/KERNEL.md`. Version 1.0 callers keep working.
