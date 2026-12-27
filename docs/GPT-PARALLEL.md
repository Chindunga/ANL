# GPT parallel development

The shared integration branch is `GPT`. It is based on the original `claude` development history.
Do not rewrite, force-push, or reset this branch: each development stream must preserve the other's commits.

- **Graphics and desktop:** graphics API, compositor, visual design, desktop toolkit, animations and rendering.
- **Kernel and assurance:** process/scheduler, memory isolation, driver recovery, storage, power, boot, updates,
  service brokers, fuzzing and regression tests.
- **Cross-cutting interfaces:** read the current branch head and reconcile any overlapping edits before publishing.
  Use an expected-head lease and a non-force fast-forward. If the head has moved, inspect the diff and rebuild the
  commit on the new head; never revert another stream to recover the lease.
- **Verification snapshots:** rapid integration pushes can cancel shared-branch Actions jobs. The
  `GPT-verify/security` branch is a CI snapshot of an actual integrated GPT commit, not an alternate
  development history. Advance it only after its previous run finishes; do not modify or merge from this ref.
  The shared GPT branch still runs normal CI on each push.

## Checkpoints

- Security checkpoint `f69859672965a5f76fe47cf7b7811e8bff16f66f`: host tests, QEMU smoke, and fuzz workflows
  all completed successfully.
- `39df5d222485f542e7a192341da5580cbf7c1712`: exact cached package authentication rebased onto the parallel
  graphics commits. A later graphics push canceled its branch-specific CI; verify it as part of the next integrated
  snapshot.
- Physical validation, independent security review, alias-aware shared mappings of foreign filesystems and release
  readiness remain open. A passing virtual-machine test is not a substitute for physical hardware testing.

See [RISKS.md](RISKS.md), [KERNEL-INVARIANTS.md](KERNEL-INVARIANTS.md), [SECURITY-REVIEW.md](SECURITY-REVIEW.md)
and [BOOT-RECOVERY.md](BOOT-RECOVERY.md) for subsystem constraints.
