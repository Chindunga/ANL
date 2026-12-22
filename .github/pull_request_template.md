## What changes

<!-- One paragraph: the behaviour before, the behaviour after, and why. -->

## Tests

<!-- The host tests and QEMU suites you ran, with their result. A fixed defect names its regression test. -->

## Review checklist ([docs/REVIEW-CHECKLIST.md](../docs/REVIEW-CHECKLIST.md))

- [ ] Interfaces: a change to `abi/`, an IPC message or a shell call updates its document (`python3 scripts/doc-check.py` passes; `cargo test -p aurora-abidoc` regenerates `docs/SYSCALLS.md`)
- [ ] Security: the security part of the checklist was gone through for code that parses input, crosses a privilege boundary, handles keys or grants device access
- [ ] Claims: [docs/SECURITY-CLAIMS.md](../docs/SECURITY-CLAIMS.md) and [docs/ROADMAP-STATUS.md](../docs/ROADMAP-STATUS.md) still match what the code enforces
- [ ] Decisions: a major design decision has an ADR in [docs/adr/](../docs/adr/)
- [ ] Logs: no secret, PIN, key, disk serial or clipboard text is logged
