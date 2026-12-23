# Code review and security review checklists

Roadmap §14.4. Go through the first list for every change and the second for every change that parses
input, crosses a privilege boundary, handles keys or grants device access. The pull-request template links
here. With one maintainer there is no second reviewer yet ([RISKS.md](RISKS.md), R-12): the author goes
through the lists and says so in the change.

## Code review

- [ ] **Behaviour.** The change does what its description says; the description says what changed for a
      user or a program.
- [ ] **Tests.** Host tests and the QEMU suites of the touched areas pass. A fixed defect has a test that
      fails without the fix. A commit whose subject starts "Fix" needs one, or a `No-Test: <reason>` line
      (`scripts/doc-check.py --since`, run on every push).
- [ ] **Errors.** Every failure path returns an error or logs a `[warn]`/`[fail]` line; no `unwrap` on input
      from a process, a device or a disk.
- [ ] **Bounds.** Buffers, queues, logs and tables that grow with input have a limit, and what happens at the
      limit is defined (refuse, drop oldest, report).
- [ ] **Concurrency.** Locks are taken in one order; nothing sleeps or waits on a device while holding the
      scheduler lock; interrupt handlers take no lock a normal path holds with interrupts on.
- [ ] **Interfaces.** `abi/`, IPC message and shell-call changes are additive (ADR 0002), raise the minor
      where they add a call, and update their document. `python3 scripts/doc-check.py` passes.
- [ ] **Docs.** ROADMAP-STATUS, CHANGELOG and any document the change makes wrong are updated.
- [ ] **Performance.** Hot paths (system calls, scheduling, composition, block I/O) were measured with
      `perfbase` or the display counters if they changed.

## Security review

- [ ] **Input.** Every length, offset and count from a process, device, disk or network is checked before
      use, against the real buffer. New parsers get a fuzz target (`fuzz/`, [SECURITY-REVIEW.md](SECURITY-REVIEW.md)).
- [ ] **User memory.** The kernel reads and writes user memory only through the checked copy functions.
- [ ] **Privilege.** A new call or message checks who asks (uid, admin, declared permissions, system-call
      filter group) before it acts; a refusal is audited where the call is security-relevant.
- [ ] **Devices and DMA.** Grants name exactly the device's registers, interrupts and buffers; buffers of an
      ended driver are not reused until the device is confirmed stopped ([DMA-POSTURE.md](DMA-POSTURE.md)).
- [ ] **Secrets.** Keys and PINs are never logged, never in a diagnostic report, and wiped after use; no disk
      serial numbers or clipboard text in logs.
- [ ] **Crypto.** Only the primitives in `crypto/`; nonces never repeat under one key; signatures are checked
      before the signed content is used.
- [ ] **Claims.** [SECURITY-CLAIMS.md](SECURITY-CLAIMS.md) still matches what the code enforces, and the tests it
      names still exist (`scripts/doc-check.py` checks the names).
