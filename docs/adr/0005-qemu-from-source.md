# 0005. Tests run on a QEMU built from a pinned upstream release

Status: Accepted
Date: 2026-12-22

## Context
Ubuntu 24.04 ships QEMU 8.2, whose S3 resume path cold-booted the firmware, so suspend and resume could not
be tested in emulation. Newer QEMU is not packaged for the runners.

## Decision
`scripts/build-qemu.sh` builds a pinned release (11.2.0) from QEMU's GitLab: x86_64 system emulation with
slirp networking. CI caches the build, keyed on the script. The distro QEMU stays installed as a fallback;
the tests adapt where options differ (the HDA `use-timer` property).

## Consequences
- S3 resume is tested in every main-suite run.
- The first CI run after a version change builds QEMU (several minutes).
- OVMF stays the distro's.

## Revisit when
A new QEMU release fixes something the tests need, or the runners' distro packages a new enough QEMU.
