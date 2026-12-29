# Owners by path

Roadmap §14.4: every part of the tree has an area and an owner role, so an issue or a change knows where it
belongs. The project has one maintainer today, who holds every role. The roles are the ones in
[ARCHITECTURE-MAP.md](ARCHITECTURE-MAP.md); a role gains its own reviewer when someone takes it on, and then a
change in its paths needs that reviewer (the [review checklist](REVIEW-CHECKLIST.md) applies either way).

The issue forms in `.github/ISSUE_TEMPLATE/` offer exactly the areas below, and `scripts/doc-check.py` fails when
a top-level directory has no row here or the forms list an area this page does not. The most specific path wins.

| Path | Area | Owner role |
|---|---|---|
| `kernel/` | Kernel | Kernel core |
| `kernel/src/udrv.rs`, `kernel/src/drivers/` | Drivers | Drivers |
| `kernel/src/iommu.rs`, `kernel/src/measure.rs`, `kernel/src/entropy.rs` | Security | Security |
| `kernel/src/video.rs` | Graphics | Graphics |
| `kernel/src/power.rs`, `kernel/src/pwrport.rs` | Power | Hardware enablement |
| `abi/` | ABI and IPC | Kernel core |
| `userland/src/bin/netd.rs`, `netproto/`, `wgproto/`, `wifiproto/`, `scripts/wifiap.py` | Networking | Networking |
| `userland/drivers/` | Drivers | Drivers |
| `userland/` | Userland | Userland |
| `userland/sdk/`, `appkit/`, `textedit/`, `pictures/`, `pdf/`, `apps/`, `scripts/new-app.sh` | SDK and apps | Userland |
| `aush/` | Shell | Userland |
| `apppkg/` | Packages and permissions | Security |
| `initd/` | Services | Services |
| `powerd/`, `acpidev/` | Power | Hardware enablement |
| `aurafs/`, `vfs/` | Storage | Storage |
| `crypto/`, `tpm2/`, `drvpack/`, `netproto/src/chain.rs`, `netproto/src/x509.rs`, `netproto/src/rsa.rs`, `tls/`, `userland/src/tls.rs`, `userland/src/pintls.rs` | Security | Security |
| `gfx/`, `assets/` | Graphics | Graphics |
| `media/` | Media | Graphics |
| `intl/` | Accessibility and localization | Userland |
| `speech/` | Accessibility and localization | Userland |
| `mixer/` | Media | Graphics |
| `netproto/src/ntp.rs`, `userland/src/bin/timed.rs`, `kernel/src/timeport.rs`, `scripts/ntpserver.py` | Networking | Networking |
| `apppkg/src/updates.rs`, `aush/src/sysupdate.rs`, `netproto/src/http.rs`, `userland/src/bin/updaterd.rs`, `kernel/src/updateport.rs`, `tools/sign/src/bin/aurora-index.rs`, `scripts/updateserver.py` | Packages and permissions | Security |
| `printproto/`, `userland/src/bin/printd.rs`, `userland/src/usbline.rs`, `kernel/src/printport.rs`, `scripts/ippprinter.py`, `scripts/usbprinter.py` | Drivers | Drivers |
| `udsp/` | Userland | Userland |
| `coredump/` | Kernel | Kernel core |
| `boot-selector/`, `kernel/src/trial.rs`, `scripts/qemu-ab.py`, `scripts/abtpm.py` | Boot and updates | Security |
| `fuzz/` | Security | Security |
| `tools/` | Build and CI | Build and release |
| `scripts/`, `.github/`, `.cargo/` | Build and CI | Build and release |
| `docs/`, `README.md`, `CHANGELOG.md`, `CONTRIBUTING.md` | Documentation | Documentation |
| `Cargo.toml`, `Cargo.lock`, `rust-toolchain.toml`, `.gitignore` | Build and CI | Build and release |

## Scoped issues

- One issue, one defect or one work item. A bug report names the commit, the area, the severity
  ([RISKS.md](RISKS.md#bug-severity), S1 to S4) and the evidence: the QEMU suite and its serial log, or the
  machine from the [hardware matrix](HARDWARE-MATRIX.md).
- A work item names the roadmap section it belongs to and what would show it done (a test, a measurement).
- Security holes are not reported in public issues: see the security section of the
  [README](../README.md#security).
- An intermittent failure goes to the [flaky-test register](FLAKY-TESTS.md) as well as to an issue.
