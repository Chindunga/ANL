# AuroraOS Development Roadmap

> Saved verbatim as provided by the project owner on 16 December 2026. Progress against it is tracked in
> [ROADMAP-STATUS.md](ROADMAP-STATUS.md); this file stays the plan, not a record of work.

**Planning baseline:** 15 December 2026
**Repository:** `storm-trooper21/auroraos`
**Working branch:** `claude/hopeful-davinci-68plwu`
**Status:** Proposed roadmap --- planning document, not a record of completed work

## 1. Purpose

This roadmap describes a path from AuroraOS's current advanced prototype towards a dependable, secure, maintainable desktop operating system.

The central objective is **engineering maturity, not feature count**. Every major subsystem should have:

- A documented responsibility and interface.
- Explicit security and resource boundaries.
- Defined failure modes and recovery behaviour.
- Automated tests and measurable acceptance criteria.
- Evidence from supported physical hardware where applicable.

This roadmap is a planning baseline. It does not assert that the work listed here has been implemented, tested, or merged.

## 2. Current project context

The project has grown beyond a minimal hobby kernel. Its documented capabilities include a preemptive SMP kernel, ring-3 processes and drivers, memory management, IPC, multiple filesystems, package management, user-space services, a graphical desktop, and security mechanisms.

The repository documentation reported **253 passing host tests and a 10-boot QEMU suite as of 14 December 2026**. These are project-reported results, not independently reproduced by this roadmap. QEMU coverage does not replace physical hardware validation.

The current graphics direction is already captured in a pinned roadmap. This document does not replace it. Graphics work should continue as a coordinated workstream while the system-wide foundation and reliability programmes proceed.

### Maturity position

| Area | Current assessment | Main objective |
|---|---|---|
| Kernel and process model | Advanced prototype | Prove concurrency and lifecycle correctness |
| Memory management | Broad feature set | Stress, audit, and harden |
| Security and isolation | Promising mechanisms | Verify guarantees and close boundary gaps |
| Storage and filesystems | Broad support | Prove durability and recovery |
| Drivers and hardware | Early-to-intermediate | Build a validated hardware matrix |
| Networking | Partial | Complete application networking and IPv6/TLS |
| Services and power | Good architectural direction | Reliable lifecycle and physical suspend/resume |
| Desktop | Functional foundation | Complete core UX and application interfaces |
| Developer ecosystem | Early | Stable SDK, APIs, and distribution |
| Release engineering | Improving | Reproducible evidence and recovery |

## 3. Roadmap principles

1. **Correctness before expansion.** Avoid adding breadth while core invariants remain unproven.
2. **Mechanism and policy separation.** Keep privileged enforcement in the kernel; move suitable policy and complex services into user space.
3. **Fail safely.** Unsupported hardware or unavailable security features must produce explicit, conservative behaviour.
4. **Recoverability is a feature.** Boot, updates, storage, services, and user data need tested recovery paths.
5. **Interfaces before integration.** Define subsystem contracts before building more consumers.
6. **Evidence before claims.** Distinguish implemented, host-tested, QEMU-tested, physically validated, and independently audited capabilities.
7. **Preserve working architecture.** Refactor deliberately; do not replace stable designs simply to pursue novelty.
8. **Keep graphics aligned with its pinned roadmap.** Do not let graphics expansion displace kernel, storage, security, or hardware assurance.

## 4. Priority definitions

- **P0 --- Foundation blocker:** correctness, security, data-loss, boot, or system-stability risk.
- **P1 --- Core platform:** required for dependable everyday use and a stable application platform.
- **P2 --- Expansion:** valuable capabilities that should follow a reliable core.
- **P3 --- Longer-term:** advanced features and optimization after the core is mature.

Suggested work status labels: `Not started`, `In progress`, `Blocked`, `Implemented`, `Host tested`, `QEMU tested`, `Hardware validated`, `Independently reviewed`.

Do not treat `Implemented` as equivalent to `Hardware validated`.

# 5. Phase 0 --- Establish the engineering baseline

**Priority:** P0
**Purpose:** Make the current state measurable before changing major architecture.

### Work items
- [x] Refresh the target branch and record its exact commit.
- [x] Reconcile branch divergence with `main` before any release integration.
- [x] Run the existing host test suite and preserve logs.
- [x] Run the existing QEMU boot suite and preserve logs.
- [x] Inventory all kernel, ABI, service, driver, filesystem, desktop, and package interfaces.
- [x] Identify stale architecture and security documentation.
- [x] Create a subsystem ownership and dependency map.
- [x] Create a hardware compatibility matrix with `tested`, `partially tested`, `unsupported`, and `untested` states.
- [x] Establish a standard bug severity and security issue classification.
- [x] Define release evidence requirements.

### Deliverables
- Baseline test report.
- Current architecture map.
- Interface inventory.
- Hardware validation matrix.
- Documentation discrepancy list.
- Release evidence checklist.

### Exit criteria
- The project has a reproducible baseline.
- Every major subsystem has an identified owner or maintainer responsibility.
- Documentation clearly distinguishes verified capabilities from planned or unverified ones.
- No release decision relies solely on feature presence.

# 6. Phase 1 --- Kernel and foundational correctness

**Priority:** P0
**Purpose:** Reduce the risk of system-wide failure.

## 6.1 Memory management
### Work items
- [x] Audit physical-page ownership and lifecycle transitions.
- [x] Audit page-table creation, modification, and destruction.
- [x] Verify copy-on-write under concurrent faults and process teardown. (not applicable: the kernel has no copy-on-write; see ROADMAP-STATUS §6.1)
- [x] Audit TLB shootdown ordering and SMP synchronization.
- [x] Stress demand paging, swap, reclaim, and memory pressure.
- [x] Test allocation failure at every important allocation boundary.
- [x] Validate huge-page splitting, promotion, and teardown.
- [x] Test shared-memory mapping and revocation.
- [x] Add fragmentation, reclaim, and swap telemetry.
- [x] Review kernel heap hardening and address-space randomization.
### Acceptance criteria
- No known page ownership or reference-count invariant violations.
- Concurrent mapping and teardown tests pass under stress.
- TLB invalidation tests cover multiple CPUs.
- Memory pressure and swap exhaustion fail safely.
- Failures produce diagnosable records rather than silent corruption.

## 6.2 Scheduler and process lifecycle
### Work items
- [x] Benchmark current scheduler behaviour at increasing task counts.
- [x] Test fairness across users and priority classes.
- [x] Test CPU limits, affinity, migration, and starvation scenarios.
- [x] Audit process exit during IPC, I/O, and shared-memory operations.
- [x] Test process groups, sessions, orphaning, and zombie reaping.
- [x] Evaluate per-CPU run queues and load balancing using measured results. (evaluated: one global queue kept; `schedbench` shows even sharing up to 32 programs)
- [x] Document real-time scheduling guarantees and limitations.
### Acceptance criteria
- No leaked task, handle, or address-space resources in lifecycle stress tests.
- Scheduling fairness and latency have repeatable measurements.
- Process termination reliably unwinds outstanding operations.

## 6.3 Syscall and ABI stability
### Work items
- [x] Define ABI compatibility and deprecation policy.
- [x] Version extensible syscall structures.
- [x] Audit user-pointer, length, alignment, and nested-structure validation.
- [x] Define consistent error semantics.
- [x] Generate syscall documentation from a canonical definition.
- [x] Build machine-checked syscall conformance tests.
- [x] Test older user-space clients against newer kernels.
### Acceptance criteria
- Existing syscall meanings are not silently changed.
- Invalid pointers and malformed structures are rejected safely.
- ABI compatibility expectations are documented and tested.

## 6.4 Kernel concurrency and failure handling
### Work items
- [x] Document lock ordering and interrupt-context restrictions.
- [x] Add development-time lock-order diagnostics where practical.
- [x] Audit blocking operations performed while holding critical locks.
- [x] Test interrupt storms and device timeout paths.
- [x] Add watchdog coverage for critical stuck paths.
- [x] Ensure kernel crash records include useful subsystem context.
- [x] Add fault-injection tests for kernel and driver-facing operations.
### Acceptance criteria
- Locking rules are documented and violations are detectable in development builds.
- Critical failure paths are tested.
- Crash reports are sufficient to identify the failing subsystem and relevant state.

# 7. Phase 2 --- Security and isolation assurance

**Priority:** P0
**Purpose:** Turn promising security mechanisms into verified security properties.

## 7.1 DMA and IOMMU policy
### Work items
- [x] Document DMA threat assumptions for every supported hardware class.
- [x] Define the minimum IOMMU requirements for each security profile.
- [ ] Validate Intel VT-d behaviour on physical hardware.
- [ ] Implement and validate AMD-Vi support if AMD platforms are in scope. (Implemented 2026-12-24 and tested in QEMU: `iommu` and `hostile-driver` suites. Open: an AMD machine.)
- [x] Evaluate interrupt remapping support. (evaluated, and since 2026-12-24 in use on VT-d and AMD-Vi; DMA-POSTURE.md)
- [x] Define conservative behaviour when DMA isolation is unavailable.
- [x] Audit DMA mapping creation, revocation, device reset, and reassignment.
- [x] Test stale mappings and malicious device behaviour.
### Acceptance criteria
- Every supported configuration has a documented DMA security posture.
- Untrusted devices do not receive unrestricted access contrary to the declared policy.
- Unsupported IOMMU configurations trigger an explicit fallback or restriction.
- Security claims accurately reflect hardware and firmware requirements.

## 7.2 Driver and process capabilities
### Work items
- [x] Formalize device grants and their scope.
- [x] Make grants revocable and safe during active I/O.
- [x] Define shared-buffer ownership and lifetime rules.
- [x] Validate mailbox and shared-memory descriptors.
- [x] Audit interrupt assignment and teardown.
- [x] Add capability inspection and audit tooling.
- [x] Test compromised or malformed user-mode driver behaviour.
### Acceptance criteria
- Driver termination and restart do not leave stale access.
- Grants cannot be broadened through malformed IPC or handle transfer.
- Shared-buffer ownership is explicit and testable.

## 7.3 Application sandboxing
### Work items
- [x] Define a formal application capability model.
- [x] Separate file, network, device, input, display, and privileged capabilities.
- [x] Define permission inheritance and revocation.
- [x] Audit syscall filters and path restrictions.
- [x] Test access through IPC and delegated services.
- [x] Make permission prompts describe the requested capability accurately.
- [x] Add automated sandbox escape tests.
### Acceptance criteria
- Every advertised permission is enforced at a defined boundary.
- Permission revocation has documented semantics.
- Applications cannot bypass restrictions through unintended service delegation.

## 7.4 Encryption, TPM, and audit
### Work items
- [x] Design authenticated integrity protection for encrypted storage.
- [x] Review metadata integrity and rollback resistance.
- [x] Define system-volume encryption and preboot unlock requirements.
- [x] Document key generation, derivation, rotation, recovery, and destruction.
- [ ] Validate TPM measurements on physical hardware.
- [x] Define TPM enrollment and trust establishment.
- [x] Test audit-log integrity and behaviour under disk-full and crash conditions.
- [ ] Commission an independent security review before making strong assurance claims.
### Acceptance criteria
- Encryption protects confidentiality and detects unauthorized modification according to the documented design.
- Recovery and key rotation are tested after interruption.
- TPM and attestation claims are tied to validated hardware configurations.
- Independent review findings are tracked to closure.

## 7.5 Fuzzing programme
### Targets
- [x] ACPI tables and AML.
- [x] USB descriptors.
- [x] Filesystem metadata and repair paths.
- [x] Package manifests and archives.
- [x] IPC messages and handle-transfer structures.
- [x] Syscall argument structures.
- [x] Network packet parsers.
- [x] Image and media decoders.
- [x] Boot and configuration metadata.
### Acceptance criteria
- Fuzz targets run continuously or on a defined schedule.
- Every unique failure becomes a regression test.
- Coverage, crash, hang, and timeout trends are tracked.
- Release candidates receive extended fuzzing.

# 8. Phase 3 --- Storage durability and recovery

**Priority:** P0
**Purpose:** Protect user data and make storage failures recoverable.

## 8.1 Filesystem correctness
### Work items
- [x] Publish a filesystem capability matrix.
- [x] Define supported installation filesystems separately from removable-media filesystems.
- [x] Test metadata ordering and crash consistency.
- [x] Add property-based tests for create, rename, truncate, unlink, and directory operations.
- [x] Test concurrent access and cache coherency.
- [x] Test disk-full and partial-write conditions.
- [x] Test corruption detection and repair.
- [x] Validate snapshots, reflinks, quotas, and ACL behaviour.
- [x] Define unsupported feature behaviour consistently.
### Acceptance criteria
- Each supported filesystem has explicit read, write, repair, and recovery claims.
- Forced shutdown tests produce predictable recovery outcomes.
- Corrupt metadata is rejected or repaired without unsafe memory access.
- Data durability claims are backed by physical-device tests.

## 8.2 Block layer and device recovery
### Work items
- [x] Define a uniform block-device contract.
- [x] Verify flush, barrier, and ordering semantics.
- [x] Add request timeout and cancellation rules.
- [x] Test controller reset and device disappearance.
- [x] Inject I/O errors and timeouts.
- [x] Test hot removal during active operations.
- [x] Benchmark mixed workloads and queue behaviour.
### Acceptance criteria
- Storage errors propagate correctly to callers.
- Device removal does not leave permanent blocked requests.
- Flush semantics match the documented durability contract.

## 8.3 Backup and restore
### Work items
- [x] Add backup integrity verification.
- [x] Define retention and capacity policies.
- [x] Support selective file restore.
- [x] Add full-system recovery workflows.
- [x] Build graphical backup and restore UX.
- [x] Test restoration to replacement storage.
- [x] Build or document recovery media.
- [x] Test encrypted backup recovery independently of the installed OS.
### Acceptance criteria
- A user can restore selected files and recover a non-booting installation using documented procedures.
- Backup verification detects damaged or incomplete backups.
- Restore workflows are tested, not merely implemented.

# 9. Phase 4 --- Drivers and physical hardware reliability

**Priority:** P0/P1
**Purpose:** Establish a trustworthy supported-hardware baseline.

## 9.1 Device lifecycle framework
### Work items
- [x] Define device discovery, assignment, activation, suspension, failure, and removal states.
- [x] Standardize device identity and resource descriptions.
- [x] Define driver startup and shutdown contracts.
- [x] Make resource revocation safe during active I/O.
- [x] Test driver crash and restart.
- [x] Test hotplug and repeated enumeration.
- [x] Ensure one failed device does not destabilize unrelated devices.
### Acceptance criteria
- Device lifecycle transitions are explicit and observable.
- Driver failure is contained within documented limits.
- Repeated hotplug and recovery tests pass.

## 9.2 Hardware validation matrix
Maintain a published matrix for each supported machine and device class.
Minimum test categories:
- [ ] Boot and shutdown.
- [ ] Display initialization and mode changes.
- [ ] Keyboard, pointer, and touch input where supported.
- [ ] Storage read/write, flush, and recovery.
- [ ] USB enumeration and hotplug.
- [ ] Ethernet and Wi-Fi where supported.
- [ ] Audio playback and capture.
- [ ] Battery, thermal, and fan reporting where applicable.
- [ ] Suspend and resume where supported.
- [ ] Update and recovery.
Use multiple Intel and AMD systems, laptops and desktops, and differing storage, graphics, audio, and USB configurations.
### Acceptance criteria
- No hardware is labelled supported without repeatable physical validation.
- Known limitations are published.
- Unsupported devices fail safely and diagnostically.

## 9.3 Driver expansion order
1. Stabilize existing storage, USB, display, input, and audio drivers.
2. Complete Ethernet and Wi-Fi user experience.
3. Add battery, thermal, fan, lid, and power-button handling.
4. Complete suspend/resume lifecycle.
5. Add Bluetooth.
6. Expand camera, printing, touchscreen, and specialist peripheral support.
Avoid expanding the driver catalogue faster than it can be validated.

# 10. Phase 5 --- Networking and service platform

**Priority:** P1
**Purpose:** Make networking and user-space services dependable platform facilities.

## 10.1 Networking
### Work items
- [x] Complete the application-facing socket API.
- [x] Define network permissions and capability enforcement.
- [x] Implement IPv6.
- [x] Complete DNS resolution and caching behaviour.
- [x] Integrate a well-reviewed TLS implementation.
- [x] Add connection tracking and stateful firewall policy.
- [x] Add network interface configuration and diagnostics.
- [ ] Complete Wi-Fi management. (Stage 1: a station in netd, WPA2-Personal and CCMP over a simulated radio, `wifi` suite. Stage 2: remembered networks in `/etc/aura/wifi`, joined by netd on its own. Stage 3: the desktop's Wi-Fi menu. WPA3-Personal: SAE and protected management frames. Settings > Wi-Fi, and a signal icon that shows the state. Open: chipset drivers.)
- [x] Evaluate VPN support after the core network API is stable. (WireGuard, `vpn` suite)
- [x] Test malformed packets, retransmission, fragmentation, timeouts, and congestion.
### Acceptance criteria
- Ordinary applications can use a documented network API.
- Network access is governed by enforceable application permissions.
- IPv4 and IPv6 behaviour is tested.
- TLS validation and certificate handling are documented and tested.
- Network failure does not destabilize unrelated services.

## 10.2 IPC and service contracts
### Work items
- [x] Publish a canonical IPC contract.
- [x] Define message and queue limits.
- [x] Add backpressure and resource quotas.
- [x] Define cancellation and timeout semantics.
- [x] Make handle transfer atomic and auditable.
- [x] Test peer termination during every IPC stage.
- [x] Add development-time IPC tracing.
- [x] Document service API versioning.
### Acceptance criteria
- One service cannot exhaust system resources through unbounded message submission.
- Peer death and cancellation have deterministic outcomes.
- IPC contracts are versioned and tested.

## 10.3 Service supervision
### Work items
- [x] Add declarative service definitions.
- [x] Define dependency and readiness semantics.
- [x] Add health checks and bounded restart policies.
- [x] Detect restart loops.
- [x] Add service resource limits.
- [x] Add per-user service management.
- [x] Add service logs and crash history.
- [x] Define restart-safe state reconstruction.
- [x] Build service status and diagnostics UI.
### Acceptance criteria
- Failed services can be restarted without corrupting dependants.
- Restart loops are contained and reported.
- Service state and failure history are inspectable.

## 10.4 Power management
### Work items
- [x] Define a system-wide power-state machine.
- [x] Formalize driver suspend and resume contracts.
- [x] Coordinate services and devices through `powerd`.
- [x] Add timeouts and recovery for devices that fail to suspend or resume.
- [x] Implement battery and power-state reporting.
- [x] Add lid and power-button events where firmware supports them.
- [x] Add thermal and fan policy.
- [ ] Validate repeated suspend/resume on physical hardware.
### Acceptance criteria
- Supported hardware can complete repeated sleep/wake cycles.
- Device resume failures are reported and contained.
- Power-management policy is separated from low-level privileged operations.

# 11. Phase 6 --- Desktop and application platform

**Priority:** P1
**Purpose:** Turn the desktop into a stable platform for independent applications.

## 11.1 Graphics workstream
Continue the already-pinned graphics roadmap. Do not replace it with this document.
System-level priorities are:
- [ ] Keep the renderer backend-independent.
- [x] Formalize retained surfaces, identity, dimensions, stride, format, and generation.
- [x] Define buffer ownership and acquire/submit/release semantics.
- [x] Keep damage tracking bounded.
- [x] Separate window management and composition responsibilities within `desktopd`.
- [x] Strengthen the kernel-to-display presentation boundary.
- [x] Add presentation timing and frame pacing.
- [x] Add multi-output support after the single-output model is stable.
- [ ] Consider GPU acceleration as an optional backend after the software path is dependable.
### Acceptance criteria
- Surface and presentation contracts are documented and tested.
- Buffer lifetime and damage semantics are deterministic.
- Software rendering remains a working fallback.
- Graphics changes do not regress input, window lifecycle, or recovery.

## 11.2 Native application SDK
### Work items
- [x] Define a stable application lifecycle.
- [x] Provide window and surface creation.
- [x] Provide keyboard, pointer, and touch input APIs.
- [x] Provide standard controls and widgets.
- [x] Provide file access and file-dialog APIs.
- [x] Provide networking and permission APIs.
- [x] Provide audio and notification APIs.
- [x] Provide clipboard access.
- [x] Provide settings and appearance integration.
- [x] Publish SDK documentation, templates, and sample applications.
- [x] Add API compatibility tests.
### Acceptance criteria
- An independent developer can build, package, run, and debug a graphical application using documented interfaces.
- SDK compatibility is tested against supported OS releases.
- Applications do not need private desktop internals to function.

## 11.3 Desktop fundamentals
### Work items
- [x] Add a policy-controlled clipboard service.
- [x] Define drag-and-drop transfer semantics.
- [x] Complete notification centre behaviour.
- [x] Improve window switching and previews.
- [x] Add crash notifications and recovery actions.
- [x] Integrate network, storage, update, and backup status into Settings.
- [x] Improve multi-user session resource management.
### Acceptance criteria
- Common desktop workflows work consistently across built-in and SDK applications.
- Clipboard and transfer operations respect application permissions.
- User-facing failures provide actionable recovery guidance.

## 11.4 Accessibility and localization
### Work items
- [x] Define an accessibility tree and semantic roles.
- [x] Add screen-reader integration.
- [x] Add focus and caret tracking.
- [x] Make system applications fully keyboard-operable.
- [x] Add text scaling, contrast, and reduced-motion options.
- [x] Add locale-aware formatting and message catalogs.
- [x] Add shaping, bidirectional text, and font fallback.
- [x] Add input methods and keyboard-layout support.
### Acceptance criteria
- Core desktop tasks can be completed without a pointer.
- Accessibility semantics are exposed consistently.
- Multilingual rendering tests cover shaping and right-to-left layout before claiming support.

# 12. Phase 7 --- Package management, updates, and developer ecosystem

**Priority:** P1
**Purpose:** Make AuroraOS installable, updateable, and extensible.

## 12.1 Package system
### Work items
- [x] Formalize package manifest schema.
- [x] Verify signatures, hashes, dependencies, and provenance.
- [x] Make installation transactional.
- [x] Guarantee rollback behaviour.
- [x] Define signing-key rotation and revocation.
- [x] Add package inspection and permission review.
- [x] Test malformed, conflicting, incomplete, and malicious packages.
- [x] Polish the graphical Software application.
### Acceptance criteria
- Failed installation leaves the system in a known state.
- Package provenance and permissions are inspectable.
- Rollback is tested under interruption and dependency failure.

## 12.2 System updates and recovery
### Work items
- [x] Stage updates before activation.
- [x] Preserve a known-good bootable system state.
- [x] Verify kernel, ABI, driver, and service compatibility.
- [x] Add automatic rollback after failed activation or boot.
- [x] Test power loss and disk-full conditions during updates.
- [x] Add graphical update history and recovery.
- [x] Document recovery media and offline repair.
### Acceptance criteria
- Interrupted updates do not leave the system without a documented recovery route.
- Rollback restores a bootable, internally consistent state.
- Update history and failure reasons are visible to users.

## 12.3 Developer ecosystem
### Work items
- [x] Publish native SDK and API documentation.
- [x] Provide a reproducible developer environment.
- [x] Add development signing and test installation.
- [x] Publish sample applications.
- [x] Add application debugging and logging tools.
- [x] Define developer enrollment and certificate lifecycle.
- [x] Establish repository and distribution policies.
- [x] Build a small, high-quality third-party application set.
### Acceptance criteria
- An external contributor can follow published documentation to create and distribute a test application.
- Package signing and permission behaviour are understandable and reproducible.
- Developers have stable APIs rather than depending on private implementation details.

# 13. Phase 8 --- Performance, polish, and expansion

**Priority:** P2/P3
**Purpose:** Improve capability and efficiency after reliability gates are met.

### Work items
- [x] Establish performance baselines before optimization.
- [x] Measure boot time, syscall latency, scheduling, memory reclaim, storage, IPC, graphics, and network performance.
- [x] Add extended multi-monitor support.
- [x] Evaluate GPU-accelerated composition. (Stages 1 to 4 on virtio-gpu with 3D: GPU composition with a self-test, blending, a GPU layer for the dragged window, and a measurement of what is left; see GRAPHICS.md.)
- [ ] Expand Bluetooth, camera, printing, and peripheral support. (Printing, stage 1: network printers over IPP through `printd`, a port daemon under initd; `print` suite. Stage 2: printers found by DNS-SD, and `.local` names. Stage 3: a print sheet in Files and Notes, and a notice when a job ends. Stage 4: IPPS (TLS 1.3, the printer's certificate confirmed once by an admin). Stage 5: RSA certificates, and printers announced as `_ipps`. Stage 6: Settings > Printers, and copies, pages, paper, sides and colour for a job. Stage 7: text and pictures drawn as PWG raster for printers that do not take them. Stage 8: programs open the print sheet (ABI 1.36). Stage 9: PDF documents drawn as PWG raster. Stage 10: printers on USB, `usb-print` suite. Open: Bluetooth and cameras, which QEMU cannot emulate.)
- [x] Improve filesystem caching and read-ahead based on measurements.
- [x] Evaluate advanced networking such as VPN support and network isolation. (WireGuard carries programs' connections, listeners and names, judged by the firewall, `vpn` suite; per-app hosts and ports. Open: several peers, proxies, network namespaces.)
- [x] Add advanced desktop workflows and customization. (Menus with the right button, dragging text and files between programs, undo in Files and the trash can, windows placed by keyboard, screenshots, several desktops, a picture of one's own as the wallpaper, a program's own menus on the bar, keys of one's own; see [GRAPHICS.md](GRAPHICS.md), [PICTURES.md](PICTURES.md) and [ACCESSIBILITY.md](ACCESSIBILITY.md#keyboard-operation).)
- [ ] Expand localization and application ecosystem.
- [ ] Continue power efficiency work. (Idle processors without a timer and drivers that rest: [POWER.md](POWER.md#what-wakes-an-idle-machine). Open: the first processor's clock, `_CST`.)
### Acceptance criteria
- Optimizations demonstrate measurable improvement without weakening correctness.
- New hardware and advanced features have documented support and test coverage.
- Performance regressions are tracked over time.

# 14. Cross-cutting engineering programmes

## 14.1 Continuous integration
- [x] Build all supported targets in CI.
- [ ] Run formatting, linting, static analysis, and host tests.
- [x] Run QEMU boot and integration tests.
- [x] Preserve logs and test artifacts.
- [x] Add regression tests for every fixed defect.
- [ ] Run extended tests on release candidates.
- [x] Track flaky tests separately from product failures.

## 14.2 Observability
- [x] Structured kernel and service logs.
- [x] Boot-time diagnostics.
- [x] Crash dumps with symbols.
- [x] Per-process CPU and memory statistics.
- [x] Storage and network I/O statistics.
- [x] IPC and scheduler tracing.
- [x] Driver health and restart history.
- [x] Exportable diagnostic reports.

## 14.3 Documentation governance
- [x] Maintain a canonical architecture overview.
- [x] Generate ABI and syscall references from source definitions.
- [x] Review docs in every interface-changing change.
- [x] Detect stale ABI references automatically.
- [x] Keep security claims aligned with actual enforcement.
- [x] Label each capability by implementation and verification status.
- [x] Record major decisions in architecture decision records.

## 14.4 Contributor experience
- [x] Maintain a contributor guide.
- [x] Document cross-compilation and build setup.
- [x] Provide a standard QEMU profile.
- [x] Document debugging and crash analysis.
- [x] Provide subsystem test instructions.
- [x] Define code review and security review checklists.
- [x] Maintain scoped issues and clear subsystem ownership.

# 15. Release gates

A release should be promoted based on evidence, not on the number of completed features.

## Gate A --- Development preview
- [ ] Reproducible build.
- [ ] Host tests pass.
- [ ] QEMU boot and integration tests pass.
- [ ] Known limitations documented.
- [ ] No known release-blocking data-loss or boot failure.

## Gate B --- Hardware preview
- [ ] Published physical hardware matrix.
- [ ] Repeatable boot, display, input, storage, and shutdown tests.
- [ ] Driver failure and device removal tested.
- [ ] Network and audio tested on declared supported devices.
- [ ] Crash and recovery procedures documented.
- [ ] Unsupported hardware behaviour documented.

## Gate C --- Stable release candidate
- [ ] Extended stress and fault-injection tests pass.
- [ ] Storage crash consistency and restore tests pass.
- [ ] Update rollback and recovery tested.
- [ ] Security review findings triaged and critical issues closed.
- [ ] Supported hardware passes regression testing.
- [ ] ABI and package compatibility verified.
- [ ] Release documentation matches implementation.

## Gate D --- General availability
- [ ] Independent security review completed.
- [ ] Security claims verified for supported configurations.
- [ ] Physical validation covers the declared support matrix.
- [ ] Backup and recovery have been tested by someone other than the implementer.
- [ ] Installer, update, and rollback workflows are user-ready.
- [ ] Accessibility and usability limitations are clearly documented.
- [ ] Support and issue-reporting processes are established.

# 16. Top-level priority register

| Priority | Workstream | Primary risk reduced |
|---|---|---|
| P0 | Memory and concurrency assurance | Kernel corruption and system crashes |
| P0 | DMA/IOMMU security | Device-driven memory compromise |
| P0 | Storage durability and recovery | User data loss |
| P0 | Boot and update recovery | Unbootable installations |
| P0 | Physical hardware validation | Unknown real-world compatibility |
| P0 | Driver lifecycle and fault containment | Device failures destabilizing the system |
| P1 | Networking and Wi-Fi | Incomplete everyday usability |
| P1 | Power and suspend/resume | Laptop usability and reliability |
| P1 | Service and IPC hardening | Cascading service failures |
| P1 | Application SDK and GUI API | Lack of third-party applications |
| P1 | Accessibility and localization | Exclusion and incomplete desktop usability |
| P1 | Package and update experience | Maintenance and recoverability |
| P2 | Multi-monitor and GPU acceleration | Advanced graphics capability |
| P2 | Bluetooth, camera, printing | Broader peripheral support |
| P2 | Advanced networking and filesystem features | Platform expansion |
| P3 | Further optimization and polish | Efficiency and refinement |

# 17. Suggested first development cycle

The first cycle should be a focused assurance cycle, not a broad feature sprint.

### Sprint 1 --- Baseline and contracts
- [ ] Refresh repository state and record exact commit.
- [ ] Run and archive current host and QEMU tests.
- [ ] Reconcile documentation drift.
- [ ] Inventory kernel, ABI, IPC, device, and service contracts.
- [ ] Create hardware matrix and risk register.

### Sprint 2 --- Kernel and storage assurance
- [ ] Start memory-management and SMP audit.
- [ ] Add targeted concurrency and lifecycle stress tests.
- [ ] Add storage fault injection.
- [ ] Test filesystem recovery after forced shutdown.
- [ ] Record unresolved invariants and risks.

### Sprint 3 --- Security and driver boundaries
- [ ] Document DMA/IOMMU posture.
- [ ] Audit device grants and shared-buffer lifetime.
- [ ] Test driver crash, revocation, and restart.
- [ ] Add or expand parser fuzz targets.
- [ ] Define security claims per supported hardware configuration.

### Sprint 4 --- Physical validation and recovery
- [ ] Bring up the first physical test machines.
- [ ] Execute boot, display, input, storage, USB, network, and audio tests.
- [ ] Test recovery and update rollback.
- [ ] Record reproducible failures.
- [ ] Reprioritize based on evidence.

The exact sprint duration should be determined by the number of contributors and the time required to obtain reliable hardware test coverage. Do not force a calendar deadline at the expense of test quality.

# 18. Definition of success

AuroraOS is moving towards maturity when:
- Kernel memory and concurrency behaviour is supported by sustained test evidence.
- Security guarantees are explicit and validated for declared hardware configurations.
- Storage survives realistic failures and users can restore their data.
- Drivers can fail and restart without destabilizing the system.
- Supported hardware is documented and physically tested.
- Networking and power management work through stable service interfaces.
- The desktop exposes stable APIs for independent applications.
- Accessibility is part of the platform.
- Updates can be interrupted and recovered safely.
- Developers can build, package, sign, and distribute applications using documented tools.
- Release claims can be traced to reproducible test evidence.

## Final direction

The next stage of AuroraOS should be **consolidation, assurance, and platform completion**.

The strongest sequence is:
1. Prove the kernel, memory, security, and storage foundations.
2. Prove driver and physical hardware reliability.
3. Complete service supervision, networking, and power management.
4. Mature the desktop and application SDK.
5. Expand hardware, graphics, and advanced features once the earlier gates are met.

The aim is not merely to make AuroraOS larger. It is to make every important part of it predictable, recoverable, secure, testable, and usable.
