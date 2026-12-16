# Roadmap status

Progress against [ROADMAP.md](ROADMAP.md). Status labels follow its §4:
`Not started`, `In progress`, `Blocked`, `Implemented`, `Host tested`,
`QEMU tested`, `Hardware validated`, `Independently reviewed`.

Last updated 2026-12-16.

## Phase 0 — Engineering baseline (Sprint 1)

| Work item | Status | Where |
|---|---|---|
| Refresh branch, record exact commit | Done | [BASELINE.md](BASELINE.md) |
| Reconcile divergence with `main` | Done: `main` merged (its one extra commit was identical); `main` can fast-forward | BASELINE.md |
| Run host tests, keep logs | Done: 305 passed, 0 failed | `evidence/2026-12-16/host-tests-*.txt/log` |
| Run QEMU suite, keep logs | Done | BASELINE.md, `evidence/2026-12-16/` |
| Interface inventory | Done | [INTERFACES.md](INTERFACES.md) |
| Stale documentation list | Done (fixed items listed) | BASELINE.md §Documentation discrepancies |
| Ownership and dependency map | Done; owner roles all proposed (one maintainer) | [ARCHITECTURE-MAP.md](ARCHITECTURE-MAP.md) |
| Hardware compatibility matrix | Done; QEMU only | [HARDWARE-MATRIX.md](HARDWARE-MATRIX.md) |
| Bug severity and security classification | Done | [RISKS.md](RISKS.md) |
| Release evidence requirements | Done | [RELEASE-EVIDENCE.md](RELEASE-EVIDENCE.md) |

Phase 0 exit criteria:

- **Reproducible baseline:** see BASELINE.md §Reproducibility.
- **Owner per subsystem:** roles named, but none filled (risk R-12).
- **Verified vs planned:** the matrix and the claim levels exist; README
  still mixes levels in places.
- **No release decision on feature presence alone:** RELEASE-EVIDENCE.md.

## Sprint 2 — Kernel and storage assurance

| Work item | Status |
|---|---|
| Memory-management and SMP audit | Not started |
| Concurrency and lifecycle stress tests | Not started |
| Storage fault injection | Not started |
| File system recovery after forced shutdown | Not started |
| Record unresolved invariants and risks | Not started |

## Coordinated workstream: graphics

| Stage ([GRAPHICS.md](GRAPHICS.md)) | Status |
|---|---|
| 1. Damage tracking | QEMU tested |
| 2. Retained surfaces | Not started |
| 3. Compositor/WM split | Not started |
| 4. Presentation boundary | Not started |
| 5. App surfaces | Not started |
| 6. Advanced output | Not started |
